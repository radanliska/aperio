//! The extended debug mode against a real Elasticsearch (the dev stack or a ReadonlyREST stack on
//! 9201 / 9202): with the mode at `trace`, a cluster sign-in (wrong and right password) and a short
//! browse record real Elasticsearch calls, and no secret (the real password, the Basic header, the
//! session cookies) appears in the stderr lines, the ring buffers, the bundle, or the status.
//! Skipped (passes) when nothing listens, like the other `real_*` tests.

mod common;

use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_config::Config;
use axum::http::StatusCode;
use base64::Engine as _;
use common::Harness;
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

impl Capture {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

fn reachable(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().expect("addr"),
        Duration::from_millis(500),
    )
    .is_ok()
}

const WRONG_PW: &str = "definitely-not-it";
const REAL_PW: &str = "changeme";

/// The debug capture is process-global, so the two tests of this file must not overlap.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn debug_trace_records_real_calls_and_no_secret(port: u16) {
    let _serial = SERIAL.lock().await;
    if !reachable(port) {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let url = format!("https://localhost:{port}");
    let check = if common::has_xpack_security(port).await {
        "authenticate"
    } else {
        "root"
    };
    let mut h = Harness::open(
        Config::from_toml(&format!(
            "[[clusters]]\nid = \"real\"\nname = \"Real\"\nurl = \"{url}\"\ninsecure = true\nauth = \"basic\"\nauth_check = \"{check}\"\n"
        ))
        .expect("config"),
    );
    ap_debug::disable();
    let stderr = Capture::default();
    ap_debug::set_sink(Some(Box::new(stderr.clone())));
    ap_server::debug::start(&h.state, Some(ap_debug::Level::Trace));
    assert_eq!(ap_debug::level(), ap_debug::Level::Trace);

    let wrong = h
        .post(
            "/api/c/real/session",
            &json!({"username": "elastic", "password": WRONG_PW}),
        )
        .await;
    if wrong.status == StatusCode::SERVICE_UNAVAILABLE {
        eprintln!("SKIPPED: localhost:{port} is not answering");
        ap_debug::disable();
        ap_debug::set_sink(None);
        return;
    }
    assert_eq!(
        wrong.status,
        StatusCode::UNAUTHORIZED,
        "{:?}",
        wrong.value()
    );
    let ok = h
        .post(
            "/api/c/real/session",
            &json!({"username": "elastic", "password": REAL_PW}),
        )
        .await;
    if ok.status == StatusCode::UNAUTHORIZED {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        ap_debug::disable();
        ap_debug::set_sink(None);
        return;
    }
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.value());
    let cluster_cookie = ok
        .set_cookies()
        .iter()
        .find_map(|c| {
            c.split(';')
                .next()?
                .split_once('=')
                .map(|(_, v)| v.to_owned())
        })
        .expect("cluster cookie");
    h.absorb(&ok);

    for path in [
        "/api/c/real/summary",
        "/api/c/real/indices?limit=10&sort=name",
        "/api/c/real/nodes",
        "/api/c/real/grid",
        "/api/c/real/overview",
        "/api/c/real/capabilities",
        "/api/c/real/cat/shards",
        "/api/c/real/settings",
        "/api/c/real/indices/no-such-index-real-canary",
    ] {
        h.get(path).await;
    }
    h.post(
        "/api/c/real/console",
        &json!({"method": "GET", "path": "/_cluster/health", "body": ""}),
    )
    .await;

    // The diagnostics endpoints work against a real cluster.
    let status = h.get("/api/debug").await;
    assert_eq!(status.status, StatusCode::OK, "{:?}", status.value());
    let bundle = h.get("/api/debug/bundle").await;
    assert_eq!(bundle.status, StatusCode::OK);
    let bundle_text = bundle.body_text();
    assert!(bundle_text.contains("\"server_events\""));

    let (server_lines, client_lines) = ap_debug::bundle_parts();
    let ring = format!("{}\n{}", server_lines.join("\n"), client_lines.join("\n"));
    let stderr_text = stderr.text();
    let status_text = status.body_text();
    // The run recorded real Elasticsearch calls: not passing on empty output.
    for needle in [
        "\"cat\":\"es\"",
        "\"ev\":\"call\"",
        "\"cat\":\"http\"",
        "/_cat/",
    ] {
        assert!(stderr_text.contains(needle), "stderr lacks {needle}");
        assert!(ring.contains(needle), "the ring buffer lacks {needle}");
    }
    let basic =
        |pw: &str| base64::engine::general_purpose::STANDARD.encode(format!("elastic:{pw}"));
    let canaries = [
        REAL_PW.to_owned(),
        WRONG_PW.to_owned(),
        cluster_cookie,
        basic(REAL_PW),
        basic(WRONG_PW),
        "Basic ".to_owned(),
    ];
    for (place, text) in [
        ("stderr", &stderr_text),
        ("the ring buffers", &ring),
        ("the bundle", &bundle_text),
        ("the status", &status_text),
    ] {
        for canary in &canaries {
            assert!(
                !text.contains(canary.as_str()),
                "{canary:?} leaked into {place}: {}",
                text.lines()
                    .find(|l| l.contains(canary.as_str()))
                    .unwrap_or("")
            );
        }
    }
    ap_debug::disable();
    ap_debug::set_sink(None);
}

#[tokio::test]
async fn debug_trace_on_elasticsearch_8_records_no_secret() {
    debug_trace_records_real_calls_and_no_secret(9201).await;
}

#[tokio::test]
async fn debug_trace_on_elasticsearch_9_records_no_secret() {
    debug_trace_records_real_calls_and_no_secret(9202).await;
}
