//! The extended debug mode through the API (ARCHITECTURE 5.26): the status and toggle endpoints
//! (session, CSRF, `allow_runtime_toggle`, auto-off), what a request, an Elasticsearch call, and a
//! snapshot refresh leave in the ring buffer, the bundle, the ring bound, and the browser intake.
//!
//! The debug level is process-wide, so the tests of this file take turns (`LOCK`) and reset it.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use common::{Harness, config, start_mock, state_with};
use serde_json::{Value, json};

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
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

struct Setup {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    h: Harness,
    stderr: Capture,
    url: String,
}

impl Drop for Setup {
    fn drop(&mut self) {
        ap_debug::disable();
        ap_debug::set_sink(None);
    }
}

async fn setup(extra: &str) -> Setup {
    let guard = LOCK.lock().await;
    ap_debug::disable();
    let stderr = Capture::default();
    ap_debug::set_sink(Some(Box::new(stderr.clone())));
    let url = start_mock(60, 4, None).await;
    let mut h = Harness::new(state_with(
        config(&url, extra),
        Arc::new(ap_server::devauth::DevAuthProvider),
    ));
    h.login("alice", "pw").await;
    Setup {
        _guard: guard,
        h,
        stderr,
        url,
    }
}

async fn switch(s: &Setup, enabled: bool, level: Option<&str>) -> common::Resp {
    s.h.put("/api/debug", &json!({"enabled": enabled, "level": level}))
        .await
}

fn events<'a>(bundle: &'a Value, cat: &str, ev: &str) -> Vec<&'a Value> {
    bundle["server_events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["cat"] == cat && e["ev"] == ev)
        .collect()
}

