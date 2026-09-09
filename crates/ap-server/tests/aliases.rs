//! The Aliases endpoints (ARCHITECTURE 5.18) against the mock ES: the paged list (paging, sort,
//! search, ETag), the aliases of one index, and `POST /aliases` (atomic swap, rejected
//! `remove_index`, validation, verbatim Elasticsearch errors).

mod common;

use std::sync::Arc;

use ap_mockes::server::AppState as MockState;
use axum::http::StatusCode;
use common::{Harness, Resp, start_mock_state};
use serde_json::{Value, json};

async fn setup(indices: usize, aliases: Option<usize>) -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(indices, 4, None).await;
    if let Some(n) = aliases {
        mock.aliases().seed_synthetic(&mock.snapshot(), n);
    }
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    (h, mock)
}

fn index_names(mock: &MockState, n: usize) -> Vec<String> {
    mock.snapshot()
        .indices
        .iter()
        .take(n)
        .map(|i| i.name.clone())
        .collect()
}

async fn list(h: &Harness, query: &str) -> Value {
    let r = h.get(&format!("/api/c/mock/aliases?{query}")).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    r.value()
}

fn names(w: &Value) -> Vec<String> {
    w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            format!(
                "{}@{}",
                r["alias"].as_str().unwrap(),
                r["index"].as_str().unwrap()
            )
        })
        .collect()
}

async fn write(h: &Harness, actions: Value) -> Resp {
    h.post("/api/c/mock/aliases", &json!({ "actions": actions }))
        .await
}

