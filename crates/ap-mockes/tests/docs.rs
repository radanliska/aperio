//! The document store behind `explorer-*`: reads, searches, writes, conflicts, and limits.

use std::sync::Arc;

use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::{AppState, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn router() -> (Router, Arc<AppState>) {
    let c = generate(&GenOptions {
        indices: 200,
        nodes: 8,
        seed: 3,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    let state = AppState::new(c, None);
    (app(Arc::clone(&state)), state)
}

async fn call(app: &Router, method: &str, uri: &str, body: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn ids(v: &Value) -> Vec<String> {
    v["hits"]["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["_id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn reads_a_seeded_document_with_tokens() {
    let (app, _) = router();
    let (s, v) = call(&app, "GET", "/explorer-demo/_doc/doc-0001", "").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["found"], true);
    assert_eq!(v["_seq_no"], 0);
    assert_eq!(v["_primary_term"], 1);
    assert_eq!(v["_version"], 1);
    // beyond 2^53, kept exactly
    assert_eq!(v["_source"]["big"].as_u64(), Some(9_007_199_254_740_993));
    let (s, v) = call(&app, "GET", "/explorer-demo/_doc/nope", "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["found"], false);
    let (s, v) = call(&app, "GET", "/other-index/_doc/1", "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["error"]["type"], "index_not_found_exception");
}

#[tokio::test]
async fn crud_with_concurrency_tokens() {
    let (app, _) = router();
    let (s, v) = call(
        &app,
        "PUT",
        "/explorer-demo/_doc/n1?refresh=true",
        r#"{"a":1}"#,
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(v["result"], "created");
    let seq = v["_seq_no"].as_u64().unwrap();
    let (s, v) = call(
        &app,
        "PUT",
        &format!("/explorer-demo/_doc/n1?if_seq_no={seq}&if_primary_term=1"),
        r#"{"a":2}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["result"], "updated");
    assert_eq!(v["_version"], 2);
    // the old token is stale now
    let (s, v) = call(
        &app,
        "PUT",
        &format!("/explorer-demo/_doc/n1?if_seq_no={seq}&if_primary_term=1"),
        r#"{"a":3}"#,
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(v["error"]["type"], "version_conflict_engine_exception");
    let (s, _) = call(&app, "PUT", "/explorer-demo/_create/n1", r#"{"a":4}"#).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, v) = call(&app, "POST", "/explorer-demo/_doc", r#"{"auto":true}"#).await;
    assert_eq!(s, StatusCode::CREATED);
    let auto = v["_id"].as_str().unwrap().to_owned();
    let (_, v) = call(&app, "GET", "/explorer-demo/_doc/n1", "").await;
    assert_eq!(v["_source"], json!({"a": 2}));
    let seq = v["_seq_no"].as_u64().unwrap();
    let (s, _) = call(
        &app,
        "DELETE",
        "/explorer-demo/_doc/n1?if_seq_no=0&if_primary_term=1",
        "",
    )
    .await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, v) = call(
        &app,
        "DELETE",
        &format!("/explorer-demo/_doc/n1?if_seq_no={seq}&if_primary_term=1"),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["result"], "deleted");
    let (s, v) = call(&app, "DELETE", "/explorer-demo/_doc/n1", "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(v["result"], "not_found");
    let (s, _) = call(&app, "GET", &format!("/explorer-demo/_doc/{auto}"), "").await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn sorts_and_pages() {
    let (app, _) = router();
    let body = r#"{"size":5,"from":2,"sort":[{"count":"desc"},"_id"],"seq_no_primary_term":true,"_source":["id","count"]}"#;
    let (s, v) = call(&app, "POST", "/explorer-demo/_search", body).await;
    assert_eq!(s, StatusCode::OK);
    let hits = v["hits"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 5);
    assert_eq!(v["hits"]["total"], json!({"value": 1000, "relation": "eq"}));
    let counts: Vec<u64> = hits
        .iter()
        .map(|h| h["_source"]["count"].as_u64().unwrap())
        .collect();
    assert!(counts.windows(2).all(|w| w[0] >= w[1]));
    assert!(hits[0]["_seq_no"].is_u64());
    assert!(hits[0]["_source"].get("title").is_none());
    assert_eq!(hits[0]["sort"][0], hits[0]["_source"]["count"]);
    // large integers sort exactly
    let (_, v) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"size":2,"sort":[{"big":"desc"}],"_source":["big"]}"#,
    )
    .await;
    assert_eq!(
        v["hits"]["hits"][0]["_source"]["big"].as_i64(),
        Some(i64::MAX)
    );
    // sorting on a text field is refused, on an unmapped one too
    let (s, _) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"sort":["title"]}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"sort":["zzz"]}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn queries() {
    let (app, _) = router();
    let (_, v) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"query":{"ids":{"values":["doc-0003","doc-0001"]}},"sort":["_id"]}"#,
    )
    .await;
    assert_eq!(ids(&v), ["doc-0001", "doc-0003"]);
    let (_, v) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"query":{"simple_query_string":{"query":"+error -timeout","fields":["message"]}},"size":100}"#,
    )
    .await;
    let n = v["hits"]["total"]["value"].as_u64().unwrap();
    assert!(n > 0 && n < 1000);
    for h in v["hits"]["hits"].as_array().unwrap() {
        let m = h["_source"]["message"].as_str().unwrap();
        assert!(m.contains("error") && !m.contains("timeout"));
    }
    let (_, v) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"query":{"query_string":{"query":"id:\"doc-0007\" OR id:doc-0008"}},"sort":["_id"]}"#,
    )
    .await;
    assert_eq!(ids(&v), ["doc-0007", "doc-0008"]);
    let (_, v) = call(&app, "GET", "/explorer-demo/_search?q=large&size=3", "").await;
    assert_eq!(ids(&v), ["large-doc"]);
    let (s, _) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"query":{"fuzzy":{}}}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn window_limit_and_total_hits() {
    let (app, _) = router();
    let (s, v) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"from":9990,"size":11}"#,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"]["type"], "illegal_argument_exception");
    assert!(v["error"]["reason"].as_str().unwrap().starts_with(
        "Result window is too large, from + size must be less than or equal to: [10000]"
    ));
    let (s, v) = call(&app, "GET", "/explorer-demo/_search?from=9990&size=10", "").await;
    assert_eq!(s, StatusCode::OK);
    assert!(ids(&v).is_empty());
    let (_, v) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"size":0,"track_total_hits":100}"#,
    )
    .await;
    assert_eq!(v["hits"]["total"], json!({"value": 100, "relation": "gte"}));
    let (_, v) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"size":1,"track_total_hits":false}"#,
    )
    .await;
    assert!(v["hits"].get("total").is_none());
    let (_, v) = call(
        &app,
        "POST",
        "/explorer-demo/_search",
        r#"{"timeout":"0ms"}"#,
    )
    .await;
    assert_eq!(v["timed_out"], true);
}

#[tokio::test]
async fn mapping_and_resolve() {
    let (app, _) = router();
    let (s, v) = call(&app, "GET", "/explorer-demo/_mapping", "").await;
    assert_eq!(s, StatusCode::OK);
    let p = &v["explorer-demo"]["mappings"]["properties"];
    assert_eq!(p["title"]["fields"]["keyword"]["type"], "keyword");
    assert_eq!(p["ip"]["type"], "ip");
    assert_eq!(p["items"]["type"], "nested");
    let (_, v) = call(&app, "GET", "/_resolve/index/explorer-*", "").await;
    let names: Vec<&str> = v["indices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"explorer-demo"));
    // other indices behave as before
    let (s, _) = call(&app, "GET", "/_cat/indices?format=json", "").await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn a_restricted_account_cannot_write_documents() {
    let (app, state) = router();
    state.restrict().restrict_all_cluster();
    let (s, v) = call(&app, "PUT", "/explorer-demo/_doc/x", "{}").await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(v["error"]["type"], "security_exception");
    let (s, _) = call(&app, "GET", "/explorer-demo/_doc/doc-0001", "").await;
    assert_eq!(s, StatusCode::OK);
}
