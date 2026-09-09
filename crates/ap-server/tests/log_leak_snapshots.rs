//! Nothing a repository or snapshot request carries may reach the logs: not the settings of a
//! repository (secrets included), the names, the options, the password, or the cookie. The only
//! line of a write is the kind, the cluster id, a count, the class of the result, and the time.
//! Own test binary: see `log_leak.rs` for why.

mod common;

use std::sync::{Arc, Mutex};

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
async fn snapshot_writes_leave_only_a_summary_line_in_the_logs() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "ap_server=trace,ap_es=trace,ap_auth=trace,ap_config=trace",
        ))
        .with_ansi(false)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let password = "Tr0ub4dor&3-snapshot-pw";
    let url = start_mock(60, 3, Some(("alice", password))).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", password).await;
    let cookie = h.cookie.clone().unwrap();

    let secret = "SECRET-KEY-VALUE-5d41402a";
    let marker = "name-marker-7c6a180b";
    let setting = "bucket-marker-b6d81b36";
    h.put(
        &format!("/api/c/mock/repositories/{marker}"),
        &json!({"type": "s3", "settings": {"bucket": setting, "secret_key": secret, "access_key": secret}}),
    )
    .await;
    h.put(
        &format!("/api/c/mock/repositories/{marker}"),
        &json!({"type": "s3", "settings": {"secret_key": secret}}),
    )
    .await;
    h.post(
        &format!("/api/c/mock/repositories/{marker}/verify"),
        &json!({}),
    )
    .await;
    h.put(
        &format!("/api/c/mock/repositories/ap-fs/snapshots/{marker}"),
        &json!({"metadata": {"note": secret}}),
    )
    .await;
    h.post(
        "/api/c/mock/repositories/ap-fs/snapshots/_delete",
        &json!({"names": [marker]}),
    )
    .await;
    h.post(
        &format!("/api/c/mock/repositories/ap-fs/snapshots/{marker}/restore"),
        &json!({"index_settings": {"note": secret}}),
    )
    .await;
    h.delete(&format!("/api/c/mock/repositories/{marker}"))
        .await;

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(logs.contains("snapshot write"), "no summary line: {logs}");
    // The text of an Elasticsearch error is logged for 5xx answers (as for every route) and may
    // name the repository; nothing else may, and no line may hold a setting or a secret.
    let ours: String = logs
        .lines()
        .filter(|l| !l.contains("request failed"))
        .collect::<Vec<_>>()
        .join("\n");
    for needle in [password, cookie.as_str(), secret, setting] {
        assert!(!logs.contains(needle), "{needle:?} leaked into the logs");
    }
    assert!(
        !ours.contains(marker),
        "a name leaked into the logs: {ours}"
    );
    for line in logs.lines().filter(|l| l.contains("snapshot write")) {
        assert!(
            line.contains("cluster=") && line.contains("op=") && line.contains("result="),
            "{line}"
        );
    }
}
