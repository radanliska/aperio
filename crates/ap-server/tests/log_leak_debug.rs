//! The extended debug mode never records a secret (ARCHITECTURE 5.26). A sibling of `log_leak.rs`
//! in its own test binary: the debug level is process-wide, and the rejected-cookie log line of
//! the middleware is throttled per process, which another test of `log_leak.rs` counts.

mod common;

use std::sync::{Arc, Mutex};

use ap_auth::{AuthError, AuthProvider, Credentials, Identity};
use async_trait::async_trait;
use axum::http::StatusCode;
use common::{Harness, config, state_with};
use serde_json::json;

/// Writer that collects everything it is given.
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

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Capture {
        self.clone()
    }
}

/// Accepts alice and bob with the canary password.
struct CanaryAuth;

const CANARY_PW: &str = "Canary-Pw-9c41e7!";
const WRONG_PW: &str = "Canary-Wrong-Pw-5d2f";
const BEARER: &str = "canary-bearer-8841aa6b3c";
const API_KEY: &str = "canary-apikey-77f0e1d2";
const STRAY_COOKIE: &str = "canary-cookie-31b9d0aa";
const QUERY_SECRET: &str = "canary-query-secret-4c0e";
const CLIENT_SECRET: &str = "canary-client-secret-b7e1";
const CONSOLE_BODY: &str = "canary-console-body-0f3d";

#[async_trait]
impl AuthProvider for CanaryAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Identity, AuthError> {
        if (c.username == "alice" || c.username == "bob") && c.password == CANARY_PW {
            Ok(Identity {
                username: c.username.clone(),
                groups: vec![],
            })
        } else {
            Err(AuthError::InvalidCredentials)
        }
    }
}

