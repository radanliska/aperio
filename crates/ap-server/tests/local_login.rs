//! `auth.provider = "local"`: accounts with Argon2id hashes in the config file.

mod common;

use std::sync::Arc;

use ap_auth::local::hash_password;
use ap_auth::{AuthProvider, LocalProvider};
use ap_config::{LocalConfig, LocalUser};
use axum::http::StatusCode;
use common::{Harness, config, start_mock, state_with};
use serde_json::json;

fn provider() -> Arc<dyn AuthProvider> {
    let users = [
        ("alice", "correct horse", vec!["ops"]),
        ("bob", "pw-bob", vec![]),
    ];
    Arc::new(
        LocalProvider::new(&LocalConfig {
            users: users
                .iter()
                .map(|(name, password, groups)| LocalUser {
                    name: (*name).to_owned(),
                    password_hash: hash_password(password).unwrap(),
                    groups: groups.iter().map(|g| (*g).to_owned()).collect(),
                })
                .collect(),
        })
        .unwrap(),
    )
}

async fn harness(extra: &str, peer: Option<&str>) -> Harness {
    let url = start_mock(20, 3, None).await;
    let mut h = Harness::new(state_with(config(&url, extra), provider()));
    if let Some(ip) = peer {
        h = h.with_peer(ip);
    }
    h
}

#[tokio::test]
async fn a_right_password_signs_in_and_the_cookie_keeps_no_password() {
    let mut h = harness("", None).await;
    let r = h.try_login("alice", "correct horse").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    let body = r.value();
    assert_eq!(body["username"], "alice");
    assert_eq!(body["groups"], json!(["ops"]));
    let cookie = common::cookie_value(&r.set_cookies()[0]);
    assert!(r.set_cookies()[0].contains("HttpOnly") && r.set_cookies()[0].contains("Secure"));
    // The session proves who signed in; the typed password is not in it (it is not an
    // Elasticsearch password, and the cookie must not carry a secret it has no use for).
    let session = h
        .state
        .sessions
        .decode(&cookie, ap_auth::session::unix_now())
        .unwrap();
    assert_eq!(session.username(), "alice");
    assert_eq!(session.password(), "");
    h.cookie = Some(cookie);
    let me = h.get("/api/auth/me").await;
    assert_eq!(me.value()["username"], "alice");
    assert_eq!(me.value()["login_required"], true);
    // The clusters of a local login take their own accounts: the default mode is `basic`.
    let clusters = h.get("/api/clusters").await.value();
    assert_eq!(clusters["clusters"][0]["auth"], "basic");
    assert_eq!(clusters["login_required"], true);
    assert_eq!(clusters["login_forwards_credentials"], false);
}

#[tokio::test]
async fn the_login_screen_gets_the_password_form() {
    let h = harness("", None).await;
    let ui = h.get("/api/ui").await.value();
    assert_eq!(ui["login"]["kind"], "password");
}

#[tokio::test]
async fn wrong_password_and_unknown_user_get_the_same_answer() {
    let h = harness("", None).await;
    let wrong = h.try_login("alice", "nope").await;
    let unknown = h.try_login("mallory", "nope").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.body, unknown.body, "the bodies must be identical");
    assert!(wrong.set_cookies().is_empty() && unknown.set_cookies().is_empty());
    // Nothing of the typed password or of a hash in the answer.
    assert!(!wrong.body_text().contains("nope") && !wrong.body_text().contains("argon2"));
}

