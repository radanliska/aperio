//! Like `log_leak_cluster.rs`, for `POST /api/connection-test`: a good account, a wrong password,
//! a typed address that is refused, a proxy answer, and a closed port, at TRACE level. Neither
//! password, the `Authorization` header of the probe requests, nor the body of a foreign answer
//! may appear in the output. Own test binary: see `log_leak.rs` for why.

mod common;

use std::sync::{Arc, Mutex};

use ap_mockes::server::Front;
use base64::Engine as _;
use common::{Harness, start_mock_state};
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
async fn the_connection_test_leaves_no_secret_in_the_logs() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let secret = "Tr0ub4dor&3-probe-secret";
    let wrong = "not-the-probe-password";
    let (url, mock) = start_mock_state(50, 2, Some(("elastic", secret))).await;
    let h = Harness::open(common::config(&url, ""));

    for password in [secret, wrong] {
        let r = h
            .post(
                "/api/connection-test",
                &json!({"url": url, "username": "elastic", "password": password}),
            )
            .await;
        assert_eq!(r.status.as_u16(), 200);
    }
    // Refused by the safeguards, a closed port, and a proxy answer with a body.
    let strict = Harness::open(common::config(
        &url,
        "[safeguards]\nallow_custom_urls = false",
    ));
    let r = strict
        .post(
            "/api/connection-test",
            &json!({"url": url, "username": "elastic", "password": secret}),
        )
        .await;
    assert_eq!(r.status.as_u16(), 403);
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    h.post(
        "/api/connection-test",
        &json!({"url": format!("http://127.0.0.1:{closed}"), "username": "elastic", "password": secret}),
    )
    .await;
    mock.faults().set_front(Some(Front::Gateway503Html));
    h.post(
        "/api/connection-test",
        &json!({"url": url, "username": "elastic", "password": secret}),
    )
    .await;

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(!logs.is_empty(), "the capture saw no log output at all");
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("elastic:{secret}"));
    let basic_wrong = base64::engine::general_purpose::STANDARD.encode(format!("elastic:{wrong}"));
    for needle in [
        secret,
        wrong,
        basic.as_str(),
        basic_wrong.as_str(),
        "authorization: Basic",
        "Authorization: Basic",
        "front page",
    ] {
        assert!(!logs.contains(needle), "{needle:?} leaked into the logs");
    }
}
