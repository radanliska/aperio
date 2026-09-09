//! Nothing a console request carries may reach the logs: not the body, not the path or query, not
//! the password, the cookie, or the `Authorization` header, and not what the cluster answered.
//! The only line is the method, the cluster id, the class of the status, and the time.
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
async fn console_requests_leave_only_a_summary_line_in_the_logs() {
    let capture = Capture::default();
    // The mock ES runs in this process and logs the paths it receives (a real cluster is not
    // ours to configure); only what aperio itself logs is under test.
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "ap_server=trace,ap_es=trace,ap_auth=trace,ap_config=trace",
        ))
        .with_ansi(false)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let secret = "Tr0ub4dor&3-console-secret";
    let url = start_mock(60, 3, Some(("alice", secret))).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", secret).await;
    let cookie = h.cookie.clone().unwrap();

    let body_marker = "BODY-MARKER-d41d8cd9";
    let path_marker = "path-marker-98f13708";
    let query_marker = "QUERY-MARKER-8e4a0f31";
    let doc_id_marker = "docid-marker-a1b2c3";
    let requests = [
        json!({"method": "POST", "path": format!("/{path_marker}/_search?q={query_marker}"),
               "body": format!("{{\"query\":{{\"match\":{{\"f\":\"{body_marker}\"}}}}}}")}),
        json!({"method": "PUT", "path": format!("/{path_marker}/_doc/{doc_id_marker}"),
               "body": format!("{{\"password\":\"{body_marker}\"}}")}),
        json!({"method": "DELETE", "path": format!("/{path_marker}"), "confirmed": true}),
        // Refused ones, each kind.
        json!({"method": "DELETE", "path": format!("/{path_marker}")}),
        json!({"method": "GET", "path": format!("/{path_marker}/../{query_marker}")}),
        json!({"method": "TRACE", "path": format!("/{path_marker}")}),
        json!({"method": "POST", "path": format!("/{path_marker}"), "body": body_marker.repeat(10)}),
        // A cluster answer that holds the markers is not logged either.
        json!({"method": "GET", "path": format!("/_ap_mock/echo/{path_marker}?x={query_marker}")}),
    ];
    for request in &requests {
        h.post("/api/c/mock/console", request).await;
    }
    // A failing connection: the error message goes to the log for 5xx, without the URL.
    let down = Harness::dev("http://127.0.0.1:1", "");
    let mut down = down;
    down.login("alice", secret).await;
    down.post(
        "/api/c/mock/console",
        &json!({"method": "GET", "path": format!("/{path_marker}")}),
    )
    .await;

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("console request"),
        "the summary line is missing: {logs}"
    );
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("alice:{secret}"));
    for needle in [
        secret,
        cookie.as_str(),
        basic.as_str(),
        "Authorization: Basic",
        "authorization: Basic",
        body_marker,
        path_marker,
        query_marker,
        doc_id_marker,
    ] {
        assert!(!logs.contains(needle), "{needle:?} leaked into the logs");
    }
    // The summary lines hold the method, the cluster, the status class, and the time.
    for line in logs.lines().filter(|l| l.contains("console request")) {
        assert!(
            line.contains("cluster=") && line.contains("method="),
            "{line}"
        );
        assert!(line.contains("status_class="), "{line}");
    }
}
