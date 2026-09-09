//! The REST console endpoint (ARCHITECTURE 5.17): every safety rule is a table of cases. Two
//! upstreams are used: a recording one (what exactly arrived, and nothing for a refused request)
//! and the mock ES (sizes, delays, statuses, real cluster behavior).

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use common::{Harness, Resp, start_mock, start_mock_state};
use serde_json::{Value, json};

/// What the recording upstream saw of one request.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    /// Path and query exactly as received.
    target: String,
    content_type: Option<String>,
    authorization: Option<String>,
    body: String,
}

/// A recording upstream: it answers `200 {"ok":true}`, except a path ending in `/redirect`
/// (302 to the second recorder), `/headers` (a mix of headers), or `/status/NNN`.
struct Upstream {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Upstream {
    async fn start() -> Self {
        Self::start_with_prefix("", None).await
    }

    /// `prefix` is the path the cluster URL carries (`/es`); the recorder answers any path, so the
    /// URL it records shows whether the prefix was kept.
    async fn start_with_prefix(prefix: &str, redirect_to: Option<String>) -> Self {
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let log = seen.clone();
        let handler = move |req: axum::extract::Request| {
            let log = log.clone();
            let redirect_to = redirect_to.clone();
            async move {
                let (parts, body) = req.into_parts();
                let bytes = axum::body::to_bytes(body, 64 << 20)
                    .await
                    .unwrap_or_default();
                let uri = parts.uri.clone();
                let target = uri
                    .path_and_query()
                    .map(|p| p.as_str().to_owned())
                    .unwrap_or_default();
                let header = |name: &str| {
                    parts
                        .headers
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned)
                };
                log.lock().unwrap().push(Seen {
                    method: parts.method.to_string(),
                    target: target.clone(),
                    content_type: header("content-type"),
                    authorization: header("authorization"),
                    body: String::from_utf8_lossy(&bytes).into_owned(),
                });
                let path = parts.uri.path();
                let mut resp = Response::new(Body::from("{\"ok\":true}"));
                let headers = resp.headers_mut();
                headers.insert("content-type", HeaderValue::from_static("application/json"));
                if path.ends_with("/redirect") {
                    *resp.status_mut() = StatusCode::FOUND;
                    let to = redirect_to
                        .clone()
                        .unwrap_or_else(|| "http://127.0.0.1:1/".into());
                    resp.headers_mut()
                        .insert("location", HeaderValue::from_str(&to).unwrap());
                } else if path.ends_with("/headers") {
                    let h = resp.headers_mut();
                    h.append("set-cookie", HeaderValue::from_static("session=secret"));
                    h.append("x-secret", HeaderValue::from_static("hidden"));
                    h.append(
                        "x-elastic-product",
                        HeaderValue::from_static("Elasticsearch"),
                    );
                    h.append("warning", HeaderValue::from_static("299 ES \"first\""));
                    h.append("warning", HeaderValue::from_static("299 ES \"second\""));
                    h.append(
                        "www-authenticate",
                        HeaderValue::from_static("Basic realm=x"),
                    );
                    h.append("allow", HeaderValue::from_static("GET, HEAD"));
                } else if let Some(code) = path.rsplit_once("/status/").map(|(_, c)| c) {
                    *resp.status_mut() = code.parse().unwrap_or(StatusCode::OK);
                }
                resp
            }
        };
        let app = Router::new().fallback(handler);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}{prefix}"),
            seen,
        }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

async fn harness_for(url: &str, extra: &str) -> Harness {
    let mut h = Harness::dev(url, extra);
    h.login("alice", "pw").await;
    h
}

async fn send(h: &Harness, request: Value) -> Resp {
    h.post("/api/c/mock/console", &request).await
}

fn get(path: &str) -> Value {
    json!({"method": "GET", "path": path})
}