#[tokio::test]
async fn failed_logins_of_one_user_are_throttled() {
    let h = harness("", Some("203.0.113.5")).await;
    for _ in 0..5 {
        assert_eq!(
            h.try_login("alice", "nope").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let blocked = h.try_login("alice", "correct horse").await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(blocked.header("retry-after").is_some());
    // Another user of the same address still gets in.
    assert_eq!(h.try_login("bob", "pw-bob").await.status, StatusCode::OK);
}

#[tokio::test]
async fn failed_logins_of_one_address_are_throttled_across_user_names() {
    let h = harness("", Some("203.0.113.5")).await;
    for i in 0..20 {
        let r = h.try_login(&format!("guess{i}"), "nope").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "attempt {i}");
    }
    // The 21st, even for a real user with the right password, is refused before a hash is made.
    let r = h.try_login("bob", "pw-bob").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body_text());
    assert!(r.header("retry-after").is_some());
    // Another address is not affected.
    let other = Harness {
        peer: Some("203.0.113.6:40000".parse().unwrap()),
        ..Harness::new(Arc::clone(&h.state))
    };
    assert_eq!(
        other.try_login("bob", "pw-bob").await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_successful_login_does_not_reset_the_counter_of_the_address() {
    let h = harness("", Some("203.0.113.5")).await;
    for i in 0..19 {
        h.try_login(&format!("guess{i}"), "nope").await;
    }
    // A valid login in between (bob) must not give the address a fresh budget.
    assert_eq!(h.try_login("bob", "pw-bob").await.status, StatusCode::OK);
    assert_eq!(
        h.try_login("guess19", "nope").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.try_login("guess20", "nope").await.status,
        StatusCode::TOO_MANY_REQUESTS,
        "the success must not reset the failures"
    );
}

#[tokio::test]
async fn the_forwarded_address_counts_only_from_a_trusted_proxy() {
    let trusted = "[server]\ntrusted_proxies = [\"10.0.0.0/8\"]";
    // From an untrusted peer X-Forwarded-For is a client's claim: rotating it does not escape the
    // per-address counter.
    let h = harness(trusted, Some("203.0.113.5")).await;
    for i in 0..20 {
        let xff = format!("198.51.100.{i}");
        let r = post_login(&h, &format!("guess{i}"), "nope", &xff).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = post_login(&h, "bob", "pw-bob", "198.51.100.77").await;
    assert_eq!(
        r.status,
        StatusCode::TOO_MANY_REQUESTS,
        "a spoofed header must not help"
    );
    // Behind a trusted proxy every client has a counter of its own.
    let h = harness(trusted, Some("10.0.0.5")).await;
    for i in 0..20 {
        let r = post_login(&h, &format!("guess{i}"), "nope", "198.51.100.1").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(
        post_login(&h, "bob", "pw-bob", "198.51.100.1").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        post_login(&h, "bob", "pw-bob", "198.51.100.2").await.status,
        StatusCode::OK,
        "another client behind the same proxy"
    );
}

async fn post_login(h: &Harness, user: &str, password: &str, xff: &str) -> common::Resp {
    let body = serde_json::to_vec(&json!({"username": user, "password": password})).unwrap();
    h.raw(
        axum::http::Method::POST,
        "/api/auth/login",
        Some(body),
        &[
            ("content-type", "application/json"),
            ("x-requested-with", "aperio"),
            ("x-forwarded-for", xff),
        ],
    )
    .await
}

#[test]
fn a_cluster_in_login_mode_is_refused_at_start() {
    let config = config("http://127.0.0.1:1", "")
        .clusters
        .iter()
        .cloned()
        .map(|mut c| {
            c.auth = Some(ap_api::ClusterAuthMode::Login);
            c
        })
        .collect::<Vec<_>>();
    let mut full = common::config("http://127.0.0.1:1", "");
    full.clusters = config;
    let err = ap_server::AppState::new(
        full,
        Some(provider()),
        ap_server::StateOptions {
            master_key: ap_server::secret::MasterKey::from_bytes(common::MASTER),
            secure_cookies: true,
        },
    )
    .err()
    .expect("refused");
    let text = err.to_string();
    assert!(
        text.contains("login") && text.contains("local") && text.contains("mock"),
        "{text}"
    );
}

#[tokio::test]
async fn a_typed_url_cannot_use_the_login_mode_either() {
    let mut h = harness("", None).await;
    h.login("alice", "correct horse").await;
    let r = h
        .post(
            "/api/connect",
            &json!({"url": "http://127.0.0.1:9", "auth": "login"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body_text());
    // Without a choice the default is `basic`.
    let r = h
        .post("/api/connect", &json!({"url": "http://127.0.0.1:9"}))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["auth"], "basic");
}
