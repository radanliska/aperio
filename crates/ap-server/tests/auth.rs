//! Login, sessions, cookies, CSRF, throttling, and that nothing secret is logged.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ap_auth::session::unix_now;
use ap_auth::{AuthError, AuthProvider, Credentials, Identity, Session, SessionCodec};
use ap_server::secret::MasterKey;
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use common::{Harness, MASTER, config, cookie_value, state_with};
use serde_json::json;

/// Accepts only alice / right-password; can be told to be down.
#[derive(Default)]
struct FakeAuth {
    calls: AtomicUsize,
    down: Mutex<bool>,
}

#[async_trait]
impl AuthProvider for FakeAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Identity, AuthError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if *self.down.lock().unwrap() {
            return Err(AuthError::Unavailable(
                "ldap.internal.example:636 refused".into(),
            ));
        }
        if c.username == "alice" && c.password == "right-password" {
            Ok(Identity {
                username: c.username.clone(),
                groups: vec![],
            })
        } else {
            Err(AuthError::InvalidCredentials)
        }
    }
}

fn harness(auth: Arc<FakeAuth>) -> Harness {
    Harness::new(state_with(config("http://127.0.0.1:1", ""), auth))
}

fn codec() -> SessionCodec {
    SessionCodec::new(
        MasterKey::from_bytes(MASTER).session_key(),
        Duration::from_secs(30 * 60),
        Duration::from_secs(12 * 3600),
    )
}

#[tokio::test]
async fn login_success_sets_a_hardened_cookie() {
    let h = harness(Arc::default());
    let r = h.try_login("alice", "right-password").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.value(),
        json!({"username": "alice", "login_required": true})
    );
    assert_eq!(r.header("cache-control"), Some("no-store"));
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 1);
    let c = &cookies[0];
    assert!(c.starts_with("ap_session="), "{c}");
    for attr in [
        "HttpOnly",
        "SameSite=Strict",
        "Secure",
        "Path=/",
        "Max-Age=43200",
    ] {
        assert!(c.contains(attr), "missing {attr} in {c}");
    }
    // The cookie value is ciphertext: neither name nor password is visible in it.
    assert!(!c.contains("alice") && !c.contains("right-password"));
    // And it decrypts to the session.
    let session = codec().decode(&cookie_value(c), unix_now()).unwrap();
    assert_eq!(session.username(), "alice");
    assert_eq!(session.password(), "right-password");
}

#[tokio::test]
async fn cookie_is_not_secure_only_when_configured() {
    let state = Arc::new(
        ap_server::AppState::new(
            config("http://127.0.0.1:1", ""),
            Some(Arc::new(ap_server::devauth::DevAuthProvider)),
            ap_server::StateOptions {
                master_key: MasterKey::from_bytes(MASTER),
                secure_cookies: false,
            },
        )
        .unwrap(),
    );
    let r = Harness::new(state).try_login("a", "b").await;
    let c = &r.set_cookies()[0];
    assert!(c.contains("HttpOnly") && c.contains("SameSite=Strict"));
    assert!(!c.contains("Secure"), "{c}");
}

#[tokio::test]
async fn login_failures() {
    let h = harness(Arc::default());
    let r = h.try_login("alice", "wrong").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "unauthorized");
    assert_eq!(
        r.value()["error"]["message"],
        "invalid username or password"
    );
    assert!(r.set_cookies().is_empty());
    // An unknown user gets exactly the same answer.
    let r2 = h.try_login("nobody", "wrong").await;
    assert_eq!(r2.status, r.status);
    assert_eq!(r2.body, r.body);

    // Malformed bodies are 400 with the envelope and never echo what was sent.
    let bad = h
        .raw(
            Method::POST,
            "/api/auth/login",
            Some(br#"{"username":"alice","password":123456789}"#.to_vec()),
            &[
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
            ],
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.error_kind(), "bad_request");
    assert!(!String::from_utf8_lossy(&bad.body).contains("123456789"));

    let long = h.try_login("alice", &"x".repeat(2000)).await;
    assert_eq!(long.status, StatusCode::BAD_REQUEST);
    let huge = h
        .raw(
            Method::POST,
            "/api/auth/login",
            Some(vec![b'a'; 20_000]),
            &[
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
            ],
        )
        .await;
    assert_eq!(huge.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(huge.error_kind(), "bad_request");
}

#[tokio::test]
async fn backend_down_is_503_without_details() {
    let auth = Arc::new(FakeAuth::default());
    *auth.down.lock().unwrap() = true;
    let h = harness(auth);
    let r = h.try_login("alice", "right-password").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r.error_kind(), "unavailable");
    assert!(!String::from_utf8_lossy(&r.body).contains("ldap.internal"));
}