fn error_kind(r: &Resp) -> String {
    r.value()["error"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

// ---------------------------------------------------------------------------- the path rules

#[tokio::test]
async fn refused_paths_are_400_and_never_reach_the_cluster() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    let long = format!("/{}", "a".repeat(8 * 1024));
    let table: Vec<String> = [
        "",
        "_cat/indices",
        "http://evil.example/",
        "https://evil.example/_cat",
        "//evil.example/x",
        "///x",
        "/\\evil.example",
        "/a\\b",
        "/user@evil.example/x",
        "/@evil",
        "/a b",
        "/a\tb",
        "/a\nb",
        "/a\r\nHost: evil",
        "/a\0b",
        "/_search#frag",
        "/_search?q=a#b",
        "/..",
        "/.",
        "/a/../b",
        "/a/./b",
        "/a/..",
        "/%2e%2e/x",
        "/%2E%2E/x",
        "/.%2e/x",
        "/%2e./x",
        "/%252e%252e/x",
        "/a%2fb",
        "/a%2Fb",
        "/%2f%2fevil.example",
        "/a%5cb",
        "/a%5Cb",
        "/a%00b",
        "/a%0d%0ab",
        "/x?q=%00",
        "/a%zz",
        "/a%",
        "/\u{17e}",
        "/a\u{a0}b",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain([long])
    .collect();
    for path in &table {
        for method in ["GET", "POST"] {
            let r = send(&h, json!({"method": method, "path": path, "body": "{}"})).await;
            let shown: String = path.chars().take(40).collect();
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{method} {shown:?}");
            assert_eq!(error_kind(&r), "bad_request", "{shown:?}");
        }
    }
    assert_eq!(up.count(), 0, "a refused request reached the cluster");
}

#[tokio::test]
async fn accepted_paths_arrive_exactly_as_typed() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    let paths = [
        "/",
        "/_cluster/health",
        "/_cat/indices?v",
        "/_cat/indices?v&h=index,docs.count&format=json",
        "/logs-2026.11.05/_search?q=user:alice@example.com",
        "/idx/_doc/a%40b.com",
        "/idx/_doc/100%25",
        "/idx/_doc/a%20b",
        "/idx/_search?size=0&q=a%2Fb",
        "/..hidden/x",
        "/a..b/c",
        "/.kibana/_search",
        "/a//b",
        "/trailing/",
        "/_search?pretty&filter_path=hits.hits._id,-took",
        "/_search?q=a?b",
        "/_cat/indices/%2A",
    ];
    for path in paths {
        let r = send(&h, get(path)).await;
        assert_eq!(r.status, StatusCode::OK, "{path}: {:?}", r.value());
        assert_eq!(r.value()["status"], 200, "{path}");
    }
    let seen: Vec<String> = up.seen().into_iter().map(|s| s.target).collect();
    assert_eq!(
        seen, paths,
        "the cluster saw a different path than the user typed"
    );
}

#[tokio::test]
async fn the_path_is_appended_to_the_base_url_path_prefix() {
    let up = Upstream::start_with_prefix("/es-prefix", None).await;
    let h = harness_for(&format!("{}/", up.url), "").await;
    for (path, arrives) in [
        ("/_cat/indices?v", "/es-prefix/_cat/indices?v"),
        ("/", "/es-prefix/"),
        ("/a/b", "/es-prefix/a/b"),
    ] {
        let r = send(&h, get(path)).await;
        assert_eq!(r.value()["status"], 200, "{path}: {:?}", r.value());
        assert_eq!(up.seen().last().unwrap().target, arrives);
    }
    // A prefix cannot be left by any path: the dot segments are refused, so there is no way to
    // reach the recorder's root through the prefix.
    let r = send(&h, get("/../other")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn redirects_are_reported_and_never_followed() {
    let target = Upstream::start().await;
    let up = Upstream::start_with_prefix("", Some(format!("{}/followed", target.url))).await;
    let h = harness_for(&up.url, "").await;
    let r = send(&h, get("/redirect")).await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.value();
    assert_eq!(v["status"], 302);
    assert!(
        v["headers"]["location"]
            .as_str()
            .unwrap()
            .ends_with("/followed")
    );
    assert_eq!(up.count(), 1);
    assert_eq!(target.count(), 0, "the redirect was followed");
}

// ---------------------------------------------------------------------------- the method rules

#[tokio::test]
async fn methods_are_an_allowlist_in_any_case() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    for (typed, sent) in [
        ("get", "GET"),
        ("GET", "GET"),
        ("Post", "POST"),
        ("put", "PUT"),
        ("head", "HEAD"),
    ] {
        let r = send(&h, json!({"method": typed, "path": "/x"})).await;
        assert_eq!(r.status, StatusCode::OK, "{typed}");
        assert_eq!(up.seen().last().unwrap().method, sent);
    }
    // DELETE is allowed, but only with the confirmation.
    let r = send(
        &h,
        json!({"method": "delete", "path": "/x", "confirmed": true}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(up.seen().last().unwrap().method, "DELETE");
    let before = up.count();
    for bad in [
        "PATCH", "OPTIONS", "TRACE", "CONNECT", "", "GET /x", "G\u{c9}T", "*",
    ] {
        let r = send(&h, json!({"method": bad, "path": "/x"})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    assert_eq!(up.count(), before);
    // A body that is not a request object at all.
    for body in [
        json!({}),
        json!({"path": "/x"}),
        json!({"method": 1, "path": "/x"}),
        json!([]),
    ] {
        let r = send(&h, body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(up.count(), before);
}

// ---------------------------------------------------------------------------- confirmation

#[tokio::test]
async fn delete_and_delete_by_query_need_confirmed_true() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    let table = [
        ("DELETE", "/logs-1", None),
        ("delete", "/_cat", None),
        (
            "POST",
            "/logs-1/_delete_by_query",
            Some("{\"query\":{\"match_all\":{}}}"),
        ),
        ("GET", "/logs-1/_delete_by_query", None),
        ("PUT", "/_delete_by_query", None),
        (
            "POST",
            "/a,b/_delete_by_query/?conflicts=proceed",
            Some("{}"),
        ),
        ("POST", "/logs-1/_DELETE_BY_QUERY", Some("{}")),
    ];
    for (method, path, body) in table {
        for confirmed in [None, Some(false)] {
            let mut req = json!({"method": method, "path": path});
            if let Some(b) = body {
                req["body"] = json!(b);
            }
            if let Some(c) = confirmed {
                req["confirmed"] = json!(c);
            }
            let r = send(&h, req).await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{method} {path}");
            assert_eq!(error_kind(&r), "confirmation_required", "{method} {path}");
        }
    }
    assert_eq!(up.count(), 0);
    for (method, path, body) in table {
        let mut req = json!({"method": method, "path": path, "confirmed": true});
        if let Some(b) = body {
            req["body"] = json!(b);
        }
        let r = send(&h, req).await;
        assert_eq!(r.status, StatusCode::OK, "{method} {path}");
    }
    assert_eq!(up.count(), table.len());
}

#[tokio::test]
async fn nothing_else_is_confirmed() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    let table = [
        ("POST", "/logs-1/_update_by_query"),
        ("POST", "/logs-1/_close"),
        ("POST", "/logs-1/_forcemerge"),
        ("PUT", "/_cluster/settings"),
        ("POST", "/_cluster/reroute"),
        ("GET", "/_search?x=_delete_by_query"),
        ("GET", "/my_delete_by_query_idx/_search"),
        ("HEAD", "/logs-1"),
    ];
    for (method, path) in table {
        let r = send(&h, json!({"method": method, "path": path})).await;
        assert_eq!(r.status, StatusCode::OK, "{method} {path}");
    }
    assert_eq!(up.count(), table.len());
}

#[tokio::test]
async fn a_confirmed_delete_removes_the_index_and_the_lists_follow_at_once() {
    let (url, mock) = start_mock_state(60, 4, None).await;
    let h = harness_for(&url, "").await;
    let first = h.get("/api/c/mock/indices?limit=1").await.value()["rows"][0]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    async fn listed(h: &Harness, name: &str) -> u64 {
        let path = format!("/api/c/mock/indices?q={name}&limit=5");
        h.get(&path).await.value()["matched"].as_u64().unwrap()
    }
    assert!(listed(&h, &first).await >= 1);
    let r = send(&h, json!({"method": "DELETE", "path": format!("/{first}")})).await;
    assert_eq!(error_kind(&r), "confirmation_required");
    assert!(listed(&h, &first).await >= 1);
    let r = send(
        &h,
        json!({"method": "DELETE", "path": format!("/{first}"), "confirmed": true}),
    )
    .await;
    assert_eq!(r.value()["status"], 200, "{:?}", r.value());
    assert_eq!(
        listed(&h, &first).await,
        0,
        "the cached list still shows the index"
    );
    assert!(
        mock.faults()
            .write_requests()
            .iter()
            .any(|l| l == &format!("DELETE /{first}")),
        "{:?}",
        mock.faults().write_requests()
    );
}

// ---------------------------------------------------------------------------- bodies

#[tokio::test]
async fn bodies_get_the_right_media_type_and_a_final_newline_for_ndjson() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    let bulk = "{\"index\":{\"_id\":\"1\"}}\n{\"a\":1}";
    let r = send(
        &h,
        json!({"method": "POST", "path": "/idx/_bulk?refresh=true", "body": bulk}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let seen = up.seen().pop().unwrap();
    assert_eq!(seen.content_type.as_deref(), Some("application/x-ndjson"));
    assert_eq!(seen.body, format!("{bulk}\n"));
    for path in [
        "/_bulk",
        "/_msearch",
        "/idx/_msearch",
        "/idx/_msearch/template",
    ] {
        send(
            &h,
            json!({"method": "POST", "path": path, "body": "{}\n{}\n"}),
        )
        .await;
        let seen = up.seen().pop().unwrap();
        assert_eq!(
            seen.content_type.as_deref(),
            Some("application/x-ndjson"),
            "{path}"
        );
        assert_eq!(seen.body, "{}\n{}\n", "{path}");
    }
    let r = send(
        &h,
        json!({"method": "POST", "path": "/_search", "body": "{\"size\":0}"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let seen = up.seen().pop().unwrap();
    assert_eq!(seen.content_type.as_deref(), Some("application/json"));
    assert_eq!(seen.body, "{\"size\":0}");
    // A GET may carry a body (a search); no body means no content type.
    let r = send(
        &h,
        json!({"method": "GET", "path": "/_search", "body": "{\"size\":1}"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(up.seen().pop().unwrap().body, "{\"size\":1}");
    send(&h, get("/_cluster/health")).await;
    let seen = up.seen().pop().unwrap();
    assert_eq!(seen.content_type, None);
    assert_eq!(seen.body, "");
    // Blank bodies count as none; HEAD takes no body at all.
    send(
        &h,
        json!({"method": "POST", "path": "/_refresh", "body": "  \n"}),
    )
    .await;
    assert_eq!(up.seen().pop().unwrap().content_type, None);
    let before = up.count();
    let r = send(&h, json!({"method": "HEAD", "path": "/idx", "body": "{}"})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(up.count(), before);
}

#[tokio::test]
async fn the_request_body_cap_is_enforced_and_configurable() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "[console]\nmax_request_bytes = 2048\n").await;
    let at_cap = "x".repeat(2048);
    let r = send(&h, json!({"method": "POST", "path": "/x", "body": at_cap})).await;
    assert_eq!(r.status, StatusCode::OK);
    let over = "x".repeat(2049);
    let r = send(&h, json!({"method": "POST", "path": "/x", "body": over})).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    // Multi-byte text counts in bytes.
    let wide = "\u{e9}".repeat(1025);
    let r = send(&h, json!({"method": "POST", "path": "/x", "body": wide})).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    // Far over the cap, even the envelope is refused before it is parsed.
    let huge = "x".repeat(64 * 1024);
    let r = send(&h, json!({"method": "POST", "path": "/x", "body": huge})).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(up.count(), 1);
}

#[tokio::test]
async fn the_default_request_cap_is_ten_mebibytes() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    let at_cap = "a".repeat(10 * 1024 * 1024);
    let r = send(&h, json!({"method": "POST", "path": "/x", "body": at_cap})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(up.seen()[0].body.len(), 10 * 1024 * 1024);
    let over = "a".repeat(10 * 1024 * 1024 + 1);
    let r = send(&h, json!({"method": "POST", "path": "/x", "body": over})).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(up.count(), 1);
}

// ---------------------------------------------------------------------------- responses

#[tokio::test]
async fn long_responses_are_cut_at_the_cap_and_marked() {
    let url = start_mock(20, 3, None).await;
    let h = harness_for(&url, "[console]\nmax_response_bytes = 4096\n").await;
    for (size, truncated, kept) in [
        (100, false, 100),
        (4095, false, 4095),
        (4096, false, 4096),
        (4097, true, 4096),
        (300_000, true, 4096),
    ] {
        let r = send(&h, get(&format!("/_ap_mock/size/{size}"))).await;
        assert_eq!(r.status, StatusCode::OK, "{size}");
        let v = r.value();
        assert_eq!(v["truncated"], truncated, "{size}");
        assert_eq!(v["body_bytes"], kept, "{size}");
        assert_eq!(v["body"].as_str().unwrap().len(), kept, "{size}");
        assert_eq!(v["status"], 200);
    }
}

#[tokio::test]
async fn a_huge_response_is_not_buffered_and_the_server_stays_responsive() {
    let url = start_mock(20, 3, None).await;
    let h = harness_for(&url, "").await;
    let r = send(&h, get("/_ap_mock/size/60000000")).await;
    let v = r.value();
    assert_eq!(v["truncated"], true);
    assert_eq!(v["body_bytes"], 8 * 1024 * 1024, "the default cap is 8 MiB");
    let r = send(&h, get("/_cluster/health")).await;
    assert_eq!(r.value()["status"], 200);
}

#[tokio::test]
async fn a_request_that_takes_too_long_is_a_503_unavailable() {
    let url = start_mock(20, 3, None).await;
    let h = harness_for(&url, "[console]\ntimeout = \"1s\"\n").await;
    let started = Instant::now();
    let r = send(&h, get("/_ap_mock/slow/4000")).await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error_kind(&r), "unavailable");
    assert!(
        r.value()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
    // And a quicker one still works afterwards.
    let r = send(&h, get("/_ap_mock/slow/100")).await;
    assert_eq!(r.value()["status"], 200);
}

#[tokio::test]
async fn the_console_shares_the_per_cluster_in_flight_cap() {
    let url = start_mock(20, 3, None).await;
    let h = harness_for(&url, "[cache]\nmax_inflight_per_cluster = 1\n").await;
    let started = Instant::now();
    let (a, b) = tokio::join!(
        send(&h, get("/_ap_mock/slow/700")),
        send(&h, get("/_ap_mock/slow/700"))
    );
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(b.status, StatusCode::OK);
    assert!(
        started.elapsed() >= Duration::from_millis(1350),
        "two calls ran at once with a cap of 1: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn elasticsearch_error_statuses_are_results_not_errors() {
    let url = start_mock(20, 3, None).await;
    let h = harness_for(&url, "").await;
    for code in [400u16, 401, 403, 404, 409, 429, 500, 503] {
        let r = send(&h, get(&format!("/_ap_mock/status/{code}"))).await;
        assert_eq!(r.status, StatusCode::OK, "{code}");
        let v = r.value();
        assert_eq!(v["status"], code);
        assert!(v["status_text"].is_string(), "{code}");
        let body: Value = serde_json::from_str(v["body"].as_str().unwrap()).unwrap();
        assert_eq!(body["status"], code, "the ES error body is returned as is");
        assert_eq!(v["headers"]["x-elastic-product"], "Elasticsearch");
    }
    // A path the cluster has no handler for is ES's 400, still a result.
    let r = send(&h, get("/_no/such/endpoint")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["status"], 400);
}

#[tokio::test]
async fn only_the_allowlisted_response_headers_are_passed_on() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    let r = send(&h, get("/headers")).await;
    let v = r.value();
    let headers = v["headers"].as_object().unwrap();
    let mut names: Vec<&str> = headers.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "allow",
            "content-length",
            "content-type",
            "warning",
            "x-elastic-product"
        ]
    );
    assert_eq!(headers["warning"], "299 ES \"first\"\n299 ES \"second\"");
    let text = r.body.iter().map(|b| *b as char).collect::<String>();
    for secret in ["session=secret", "hidden", "Basic realm"] {
        assert!(!text.contains(secret), "{secret} leaked");
    }
}

#[tokio::test]
async fn head_has_an_empty_body_and_a_length() {
    let url = start_mock(20, 3, None).await;
    let h = harness_for(&url, "").await;
    let r = send(&h, json!({"method": "HEAD", "path": "/_cluster/health"})).await;
    let v = r.value();
    assert_eq!(v["status"], 200);
    assert_eq!(v["body"], "");
    assert_eq!(v["body_bytes"], 0);
    assert!(
        v["headers"]["content-length"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            > 10
    );
}

#[tokio::test]
async fn text_and_binary_bodies_come_back_as_text() {
    let url = start_mock(20, 3, None).await;
    let h = harness_for(&url, "").await;
    let r = send(&h, get("/_cat/indices?v&h=index,health")).await;
    let v = r.value();
    assert!(
        v["headers"]["content-type"]
            .as_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert!(v["body"].as_str().unwrap().starts_with("index"));
    let r = send(&h, get("/_ap_mock/binary")).await;
    assert_eq!(r.value()["body"], "ok\u{fffd}\u{fffd}!");
    assert_eq!(r.value()["body_bytes"], 5);
}

#[tokio::test]
async fn the_deprecation_warning_header_is_passed_on() {
    let url = start_mock(20, 3, None).await;
    let h = harness_for(&url, "").await;
    let r = send(&h, get("/_ap_mock/warn")).await;
    let warning = r.value()["headers"]["warning"].as_str().unwrap().to_owned();
    assert_eq!(warning.lines().count(), 2, "{warning}");
    assert!(warning.contains("deprecated"));
}

// ---------------------------------------------------------------------------- identity

#[tokio::test]
async fn the_request_runs_under_the_users_own_account() {
    let up = Upstream::start().await;
    let mut h = Harness::dev(&up.url, "");
    h.login("alice", "pw-of-alice").await;
    send(&h, get("/x")).await;
    let auth = up.seen()[0].authorization.clone().unwrap();
    let expected = {
        use base64::Engine as _;
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("alice:pw-of-alice")
        )
    };
    assert_eq!(auth, expected);

    // A wrong password is Elasticsearch's 401 as a result, the console does not hide it.
    let url = start_mock(20, 3, Some(("alice", "right"))).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "right").await;
    assert_eq!(
        send(&h, get("/_cluster/health")).await.value()["status"],
        200
    );
    let mut other = Harness::new(h.state.clone());
    other.login("alice", "wrong").await;
    let r = send(&other, get("/_cluster/health")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["status"], 401);
}

#[tokio::test]
async fn the_endpoint_needs_the_session_and_the_csrf_header() {
    let up = Upstream::start().await;
    let h = harness_for(&up.url, "").await;
    let cookie = format!("ap_session={}", h.cookie.clone().unwrap());
    let body = serde_json::to_vec(&get("/x")).unwrap();
    async fn post(h: &Harness, body: &[u8], headers: Vec<(&str, &str)>) -> Resp {
        h.raw(
            axum::http::Method::POST,
            "/api/c/mock/console",
            Some(body.to_vec()),
            &headers,
        )
        .await
    }
    // No CSRF header.
    let r = post(
        &h,
        &body,
        vec![("cookie", &cookie), ("content-type", "application/json")],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // No session.
    let r = post(
        &h,
        &body,
        vec![
            ("x-requested-with", "aperio"),
            ("content-type", "application/json"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Not JSON.
    let r = post(
        &h,
        &body,
        vec![
            ("cookie", &cookie),
            ("x-requested-with", "aperio"),
            ("content-type", "text/plain"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(up.count(), 0);
    // The write verbs of the route are not a way around it.
    let r = h.get("/api/c/mock/console").await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    // Unknown cluster.
    let r = h.post("/api/c/nosuch/console", &get("/x")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_manual_connection_works_through_the_console_too() {
    let up = Upstream::start().await;
    let h = harness_for("http://127.0.0.1:1", "").await;
    let manual = h
        .post("/api/connect", &json!({"url": up.url}))
        .await
        .value()["cluster"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = h
        .post(&format!("/api/c/{manual}/console"), &get("/_cat/x?v"))
        .await;
    assert_eq!(r.value()["status"], 200, "{:?}", r.value());
    assert_eq!(up.seen()[0].target, "/_cat/x?v");
    // The cluster being down is our error, in the usual envelope.
    let r = h.post("/api/c/mock/console", &get("/x")).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error_kind(&r), "unavailable");
    let msg = r.value()["error"]["message"].as_str().unwrap().to_owned();
    assert!(!msg.contains("127.0.0.1"), "{msg}");
}
