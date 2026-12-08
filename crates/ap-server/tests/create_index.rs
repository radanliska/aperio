//! The Create index endpoints (ARCHITECTURE 5.20) against the mock ES: `PUT /indices/{name}`,
//! `GET /indices/{name}/definition`, and `GET /index-template-preview`.

mod common;

use axum::http::StatusCode;
use common::{Harness, Resp, start_mock_state};
use serde_json::{Value, json};

async fn setup() -> Harness {
    let (url, _mock) = start_mock_state(200, 4, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    h
}

fn kind(r: &Resp) -> String {
    r.value()["error"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn text(r: &Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

#[tokio::test]
async fn creates_an_index_with_settings_mappings_and_an_alias() {
    let h = setup().await;
    let body = json!({
        "settings": {"index.number_of_shards": "2", "index.number_of_replicas": "0",
                     "index.refresh_interval": "30s"},
        "mappings": {"dynamic": "strict", "properties": {"title": {"type": "text"}}},
        "aliases": {"ap-new-alias": {"is_write_index": true, "routing": "r1"}},
    });
    let r = h.put("/api/c/mock/indices/ap-new", &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let ack = r.value();
    assert_eq!(ack["acknowledged"], true);
    assert_eq!(ack["shards_acknowledged"], true);
    assert_eq!(ack["index"], "ap-new");

    // The list shows the index at once (the cached snapshots were invalidated).
    let list = h.get("/api/c/mock/indices?q=ap-new&limit=10").await.value();
    let rows = list["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "{list}");

    // The definition reads settings and mappings back, without the read-only keys.
    let r = h.get("/api/c/mock/indices/ap-new/definition").await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let def = r.value();
    assert_eq!(def["settings"]["index.number_of_shards"], "2");
    assert_eq!(def["settings"]["index.refresh_interval"], "30s");
    assert_eq!(def["mappings"]["dynamic"], "strict");
    assert!(def["settings"].get("index.uuid").is_none(), "{def}");
    assert!(def["settings"].get("index.creation_date").is_none());
    let removed: Vec<&str> = def["removed_keys"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(removed.contains(&"index.uuid"), "{removed:?}");

    // The alias exists.
    let a = h.get("/api/c/mock/indices/ap-new/aliases").await.value();
    assert_eq!(a["aliases"][0]["alias"], "ap-new-alias", "{a}");
}

#[tokio::test]
async fn an_empty_body_creates_an_index_with_defaults() {
    let h = setup().await;
    let r = h.put("/api/c/mock/indices/ap-plain", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let def = h
        .get("/api/c/mock/indices/ap-plain/definition")
        .await
        .value();
    assert_eq!(def["settings"]["index.number_of_shards"], "1");
}

#[tokio::test]
async fn an_existing_index_is_elasticsearchs_own_400() {
    let h = setup().await;
    let first = h.put("/api/c/mock/indices/ap-twice", &json!({})).await;
    assert_eq!(first.status, StatusCode::OK);
    let again = h.put("/api/c/mock/indices/ap-twice", &json!({})).await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST, "{}", text(&again));
    let v = again.value();
    assert_eq!(
        v["error"]["es"]["type"], "resource_already_exists_exception",
        "{v}"
    );
    assert!(
        v["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );
}

#[tokio::test]
async fn bad_input_is_refused_before_elasticsearch() {
    let h = setup().await;
    for name in ["Upper", "a%20b", "_hidden", "-x", "a%2Fb", "a%2Cb", "a%23b"] {
        let r = h
            .put(&format!("/api/c/mock/indices/{name}"), &json!({}))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{name}: {}", text(&r));
        assert_eq!(kind(&r), "bad_request", "{name}");
    }
    let r = h
        .put("/api/c/mock/indices/zz-bad-body", &json!({"settings": []}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .put("/api/c/mock/indices/zz-bad-body", &json!({"extra": {}}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h.put("/api/c/mock/indices/zz-bad-body", &json!([1])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Nothing was created.
    let list = h
        .get("/api/c/mock/indices?q=zz-bad-body&limit=5")
        .await
        .value();
    assert_eq!(list["matched"], 0, "{list}");
}

#[tokio::test]
async fn an_elasticsearch_validation_error_is_shown_as_it_is() {
    let h = setup().await;
    let r = h
        .put(
            "/api/c/mock/indices/ap-bad",
            &json!({"settings": {"index.number_of_shards": "0"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("number_of_shards")
    );
}

#[tokio::test]
async fn a_failed_alias_creates_nothing() {
    let h = setup().await;
    // An alias with the name of an index is refused, and the index is not created.
    let r = h
        .put(
            "/api/c/mock/indices/ap-atomic2",
            &json!({"aliases": {"ap-atomic2": {}}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    let list = h
        .get("/api/c/mock/indices?q=ap-atomic2&limit=5")
        .await
        .value();
    assert_eq!(list["matched"], 0, "{list}");
}

#[tokio::test]
async fn an_index_called_ops_can_be_created() {
    let h = setup().await;
    let r = h.put("/api/c/mock/indices/ops", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["index"], "ops");
}

#[tokio::test]
async fn the_definition_of_a_missing_index_is_a_404() {
    let h = setup().await;
    let r = h.get("/api/c/mock/indices/ap-nothing/definition").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));
    let r = h.get("/api/c/mock/indices/Bad%20Name/definition").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn previews_the_template_that_would_apply() {
    let h = setup().await;
    let r = h
        .get("/api/c/mock/index-template-preview?name=logs-2026")
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let p = r.value();
    assert_eq!(p["matched"], true);
    assert_eq!(p["template"]["name"], "mock-logs", "{p}");
    assert_eq!(p["template"]["priority"], 200);
    assert_eq!(p["settings"]["index.number_of_shards"], "2");
    assert_eq!(p["settings"]["index.refresh_interval"], "5s");
    assert_eq!(p["mappings"]["properties"]["message"]["type"], "text");
    assert!(p["aliases"].get("logs-all").is_some(), "{p}");
    assert_eq!(p["overlapping"][0]["name"], "mock-catchall-low");
    assert_eq!(p["overlapping"][0]["priority"], 50);

    let r = h
        .get("/api/c/mock/index-template-preview?name=nothing-matches")
        .await;
    let p = r.value();
    assert_eq!(p["matched"], false, "{p}");
    assert!(p["template"].is_null());
    assert!(p["settings"].as_object().unwrap().is_empty());

    for q in ["", "name=", "name=Upper", "name=a%2Fb"] {
        let r = h
            .get(&format!("/api/c/mock/index-template-preview?{q}"))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{q}");
    }
}

#[tokio::test]
async fn the_write_needs_the_csrf_header() {
    let h = setup().await;
    let r = h
        .raw(
            axum::http::Method::PUT,
            "/api/c/mock/indices/ap-csrf",
            Some(b"{}".to_vec()),
            &[("content-type", "application/json")],
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", text(&r));
}
