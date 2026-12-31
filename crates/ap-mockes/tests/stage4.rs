//! The stage 4 endpoints of the mock: index settings, mappings, stats, node info and stats,
//! and the extra `_cat` APIs.

use std::sync::Arc;

use ap_mockes::generator::{Cluster, GenOptions, generate};
use ap_mockes::server::{AppState, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn cluster() -> Cluster {
    let mut c = generate(&GenOptions {
        indices: 300,
        nodes: 12,
        seed: 11,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    c.indices[1].name = "huge-mapping".to_owned();
    c.indices[2].name = "wide-mapping".to_owned();
    c
}

fn router(c: Cluster) -> (Router, Arc<AppState>) {
    let state = AppState::new(c, None);
    (app(Arc::clone(&state)), state)
}

async fn call(app: &Router, method: &str, uri: &str, body: &str) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    (
        parts.status,
        body.collect().await.unwrap().to_bytes().to_vec(),
    )
}

async fn json_of(app: &Router, method: &str, uri: &str, body: &str) -> (StatusCode, Value) {
    let (s, b) = call(app, method, uri, body).await;
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn first_open(c: &Cluster) -> String {
    c.indices
        .iter()
        .find(|i| !i.closed && i.name != "huge-mapping" && i.name != "wide-mapping")
        .unwrap()
        .name
        .clone()
}

#[tokio::test]
async fn index_settings_get_put_reset() {
    let c = cluster();
    let name = first_open(&c);
    let (app, _) = router(c);
    let (s, v) = json_of(
        &app,
        "GET",
        &format!("/{name}/_settings?flat_settings=true"),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(v[&name]["settings"]["index.number_of_shards"].is_string());
    assert!(v[&name]["settings"]["index.refresh_interval"].is_null());

    let (s, v) = json_of(
        &app,
        "PUT",
        &format!("/{name}/_settings"),
        r#"{"settings":{"index.refresh_interval":"5s"}}"#,
    )
    .await;
    assert_eq!((s, &v["acknowledged"]), (StatusCode::OK, &json!(true)));
    let (_, v) = json_of(
        &app,
        "GET",
        &format!("/{name}/_settings?flat_settings=true"),
        "",
    )
    .await;
    assert_eq!(v[&name]["settings"]["index.refresh_interval"], "5s");

    // Flat top-level body, normalized key prefix, null resets.
    let (s, _) = json_of(
        &app,
        "PUT",
        &format!("/{name}/_settings"),
        r#"{"refresh_interval":null}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = json_of(
        &app,
        "GET",
        &format!("/{name}/_settings?flat_settings=true&include_defaults=true"),
        "",
    )
    .await;
    assert!(v[&name]["settings"]["index.refresh_interval"].is_null());
    assert_eq!(v[&name]["defaults"]["index.refresh_interval"], "1s");

    // Errors as ES words them.
    for (body, needle) in [
        (r#"{"index.number_of_shards":3}"#, "final index setting"),
        (r#"{"index.codec":"best_compression"}"#, "non dynamic"),
        (r#"{"index.foo":1}"#, "unknown setting"),
        (r#"{"index.number_of_replicas":"x"}"#, "Failed to parse"),
    ] {
        let (s, v) = json_of(&app, "PUT", &format!("/{name}/_settings"), body).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            v["error"]["reason"].as_str().unwrap().contains(needle),
            "{v}"
        );
    }
    let (s, _) = json_of(&app, "GET", "/no-such-index/_settings", "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn replicas_change_the_shard_table() {
    let c = cluster();
    let name = first_open(&c);
    let (app, state) = router(c);
    let count = |state: &Arc<AppState>| {
        let c = state.snapshot();
        let id = c.find_index(&name).unwrap();
        (c.index_shards(id).len(), c.indices[id as usize].rep)
    };
    let (before, _) = count(&state);
    let (s, _) = json_of(
        &app,
        "PUT",
        &format!("/{name}/_settings"),
        r#"{"index.number_of_replicas":3}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (after, rep) = count(&state);
    assert_eq!(rep, 3);
    let pri =
        state.snapshot().indices[state.snapshot().find_index(&name).unwrap() as usize].pri as usize;
    assert_eq!(after, pri * 4);
    assert_ne!(before, after);
    // null resets to the default of 1 replica.
    json_of(
        &app,
        "PUT",
        &format!("/{name}/_settings"),
        r#"{"index.number_of_replicas":null}"#,
    )
    .await;
    assert_eq!(count(&state).1, 1);
    let (_, v) = json_of(
        &app,
        "GET",
        &format!("/{name}/_settings?flat_settings=true"),
        "",
    )
    .await;
    assert_eq!(v[&name]["settings"]["index.number_of_replicas"], "1");
}

#[tokio::test]
async fn mapping_sizes() {
    let (app, _) = router(cluster());
    let (s, b) = call(&app, "GET", "/huge-mapping/_mapping", "").await;
    assert_eq!(s, StatusCode::OK);
    assert!(b.len() > 8 * 1024 * 1024, "{} bytes", b.len());
    let (s, b) = call(&app, "GET", "/wide-mapping/_mapping", "").await;
    assert_eq!(s, StatusCode::OK);
    assert!(b.len() > 64 * 1024 && b.len() < 8 * 1024 * 1024);
}

#[tokio::test]
async fn stats_metrics_closed_and_filter() {
    let c = cluster();
    let closed = c.indices.iter().find(|i| i.closed).map(|i| i.name.clone());
    let name = first_open(&c);
    let (app, _) = router(c);
    let (s, v) = json_of(
        &app,
        "GET",
        &format!("/{name}/_stats/docs,store?filter_path=_all.primaries,_all.total"),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["_all"]["primaries"]["docs"]["count"].as_u64().unwrap() > 0);
    assert!(v["_all"]["total"]["indexing"].is_null());
    assert!(v["indices"].is_null());
    let (s, _) = json_of(&app, "GET", &format!("/{name}/_stats/bogus"), "").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    if let Some(closed) = closed {
        let (s, v) = json_of(&app, "GET", &format!("/{closed}/_stats"), "").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(v["error"]["type"], "index_closed_exception");
        let (s, _) = json_of(&app, "GET", &format!("/{closed}/_settings"), "").await;
        assert_eq!(s, StatusCode::OK);
    }
}

#[tokio::test]
async fn node_info_and_stats() {
    let c = cluster();
    let node = c.nodes[3].name.clone();
    let id = c.nodes[3].id.clone();
    let (app, _) = router(c);
    let (s, v) = json_of(
        &app,
        "GET",
        &format!("/_nodes/{node}/stats?filter_path=nodes.*.name,nodes.*.http"),
        "",
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let nodes = v["nodes"].as_object().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[&id]["name"], node.as_str());
    assert!(nodes[&id]["http"]["clients"].is_array());
    let (_, v) = json_of(&app, "GET", &format!("/_nodes/{id}/os,jvm"), "").await;
    assert_eq!(v["nodes"][&id]["name"], node.as_str());
    assert!(v["nodes"][&id]["jvm"]["input_arguments"].is_array());
    // Unknown node: ES answers 200 with no nodes.
    let (s, v) = json_of(&app, "GET", "/_nodes/ghost/stats", "").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["nodes"].as_object().unwrap().len(), 0);
    // The static routes still win.
    let (s, v) = json_of(&app, "GET", "/_nodes/stats/jvm", "").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["nodes"].as_object().unwrap().len(), 12);
}

#[tokio::test]
async fn extra_cat_apis() {
    let (app, _) = router(cluster());
    for api in [
        "aliases",
        "allocation",
        "component_templates",
        "count",
        "fielddata",
        "health",
        "master",
        "nodeattrs",
        "pending_tasks",
        "plugins",
        "recovery",
        "repositories",
        "segments",
        "snapshots",
        "tasks",
        "templates",
        "thread_pool",
        "transforms",
    ] {
        let (s, v) = json_of(&app, "GET", &format!("/_cat/{api}?format=json&bytes=b"), "").await;
        assert_eq!(s, StatusCode::OK, "{api}");
        let rows = v
            .as_array()
            .unwrap_or_else(|| panic!("{api}: not an array"));
        assert!(!rows.is_empty(), "{api}");
        assert!(
            rows[0].as_object().unwrap().values().all(Value::is_string),
            "{api}"
        );
    }
    let (_, v) = json_of(
        &app,
        "GET",
        "/_cat/health?format=json&h=status,node.total",
        "",
    )
    .await;
    assert_eq!(v[0].as_object().unwrap().len(), 2);
    let (s, _) = json_of(&app, "GET", "/_cat/bogus?format=json", "").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}
