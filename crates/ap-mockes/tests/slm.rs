//! The SLM routes of the mock: policies, execute, status, start and stop, stats, and retention.

use ap_mockes::generator::{GenOptions, generate};
use ap_mockes::server::{AppState, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn router() -> Router {
    let cluster = generate(&GenOptions {
        indices: 50,
        nodes: 3,
        seed: 3,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    app(AppState::new(cluster, None))
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn policies_are_listed_with_their_runs() {
    let app = router();
    let (s, v) = call(&app, "GET", "/_slm/policy", None).await;
    assert_eq!(s, StatusCode::OK);
    let names: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(names, ["hourly-logs", "nightly", "weekly-archive"]);
    assert_eq!(v["nightly"]["policy"]["schedule"], "0 30 1 * * ?");
    assert!(
        v["nightly"]["last_failure"]["details"]
            .as_str()
            .unwrap()
            .contains("reason")
    );
    assert!(v["weekly-archive"].get("last_success").is_none());
    let (s, one) = call(&app, "GET", "/_slm/policy/nightly", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(one["nightly"]["version"], 3);
    let (s, e) = call(&app, "GET", "/_slm/policy/nope", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(e["error"]["type"], "resource_not_found_exception");
}

#[tokio::test]
async fn put_creates_and_replaces_and_delete_removes() {
    let app = router();
    let body = json!({"schedule": "0 0 4 * * ?", "name": "<new-{now/d}>", "repository": "ap-fs"});
    let (s, v) = call(&app, "PUT", "/_slm/policy/fresh", Some(body.clone())).await;
    assert_eq!((s, &v["acknowledged"]), (StatusCode::OK, &json!(true)));
    let (_, one) = call(&app, "GET", "/_slm/policy/fresh", None).await;
    assert_eq!(one["fresh"]["version"], 1);
    call(&app, "PUT", "/_slm/policy/fresh", Some(body)).await;
    let (_, one) = call(&app, "GET", "/_slm/policy/fresh", None).await;
    assert_eq!(one["fresh"]["version"], 2);
    let (s, e) = call(
        &app,
        "PUT",
        "/_slm/policy/bad",
        Some(json!({"schedule": "x", "name": "n", "repository": "r"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(e["error"]["reason"].as_str().unwrap().contains("schedule"));
    let (s, _) = call(&app, "PUT", "/_slm/policy/bad", Some(json!({"name": "n"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(&app, "DELETE", "/_slm/policy/fresh", None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = call(&app, "DELETE", "/_slm/policy/fresh", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn execute_adds_a_success_and_a_snapshot_name() {
    let app = router();
    let (_, before) = call(&app, "GET", "/_slm/policy/weekly-archive", None).await;
    assert!(before["weekly-archive"].get("last_success").is_none());
    let (s, v) = call(&app, "POST", "/_slm/policy/weekly-archive/_execute", None).await;
    assert_eq!(s, StatusCode::OK);
    let snap = v["snapshot_name"].as_str().unwrap();
    assert!(snap.starts_with("weekly-"), "{snap}");
    assert!(!snap.contains('{'), "{snap}");
    let (_, after) = call(&app, "GET", "/_slm/policy/weekly-archive", None).await;
    assert_eq!(
        after["weekly-archive"]["last_success"]["snapshot_name"],
        snap
    );
    assert_eq!(after["weekly-archive"]["stats"]["snapshots_taken"], 1);
    let (s, _) = call(&app, "POST", "/_slm/policy/nope/_execute", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn status_start_stop_stats_and_retention() {
    let app = router();
    let (_, st) = call(&app, "GET", "/_slm/status", None).await;
    assert_eq!(st["operation_mode"], "RUNNING");
    call(&app, "POST", "/_slm/stop", None).await;
    let (_, st) = call(&app, "GET", "/_slm/status", None).await;
    assert_eq!(st["operation_mode"], "STOPPED");
    call(&app, "POST", "/_slm/start", None).await;
    let (_, st) = call(&app, "GET", "/_slm/status", None).await;
    assert_eq!(st["operation_mode"], "RUNNING");
    let (_, a) = call(&app, "GET", "/_slm/stats", None).await;
    let runs = a["retention_runs"].as_u64().unwrap();
    assert_eq!(a["total_snapshots_taken"], 118 + 336);
    let (s, _) = call(&app, "POST", "/_slm/_execute_retention", None).await;
    assert_eq!(s, StatusCode::OK);
    let (_, b) = call(&app, "GET", "/_slm/stats", None).await;
    assert_eq!(b["retention_runs"].as_u64().unwrap(), runs + 1);
}