fn kind(r: &Resp) -> String {
    r.value()["error"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn the_default_mock_has_an_alias_on_every_fiftieth_index() {
    let (h, _mock) = setup(200, None).await;
    let w = list(&h, "").await;
    assert_eq!(
        (w["total"].as_u64(), w["matched"].as_u64()),
        (Some(4), Some(4))
    );
    let row = &w["rows"][0];
    assert_eq!(row["filter"], false);
    assert_eq!(row["is_write_index"], Value::Null);
    assert_eq!(row["is_hidden"], false);
}

#[tokio::test]
async fn paging_sorting_and_search_run_on_the_server() {
    let (h, _mock) = setup(200, Some(600)).await;
    let all = list(&h, "limit=500").await;
    assert_eq!(all["total"], 600);
    assert_eq!(all["rows"].as_array().unwrap().len(), 500);
    // Paging: the pieces join to the whole, in order.
    let a = names(&list(&h, "offset=0&limit=250").await);
    let b = names(&list(&h, "offset=250&limit=250").await);
    let c = names(&list(&h, "offset=500&limit=250").await);
    assert_eq!((a.len(), b.len(), c.len()), (250, 250, 100));
    let joined = [a, b, c].concat();
    let mut sorted = joined.clone();
    sorted.sort_by_key(|s| s.to_lowercase());
    assert_eq!(joined, sorted, "the default order is alias, then index");
    // Sort by index descending.
    let w = list(&h, "sort=index&dir=desc&limit=500").await;
    let idx: Vec<String> = w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["index"].as_str().unwrap().to_lowercase())
        .collect();
    assert!(
        idx.windows(2).all(|p| p[0] >= p[1]),
        "index column is descending"
    );
    // Flags: write index first when ascending.
    let w = list(&h, "sort=is_write_index&limit=2").await;
    assert_eq!(w["rows"][0]["is_write_index"], true);
    // Glob and substring search, over alias and index names.
    let w = list(&h, "q=a-0001*&limit=500").await;
    assert_eq!(w["matched"], 20, "a-00010 to a-00019, two indices each");
    assert_eq!(w["total"], 600);
    let some_index = all["rows"][7]["index"].as_str().unwrap().to_owned();
    let w = list(&h, &format!("q={}", some_index.to_uppercase())).await;
    assert!(w["matched"].as_u64().unwrap() >= 1);
    assert!(w["rows"].as_array().unwrap().iter().all(|r| {
        r["index"]
            .as_str()
            .unwrap()
            .eq_ignore_ascii_case(&some_index)
            || r["alias"]
                .as_str()
                .unwrap()
                .contains(&some_index.to_lowercase())
    }));
    assert_eq!(list(&h, "q=zzzz-none").await["matched"], 0);
    // Properties of the synthetic rows.
    let filtered = list(&h, "sort=filter&limit=1").await;
    assert_eq!(filtered["rows"][0]["filter"], true);
    let hidden = list(&h, "sort=is_hidden&limit=1").await;
    assert_eq!(hidden["rows"][0]["is_hidden"], true);
    // Bad parameters.
    for q in ["sort=nope", "dir=up", "q=a%01b"] {
        let r = h.get(&format!("/api/c/mock/aliases?{q}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}");
    }
}

#[tokio::test]
async fn the_list_is_etagged() {
    let (h, _mock) = setup(100, None).await;
    let r = h.get("/api/c/mock/aliases?limit=10").await;
    let tag = r.header("etag").expect("etag").to_owned();
    let again = h
        .get_with("/api/c/mock/aliases?limit=10", &[("if-none-match", &tag)])
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn aliases_of_one_index_with_the_filter_and_a_missing_alias() {
    let (h, mock) = setup(100, None).await;
    let [a, b] = <[String; 2]>::try_from(index_names(&mock, 2)).unwrap();
    let r = write(
        &h,
        json!([
            {"add": {"index": a, "alias": "ap-docs", "filter": {"term": {"k": "v"}},
                     "routing": "r1", "is_write_index": true}},
            {"add": {"index": a, "alias": "ap-two"}},
        ]),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let r = h.get(&format!("/api/c/mock/indices/{a}/aliases")).await;
    let v = r.value();
    assert_eq!(v["index"], a.as_str());
    let found: Vec<&str> = v["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["alias"].as_str().unwrap())
        .collect();
    assert!(
        found.contains(&"ap-docs") && found.contains(&"ap-two"),
        "{v}"
    );
    let docs = v["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["alias"] == "ap-docs")
        .unwrap();
    assert_eq!(docs["filter"], json!({"term": {"k": "v"}}));
    assert_eq!(
        (
            docs["index_routing"].as_str(),
            docs["search_routing"].as_str()
        ),
        (Some("r1"), Some("r1"))
    );
    assert_eq!(docs["is_write_index"], true);
    // One alias only.
    let v = h
        .get(&format!("/api/c/mock/indices/{a}/aliases?alias=ap-two"))
        .await
        .value();
    assert_eq!(v["aliases"].as_array().unwrap().len(), 1);
    // An alias the index does not have: Elasticsearch's 404.
    let r = h
        .get(&format!("/api/c/mock/indices/{b}/aliases?alias=ap-two"))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("ap-two")
    );
    // An index without aliases is an empty list; a bad name is a 400; a missing index a 404.
    let v = h
        .get(&format!("/api/c/mock/indices/{b}/aliases"))
        .await
        .value();
    assert_eq!(v["aliases"].as_array().unwrap().len(), 0, "{v}");
    assert_eq!(
        h.get("/api/c/mock/indices/a%2Fb/aliases").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.get("/api/c/mock/indices/no-such-index/aliases")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_write_shows_in_the_list_at_once_and_the_ack_is_verbatim() {
    let (h, mock) = setup(100, None).await;
    let [a, _] = <[String; 2]>::try_from(index_names(&mock, 2)).unwrap();
    assert_eq!(list(&h, "q=ap-new").await["matched"], 0);
    let r = write(&h, json!([{"add": {"index": a, "alias": "ap-new"}}])).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value(), json!({"acknowledged": true, "errors": false}));
    let w = list(&h, "q=ap-new").await;
    assert_eq!(w["matched"], 1, "the cached list was not invalidated");
    let r = write(&h, json!([{"remove": {"index": a, "alias": "ap-new"}}])).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(list(&h, "q=ap-new").await["matched"], 0);
}

#[tokio::test]
async fn an_alias_swap_is_atomic() {
    let (h, mock) = setup(100, None).await;
    let [a, b] = <[String; 2]>::try_from(index_names(&mock, 2)).unwrap();
    let r = write(
        &h,
        json!([{"add": {"index": a, "alias": "ap-swap", "is_write_index": true}}]),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    // Two adds that both claim the write flag: Elasticsearch refuses the request and neither
    // of its actions applies.
    let r = write(
        &h,
        json!([
            {"add": {"index": b, "alias": "ap-swap", "is_write_index": true}},
            {"add": {"index": b, "alias": "ap-other"}},
        ]),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "like Elasticsearch"
    );
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("more than one write index")
    );
    assert_eq!(
        list(&h, "q=ap-other").await["matched"],
        0,
        "the first action must not stick"
    );
    assert_eq!(
        names(&list(&h, "q=ap-swap").await),
        [format!("ap-swap@{a}")]
    );
    // The swap in one request: remove from A, add to B.
    let r = write(
        &h,
        json!([
            {"remove": {"index": a, "alias": "ap-swap"}},
            {"add": {"index": b, "alias": "ap-swap", "is_write_index": true}},
        ]),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(
        names(&list(&h, "q=ap-swap").await),
        [format!("ap-swap@{b}")]
    );
    // A failing action in the middle (missing alias) leaves the earlier ones undone.
    let r = write(
        &h,
        json!([
            {"add": {"index": a, "alias": "ap-half"}},
            {"remove": {"index": a, "alias": "ap-nothing"}},
        ]),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(list(&h, "q=ap-half").await["matched"], 0);
}

#[tokio::test]
async fn remove_index_is_rejected_and_nothing_happens() {
    let (h, mock) = setup(100, None).await;
    let before = mock.snapshot().indices.len();
    let a = index_names(&mock, 1).remove(0);
    let r = write(&h, json!([{"remove_index": {"index": a}}])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(kind(&r), "bad_request");
    assert!(
        r.value()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("remove_index")
    );
    assert_eq!(mock.snapshot().indices.len(), before);
    // Mixed with a valid action: still nothing is sent.
    let r = write(
        &h,
        json!([{"add": {"index": a, "alias": "ap-x"}}, {"remove_index": {"index": a}}]),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(list(&h, "q=ap-x").await["matched"], 0);
}

#[tokio::test]
async fn invalid_requests_are_400_and_elasticsearch_errors_come_through() {
    let (h, mock) = setup(100, None).await;
    let a = index_names(&mock, 1).remove(0);
    let many: Vec<Value> = (0..101)
        .map(|i| json!({"add": {"index": a, "alias": format!("ap-m{i}")}}))
        .collect();
    for (what, body) in [
        ("empty", json!({"actions": []})),
        ("too many", json!({ "actions": many })),
        (
            "uppercase",
            json!({"actions": [{"add": {"index": a, "alias": "Upper"}}]}),
        ),
        (
            "space",
            json!({"actions": [{"add": {"index": a, "alias": "a b"}}]}),
        ),
        (
            "leading underscore",
            json!({"actions": [{"add": {"index": a, "alias": "_a"}}]}),
        ),
        (
            "unknown action",
            json!({"actions": [{"drop": {"index": a, "alias": "x"}}]}),
        ),
        (
            "unknown field",
            json!({"actions": [{"add": {"index": a, "alias": "x", "x": 1}}]}),
        ),
        ("no alias", json!({"actions": [{"add": {"index": a}}]})),
        (
            "array filter",
            json!({"actions": [{"add": {"index": a, "alias": "x", "filter": []}}]}),
        ),
        (
            "extra key",
            json!({"actions": [{"add": {"index": a, "alias": "x"}}], "z": 1}),
        ),
    ] {
        let r = h.post("/api/c/mock/aliases", &body).await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{what}: {}",
            String::from_utf8_lossy(&r.body)
        );
        assert_eq!(kind(&r), "bad_request", "{what}");
    }
    // Elasticsearch has the last word: a missing index is its 404, verbatim.
    let r = write(
        &h,
        json!([{"add": {"index": "no-such-index", "alias": "ap-x"}}]),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "index_not_found_exception"
    );
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("no-such-index")
    );
    // An alias named like an index.
    let r = write(&h, json!([{"add": {"index": a, "alias": a}}])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_console_invalidates_the_alias_list_too() {
    let (h, mock) = setup(100, None).await;
    let a = index_names(&mock, 1).remove(0);
    assert_eq!(list(&h, "q=ap-con").await["matched"], 0);
    let body = json!({"method": "POST", "path": "/_aliases",
        "body": json!({"actions": [{"add": {"index": a, "alias": "ap-con"}}]}).to_string()});
    let r = h.post("/api/c/mock/console", &body).await;
    assert_eq!(r.value()["status"], 200, "{:?}", r.value());
    assert_eq!(list(&h, "q=ap-con").await["matched"], 1);
}
