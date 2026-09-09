//! Like `log_leak.rs`, but over a whole session against a mock ES that requires basic auth:
//! reads, a bulk operation, a manual connection, an ES 401, and a failed login, with every
//! tracing level on. Neither the password, the session cookie, nor the `Authorization` header
//! of the ES requests may appear in the output, and a hostile user name cannot forge log lines.
//! Own test binary: see `log_leak.rs` for why.

mod common;

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use common::{Harness, start_mock};
use serde_json::json;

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
async fn a_whole_session_leaves_no_secret_in_the_logs() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let secret = "Tr0ub4dor&3-flow-secret";
    let url = start_mock(120, 4, Some(("alice", secret))).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", secret).await;
    let cookie = h.cookie.clone().unwrap();

    for path in [
        "/api/c/mock/summary",
        "/api/c/mock/indices?limit=5",
        "/api/c/mock/nodes",
        "/api/c/mock/grid?limit=5",
        "/api/c/mock/cat/nodes",
        "/api/c/mock/settings",
    ] {
        h.get(path).await;
    }
    let first = h.get("/api/c/mock/indices?limit=1").await.value()["rows"][0]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    h.get(&format!("/api/c/mock/indices/{first}")).await;
    h.post(
        "/api/c/mock/indices/ops",
        &json!({"action": "refresh", "target": {"names": [first]}}),
    )
    .await;
    let manual = h.post("/api/connect", &json!({"url": url})).await.value()["cluster"]
        .as_str()
        .unwrap()
        .to_owned();
    h.get(&format!("/api/c/{manual}/summary")).await;
    // ES rejecting the password (another user on the same mock) and a failed login.
    let mut other = Harness::new(h.state.clone());
    other.login("alice", "not-the-es-password").await;
    other.get("/api/c/mock/summary").await;

    // A hostile username in a log field cannot start a new log line.
    tracing::info!(
        user = "evil\n2026-01-01T00:00:00Z  INFO forged line",
        "ldap login rejected"
    );

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(!logs.is_empty(), "the capture saw no log output at all");
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("alice:{secret}"));
    let basic_other = base64::engine::general_purpose::STANDARD.encode("alice:not-the-es-password");
    for needle in [
        secret,
        "not-the-es-password",
        cookie.as_str(),
        basic.as_str(),
        basic_other.as_str(),
        "authorization: Basic",
        "Authorization: Basic",
    ] {
        assert!(!logs.contains(needle), "{needle:?} leaked into the logs");
    }
    assert!(
        !logs
            .lines()
            .any(|l| l.trim_start().starts_with("2026-01-01T00:00:00Z")),
        "a log field forged a line"
    );
}