static DEBUG_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// With the debug mode at `trace` through logins, Elasticsearch calls and their errors, a cluster
/// account, a typed URL, the console, hostile headers and query strings, and the browser intake,
/// no secret appears in the stderr lines, the ring buffers, the bundle, or the normal log.
#[tokio::test]
async fn debug_mode_at_trace_never_records_a_secret() {
    use base64::Engine as _;
    let _guard = DEBUG_LOCK.lock().await;
    ap_debug::disable();
    let stderr = Capture::default();
    ap_debug::set_sink(Some(Box::new(stderr.clone())));
    let log = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(log.clone())
        .finish();
    let _tracing = tracing::subscriber::set_default(subscriber);

    let url = common::start_mock(40, 3, Some(("alice", CANARY_PW))).await;
    let extra =
        format!("[[clusters]]\nid = \"bs\"\nname = \"Basic\"\nurl = \"{url}\"\nauth = \"basic\"\n");
    let mut h = Harness::new(state_with(config(&url, &extra), Arc::new(CanaryAuth)));
    ap_server::debug::start(&h.state, Some(ap_debug::Level::Trace));
    assert_eq!(ap_debug::level(), ap_debug::Level::Trace);

    // Logins: a wrong password, a right one.
    let wrong = h.try_login("alice", WRONG_PW).await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    h.login("alice", CANARY_PW).await;
    let session_cookie = h.cookie.clone().unwrap();

    // Elasticsearch calls of every kind of screen.
    for path in [
        "/api/c/mock/summary",
        "/api/c/mock/indices?limit=10&sort=name",
        "/api/c/mock/nodes",
        "/api/c/mock/grid",
        "/api/c/mock/overview",
        "/api/c/mock/capabilities",
        "/api/c/mock/cat/shards",
        "/api/c/mock/settings",
        "/api/c/mock/indices/no-such-index-canary",
    ] {
        h.get(path).await;
    }
    // Hostile headers and query strings.
    let bearer = format!("Bearer {BEARER}");
    let stray =
        format!("ap_c_0123456789abcdef={STRAY_COOKIE}; ap_t_stray-tab-000000000-1={STRAY_COOKIE}");
    h.get_with(
        &format!("/api/c/mock/indices?api_key={API_KEY}&token={QUERY_SECRET}&password={QUERY_SECRET}&q={QUERY_SECRET}"),
        &[
            ("authorization", bearer.as_str()),
            ("x-api-key", API_KEY),
            ("cookie", stray.as_str()),
            ("proxy-authorization", bearer.as_str()),
        ],
    )
    .await;
    // A tampered session cookie.
    let tampered = format!("{}x", &session_cookie[..session_cookie.len() - 1]);
    let mut other = Harness::new(h.state.clone());
    other.cookie = Some(tampered.clone());
    other.get("/api/auth/me").await;

    // An Elasticsearch rejection: bob's account does not exist on the mock.
    let mut bob = Harness::new(h.state.clone());
    bob.login("bob", CANARY_PW).await;
    let rejected = bob.get("/api/c/mock/summary").await;
    assert_eq!(
        rejected.status,
        StatusCode::UNAUTHORIZED,
        "{:?}",
        rejected.value()
    );

    // A cluster with its own account: a wrong and a right sign-in.
    let wrong_account = h
        .post(
            "/api/c/bs/session",
            &json!({"username": "alice", "password": WRONG_PW}),
        )
        .await;
    assert_eq!(wrong_account.status, StatusCode::UNAUTHORIZED);
    let right_account = h
        .post(
            "/api/c/bs/session",
            &json!({"username": "alice", "password": CANARY_PW}),
        )
        .await;
    assert!(
        right_account.status.is_success(),
        "{:?}",
        right_account.value()
    );
    let cluster_cookie = right_account
        .set_cookies()
        .iter()
        .find_map(|c| {
            c.split(';')
                .next()?
                .split_once('=')
                .map(|(_, v)| v.to_owned())
        })
        .unwrap();
    h.absorb(&right_account);
    assert_eq!(h.get("/api/c/bs/summary").await.status, StatusCode::OK);

    // A typed URL: its token is a secret-like value that must not appear either.
    let connected = h
        .post(
            "/api/connect",
            &json!({"url": url, "insecure": false, "auth": "login"}),
        )
        .await;
    assert_eq!(connected.status, StatusCode::OK, "{:?}", connected.value());
    let token = connected.value()["cluster"].as_str().unwrap().to_owned();
    assert!(token.starts_with("m."));
    assert_eq!(
        h.get(&format!("/api/c/{token}/summary")).await.status,
        StatusCode::OK
    );

    // The console: a path with names and a body with a secret.
    h.post(
        "/api/c/mock/console",
        &json!({
            "method": "POST",
            "path": "/_security/user/alice/_password?api_key=canary-console-key",
            "body": format!("{{\"password\": \"{CONSOLE_BODY}\"}}"),
        }),
    )
    .await;

    // The browser intake, with secrets in places they must not be.
    let now = ap_debug::clock::now_ms();
    let posted = h
        .post(
            "/api/debug/client",
            &json!({"events": [
                {"t": now, "kind": "error", "data": {
                    "message": format!("boom password={CLIENT_SECRET} Authorization: Bearer {BEARER}"),
                    "password": CLIENT_SECRET,
                    "token": CLIENT_SECRET,
                }},
                {"t": now, "kind": "api", "data": {"path": format!("api/c/{token}/indices/*"), "status": 500}},
            ]}),
        )
        .await;
    assert_eq!(posted.status, StatusCode::OK, "{:?}", posted.value());

    // Everything that was recorded.
    let bundle = h.get("/api/debug/bundle").await;
    assert_eq!(bundle.status, StatusCode::OK);
    let bundle_text = bundle.body_text();
    let (server_lines, client_lines) = ap_debug::bundle_parts();
    let ring = format!("{}\n{}", server_lines.join("\n"), client_lines.join("\n"));
    let stderr_text = stderr.text();
    let log_text = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
    let status_text = h.get("/api/debug").await.body_text();

    // The capture saw what it should have: the test is not passing on empty output.
    for needle in [
        "\"cat\":\"auth\"",
        "\"outcome\":\"invalid\"",
        "\"outcome\":\"ok\"",
        "\"cat\":\"es\"",
        "\"ev\":\"call\"",
        "/_cat/indices",
        "\"cat\":\"http\"",
        "\"cat\":\"snapshot\"",
        "\"status\":401",
    ] {
        assert!(stderr_text.contains(needle), "stderr lacks {needle}");
        assert!(ring.contains(needle), "the ring buffer lacks {needle}");
    }
    assert!(
        bundle_text.contains("\"server_events\"") && bundle_text.contains("\"browser_events\"")
    );
    assert!(client_lines.len() == 2, "{client_lines:?}");

    let basic = |user: &str, pw: &str| {
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pw}"))
    };
    let canaries = [
        CANARY_PW.to_owned(),
        WRONG_PW.to_owned(),
        session_cookie.clone(),
        tampered,
        cluster_cookie,
        BEARER.to_owned(),
        API_KEY.to_owned(),
        STRAY_COOKIE.to_owned(),
        QUERY_SECRET.to_owned(),
        CLIENT_SECRET.to_owned(),
        CONSOLE_BODY.to_owned(),
        "canary-console-key".to_owned(),
        token.clone(),
        token.trim_start_matches("m.").to_owned(),
        basic("alice", CANARY_PW),
        basic("bob", CANARY_PW),
        basic("alice", WRONG_PW),
        url.trim_start_matches("http://").to_owned(),
    ];
    for (place, text) in [
        ("stderr", &stderr_text),
        ("the ring buffers", &ring),
        ("the bundle", &bundle_text),
        ("the status", &status_text),
        ("the normal log", &log_text),
    ] {
        for canary in &canaries {
            // The mock Elasticsearch of this test runs in the same process and logs its own
            // requests (the console path and query it was sent, the address it listens on).
            if place == "the normal log"
                && (canary == "canary-console-key" || url.contains(canary.as_str()))
            {
                continue;
            }
            assert!(
                !text.contains(canary.as_str()),
                "{canary:?} leaked into {place}: {}",
                text.lines()
                    .find(|l| l.contains(canary.as_str()))
                    .unwrap_or("")
            );
        }
    }
    // An index name is not a secret, but the shape of a request never holds one: only
    // Elasticsearch's own (truncated) error reason may quote it.
    for line in stderr_text.lines() {
        let mut event: serde_json::Value = serde_json::from_str(line).unwrap();
        for quoted in ["reason", "message", "error_message", "error"] {
            event.as_object_mut().unwrap().remove(quoted);
        }
        assert!(
            !event.to_string().contains("no-such-index-canary"),
            "{line}"
        );
    }
    ap_debug::disable();
    ap_debug::set_sink(None);
}
