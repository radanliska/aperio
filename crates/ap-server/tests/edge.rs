//! Cookies and the effective scheme: a server started for plain-http development (cookies not
//! marked `Secure`) still marks them `Secure` when a trusted proxy says the browser used https.

mod common;

use std::sync::Arc;

use ap_server::devauth::DevAuthProvider;
use ap_server::secret::MasterKey;
use ap_server::{AppState, StateOptions};
use common::{Harness, config, start_mock};
use serde_json::json;

async fn harness(extra: &str, peer: Option<&str>) -> Harness {
    let url = start_mock(10, 2, None).await;
    let state = Arc::new(
        AppState::new(
            config(&url, extra),
            Some(Arc::new(DevAuthProvider)),
            StateOptions {
                master_key: MasterKey::from_bytes(common::MASTER),
                secure_cookies: false,
            },
        )
        .unwrap(),
    );
    let h = Harness::new(state);
    match peer {
        Some(ip) => h.with_peer(ip),
        None => h,
    }
}

async fn session_cookie(h: &Harness, headers: &[(&str, &str)]) -> String {
    let body = serde_json::to_vec(&json!({"username": "alice", "password": "pw"})).unwrap();
    let mut all = vec![
        ("content-type", "application/json"),
        ("x-requested-with", "aperio"),
    ];
    all.extend_from_slice(headers);
    let r = h
        .raw(
            axum::http::Method::POST,
            "/api/auth/login",
            Some(body),
            &all,
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.body_text());
    r.set_cookies().remove(0)
}

const TRUSTED: &str = "[server]\ntrusted_proxies = [\"10.0.0.0/8\"]";

#[tokio::test]
async fn a_trusted_proxy_that_says_https_makes_the_cookie_secure() {
    let https = [("x-forwarded-proto", "https")];
    let h = harness(TRUSTED, Some("10.0.0.5")).await;
    assert!(session_cookie(&h, &https).await.contains("Secure"));
    // The same development server over plain http keeps its non-Secure cookie.
    assert!(!session_cookie(&h, &[]).await.contains("Secure"));
    // A stranger's claim of https changes nothing.
    let h = harness(TRUSTED, Some("203.0.113.9")).await;
    assert!(!session_cookie(&h, &https).await.contains("Secure"));
    // No trusted list: the headers are not read at all.
    let h = harness("", Some("10.0.0.5")).await;
    assert!(!session_cookie(&h, &https).await.contains("Secure"));
}
