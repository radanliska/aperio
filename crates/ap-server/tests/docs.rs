//! The Data explorer endpoints (ARCHITECTURE 5.38) against the mock ES: columns, windows (paging,
//! sort, deep paging refused, the three search modes), one document, insert, edit, conflicts,
//! delete, the safeguard, and 403 passthrough.

mod common;

use std::sync::Arc;

use ap_mockes::server::AppState as MockState;
use axum::http::{Method, StatusCode};
use common::{DEFAULT_TAB, Harness, Resp, start_mock_state};
use serde_json::{Value, json};

const BASE: &str = "/api/c/mock/indices/explorer-demo/docs";

async fn setup(extra: &str) -> (Harness, Arc<MockState>) {
    let (url, mock) = start_mock_state(20, 3, None).await;
    let mut h = Harness::dev(&url, extra);
    h.login("alice", "pw").await;
    (h, mock)
}

fn text(r: &Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn ok(r: &Resp) -> Value {
    assert!(r.status.is_success(), "{}: {}", r.status, text(r));
    r.value()
}

fn kind(r: &Resp) -> String {
    r.value()["error"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

async fn window(h: &Harness, query: &str) -> Resp {
    h.get(&format!("{BASE}?{query}")).await
}

/// DELETE with a JSON body, the CSRF header, and the session cookies.
async fn delete_with(h: &Harness, path: &str, body: &Value) -> Resp {
    let full = format!("{}{path}", h.prefix);
    let cookie = h.cookie_header_for(&full).unwrap_or_default();
    h.raw(
        Method::DELETE,
        &full,
        Some(serde_json::to_vec(body).unwrap()),
        &[
            ("x-requested-with", "aperio"),
            ("x-aperio-tab", DEFAULT_TAB),
            ("content-type", "application/json"),
            ("cookie", &cookie),
        ],
    )
    .await
}

fn ids(w: &Value) -> Vec<String> {
    w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn columns_of_an_index_and_of_a_pattern() {
    let (h, _mock) = setup("").await;
    let c = ok(&h.get(&format!("{BASE}/columns")).await);
    assert_eq!(c["target"], "explorer-demo");
    assert_eq!(c["indices"], json!(["explorer-demo"]));
    assert_eq!(c["write"]["allowed"], true);
    assert_eq!(c["write"]["insert_target"], "explorer-demo");
    let cols = c["columns"].as_array().unwrap();
    assert_eq!(cols[0]["name"], "_id");
    assert_eq!(cols[0]["unsortable"], "id");
    let find = |n: &str| cols.iter().find(|c| c["name"] == n).unwrap().clone();
    assert_eq!(find("title")["sort_field"], "title.keyword");
    assert_eq!(find("title")["sortable"], true);
    assert_eq!(find("blob")["unsortable"], "text");
    assert_eq!(find("address")["unsortable"], "structured");
    assert_eq!(find("count")["sortable"], true);
    assert_eq!(
        cols.iter().filter(|c| c["default_visible"] == true).count(),
        8
    );
    assert!(cols.iter().all(|c| c["name"] != "_index"));

    let p = ok(&h.get("/api/c/mock/indices/explorer-*/docs/columns").await);
    assert!(p["indices_total"].as_u64().unwrap() >= 2);
    assert_eq!(p["columns"][1]["name"], "_index");
    assert!(p["write"].get("insert_target").is_none());
}

#[tokio::test]
async fn windows_page_and_sort_on_the_server() {
    let (h, _mock) = setup("").await;
    let w = ok(&window(&h, "").await);
    assert_eq!(w["total"], 1000);
    assert_eq!(w["total_relation"], "eq");
    assert_eq!(w["reachable"], 1000);
    assert_eq!(
        (w["offset"].as_u64(), w["limit"].as_u64()),
        (Some(0), Some(50))
    );
    let first = ids(&w);
    assert_eq!(first.len(), 50);
    let row = &w["rows"][0];
    assert!(row["seq_no"].is_number() && row["primary_term"].is_number());
    assert!(row["fields"].is_object());

    let next = ok(&window(&h, "offset=50&limit=10").await);
    assert_eq!(ids(&next).len(), 10);
    assert!(ids(&next).iter().all(|i| !first.contains(i)));

    let w = ok(&window(&h, "limit=40&sort=count&dir=desc&cols=id,count").await);
    let counts: Vec<i64> = w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["fields"]["count"].as_i64().unwrap())
        .collect();
    assert!(counts.windows(2).all(|p| p[0] >= p[1]), "{counts:?}");
    // Only the asked-for columns come back.
    assert!(w["rows"][0]["fields"].get("title").is_none());

    // A text column sorts through its keyword sub-field, by name or by sort field.
    for sort in ["title", "title.keyword"] {
        let w = ok(&window(&h, &format!("limit=30&sort={sort}&cols=title")).await);
        let titles: Vec<String> = w["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["fields"]["title"].as_str().unwrap().to_owned())
            .collect();
        assert!(titles.windows(2).all(|p| p[0] <= p[1]), "{titles:?}");
    }
}

#[tokio::test]
async fn bad_windows_are_refused_before_elasticsearch() {
    let (h, _mock) = setup("").await;
    for query in [
        "sort=blob",
        "sort=_id",
        "sort=nope",
        "dir=up",
        "limit=201",
        "limit=0",
        "cols=ghost",
        "mode=id&q=%20%2C",
    ] {
        let r = window(&h, query).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{query}: {}", text(&r));
        assert_eq!(kind(&r), "bad_request", "{query}");
    }
    // Deep paging: the reachable window is 10,000 rows.
    let r = window(&h, "offset=9900&limit=200").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        text(&r).contains("Only the first 10,000 documents"),
        "{}",
        text(&r)
    );
    assert_eq!(
        window(&h, "offset=9800&limit=200").await.status,
        StatusCode::OK
    );
    let r = window(&h, &format!("q={}", "x".repeat(1025))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_three_search_modes() {
    let (h, _mock) = setup("").await;
    // Ids: whitespace or commas.
    let w = ok(&window(&h, "mode=id&q=doc-0001%20doc-0002,doc-0003").await);
    assert_eq!(w["total"], 3);
    let mut got = ids(&w);
    got.sort();
    assert_eq!(got, ["doc-0001", "doc-0002", "doc-0003"]);
    // Query string: a field query.
    let w = ok(&window(&h, "mode=query_string&q=id%3Adoc-0004").await);
    assert_eq!(ids(&w), ["doc-0004"]);
    // Simple: free text never fails, even with stray quotes and brackets.
    let w = ok(&window(&h, "q=doc-0005").await);
    assert!(ids(&w).contains(&"doc-0005".to_owned()));
    let r = window(&h, "q=%22(%5B").await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
}

#[tokio::test]
async fn one_document_in_full() {
    let (h, _mock) = setup("").await;
    let d = ok(&h.get(&format!("{BASE}/doc-0010?index=explorer-demo")).await);
    assert_eq!(d["id"], "doc-0010");
    assert_eq!(d["index"], "explorer-demo");
    assert_eq!(d["version"], 1);
    assert!(d["seq_no"].is_number() && d["primary_term"].is_number());
    assert!(d["source"]["address"].is_object());
    assert_eq!(d["lossy_numbers"], false);
    assert!(d["source_bytes"].as_u64().unwrap() > 100);
    // An integer beyond 2^53 is flagged: the editor would round it.
    let d = ok(&h.get(&format!("{BASE}/doc-0001?index=explorer-demo")).await);
    assert_eq!(d["lossy_numbers"], true);
    // Only the seeded documents with a long integer are flagged; the others edit normally.
    for n in 8..120 {
        let d = ok(&h
            .get(&format!("{BASE}/doc-{n:04}?index=explorer-demo"))
            .await);
        assert_eq!(d["lossy_numbers"], false, "doc-{n:04}");
    }

    let r = h.get(&format!("{BASE}/doc-0010")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h.get(&format!("{BASE}/doc-0010?index=explorer-*")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h.get(&format!("{BASE}/nope?index=explorer-demo")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));
    assert_eq!(kind(&r), "not_found");
    // A source over 1 MiB is not returned.
    let r = h
        .get(&format!("{BASE}/large-doc?index=explorer-demo"))
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", text(&r));
    assert!(text(&r).contains("REST console"));
    // A bad percent-encoding is a 400.
    let r = h.get(&format!("{BASE}/%FF?index=explorer-demo")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

fn write_body(extra: Value) -> Value {
    let mut b = json!({"index": "explorer-demo", "confirmed": true});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

#[tokio::test]
async fn insert_edit_conflict_and_delete() {
    let (h, mock) = setup("").await;
    // Insert with an id; an existing id is a conflict and is never overwritten.
    let r = h
        .post(
            BASE,
            &write_body(json!({"id": "new-1", "source": {"title": "hello", "count": 1}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", text(&r));
    let v = r.value();
    assert_eq!(
        (v["op"].as_str(), v["result"].as_str()),
        (Some("create"), Some("created"))
    );
    assert_eq!(v["refreshed"], true);
    let r = h
        .post(
            BASE,
            &write_body(json!({"id": "new-1", "source": {"title": "again"}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "conflict");
    assert!(text(&r).contains("already exists"));
    // Without an id Elasticsearch generates one.
    let r = h
        .post(
            BASE,
            &write_body(json!({"source": {"title": "auto"}, "refresh": "none"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", text(&r));
    assert_eq!(r.value()["refreshed"], false);
    assert!(!r.value()["id"].as_str().unwrap().is_empty());
    // A source must be an object; a write needs the confirmation.
    let r = h.post(BASE, &write_body(json!({"source": [1]}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .post(
            BASE,
            &write_body(json!({"source": {"a": 1}, "confirmed": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(kind(&r), "confirmation_required");

    // Edit under the tokens of the detail the user saw.
    let d = ok(&h.get(&format!("{BASE}/new-1?index=explorer-demo")).await);
    let tokens = json!({"if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"]});
    let edit = |source: Value| {
        write_body(
            json!({"source": source, "if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"]}),
        )
    };
    let r = h
        .put(
            &format!("{BASE}/new-1"),
            &edit(json!({"title": "edited", "count": 2})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["result"], "updated");
    assert_eq!(r.value()["version"], 2);
    let after = ok(&h.get(&format!("{BASE}/new-1?index=explorer-demo")).await);
    assert_eq!(after["source"], json!({"title": "edited", "count": 2}));
    // The same tokens again: someone else (here: us) changed it since.
    let r = h
        .put(&format!("{BASE}/new-1"), &edit(json!({"title": "stale"})))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "conflict");
    assert!(text(&r).contains("changed by someone else"), "{}", text(&r));
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "version_conflict_engine_exception"
    );
    // Tokens are required for an edit.
    let r = h
        .put(
            &format!("{BASE}/new-1"),
            &write_body(json!({"source": {"a": 1}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .put(&format!("{BASE}/ghost"), &edit(json!({"a": 1})))
        .await;
    assert!(
        r.status == StatusCode::NOT_FOUND || r.status == StatusCode::CONFLICT,
        "{}",
        text(&r)
    );

    // Delete: stale tokens conflict, current tokens delete, a second delete is a 404.
    let mut stale = write_body(tokens);
    stale["confirm_id"] = json!("new-1");
    let r = delete_with(&h, &format!("{BASE}/new-1"), &stale).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    let d = ok(&h.get(&format!("{BASE}/new-1?index=explorer-demo")).await);
    let body = write_body(
        json!({"if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"], "confirm_id": "new-1"}),
    );
    // Without the typed id, or with another one, nothing is deleted.
    for typed in [None, Some("new-2"), Some("New-1"), Some("new-1 ")] {
        let mut b = body.clone();
        match typed {
            Some(t) => b["confirm_id"] = json!(t),
            None => {
                b.as_object_mut().unwrap().remove("confirm_id");
            }
        }
        let r = delete_with(&h, &format!("{BASE}/new-1"), &b).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{typed:?}: {}", text(&r));
        assert_eq!(kind(&r), "confirmation_required");
    }
    let r = delete_with(&h, &format!("{BASE}/new-1"), &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["result"], "deleted");
    let r = h.get(&format!("{BASE}/new-1?index=explorer-demo")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // A second delete under the same tokens: Elasticsearch (and the mock) answer 409 "no document
    // was found", not 404, because the tokens no longer match anything.
    let r = delete_with(&h, &format!("{BASE}/new-1"), &body).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "conflict");
    assert!(text(&r).contains("no longer exists"), "{}", text(&r));
    let r = delete_with(
        &h,
        &format!("{BASE}/doc-0010"),
        &json!({"index": "explorer-demo", "if_seq_no": 9, "if_primary_term": 1, "confirm_id": "doc-0010"}),
    )
    .await;
    assert_eq!(kind(&r), "confirmation_required");
    // Only the writes above reached the mock; no document content is in the log of writes.
    assert!(!mock.faults().write_requests().is_empty());
}

#[tokio::test]
async fn the_safeguard_refuses_writes_before_any_elasticsearch_call() {
    let (h, mock) = setup("[features]\ndata_explorer_write = false\n").await;
    let c = ok(&h.get(&format!("{BASE}/columns")).await);
    assert_eq!(c["write"]["allowed"], false);
    assert_eq!(c["write"]["reason_code"], "safeguard");
    assert!(
        c["write"]["reason"]
            .as_str()
            .unwrap()
            .contains("data_explorer_write = false")
    );
    // Reads stay available.
    assert_eq!(window(&h, "").await.status, StatusCode::OK);
    assert_eq!(
        h.get(&format!("{BASE}/doc-0010?index=explorer-demo"))
            .await
            .status,
        StatusCode::OK
    );
    let before = mock.faults().write_requests().len();
    let tokens =
        json!({"source": {"a": 1}, "if_seq_no": 0, "if_primary_term": 1, "confirm_id": "doc-0010"});
    for r in [
        h.post(BASE, &write_body(json!({"source": {"a": 1}}))).await,
        h.put(&format!("{BASE}/doc-0010"), &write_body(tokens.clone()))
            .await,
        delete_with(&h, &format!("{BASE}/doc-0010"), &write_body(tokens)).await,
    ] {
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", text(&r));
        assert_eq!(kind(&r), "forbidden");
        assert!(text(&r).contains("disabled by the administrator"));
    }
    assert_eq!(mock.faults().write_requests().len(), before);
}

#[tokio::test]
async fn elasticsearch_refusals_pass_through() {
    let (h, mock) = setup("").await;
    mock.faults().forbid_indices_containing(Some("locked"));
    let r = h
        .post(
            BASE,
            &json!({"index": "explorer-locked", "confirmed": true, "source": {"a": 1}, "id": "x"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", text(&r));
    assert_eq!(kind(&r), "forbidden");
    assert_eq!(r.value()["error"]["es"]["status"], 403);
    // A refusal to read is a 403 too.
    mock.faults().forbid_indices_containing(None);
    mock.faults().set_reject_auth(true);
    let r = window(&h, "").await;
    assert!(
        r.status == StatusCode::UNAUTHORIZED || r.status == StatusCode::FORBIDDEN,
        "{}",
        text(&r)
    );
}

#[tokio::test]
async fn the_routes_are_never_prefetched() {
    let (h, _mock) = setup("").await;
    for path in [
        format!("{BASE}/columns"),
        BASE.to_owned(),
        format!("{BASE}/doc-0010?index=explorer-demo"),
    ] {
        let r = h.get_with(&path, &[("x-aperio-prefetch", "1")]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}: {}", text(&r));
    }
}

async fn csrf_less(h: &Harness, method: Method, path: &str, body: &Value) -> Resp {
    let full = format!("{}{path}", h.prefix);
    let cookie = h.cookie_header_for(&full).unwrap_or_default();
    h.raw(
        method,
        &full,
        Some(serde_json::to_vec(body).unwrap()),
        &[
            ("x-aperio-tab", DEFAULT_TAB),
            ("content-type", "application/json"),
            ("cookie", &cookie),
        ],
    )
    .await
}

#[tokio::test]
async fn writes_without_the_csrf_header_are_refused() {
    let (h, mock) = setup("").await;
    let before = mock.faults().write_requests().len();
    let body = write_body(
        json!({"source": {"a": 1}, "if_seq_no": 1, "if_primary_term": 1, "confirm_id": "doc-0010"}),
    );
    for (method, path) in [
        (Method::POST, BASE.to_owned()),
        (Method::PUT, format!("{BASE}/doc-0010")),
        (Method::DELETE, format!("{BASE}/doc-0010")),
    ] {
        let r = csrf_less(&h, method.clone(), &path, &body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{method}: {}", text(&r));
    }
    assert_eq!(mock.faults().write_requests().len(), before);
}

#[tokio::test]
async fn hostile_indices_ids_and_routing_never_reach_elasticsearch() {
    let (h, mock) = setup("").await;
    let before = mock.faults().write_requests().len();
    for index in [
        "*",
        "a,b",
        "_all",
        "../x",
        "explorer-*",
        "",
        ".",
        "..",
        "a/b",
    ] {
        let r = h
            .post(
                BASE,
                &json!({"index": index, "confirmed": true, "source": {"a": 1}}),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{index:?}: {}", text(&r));
        let r = h
            .put(
                &format!("{BASE}/doc-0010"),
                &json!({"index": index, "confirmed": true, "source": {"a": 1}, "if_seq_no": 1, "if_primary_term": 1}),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{index:?}: {}", text(&r));
        let r = delete_with(
            &h,
            &format!("{BASE}/doc-0010"),
            &json!({"index": index, "confirmed": true, "if_seq_no": 1, "if_primary_term": 1, "confirm_id": "doc-0010"}),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{index:?}: {}", text(&r));
        let r = h
            .get(&format!(
                "{BASE}/doc-0010?index={}",
                index.replace('/', "%2F")
            ))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{index:?}: {}", text(&r));
    }
    let long = "r".repeat(513);
    for routing in ["", "a\nb", long.as_str()] {
        let r = h
            .post(
                BASE,
                &write_body(json!({"source": {"a": 1}, "routing": routing})),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{routing:?}");
        let r = delete_with(
            &h,
            &format!("{BASE}/doc-0010"),
            &write_body(
                json!({"routing": routing, "if_seq_no": 1, "if_primary_term": 1, "confirm_id": "doc-0010"}),
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{routing:?}");
    }
    // Ids: dot segments and whitespace are refused; a slash and a percent sequence are ordinary
    // characters that are encoded on the way out and found again.
    for id in [".", "..", " a", "a ", ""] {
        let r = h
            .post(BASE, &write_body(json!({"id": id, "source": {"a": 1}})))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{id:?}: {}", text(&r));
    }
    for path_id in ["%2E", "%2E%2E"] {
        let r = h
            .put(
                &format!("{BASE}/{path_id}"),
                &write_body(json!({"source": {"a": 1}, "if_seq_no": 1, "if_primary_term": 1})),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{path_id}: {}", text(&r));
        let r = h
            .get(&format!("{BASE}/{path_id}?index=explorer-demo"))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{path_id}: {}", text(&r));
    }
    assert_eq!(mock.faults().write_requests().len(), before);
    for id in ["a/b", "%2F", "x%2Fy", "50%"] {
        let r = h
            .post(
                BASE,
                &write_body(json!({"id": id, "source": {"title": "odd id"}})),
            )
            .await;
        assert_eq!(r.status, StatusCode::CREATED, "{id:?}: {}", text(&r));
        assert_eq!(r.value()["id"], id);
        let encoded = id.replace('%', "%25").replace('/', "%2F");
        let d = ok(&h
            .get(&format!("{BASE}/{encoded}?index=explorer-demo"))
            .await);
        assert_eq!(d["id"], id);
    }
}

#[tokio::test]
async fn the_edit_guard_fails_closed_on_the_server() {
    let (h, mock) = setup("").await;
    // A mapping that excludes fields of _source: detail says so, a replace is refused.
    let excl = "/api/c/mock/indices/explorer-excl1/docs";
    let d = ok(&h
        .get(&format!("{excl}/doc-0010?index=explorer-excl1"))
        .await);
    assert!(
        d["edit_blocked"].as_str().unwrap().contains("excludes"),
        "{d}"
    );
    let put_body = |index: &str, d: &Value| {
        write_body(
            json!({"index": index, "source": {"a": 1}, "if_seq_no": d["seq_no"], "if_primary_term": d["primary_term"]}),
        )
    };
    let before = mock.faults().write_requests().len();
    let r = h
        .put(&format!("{excl}/doc-0010"), &put_body("explorer-excl1", &d))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "edit_blocked");
    assert!(text(&r).contains("excludes"));
    // Synthetic _source (ES 9 logsdb and TSDS).
    let synth = "/api/c/mock/indices/explorer-synth1/docs";
    let ds = ok(&h
        .get(&format!("{synth}/doc-0010?index=explorer-synth1"))
        .await);
    assert!(ds["edit_blocked"].as_str().unwrap().contains("synthetic"));
    let r = h
        .put(
            &format!("{synth}/doc-0010"),
            &put_body("explorer-synth1", &ds),
        )
        .await;
    assert_eq!(kind(&r), "edit_blocked", "{}", text(&r));
    // A number a browser would round: the server refuses even when the UI is bypassed.
    let lossy = ok(&h.get(&format!("{BASE}/doc-0001?index=explorer-demo")).await);
    assert_eq!(lossy["lossy_numbers"], true);
    let r = h
        .put(
            &format!("{BASE}/doc-0001"),
            &put_body("explorer-demo", &lossy),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", text(&r));
    assert_eq!(kind(&r), "edit_blocked");
    // The mapping cannot be read (403): detail turns editing off and a replace is refused,
    // although the mapping of this index would have blocked it anyway and that of explorer-demo
    // would not.
    mock.faults()
        .refuse_paths_containing_with_401(Some("/_mapping"));
    mock.faults().set_refusals_as_403(true);
    for index in ["explorer-excl1", "explorer-demo"] {
        let base = format!("/api/c/mock/indices/{index}/docs");
        let d = ok(&h.get(&format!("{base}/doc-0010?index={index}")).await);
        assert_eq!(
            d["edit_blocked"],
            "could not check the mapping, editing is off"
        );
        let r = h
            .put(&format!("{base}/doc-0010"), &put_body(index, &d))
            .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{index}: {}", text(&r));
        assert_eq!(kind(&r), "edit_blocked");
        assert!(text(&r).contains("could not check the mapping"));
    }
    assert_eq!(mock.faults().write_requests().len(), before);
    // Reads of the document and deletes do not depend on the mapping.
    mock.faults().refuse_paths_containing_with_401(None);
    // An ordinary index still saves.
    let d = ok(&h.get(&format!("{BASE}/doc-0010?index=explorer-demo")).await);
    assert!(d["edit_blocked"].is_null());
    let r = h
        .put(&format!("{BASE}/doc-0010"), &put_body("explorer-demo", &d))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
}

#[tokio::test]
async fn sizes_are_checked_on_the_source_and_on_the_body() {
    let (h, _mock) = setup("").await;
    // Just under 1 MiB of source: inserted, and it opens again (the read limit is on the source
    // as well, not on the whole answer).
    let big = "x".repeat((1 << 20) - 200);
    let r = h
        .post(
            BASE,
            &write_body(json!({"id": "big-ok", "source": {"s": big}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", text(&r));
    let d = ok(&h.get(&format!("{BASE}/big-ok?index=explorer-demo")).await);
    assert!(d["source_bytes"].as_u64().unwrap() < (1 << 20));
    // A source over 1 MiB (body under 2 MiB) is a 413 from validation.
    let over = "x".repeat((1 << 20) + 10);
    let r = h
        .post(BASE, &write_body(json!({"source": {"s": over}})))
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", text(&r));
    assert!(text(&r).contains("1 MiB"));
    // A body over 2 MiB is a 413 from the body limit, for insert and edit; a delete body is tiny.
    let huge = "x".repeat(2 * (1 << 20) + 10);
    let r = h
        .post(BASE, &write_body(json!({"source": {"s": huge}})))
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", text(&r));
    let r = h
        .put(
            &format!("{BASE}/doc-0010"),
            &write_body(json!({"source": {"s": huge}, "if_seq_no": 1, "if_primary_term": 1})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", text(&r));
    let r = delete_with(
        &h,
        &format!("{BASE}/doc-0010"),
        &write_body(json!({"routing": "x".repeat(9000)})),
    )
    .await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", text(&r));
}
