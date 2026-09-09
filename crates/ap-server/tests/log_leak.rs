//! Nothing secret may reach the logs. This lives in its own test binary on purpose: `tracing`
//! caches per-callsite interest, so a callsite first hit by another test (with no subscriber
//! installed yet) would stay disabled and the capture below would come back empty.

mod common;

use std::sync::{Arc, Mutex};

use ap_auth::{AuthError, AuthProvider, Credentials, Identity};
use async_trait::async_trait;
use axum::http::StatusCode;
use common::{Harness, config, state_with};

/// Accepts only alice / right-password.
struct FakeAuth;

#[async_trait]
impl AuthProvider for FakeAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Identity, AuthError> {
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

/// Writer that collects everything the tracing subscriber prints.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Capture {
        self.clone()
    }
}

#[tokio::test]
async fn no_log_line_contains_the_password() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(capture.clone())
        .finish();
    // The test runtime is single-threaded, so the thread-local default covers every task.
    let _guard = tracing::subscriber::set_default(subscriber);

    let h = Harness::new(state_with(
        config("http://127.0.0.1:1", ""),
        Arc::new(FakeAuth),
    ));
    let secret = "Tr0ub4dor&3-very-secret";
    h.try_login("alice", secret).await;
    let wrong = h.try_login("alice", &format!("{secret}x")).await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let mut h = h;
    h.login("alice", "right-password").await;
    h.get("/api/auth/me").await;
    let cookie = h.cookie.clone().unwrap();

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(!logs.is_empty(), "the capture saw no log output at all");
    for needle in [secret, "right-password", cookie.as_str()] {
        assert!(!logs.contains(needle), "a secret leaked into the logs");
    }
}

#[tokio::test]
async fn rejected_session_cookies_are_explained_in_the_log_without_the_cookie() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let mut h = Harness::new(state_with(
        config("http://127.0.0.1:1", "[session]\nmax_age = \"1s\"\n"),
        Arc::new(FakeAuth),
    ));
    h.login("alice", "right-password").await;
    let good = h.cookie.clone().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    for _ in 0..5 {
        h.get("/api/auth/me").await;
    }
    let tampered = format!("{}x", &good[..good.len() - 1]);
    h.cookie = Some(tampered.clone());
    h.get("/api/auth/me").await;

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert_eq!(logs.matches("reason=\"expired\"").count(), 1, "{logs}");
    assert_eq!(logs.matches("reason=\"invalid\"").count(), 1, "{logs}");
    assert!(logs.contains("age_secs"), "{logs}");
    assert!(logs.contains("invalid"), "{logs}");
    for needle in [good.as_str(), tampered.as_str(), "right-password"] {
        assert!(!logs.contains(needle), "a secret leaked into the logs");
    }
}