#[tokio::test]
async fn the_endpoints_need_the_session_and_the_csrf_header() {
    let s = setup("").await;
    let anon = Harness::new(s.h.state.clone());
    assert_eq!(
        anon.get("/api/debug").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        anon.get("/api/debug/bundle").await.status,
        StatusCode::UNAUTHORIZED
    );
    let r = anon
        .put("/api/debug", &json!({"enabled": true, "level": null}))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(
        !ap_debug::on(),
        "an unauthenticated request must not switch it on"
    );
    let r = anon.post("/api/debug/client", &json!({"events": []})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // With the session but without the CSRF header a write is refused.
    let cookie = format!("ap_session={}", s.h.cookie.clone().unwrap());
    for (method, path) in [
        (axum::http::Method::PUT, "/api/debug"),
        (axum::http::Method::POST, "/api/debug/client"),
    ] {
        let r =
            s.h.raw(
                method,
                path,
                Some(br#"{"enabled":true,"level":null,"events":[]}"#.to_vec()),
                &[("cookie", &cookie), ("content-type", "application/json")],
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert!(!ap_debug::on());

    let status = s.h.get("/api/debug").await;
    assert_eq!(status.status, StatusCode::OK);
    let v = status.value();
    assert_eq!(v["enabled"], false);
    assert_eq!(v["level"], "off");
    assert_eq!(v["configured_level"], "debug");
    assert_eq!(v["allow_runtime_toggle"], true);
    assert_eq!(v["auto_off_minutes"], 30);
    assert_eq!(v["buffer_mb"], 8);
    assert!(
        status.header("x-aperio-debug").is_none(),
        "no header while off"
    );
}

#[tokio::test]
async fn switching_on_records_requests_and_the_bundle_holds_them() {
    let s = setup("").await;
    let on = switch(&s, true, Some("debug")).await;
    assert_eq!(on.status, StatusCode::OK, "{:?}", on.value());
    assert_eq!(on.value()["enabled"], true);
    assert_eq!(on.value()["level"], "debug");
    assert!(on.value()["remaining_seconds"].as_u64().unwrap() > 1700);
    assert_eq!(on.header("x-aperio-debug"), Some("debug"));

    s.h.get("/api/c/mock/summary").await;
    let r =
        s.h.get("/api/c/mock/indices?q=secret-name-probe&limit=5&sort=name&api_key=sk-probe")
            .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.header("x-aperio-debug"), Some("debug"));
    s.h.get("/api/c/mock/nodes").await;
    let missing = s.h.get("/api/nosuchroute").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    let bundle = s.h.get("/api/debug/bundle").await;
    assert_eq!(bundle.status, StatusCode::OK);
    assert!(
        bundle
            .header("content-disposition")
            .is_some_and(|v| v.starts_with("attachment; filename=\"aperio-diagnostics-"))
    );
    let b = bundle.value();
    for section in [
        "schema",
        "build",
        "process",
        "debug",
        "config",
        "clusters",
        "summary",
        "server_events",
        "browser_events",
        "notes",
    ] {
        assert!(b.get(section).is_some(), "missing section {section}");
    }
    assert_eq!(b["build"]["name"], "aperio");
    assert_eq!(b["debug"]["enabled"], true);

    // The request with its route template, the safe query values, and no search text or key.
    let window = events(&b, "http", "request")
        .into_iter()
        .find(|e| e["route"] == "/c/{c}/indices")
        .expect("the indices request");
    assert_eq!(window["status"], 200);
    assert_eq!(window["method"], "GET");
    assert_eq!(window["cluster"], "mock");
    assert_eq!(window["user"], "alice");
    assert!(window["rid"].as_str().is_some_and(|r| !r.is_empty()));
    assert!(window["ms"].as_f64().is_some());
    assert!(window["resp_bytes"].as_u64().unwrap() > 0);
    let query = window["query"].as_str().unwrap();
    assert!(
        query.contains("limit=5") && query.contains("sort=name"),
        "{query}"
    );
    assert!(query.contains("q=<17 chars>"), "{query}");
    assert!(
        !query.contains("api_key") && !query.contains("sk-probe"),
        "{query}"
    );
    assert_eq!(
        (window["rows"].as_u64(), window["total"].as_u64()),
        (Some(0), Some(60))
    );
    assert!(window["cache"].is_string());
    assert!(
        events(&b, "http", "request")
            .iter()
            .any(|e| e["route"] == "(unmatched)" && e["status"] == 404)
    );

    // The first request refreshed the snapshot: Elasticsearch calls, phases, the refresh.
    let calls = events(&b, "es", "call");
    let indices_call = calls
        .iter()
        .find(|e| e["path"] == "/_cat/indices")
        .expect("the _cat/indices call");
    assert_eq!(indices_call["status"], 200);
    assert_eq!(indices_call["method"], "GET");
    assert!(indices_call["inflight"].as_u64().unwrap() >= 1);
    assert_eq!(indices_call["max_inflight"], 4);
    assert_eq!(indices_call["tls"], false);
    assert_eq!(indices_call["retries"], 0);
    assert!(indices_call["permit_wait_ms"].is_number() && indices_call["resp_bytes"].is_number());
    assert!(
        indices_call["query"]
            .as_str()
            .unwrap()
            .contains("format=json")
    );
    let sources = events(&b, "snapshot", "source");
    let rows = |name: &str| {
        sources
            .iter()
            .find(|e| e["source"] == name && e["ok"] == true)
            .map(|e| e["rows"].as_u64().unwrap())
    };
    assert_eq!(rows("indices"), Some(60));
    assert_eq!(rows("nodes"), Some(4));
    assert!(sources.iter().any(|e| e["source"] == "attrs"));
    assert_eq!(events(&b, "snapshot", "refresh")[0]["ok"], true);
    assert_eq!(events(&b, "snapshot", "assembled")[0]["indices"], 60);
    assert!(
        events(&b, "http", "request")
            .iter()
            .any(|e| e["route"] == "/c/{c}/nodes" && e["cache"] == "hit")
    );

    // Summary, clusters, and the redacted configuration.
    assert_eq!(b["summary"]["routes"]["GET /c/{c}/indices"]["count"], 1);
    assert_eq!(
        b["summary"]["errors_by_route"]["GET (unmatched)"]["errors"],
        1
    );
    assert!(
        b["summary"]["es_endpoints"]["GET /_cat/shards"]["count"]
            .as_u64()
            .unwrap()
            >= 1
    );
    let mock = b["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["cluster"] == "mock")
        .expect("cluster entry");
    assert_eq!(mock["snapshot"]["es_version"], "8.15.0");
    assert_eq!(mock["snapshot"]["indices"], 60);
    assert_eq!(b["config"]["clusters"][0]["id"], "mock");
    assert!(
        b["config"]["clusters"][0]["host_id"]
            .as_str()
            .unwrap()
            .starts_with("host-")
    );
    let text = bundle.body_text();
    let host_port = s.url.trim_start_matches("http://");
    assert!(
        !text.contains(host_port),
        "the cluster address leaked into the bundle"
    );
    assert!(!text.contains("secret-name-probe") && !text.contains("sk-probe"));

    // The same events went to the stderr sink, one JSON object per line.
    let stderr = s.stderr.text();
    assert!(stderr.lines().count() >= b["server_events"].as_array().unwrap().len().min(10));
    for line in stderr.lines() {
        let v: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert!(v["ts"].is_string() && v["lvl"].is_string() && v["cat"].is_string());
    }
    assert!(stderr.contains("\"ev\":\"enabled\"") && stderr.contains("\"cat\":\"es\""));

    // Off: the header goes, the buffers are dropped.
    let off = switch(&s, false, None).await;
    assert_eq!(off.value()["enabled"], false);
    assert_eq!(off.value()["buffer_events"], 0);
    assert!(off.header("x-aperio-debug").is_none());
    let after = s.h.get("/api/c/mock/summary").await;
    assert!(after.header("x-aperio-debug").is_none());
    let b = s.h.get("/api/debug/bundle").await.value();
    assert!(b["server_events"].as_array().unwrap().is_empty());
    assert!(b["notes"].to_string().contains("debug mode is off"));
}

#[tokio::test]
async fn trace_adds_the_header_names_and_stream_messages() {
    let s = setup("").await;
    switch(&s, true, Some("trace")).await;
    s.h.get_with(
        "/api/c/mock/summary",
        &[("if-none-match", "\"x\""), ("x-probe", "v")],
    )
    .await;
    let b = s.h.get("/api/debug/bundle").await.value();
    let summary = events(&b, "http", "request")
        .into_iter()
        .find(|e| e["route"] == "/c/{c}/summary")
        .unwrap();
    let names = summary["request"]["header_names"].to_string();
    assert!(
        names.contains("x-probe") && names.contains("if-none-match"),
        "{names}"
    );
    assert!(
        !names.contains("\"v\""),
        "header values must never be recorded"
    );
    assert_eq!(summary["request"]["if_none_match"], true);
    assert_eq!(summary["request"]["app_session_sent"], true);
    // The debug level shows no such detail.
    switch(&s, true, Some("debug")).await;
    s.h.get("/api/c/mock/nodes").await;
    let b = s.h.get("/api/debug/bundle").await.value();
    let nodes = events(&b, "http", "request")
        .into_iter()
        .rfind(|e| e["route"] == "/c/{c}/nodes")
        .unwrap();
    assert!(nodes.get("request").is_none());
}

#[tokio::test]
async fn levels_are_validated() {
    let s = setup("").await;
    assert_eq!(
        switch(&s, true, Some("off")).await.status,
        StatusCode::BAD_REQUEST
    );
    assert!(!ap_debug::on());
    let r =
        s.h.put("/api/debug", &json!({"enabled": true, "level": "loud"}))
            .await;
    assert!(r.status.is_client_error() && !ap_debug::on());
    // No level: the configured one.
    let r = switch(&s, true, None).await;
    assert_eq!(r.value()["level"], "debug");
    assert_eq!(
        switch(&s, true, Some("trace")).await.value()["level"],
        "trace"
    );
    assert_eq!(switch(&s, false, None).await.value()["enabled"], false);
    // Switching off twice is fine.
    assert_eq!(switch(&s, false, None).await.status, StatusCode::OK);
}

#[tokio::test]
async fn the_configured_level_is_the_default_of_a_switch_on() {
    let s = setup("[debug]\nlevel = \"trace\"\n").await;
    assert_eq!(
        s.h.get("/api/debug").await.value()["configured_level"],
        "trace"
    );
    assert_eq!(switch(&s, true, None).await.value()["level"], "trace");
}

#[tokio::test]
async fn the_runtime_toggle_can_be_forbidden() {
    let s = setup("[debug]\nallow_runtime_toggle = false\n").await;
    let r = switch(&s, true, Some("debug")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.error_kind(), "forbidden");
    assert!(
        r.value()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("allow_runtime_toggle")
    );
    assert!(!ap_debug::on());
    let status = s.h.get("/api/debug").await.value();
    assert_eq!(status["allow_runtime_toggle"], false);
    assert_eq!(status["enabled"], false);

    // The start (config, flag, or variable) still decides; the toggle then refuses to turn it off.
    ap_server::debug::start(&s.h.state, Some(ap_debug::Level::Debug));
    assert_eq!(s.h.get("/api/debug").await.value()["enabled"], true);
    assert_eq!(switch(&s, false, None).await.status, StatusCode::FORBIDDEN);
    assert!(ap_debug::on());
    assert_eq!(s.h.get("/api/debug/bundle").await.status, StatusCode::OK);
}

#[tokio::test]
async fn config_and_start_switches_do_not_expire_but_runtime_ones_do() {
    let s = setup("[debug]\nenabled = true\nlevel = \"trace\"\n").await;
    s.h.state
        .debug
        .set_auto_off_override(Some(Duration::from_millis(250)));
    ap_server::debug::start(&s.h.state, None);
    assert_eq!(
        ap_debug::level(),
        ap_debug::Level::Trace,
        "debug.enabled and debug.level"
    );
    let status = s.h.get("/api/debug").await.value();
    assert_eq!(status["enabled"], true);
    assert!(
        status["remaining_seconds"].is_null(),
        "a start switch-on has no deadline"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(ap_debug::on());

    // A run-time switch-on does: the timer and the lazy check both end it.
    let r = switch(&s, true, Some("debug")).await;
    assert!(r.value()["remaining_seconds"].is_number());
    assert!(ap_debug::on());
    tokio::time::sleep(Duration::from_millis(600)).await;
    let status = s.h.get("/api/debug").await.value();
    assert_eq!(status["enabled"], false, "{status}");
    assert_eq!(status["buffer_events"], 0);
    assert!(!ap_debug::on());
    // A start-level switch-off wins over the file.
    ap_server::debug::start(&s.h.state, Some(ap_debug::Level::Off));
    assert!(!ap_debug::on());
}

#[tokio::test]
async fn the_ring_buffer_is_bounded_and_dropped_when_it_goes_off() {
    let s = setup("[debug]\nbuffer_mb = 1\n").await;
    switch(&s, true, Some("debug")).await;
    for i in 0..30_000u64 {
        ap_debug::emit(ap_debug::Level::Debug, "test", "fill", |f| {
            f.u("i", i).str("pad", &"x".repeat(150));
        });
    }
    let status = s.h.get("/api/debug").await.value();
    assert!(
        status["buffer_bytes"].as_u64().unwrap() <= 1024 * 1024,
        "{status}"
    );
    assert!(
        status["dropped_events"].as_u64().unwrap() > 1000,
        "{status}"
    );
    assert!(status["buffer_events"].as_u64().unwrap() > 1000);
    // The newest events are the ones kept.
    let b = s.h.get("/api/debug/bundle").await.value();
    let last = b["server_events"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|e| e["cat"] == "test")
        .unwrap();
    assert_eq!(last["i"], 29_999);
    assert!(b["notes"].to_string().contains("ring buffer is full"));
    switch(&s, false, None).await;
    let status = s.h.get("/api/debug").await.value();
    assert_eq!(
        (
            status["buffer_bytes"].as_u64(),
            status["dropped_events"].as_u64()
        ),
        (Some(0), Some(0))
    );
}

#[tokio::test]
async fn browser_events_are_stored_redacted_and_limited() {
    let s = setup("").await;
    // Off: nothing is kept.
    let r =
        s.h.post(
            "/api/debug/client",
            &json!({"events": [{"t": 1, "kind": "api", "data": {}}]}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value(), json!({"accepted": 0, "dropped": 0}));

    switch(&s, true, Some("debug")).await;
    let now = ap_debug::clock::now_ms();
    let r = s
        .h
        .post(
            "/api/debug/client",
            &json!({"events": [
                {"t": now, "kind": "api", "data": {"method": "GET", "path": "api/c/mock/indices/*", "status": 200, "ms": 12.5}},
                {"t": now, "kind": "error", "data": {
                    "message": "failed password=Canary-Pw-1 and Authorization: Basic Q2FuYXJ5LUJhc2ljLTE=",
                    "password": "Canary-Pw-2",
                    "nested": {"token": "Canary-Tok-3"},
                    "long": "z".repeat(5000),
                }},
                {"t": now, "kind": "bogus", "data": {}},
                {"t": now, "kind": "route", "data": {"name": "cluster", "tab": "indices"}},
            ]}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value(), json!({"accepted": 3, "dropped": 1}));
    assert_eq!(r.header("x-aperio-debug"), Some("debug"));
    let status = s.h.get("/api/debug").await.value();
    assert_eq!(status["browser_events"], 3);

    let bundle = s.h.get("/api/debug/bundle").await;
    let b = bundle.value();
    let browser = b["browser_events"].as_array().unwrap();
    assert_eq!(browser.len(), 3);
    assert!(
        browser
            .iter()
            .any(|e| e["kind"] == "api" && e["data"]["status"] == 200 && e["user"] == "alice")
    );
    let text = bundle.body_text();
    for canary in [
        "Canary-Pw-1",
        "Canary-Pw-2",
        "Canary-Tok-3",
        "Q2FuYXJ5LUJhc2ljLTE",
    ] {
        assert!(!text.contains(canary), "{canary} leaked");
    }
    let error = browser.iter().find(|e| e["kind"] == "error").unwrap();
    assert!(error["data"]["long"].as_str().unwrap().len() < 400);
    assert_eq!(error["data"]["password"], "[redacted]");

    // Too many events in one batch.
    let many: Vec<Value> = (0..101)
        .map(|_| json!({"t": now, "kind": "api", "data": {}}))
        .collect();
    let r =
        s.h.post("/api/debug/client", &json!({"events": many}))
            .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // A body over the limit.
    let big = json!({"events": [{"t": now, "kind": "api", "data": {"a": "x".repeat(70_000)}}]});
    let r = s.h.post("/api/debug/client", &big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    // The rate limit: a burst, then 429.
    let mut limited = 0;
    for _ in 0..30 {
        let r =
            s.h.post(
                "/api/debug/client",
                &json!({"events": [{"t": now, "kind": "route", "data": {}}]}),
            )
            .await;
        if r.status == StatusCode::TOO_MANY_REQUESTS {
            limited += 1;
            assert!(r.header("retry-after").is_some());
        }
    }
    assert!(limited >= 10, "{limited}");
}

#[tokio::test]
async fn failures_are_counted_per_route_and_endpoint() {
    let s = setup("").await;
    switch(&s, true, Some("debug")).await;
    s.h.get("/api/c/mock/summary").await;
    // A detail request for an index that does not exist: Elasticsearch answers 404 for sections.
    let r = s.h.get("/api/c/mock/indices/no-such-index-here").await;
    let _ = r;
    let bad = s.h.get("/api/c/mock/indices?sort=nonsense").await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let b = s.h.get("/api/debug/bundle").await.value();
    let route = &b["summary"]["errors_by_route"]["GET /c/{c}/indices"];
    assert_eq!(route["errors"], 1, "{}", b["summary"]["errors_by_route"]);
    assert_eq!(route["error_outcomes"]["400"], 1);
    let failed = events(&b, "http", "request")
        .into_iter()
        .find(|e| e["status"] == 400)
        .unwrap();
    assert_eq!(failed["error_kind"], "bad_request");
    assert!(failed["error_message"].as_str().unwrap().contains("sort"));
}

#[tokio::test]
async fn connection_failures_are_categorized() {
    let s = setup("").await;
    // A cluster that nothing listens on.
    let dead = Harness::new(common::state_with(
        config("http://127.0.0.1:1", ""),
        Arc::new(ap_server::devauth::DevAuthProvider),
    ));
    let mut dead = dead;
    dead.login("alice", "pw").await;
    switch(&s, true, Some("debug")).await;
    let r = dead.get("/api/c/mock/summary").await;
    assert!(r.status.is_server_error(), "{:?}", r.status);
    let b = s.h.get("/api/debug/bundle").await.value();
    let call = events(&b, "es", "call")
        .into_iter()
        .find(|e| e["error"].is_string())
        .expect("a failed call");
    assert_eq!(call["status"], 0);
    assert!(
        matches!(call["error"].as_str().unwrap(), "refused" | "connect"),
        "{call}"
    );
    assert!(
        b["summary"]["errors_by_es_endpoint"]
            .as_object()
            .unwrap()
            .keys()
            .any(|k| k.contains("/_cat/"))
    );
    assert_eq!(
        events(&b, "snapshot", "refresh").last().unwrap()["ok"],
        false
    );
}