#[tokio::test]
async fn csrf_header_is_required_for_posts() {
    let h = harness(Arc::default());
    let body =
        serde_json::to_vec(&json!({"username":"alice","password":"right-password"})).unwrap();
    for headers in [
        vec![("content-type", "application/json")],
        vec![
            ("content-type", "application/json"),
            ("x-requested-with", "XMLHttpRequest"),
        ],
    ] {
        let r = h
            .raw(
                Method::POST,
                "/api/auth/login",
                Some(body.clone()),
                &headers,
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(r.error_kind(), "forbidden");
        assert!(r.set_cookies().is_empty());
    }
    // Same for logout and connect, and for unknown paths.
    for path in ["/api/auth/logout", "/api/connect", "/api/whatever"] {
        let r = h.raw(Method::POST, path, None, &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    // GET needs no header.
    assert_eq!(h.get("/api/healthz").await.status, StatusCode::OK);
}

#[tokio::test]
async fn me_requires_a_session_and_logout_clears_it() {
    let mut h = harness(Arc::default());
    let r = h.get("/api/auth/me").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "unauthorized");

    h.login("alice", "right-password").await;
    let r = h.get("/api/auth/me").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.value(),
        json!({"username": "alice", "login_required": true})
    );
    // A fresh session needs no re-issue.
    assert!(r.set_cookies().is_empty());

    let r = h.post("/api/auth/logout", &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let c = &r.set_cookies()[0];
    assert!(
        c.starts_with("ap_session=;") && c.contains("Max-Age=0"),
        "{c}"
    );
}

#[tokio::test]
async fn bad_cookies_are_rejected_and_cleared() {
    let mut h = harness(Arc::default());
    h.cookie = Some("garbage".into());
    let r = h.get("/api/auth/me").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.set_cookies()[0].contains("Max-Age=0"));

    // A cookie from another key is invalid too.
    let other = SessionCodec::new(
        MasterKey::from_bytes([9; 32]).session_key(),
        Duration::from_secs(1800),
        Duration::from_secs(43200),
    );
    h.cookie = Some(
        other
            .encode(&Session::new("alice", "x", unix_now()))
            .unwrap(),
    );
    assert_eq!(h.get("/api/auth/me").await.status, StatusCode::UNAUTHORIZED);

    // Expired (absolute) and idle-timed-out sessions.
    let now = unix_now();
    for session in [
        Session::new("alice", "x", now - 13 * 3600),
        Session::new("alice", "x", now - 3600),
    ] {
        h.cookie = Some(codec().encode(&session).unwrap());
        let r = h.get("/api/auth/me").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        assert!(r.set_cookies()[0].contains("Max-Age=0"));
    }
}

#[tokio::test]
async fn aging_sessions_are_refreshed_without_extending_the_absolute_lifetime() {
    let mut h = harness(Arc::default());
    let now = unix_now();
    // Issued 2 h ago, last refreshed 20 min ago (more than a quarter of the 30 min idle timeout).
    let old = Session::new("alice", "right-password", now - 2 * 3600);
    let aged = codec().touch(&old, now - 20 * 60);
    h.cookie = Some(codec().encode(&aged).unwrap());
    let r = h.get("/api/auth/me").await;
    assert_eq!(r.status, StatusCode::OK);
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 1);
    let c = &cookies[0];
    // Max-Age is what remains of the 12 h lifetime (10 h), not a fresh 12 h.
    let max_age: u64 = c
        .split("Max-Age=")
        .nth(1)
        .and_then(|s| s.split(';').next())
        .and_then(|s| s.parse().ok())
        .unwrap();
    assert!((10 * 3600 - 5..=10 * 3600).contains(&max_age), "{c}");
    let renewed = codec().decode(&cookie_value(c), unix_now()).unwrap();
    assert_eq!(renewed.issued_at(), now - 2 * 3600);
    assert!(renewed.last_activity() >= now);
    assert_eq!(renewed.password(), "right-password");
}

#[tokio::test]
async fn failed_logins_are_throttled_per_username() {
    let auth = Arc::new(FakeAuth::default());
    let h = harness(auth.clone());
    for _ in 0..5 {
        assert_eq!(
            h.try_login("alice", "wrong").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(auth.calls.load(Ordering::SeqCst), 5);
    // The sixth attempt is refused without asking the directory, even with the right password.
    let r = h.try_login("alice", "right-password").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.error_kind(), "forbidden");
    assert_eq!(
        r.value()["error"]["message"],
        "too many failed logins, try again later"
    );
    let retry: u64 = r.header("retry-after").unwrap().parse().unwrap();
    assert!((1..=300).contains(&retry));
    assert_eq!(auth.calls.load(Ordering::SeqCst), 5);
    // Case-insensitive, and other users are unaffected.
    assert_eq!(
        h.try_login("ALICE", "x").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    let mut h = h;
    h.cookie = None;
    assert_eq!(
        h.try_login("bob", "x").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_success_resets_the_failure_count() {
    let h = harness(Arc::default());
    for _ in 0..4 {
        h.try_login("alice", "wrong").await;
    }
    assert_eq!(
        h.try_login("alice", "right-password").await.status,
        StatusCode::OK
    );
    for _ in 0..4 {
        assert_eq!(
            h.try_login("alice", "wrong").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
}
