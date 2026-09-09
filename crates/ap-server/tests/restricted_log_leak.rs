//! Refusals of a restricted account are recorded and shown with Elasticsearch's own reason; none
//! of that, and no log line of the flow, may carry the password, the cookie, or an Authorization
//! header. Its own test binary for the reason `log_leak.rs` gives (tracing caches interest per
//! callsite).

mod common;

use std::sync::{Arc, Mutex};

use common::{Harness, start_mock_state};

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
async fn refusals_and_their_logs_never_contain_credentials() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let secret = "Tr0ub4dor&3-very-secret";
    let (url, mock) = start_mock_state(80, 4, Some(("elastic", secret))).await;
    mock.restrict().restrict_all_cluster();
    let mut h = Harness::dev(&url, "");
    h.login("elastic", secret).await;
    let mut bodies = Vec::new();
    for path in [
        "/api/c/mock/summary",
        "/api/c/mock/indices",
        "/api/c/mock/nodes",
        "/api/c/mock/capabilities",
        "/api/c/mock/cat/nodes",
        "/api/c/mock/relocations",
    ] {
        let r = h.get(path).await;
        bodies.push(String::from_utf8_lossy(&r.body).into_owned());
    }
    let cookie = h.cookie.clone().unwrap();
    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(!logs.is_empty());
    for needle in [
        secret,
        cookie.as_str(),
        "Authorization",
        "authorization: Basic",
    ] {
        assert!(
            !logs.contains(needle),
            "a secret leaked into the logs: {needle}"
        );
        for body in &bodies {
            assert!(
                !body.contains(needle),
                "a secret leaked into an answer: {needle}"
            );
        }
    }
    // The refusal itself is visible to the user.
    assert!(bodies[0].contains("unauthorized"), "{}", bodies[0]);
}
