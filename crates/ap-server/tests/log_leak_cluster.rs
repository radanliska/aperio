//! Like `log_leak_flow.rs`, for credentials that belong to the cluster: sign-in to a `basic`
//! cluster (right and wrong password, a throttled attempt, ES rejecting the stored password),
//! reads, an event stream, a manual connection, and sign-out, at TRACE level on a server without
//! an application login. Neither password, the cluster cookie, nor the `Authorization` header of
//! the ES requests may appear in the output. Own test binary: see `log_leak.rs` for why.

mod common;

use std::sync::{Arc, Mutex};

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
async fn cluster_sign_in_leaves_no_secret_in_the_logs() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let secret = "Tr0ub4dor&3-cluster-secret";
    let wrong = "not-the-cluster-password";
    let (url, mock) = start_mock_state(100, 4, Some(("elastic", secret))).await;
    let config = ap_config::Config::from_toml(&format!(
        "[[clusters]]\nid = \"mock\"\nname = \"Mock\"\nurl = \"{url}\"\nauth = \"basic\"\n"
    ))
    .unwrap();
    let mut h = Harness::open(config);

    // Wrong password (twice, the second counts toward the throttle), then the right one.
    for _ in 0..2 {
        let r = h
            .post(
                "/api/c/mock/session",
                &json!({"username": "elastic", "password": wrong}),
            )
            .await;
        assert_eq!(r.status.as_u16(), 401);
    }
    let r = h
        .post(
            "/api/c/mock/session",
            &json!({"username": "elastic", "password": secret}),
        )
        .await;
    assert_eq!(r.status.as_u16(), 200);
    h.absorb(&r);
    let cookie = h.jar[0].1.clone();
    assert!(!cookie.is_empty());

    for path in [
        "/api/c/mock/summary",
        "/api/c/mock/indices?limit=5",
        "/api/c/mock/cat/nodes",
        "/api/clusters",
    ] {
        assert_eq!(h.get(path).await.status.as_u16(), 200, "{path}");
    }
    // Garbage and foreign cookies, and ES rejecting the stored password.
    h.get_with(
        "/api/c/mock/summary",
        &[("cookie", "ap_c_0123456789abcdef=not-a-cookie-value")],
    )
    .await;
    // A garbage tab cookie of this tab and of another one, a hand-copied valid one, and a stray
    // inherit request that names an origin tab.
    let own_name = format!("ap_t_{}", common::DEFAULT_TAB);
    let copied = format!("ap_t_copied-tab-000000000={cookie}");
    for stray in [
        format!("{own_name}=not-a-cookie-value"),
        "ap_t_other-tab-0000000000=not-a-cookie-value".to_owned(),
        copied,
    ] {
        h.raw(
            axum::http::Method::GET,
            "/api/c/mock/summary",
            None,
            &[("cookie", &stray), ("x-aperio-tab", common::DEFAULT_TAB)],
        )
        .await;
    }
    h.raw(
        axum::http::Method::POST,
        "/api/c/mock/session/inherit",
        Some(br#"{"from_tab":"ghost-tab-00000000000"}"#.to_vec()),
        &[
            ("cookie", "ap_t_ghost-tab-00000000000=not-a-cookie-value"),
            ("x-aperio-tab", "fresh-tab-00000000000"),
            ("x-requested-with", "aperio"),
            ("content-type", "application/json"),
        ],
    )
    .await;
    mock.faults().set_reject_auth(true);
    assert_eq!(h.get("/api/c/mock/settings").await.status.as_u16(), 401);
    mock.faults().set_reject_auth(false);
    // A manual connection to the same mock, signed in separately.
    let manual = h
        .post("/api/connect", &json!({"url": url, "auth": "basic"}))
        .await
        .value()["cluster"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = h
        .post(
            &format!("/api/c/{manual}/session"),
            &json!({"username": "elastic", "password": secret}),
        )
        .await;
    h.absorb(&r);
    h.get(&format!("/api/c/{manual}/summary")).await;
    let out = h.delete("/api/c/mock/session").await;
    h.absorb(&out);

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(!logs.is_empty(), "the capture saw no log output at all");
    let manual_cookie = cookie.as_str();
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("elastic:{secret}"));
    let basic_wrong = base64::engine::general_purpose::STANDARD.encode(format!("elastic:{wrong}"));
    for needle in [
        secret,
        wrong,
        manual_cookie,
        basic.as_str(),
        basic_wrong.as_str(),
        "authorization: Basic",
        "Authorization: Basic",
        "not-a-cookie-value",
    ] {
        assert!(!logs.contains(needle), "{needle:?} leaked into the logs");
    }
}
