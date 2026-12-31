//! Static serving, probes, base path handling, and API conventions.

mod common;

use ap_server::devauth::DevAuthProvider;
use axum::http::{Method, StatusCode};
use common::{Harness, state_with};
use std::sync::Arc;

fn harness(base_path: &str) -> Harness {
    let cfg =
        ap_config::Config::from_toml(&format!("[server]\nbase_path = \"{base_path}\"")).unwrap();
    Harness::new(state_with(cfg, Arc::new(DevAuthProvider)))
}

#[tokio::test]
async fn healthz_at_root() {
    let h = harness("/");
    for path in ["/healthz", "/api/healthz"] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.value()["status"], "ok");
        assert!(r.value()["version"].is_string());
    }
}

#[tokio::test]
async fn serves_index_and_spa_fallback() {
    let h = harness("/");
    assert_eq!(h.get("/").await.status, StatusCode::OK);
    assert_eq!(h.get("/some/client/route").await.status, StatusCode::OK);
    assert_eq!(h.get("/missing.js").await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sub_path_mount() {
    let mut h = harness("/aperio/");
    let status = |r: common::Resp| r.status;
    let raw = |path: &'static str| h.raw(Method::GET, path, None, &[]);
    assert_eq!(status(raw("/aperio/healthz").await), StatusCode::OK);
    assert_eq!(status(raw("/aperio/api/healthz").await), StatusCode::OK);
    assert_eq!(status(raw("/aperio/").await), StatusCode::OK);
    assert_eq!(status(raw("/aperio").await), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(status(raw("/healthz").await), StatusCode::NOT_FOUND);
    assert_eq!(status(raw("/api/healthz").await), StatusCode::NOT_FOUND);
    // The API works under the prefix, and the cookie path follows it.
    assert_eq!(h.get("/api/auth/me").await.status, StatusCode::UNAUTHORIZED);
    let login = h.try_login("alice", "pw").await;
    assert_eq!(login.status, StatusCode::OK);
    assert!(
        login.set_cookies()[0].contains("Path=/aperio/"),
        "{:?}",
        login.set_cookies()
    );
    h.cookie = Some(common::cookie_value(&login.set_cookies()[0]));
    assert_eq!(h.get("/api/auth/me").await.status, StatusCode::OK);
}

#[tokio::test]
async fn api_conventions() {
    let h = harness("/");
    // Unknown API paths are a JSON 404, not the SPA.
    let r = h.get("/api/nope").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.error_kind(), "not_found");
    // Every API response is no-store.
    assert_eq!(r.header("cache-control"), Some("no-store"));
    // Wrong method on a known path.
    let r = h.get("/api/auth/login").await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn ui_defaults_are_public_and_follow_the_config() {
    // Without a session, with an application login: the login screen needs the theme.
    let h = harness("/");
    let r = h.get("/api/ui").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.value(),
        serde_json::json!({ "theme": "system", "login": { "kind": "password", "display_name": null } })
    );

    let cfg = ap_config::Config::from_toml("[ui]\ntheme = \"dark\"").unwrap();
    let h = Harness::new(state_with(cfg, Arc::new(DevAuthProvider)));
    assert_eq!(h.get("/api/ui").await.value()["theme"], "dark");
}
