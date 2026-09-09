//! Nothing an ILM write carries may reach the logs: not the policy body, the names of policies and
//! indices, the move steps, the rollover alias, the password, the cookie, or the `Authorization`
//! header. The only line is the kind of write, the cluster id, ok or failed, and the time.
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
async fn ilm_writes_leave_only_a_summary_line_in_the_logs() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "ap_server=trace,ap_es=trace,ap_auth=trace,ap_config=trace",
        ))
        .with_ansi(false)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let secret = "Tr0ub4dor&3-ilm-secret";
    let url = start_mock(60, 3, Some(("alice", secret))).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", secret).await;
    let cookie = h.cookie.clone().unwrap();

    let policy_marker = "policy-marker-3f9a7c10";
    let body_marker = "BODY-MARKER-5b1e2d44";
    let index_marker = "index-marker-77c0aa12";
    let alias_marker = "alias-marker-0d8e6f31";
    let policy = json!({"policy": {"phases": {"hot": {"actions": {"rollover": {"max_age": "1d"}}}},
                                    "_meta": {"note": body_marker}}});
    let step = json!({"phase": "hot", "action": "rollover", "name": body_marker});
    let writes: Vec<(&str, String, Option<serde_json::Value>)> = vec![
        (
            "PUT",
            format!("/api/c/mock/ilm/policies/{policy_marker}"),
            Some(policy),
        ),
        (
            "PUT",
            format!("/api/c/mock/ilm/policies/{policy_marker}"),
            Some(json!({"policy": {"phases": {}}, "x": body_marker})),
        ),
        (
            "DELETE",
            format!("/api/c/mock/ilm/policies/{policy_marker}"),
            None,
        ),
        (
            "POST",
            format!("/api/c/mock/ilm/indices/{index_marker}/retry"),
            Some(json!({})),
        ),
        (
            "POST",
            format!("/api/c/mock/ilm/indices/{index_marker}/move"),
            Some(json!({"current_step": step, "next_step": {"phase": "warm"}})),
        ),
        (
            "POST",
            format!("/api/c/mock/ilm/indices/{index_marker}/remove"),
            Some(json!({})),
        ),
        (
            "POST",
            format!("/api/c/mock/ilm/indices/{index_marker}/assign"),
            Some(json!({"policy": policy_marker, "rollover_alias": alias_marker})),
        ),
        ("POST", "/api/c/mock/ilm/stop".to_owned(), Some(json!({}))),
        ("POST", "/api/c/mock/ilm/start".to_owned(), Some(json!({}))),
    ];
    for (method, path, body) in &writes {
        match (*method, body) {
            ("PUT", Some(b)) => {
                h.put(path, b).await;
            }
            ("DELETE", _) => {
                h.delete(path).await;
            }
            (_, Some(b)) => {
                h.post(path, b).await;
            }
            _ => unreachable!(),
        }
    }
    // Reads with the markers in the query and path.
    h.get(&format!(
        "/api/c/mock/ilm/indices?q={index_marker}&policy={policy_marker}"
    ))
    .await;
    h.get(&format!("/api/c/mock/ilm/policies/{policy_marker}"))
        .await;
    h.get(&format!("/api/c/mock/indices/{index_marker}/ilm"))
        .await;

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("ilm write"),
        "the summary line is missing: {logs}"
    );
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("alice:{secret}"));
    for needle in [
        secret,
        cookie.as_str(),
        basic.as_str(),
        "Authorization: Basic",
        "authorization: Basic",
        policy_marker,
        body_marker,
        index_marker,
        alias_marker,
    ] {
        assert!(!logs.contains(needle), "{needle:?} leaked into the logs");
    }
    for line in logs.lines().filter(|l| l.contains("ilm write")) {
        assert!(
            line.contains("cluster=") && line.contains("kind=") && line.contains("result="),
            "{line}"
        );
    }
}
