//! Security review tests (ARCHITECTURE 8, "Review notes, stage 6"): response headers, static
//! serving, CSRF coverage of every route, authentication of streams, size limits, login
//! throttling, and malformed-input tables (no 5xx, no panic, nothing reaches ES).

mod common;
#[path = "support/routes.rs"]
mod routes;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ap_auth::{AuthError, AuthProvider, Credentials, Identity};
use ap_server::headers::{CONTENT_SECURITY_POLICY, HSTS_VALUE, PERMISSIONS_POLICY};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use common::{Harness, Resp, config, start_mock, start_mock_state, state_with};
use serde_json::{Value, json};

async fn dev_harness(extra: &str) -> Harness {
    let url = start_mock(200, 6, None).await;
    let mut h = Harness::dev(&url, extra);
    h.login("alice", "pw").await;
    h
}

fn hdr<'a>(r: &'a Resp, name: &str) -> &'a str {
    r.header(name)
        .unwrap_or_else(|| panic!("missing header {name}"))
}

// ------------------------------------------------------------------ headers

fn assert_security_headers(r: &Resp, what: &str) {
    assert_eq!(
        hdr(r, "content-security-policy"),
        CONTENT_SECURITY_POLICY,
        "{what}"
    );
    assert_eq!(hdr(r, "x-content-type-options"), "nosniff", "{what}");
    assert_eq!(hdr(r, "referrer-policy"), "same-origin", "{what}");
    assert_eq!(hdr(r, "x-frame-options"), "DENY", "{what}");
    assert_eq!(hdr(r, "permissions-policy"), PERMISSIONS_POLICY, "{what}");
    assert_eq!(
        hdr(r, "cross-origin-opener-policy"),
        "same-origin",
        "{what}"
    );
    assert_eq!(
        hdr(r, "cross-origin-resource-policy"),
        "same-origin",
        "{what}"
    );
    assert!(r.header("strict-transport-security").is_none(), "{what}");
}

#[tokio::test]
async fn every_kind_of_response_carries_the_security_headers() {
    let h = dev_harness("").await;
    for path in [
        "/",
        "/index.html",
        "/some/client/route",
        "/missing.js",
        "/healthz",
        "/api/healthz",
        "/api/nope",
        "/api/auth/me",
        "/api/c/mock/summary",
        "/api/c/mock/indices?sort=bogus",
        "/api/c/nosuchcluster/summary",
    ] {
        let r = h.get(path).await;
        assert_security_headers(&r, path);
    }
    // 403 from the CSRF layer, 405, 413, 414 and a streaming answer too.
    let r = h.raw(Method::POST, "/api/auth/logout", None, &[]).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_security_headers(&r, "csrf 403");
    let r = h.raw(Method::DELETE, "/", None, &[]).await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_security_headers(&r, "static 405");
    let r = h
        .get(&format!("/api/c/mock/indices?q={}", "a".repeat(9000)))
        .await;
    assert_eq!(r.status, StatusCode::URI_TOO_LONG);
    assert_security_headers(&r, "414");
}

#[tokio::test]
async fn hsts_only_when_a_trusted_proxy_reports_https() {
    let https = [("x-forwarded-proto", "https")];
    let trusted = "[server]\ntrusted_proxies = [\"10.0.0.0/8\"]";
    let on = dev_harness(trusted).await.with_peer("10.0.0.5");
    let r = on.get_with("/healthz", &https).await;
    assert_eq!(hdr(&r, "strict-transport-security"), HSTS_VALUE);
    assert_eq!(HSTS_VALUE, "max-age=31536000");
    // Also on API errors.
    let r = on.get_with("/api/auth/me", &https).await;
    assert!(r.header("strict-transport-security").is_some());
    for proto in [None, Some("http"), Some("http, https"), Some("ftp")] {
        let headers: Vec<(&str, &str)> = proto
            .map(|p| ("x-forwarded-proto", p))
            .into_iter()
            .collect();
        let r = on.get_with("/healthz", &headers).await;
        assert!(
            r.header("strict-transport-security").is_none(),
            "{proto:?}: HSTS over a connection that is not https"
        );
    }
    // The same header from a peer that is not a trusted proxy (or from no known peer at all) is
    // a client's claim, not a fact: no HSTS.
    for peer in [Some("203.0.113.9"), None] {
        let mut h = dev_harness(trusted).await;
        if let Some(ip) = peer {
            h = h.with_peer(ip);
        }
        let r = h.get_with("/healthz", &https).await;
        assert!(r.header("strict-transport-security").is_none(), "{peer:?}");
    }
    // Without a trusted proxy list, even `hsts = true` (the 0.8 way to switch it on) sends nothing.
    let none = dev_harness("[server]\nhsts = true")
        .await
        .with_peer("10.0.0.5");
    let r = none.get_with("/healthz", &https).await;
    assert!(r.header("strict-transport-security").is_none());
    // `hsts = false` switches it off behind a trusted proxy; the age is configurable.
    let off = dev_harness(&format!("{trusted}\nhsts = false"))
        .await
        .with_peer("10.0.0.5");
    assert!(
        off.get_with("/healthz", &https)
            .await
            .header("strict-transport-security")
            .is_none()
    );
    let short = dev_harness(&format!("{trusted}\nhsts_max_age_secs = 600"))
        .await
        .with_peer("10.0.0.5");
    let r = short.get_with("/healthz", &https).await;
    assert_eq!(hdr(&r, "strict-transport-security"), "max-age=600");
}

// ------------------------------------------------------------------ static files

fn asset_path(index_html: &str) -> String {
    let at = index_html
        .find("assets/")
        .expect("index.html references assets/");
    let rest = &index_html[at..];
    rest[..rest.find('"').expect("quote")].to_owned()
}

#[tokio::test]
async fn static_caching_and_methods() {
    let h = dev_harness("").await;
    let index = h.get("/").await;
    assert_eq!(index.status, StatusCode::OK);
    assert_eq!(hdr(&index, "cache-control"), "no-cache");
    assert!(hdr(&index, "content-type").starts_with("text/html"));
    let etag = hdr(&index, "etag").to_owned();
    let again = h.get_with("/", &[("if-none-match", &etag)]).await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());
    assert_security_headers(&again, "304");
    let other = h.get_with("/", &[("if-none-match", "\"nope\"")]).await;
    assert_eq!(other.status, StatusCode::OK);

    let asset = asset_path(&String::from_utf8_lossy(&index.body));
    let r = h.get(&format!("/{asset}")).await;
    assert_eq!(r.status, StatusCode::OK, "{asset}");
    assert_eq!(
        hdr(&r, "cache-control"),
        "public, max-age=31536000, immutable"
    );
    let etag = hdr(&r, "etag").to_owned();
    let r = h
        .get_with(&format!("/{asset}"), &[("if-none-match", &etag)])
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
    assert_eq!(
        hdr(&r, "cache-control"),
        "public, max-age=31536000, immutable"
    );

    // HEAD is fine; everything else is 405 with Allow.
    let r = h.raw(Method::HEAD, "/", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    for method in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
        let r = h.raw(method.clone(), "/", None, &[]).await;
        assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
        assert_eq!(hdr(&r, "allow"), "GET, HEAD");
    }
}

#[tokio::test]
async fn static_serving_rejects_traversal_and_odd_paths() {
    let h = dev_harness("").await;
    for path in [
        "/../../../etc/passwd",
        "/assets/../../Cargo.toml",
        "/assets/../index.html",
        "/./index.html",
        "//..//..//etc/passwd",
        "/assets/..%2f..%2fCargo.toml",
        "/%2e%2e/%2e%2e/etc/passwd",
        "/assets/%2e%2e/index.html",
        "/..\\..\\etc\\passwd",
        "/assets/a\\..\\b",
        "/a%00b.js",
        "/assets//index.js",
        "/index.html%00.png",
    ] {
        let r = h.raw(Method::GET, path, None, &[]).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}");
        assert!(
            !String::from_utf8_lossy(&r.body).contains("root:"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn sub_path_boundary_is_exact() {
    let cfg = ap_config::Config::from_toml("[server]\nbase_path = \"/aperio/\"").unwrap();
    let h = Harness::new(state_with(
        cfg,
        Arc::new(ap_server::devauth::DevAuthProvider),
    ));
    for path in [
        "/aperioX",
        "/aperioX/index.html",
        "/aperio/../etc",
        "/other",
    ] {
        let r = h.raw(Method::GET, path, None, &[]).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}");
    }
    let r = h.raw(Method::GET, "/aperio/", None, &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_security_headers(&r, "sub path index");
}

// ------------------------------------------------------------------ CSRF and authentication

/// Every route of `api::router`: `(template, methods)`. The test below compares this table with
/// the router source so a new route cannot be added without being covered here.
const ROUTES: &[(&str, &[&str])] = &[
    ("/healthz", &["GET"]),
    ("/ui", &["GET"]),
    ("/auth/login", &["POST"]),
    ("/auth/logout", &["POST"]),
    ("/auth/me", &["GET"]),
    ("/auth/oidc/login", &["GET"]),
    ("/auth/oidc/callback", &["GET"]),
    ("/clusters", &["GET"]),
    ("/connect", &["POST"]),
    ("/connection-test", &["POST"]),
    ("/debug", &["GET", "PUT"]),
    ("/debug/bundle", &["GET"]),
    ("/debug/client", &["POST"]),
    ("/c/{c}/summary", &["GET"]),
    ("/c/{c}/capabilities", &["GET"]),
    ("/c/{c}/capabilities/indices", &["GET"]),
    ("/c/{c}/indices", &["GET"]),
    ("/c/{c}/nodes", &["GET"]),
    ("/c/{c}/grid", &["GET"]),
    ("/c/{c}/overview", &["GET"]),
    ("/c/{c}/snapshot/progress", &["GET"]),
    ("/c/{c}/shards", &["GET"]),
    ("/c/{c}/shards/relocate", &["POST"]),
    ("/c/{c}/allocation", &["GET", "PUT"]),
    ("/c/{c}/events", &["GET"]),
    ("/c/{c}/indices/ops", &["GET", "POST", "PUT"]),
    ("/c/{c}/nodes/{name}", &["GET"]),
    ("/c/{c}/nodes/{name}/shards", &["GET"]),
    ("/c/{c}/indices/{name}", &["GET", "PUT"]),
    ("/c/{c}/indices/{name}/definition", &["GET"]),
    ("/c/{c}/index-template-preview", &["GET"]),
    ("/c/{c}/indices/{name}/settings", &["PUT"]),
    ("/c/{c}/relocations", &["GET"]),
    ("/c/{c}/relocations/planned", &["GET"]),
    ("/c/{c}/relocations/settings", &["GET"]),
    ("/c/{c}/relocations/explain", &["GET"]),
    ("/c/{c}/relocations/planned-reasons", &["GET"]),
    ("/c/{c}/allocation-problems", &["GET"]),
    ("/c/{c}/cat", &["GET"]),
    ("/c/{c}/cat/{api}", &["GET"]),
    ("/c/{c}/settings", &["GET", "PUT"]),
    ("/c/{c}/settings/catalog", &["GET"]),
    ("/c/{c}/session", &["DELETE", "GET", "POST"]),
    ("/c/{c}/session/inherit", &["POST"]),
    ("/c/{c}/console", &["POST"]),
    ("/c/{c}/analyze", &["POST"]),
    ("/c/{c}/analysis/{index}", &["GET"]),
    ("/c/{c}/aliases", &["GET", "POST"]),
    ("/c/{c}/indices/{name}/aliases", &["GET"]),
    ("/c/{c}/mapping-fields", &["GET"]),
    ("/c/{c}/indices/{name}/docs/columns", &["GET"]),
    ("/c/{c}/indices/{name}/docs", &["GET", "POST"]),
    ("/c/{c}/indices/{name}/docs/{id}", &["DELETE", "GET", "PUT"]),
    ("/c/{c}/repositories", &["GET"]),
    ("/c/{c}/repositories/{repo}", &["DELETE", "PUT"]),
    ("/c/{c}/repositories/{repo}/verify", &["POST"]),
    ("/c/{c}/repositories/{repo}/cleanup", &["POST"]),
    ("/c/{c}/repositories/{repo}/snapshots", &["GET"]),
    ("/c/{c}/repositories/{repo}/snapshots/_delete", &["POST"]),
    (
        "/c/{c}/repositories/{repo}/snapshots/{snap}",
        &["GET", "PUT"],
    ),
    (
        "/c/{c}/repositories/{repo}/snapshots/{snap}/restore",
        &["POST"],
    ),
    (
        "/c/{c}/repositories/{repo}/snapshots/{snap}/restore-preview",
        &["GET"],
    ),
    ("/c/{c}/snapshot-status", &["GET"]),
    ("/c/{c}/restores", &["GET"]),
    ("/c/{c}/slm/status", &["GET"]),
    ("/c/{c}/slm/stats", &["GET"]),
    ("/c/{c}/slm/start", &["POST"]),
    ("/c/{c}/slm/stop", &["POST"]),
    ("/c/{c}/slm/retention", &["POST"]),
    ("/c/{c}/slm/policies", &["GET"]),
    ("/c/{c}/slm/policies/{name}", &["DELETE", "GET", "PUT"]),
    ("/c/{c}/slm/policies/{name}/execute", &["POST"]),
    ("/c/{c}/ilm/status", &["GET"]),
    ("/c/{c}/ilm/start", &["POST"]),
    ("/c/{c}/ilm/stop", &["POST"]),
    ("/c/{c}/ilm/policies", &["GET"]),
    ("/c/{c}/ilm/policies/{name}", &["DELETE", "GET", "PUT"]),
    ("/c/{c}/ilm/indices", &["GET"]),
    ("/c/{c}/ilm/bulk/preview", &["POST"]),
    ("/c/{c}/ilm/bulk/apply", &["POST"]),
    ("/c/{c}/ilm/bulk/template-plan", &["POST"]),
    ("/c/{c}/indices/{name}/ilm", &["GET"]),
    ("/c/{c}/ilm/indices/{name}/retry", &["POST"]),
    ("/c/{c}/ilm/indices/{name}/move", &["POST"]),
    ("/c/{c}/ilm/indices/{name}/remove", &["POST"]),
    ("/c/{c}/ilm/indices/{name}/assign", &["POST"]),
    ("/c/{c}/templates/{kind}", &["GET"]),
    ("/c/{c}/templates/{kind}/{name}", &["GET", "PUT", "DELETE"]),
    ("/c/{c}/templates/{kind}/{name}/simulate", &["POST"]),
    ("/c/{c}/data-streams", &["GET"]),
    ("/c/{c}/data-streams/{name}", &["GET", "DELETE"]),
    ("/c/{c}/data-streams/{name}/rollover", &["POST"]),
    ("/c/{c}/data-streams/{name}/candidates", &["GET"]),
    ("/c/{c}/data-streams/{name}/assign", &["POST"]),
    ("/c/{c}/capacity/move", &["POST"]),
    ("/c/{c}/capacity/ilm", &["POST"]),
    ("/c/{c}/capacity/switch", &["POST"]),
    ("/c/{c}/template-simulate", &["POST"]),
    ("/c/{c}/healthcheck", &["GET"]),
    ("/c/{c}/healthcheck/dated-streams", &["GET"]),
    ("/c/{c}/forcemerge/advice", &["GET"]),
    ("/c/{c}/forcemerge/ilm", &["GET"]),
    ("/c/{c}/forcemerge/running", &["GET"]),
    ("/c/{c}/threadpools", &["GET"]),
    ("/c/{c}/tasks", &["GET"]),
    ("/c/{c}/tasks/{task_id}/cancel", &["POST"]),
    ("/c/{c}/pending-tasks", &["GET"]),
    ("/c/{c}/indexing-pressure", &["GET"]),
    ("/c/{c}/hot-threads", &["GET"]),
    ("/c/{c}/node-network", &["GET"]),
    ("/c/{c}/node-disk-fill", &["GET"]),
    ("/c/{c}/rates", &["GET"]),
    ("/c/{c}/rates/indices", &["GET"]),
    ("/c/{c}/rates/datastreams", &["GET"]),
    ("/c/{c}/rates/index/{name}", &["GET"]),
    ("/c/{c}/hotspots/nodes", &["GET"]),
    ("/c/{c}/hotspots/shards", &["GET"]),
    ("/c/{c}/hotspots/skew", &["GET"]),
    ("/c/{c}/hotspots/placement", &["GET"]),
    ("/c/{c}/searchanalysis/shapes", &["GET"]),
    ("/c/{c}/searchanalysis/indices", &["GET"]),
    ("/c/{c}/searchanalysis/slowlog", &["GET"]),
    ("/c/{c}/searchanalysis/slowlog-thresholds", &["GET"]),
    ("/c/{c}/searchanalysis/profile", &["POST"]),
];

#[test]
fn the_route_table_matches_the_router() {
    let mut expected: Vec<(String, Vec<String>)> = ROUTES
        .iter()
        .map(|(p, m)| {
            let mut m: Vec<String> = m.iter().map(|s| (*s).to_owned()).collect();
            m.sort();
            ((*p).to_owned(), m)
        })
        .collect();
    expected.sort();
    let mut actual = routes::routes_in_source();
    actual.sort();
    assert_eq!(
        actual, expected,
        "src/api/mod.rs and ROUTES differ: cover the new route in this file"
    );
}

fn fill(template: &str) -> String {
    fill_c(template, "mock")
}

fn fill_c(template: &str, cluster: &str) -> String {
    format!(
        "/api{}",
        template
            .replace("{c}", cluster)
            .replace("{name}", "logs-1")
            .replace("{task_id}", "node-1:42")
            .replace("{index}", "logs-1")
            .replace("{kind}", "composable")
            .replace("{api}", "shards")
            .replace("{repo}", "repo-1")
            .replace("{snap}", "snap-1")
    )
}

fn method(name: &str) -> Method {
    name.parse().expect("method")
}

#[tokio::test]
async fn every_mutating_route_requires_the_csrf_header() {
    let h = dev_harness("").await;
    let cookie = format!("ap_session={}", h.cookie.clone().expect("cookie"));
    let mut checked = 0;
    for (template, methods) in ROUTES {
        for m in methods.iter().filter(|m| **m != "GET") {
            let path = fill(template);
            for csrf in [
                None,
                Some(""),
                Some("XMLHttpRequest"),
                Some("Aperio"),
                Some("aperio "),
                Some("true"),
            ] {
                let mut headers = vec![
                    ("cookie", cookie.as_str()),
                    ("content-type", "application/json"),
                ];
                if let Some(v) = csrf {
                    headers.push(("x-requested-with", v));
                }
                let r = h
                    .raw(method(m), &path, Some(b"{}".to_vec()), &headers)
                    .await;
                // `aperio ` with a trailing space is a different value; HTTP strips
                // trailing whitespace from header values on the wire, but never in-process, so
                // this case documents the exact match.
                assert_eq!(
                    r.status,
                    StatusCode::FORBIDDEN,
                    "{m} {path} with csrf {csrf:?}"
                );
                assert_eq!(r.error_kind(), "forbidden");
            }
            checked += 1;
        }
    }
    assert!(checked >= 7, "{checked}");
    // Methods the router does not know are protected the same way (no pre-flight shortcut).
    for m in ["DELETE", "PATCH", "OPTIONS", "TRACE"] {
        let r = h
            .raw(
                method(m),
                "/api/c/mock/indices/logs-1",
                None,
                &[("cookie", &cookie)],
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m}");
    }
    // And the same routes work with the header (they are not just always forbidden): logout.
    let r = h
        .raw(
            Method::POST,
            "/api/auth/logout",
            None,
            &[("cookie", &cookie), ("x-requested-with", "aperio")],
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
}

/// The routes that need no application session even when the server has an application login:
/// the probe, the two login endpoints, and clearing a cluster cookie (harmless). Everything else,
/// the sign-in to a cluster included, is gated by the application session.
fn is_public(template: &str, method: &str) -> bool {
    matches!(
        template,
        "/healthz"
            | "/ui"
            | "/auth/login"
            | "/auth/logout"
            | "/auth/oidc/login"
            | "/auth/oidc/callback"
    ) || (template == "/c/{c}/session" && method == "DELETE")
}

#[tokio::test]
async fn every_route_but_the_public_ones_requires_a_session() {
    // The application login in front of everything (the cluster list hidden until sign-in).
    let h = dev_harness("[ui]\npublic_cluster_list = false").await;
    for (template, methods) in ROUTES {
        for m in *methods {
            let path = fill(template);
            let headers = [
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
            ];
            let r = h
                .raw(
                    method(m),
                    &path,
                    (*m != "GET").then(|| b"{}".to_vec()),
                    &headers,
                )
                .await;
            if is_public(template, m) {
                assert_ne!(r.status, StatusCode::UNAUTHORIZED, "{m} {path} is public");
            } else {
                assert_eq!(
                    r.status,
                    StatusCode::UNAUTHORIZED,
                    "{m} {path} without a session"
                );
                assert_eq!(r.error_kind(), "unauthorized");
            }
        }
    }
    // A garbage, truncated, or foreign cookie is no session either (and gets cleared).
    for cookie in [
        "ap_session=garbage",
        "ap_session=",
        "ap_session=AAAA.BBBB",
        "other=1",
    ] {
        let r = h
            .raw(
                Method::GET,
                "/api/c/mock/events",
                None,
                &[("cookie", cookie)],
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{cookie}");
    }
}

/// A harness whose only cluster `mock` has the given credentials mode; `login` decides whether
/// the server has an application login (dev auth) or none.
fn mode_harness(auth: &str, login: bool) -> Harness {
    // With an application login the list is hidden: these tests are about the full gate.
    let hidden = if login {
        "[ui]\npublic_cluster_list = false\n"
    } else {
        ""
    };
    let config = ap_config::Config::from_toml(&format!(
        "{hidden}[[clusters]]\nid = \"mock\"\nname = \"Mock\"\nurl = \"http://127.0.0.1:1\"\nauth = \"{auth}\"\n"
    ))
    .expect("config");
    if login {
        Harness::new(state_with(
            config,
            Arc::new(ap_server::devauth::DevAuthProvider),
        ))
    } else {
        Harness::open(config)
    }
}

/// One cluster of each mode (all unreachable: a request that gets through shows as a 5xx, not
/// as a 401 from us) behind an application login.
fn all_modes_harness() -> Harness {
    all_modes_harness_with("[ui]\npublic_cluster_list = false\n")
}

fn all_modes_harness_with(extra: &str) -> Harness {
    let config = ap_config::Config::from_toml(&format!(
        "{extra}[[clusters]]\nid = \"lg\"\nname = \"L\"\nurl = \"http://127.0.0.1:1\"\nauth = \"login\"\n\
         [[clusters]]\nid = \"bs\"\nname = \"B\"\nurl = \"http://127.0.0.1:1\"\nauth = \"basic\"\n\
         [[clusters]]\nid = \"nn\"\nname = \"N\"\nurl = \"http://127.0.0.1:1\"\nauth = \"none\"\n"
    ))
    .expect("config");
    Harness::new(state_with(
        config,
        Arc::new(ap_server::devauth::DevAuthProvider),
    ))
}

#[tokio::test]
async fn with_an_application_login_it_gates_every_route_of_every_mode() {
    // Real cluster ids of each mode, and one that does not exist: without an application session
    // all of them are 401 `unauthorized`, whatever the cluster's own mode or cookie, and nothing
    // is revealed about which clusters exist.
    let h = all_modes_harness();
    let mut checked = 0;
    for cluster in ["lg", "bs", "nn", "nosuchcluster"] {
        for (template, methods) in ROUTES {
            for m in *methods {
                if is_public(template, m) {
                    continue;
                }
                let path = fill_c(template, cluster);
                let headers = [
                    ("x-requested-with", "aperio"),
                    ("content-type", "application/json"),
                ];
                let r = h
                    .raw(
                        method(m),
                        &path,
                        (*m != "GET").then(|| b"{}".to_vec()),
                        &headers,
                    )
                    .await;
                assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {path}");
                assert_eq!(r.error_kind(), "unauthorized", "{m} {path}");
                assert!(r.value()["error"]["es"].is_null(), "{m} {path}");
                checked += 1;
            }
        }
    }
    assert!(checked >= 70, "{checked}");
    // Clearing a cluster cookie stays open.
    for cluster in ["lg", "bs", "nn"] {
        let r = h.delete(&format!("/api/c/{cluster}/session")).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{cluster}");
    }
}

#[tokio::test]
async fn signed_in_to_the_application_each_mode_asks_for_what_it_needs() {
    let mut h = all_modes_harness();
    h.login("alice", "pw").await;
    for (cluster, kind) in [
        ("bs", Some("cluster_unauthenticated")),
        ("lg", None),
        ("nn", None),
    ] {
        for (template, methods) in ROUTES {
            if !template.starts_with("/c/{c}/") || template.starts_with("/c/{c}/session") {
                continue;
            }
            for m in *methods {
                let path = fill_c(template, cluster);
                let headers = [
                    ("x-requested-with", "aperio"),
                    ("content-type", "application/json"),
                    (
                        "cookie",
                        &format!("ap_session={}", h.cookie.clone().unwrap()),
                    ),
                ];
                let r = h
                    .raw(
                        method(m),
                        &path,
                        (*m != "GET").then(|| b"{}".to_vec()),
                        &headers,
                    )
                    .await;
                match kind {
                    // The cluster's own cookie is still missing.
                    Some(kind) => {
                        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {path}");
                        assert_eq!(r.error_kind(), kind, "{m} {path}");
                    }
                    // Past the credentials: the cluster is down, which is ES's answer, not ours.
                    None => assert_ne!(r.status, StatusCode::UNAUTHORIZED, "{m} {path}"),
                }
            }
        }
    }
}

#[tokio::test]
async fn without_an_application_login_a_basic_cluster_is_gated_by_its_own_cookie() {
    let h = mode_harness("basic", false);
    let mut checked = 0;
    for (template, methods) in ROUTES {
        if !template.starts_with("/c/{c}/") || template.starts_with("/c/{c}/session") {
            continue;
        }
        for m in *methods {
            let path = fill(template);
            let headers = [
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
            ];
            let r = h
                .raw(
                    method(m),
                    &path,
                    (*m != "GET").then(|| b"{}".to_vec()),
                    &headers,
                )
                .await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {path}");
            assert_eq!(r.error_kind(), "cluster_unauthenticated", "{m} {path}");
            checked += 1;
        }
    }
    assert!(checked >= 18, "{checked}");
}

#[tokio::test]
async fn mode_none_clusters_are_open_but_unknown_ones_are_not_revealed_to_strangers() {
    // Mode none: no 401 from us (the cluster is down here, so 503 from ES is the proof that the
    // request went through without credentials).
    let h = mode_harness("none", false);
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    // With an application login, a stranger gets the same 401 for an unknown cluster and for a
    // malformed one as for a known one: nothing tells which clusters exist.
    let h = mode_harness("none", true);
    for path in [
        "/api/c/nosuchcluster/summary",
        "/api/c/%ff/summary",
        "/api/c/m.garbage/summary",
        "/api/c/nosuchcluster/events",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "unauthorized", "{path}");
    }
    // Signed in, they are what they are.
    let mut h = h;
    h.login("alice", "pw").await;
    assert_eq!(
        h.get("/api/c/nosuchcluster/summary").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        h.get("/api/c/m.garbage/summary").await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn cluster_cookies_are_never_set_without_a_successful_sign_in() {
    let h = mode_harness("basic", false);
    for body in [
        json!({"username": "a", "password": "b"}),
        json!({"username": "a"}),
        json!({}),
    ] {
        let r = h.post("/api/c/mock/session", &body).await;
        assert!(r.status.as_u16() >= 400, "{body}");
        assert!(r.set_cookies().is_empty(), "{body}");
    }
}

// ------------------------------------------------------------------ limits

#[tokio::test]
async fn oversized_targets_headers_and_bodies_are_refused() {
    let h = dev_harness("").await;
    // Request target.
    let long = "a".repeat(9000);
    for path in [
        format!("/api/c/mock/indices?q={long}"),
        format!("/api/c/mock/cat/shards?q={long}"),
        format!("/api/c/{long}/summary"),
        format!("/{long}"),
    ] {
        let r = h.get(&path).await;
        assert_eq!(r.status, StatusCode::URI_TOO_LONG, "{}", &path[..40]);
    }
    // A target just under the limit still works.
    let ok = h
        .get(&format!("/api/c/mock/indices?q={}", "a".repeat(8000)))
        .await;
    assert_eq!(ok.status, StatusCode::OK);
    // Headers.
    let big = "x".repeat(9000);
    let many = [
        ("x-a", big.as_str()),
        ("x-b", big.as_str()),
        ("x-c", big.as_str()),
        ("x-d", big.as_str()),
    ];
    let r = h.get_with("/api/auth/me", &many).await;
    assert_eq!(r.status, StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
    // Bodies, per route.
    let csrf = [
        ("x-requested-with", "aperio"),
        ("content-type", "application/json"),
    ];
    let cookie = format!("ap_session={}", h.cookie.clone().expect("cookie"));
    let with_cookie: Vec<(&str, &str)> = csrf
        .iter()
        .copied()
        .chain([("cookie", cookie.as_str())])
        .collect();
    let pad = |n: usize| format!("{{\"pad\":\"{}\"}}", "x".repeat(n)).into_bytes();
    for (m, path, size) in [
        ("POST", "/api/auth/login", 9 * 1024),
        ("POST", "/api/connect", 9 * 1024),
        ("POST", "/api/connection-test", 9 * 1024),
        ("POST", "/api/c/mock/shards/relocate", 9 * 1024),
        ("PUT", "/api/c/mock/allocation", 9 * 1024),
        ("POST", "/api/c/mock/indices/ops", 600 * 1024),
        ("POST", "/api/c/mock/session", 9 * 1024),
        ("PUT", "/api/c/mock/settings", 300 * 1024),
        ("PUT", "/api/c/mock/indices/logs-1/settings", 300 * 1024),
    ] {
        let r = h.raw(method(m), path, Some(pad(size)), &with_cookie).await;
        assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{m} {path}");
        assert_eq!(r.error_kind(), "bad_request");
        // The envelope never echoes the body.
        assert!(!String::from_utf8_lossy(&r.body).contains("xxxx"));
    }
}

// ------------------------------------------------------------------ login

#[derive(Default)]
struct CountingAuth {
    calls: AtomicUsize,
    delay: Duration,
    down: bool,
}

#[async_trait]
impl AuthProvider for CountingAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Identity, AuthError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if self.down {
            return Err(AuthError::Unavailable("ldap.corp.internal refused".into()));
        }
        if c.password == "right" {
            Ok(Identity {
                username: c.username.clone(),
                groups: vec![],
            })
        } else {
            Err(AuthError::InvalidCredentials)
        }
    }
}

fn auth_harness(auth: Arc<CountingAuth>) -> Harness {
    Harness::new(state_with(config("http://127.0.0.1:1", ""), auth))
}

#[tokio::test]
async fn usernames_that_cannot_exist_are_refused_before_the_directory_is_asked() {
    let auth = Arc::new(CountingAuth::default());
    let h = auth_harness(auth.clone());
    for bad in [
        "a:b",
        "alice:",
        ":",
        "al\nice",
        "al\0ice",
        "al\u{7f}ice",
        "tab\there",
        "x\r\ny",
    ] {
        let r = h.try_login(bad, "right").await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad:?}");
        assert!(r.set_cookies().is_empty());
    }
    assert_eq!(auth.calls.load(Ordering::SeqCst), 0);
    // Spaces, dots, at signs, backslashes and non-ASCII letters are legitimate.
    for ok in [
        "John Smith",
        "a.b@corp.example",
        "CORP\\jsmith",
        "Zoë",
        "日本",
    ] {
        assert_eq!(
            h.try_login(ok, "right").await.status,
            StatusCode::OK,
            "{ok:?}"
        );
    }
}

#[tokio::test]
async fn the_throttle_cannot_be_dodged_by_spelling_the_username_differently() {
    let auth = Arc::new(CountingAuth::default());
    let h = auth_harness(auth.clone());
    let variants = [
        "John Smith",
        "john smith",
        "JOHN SMITH",
        " John Smith ",
        "John  Smith",
        "John\u{a0}Smith",
        "Jo\u{ad}hn Smith",
        "John Smith\u{200b}",
        "\u{feff}John Smith",
    ];
    for v in &variants[..5] {
        assert_eq!(
            h.try_login(v, "wrong").await.status,
            StatusCode::UNAUTHORIZED,
            "{v:?}"
        );
    }
    for v in &variants {
        let r = h.try_login(v, "right").await;
        assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{v:?}");
        assert!(r.header("retry-after").is_some());
    }
    assert_eq!(auth.calls.load(Ordering::SeqCst), 5);
    // A different account is unaffected.
    assert_eq!(
        h.try_login("Jane Smith", "right").await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_burst_of_parallel_guesses_cannot_overshoot_the_limit() {
    let auth = Arc::new(CountingAuth {
        delay: Duration::from_millis(100),
        ..CountingAuth::default()
    });
    let h = auth_harness(auth.clone());
    let attempts = (0..25).map(|i| {
        let h = &h;
        async move { h.try_login("victim", &format!("guess{i}")).await.status }
    });
    let statuses = futures_util::future::join_all(attempts).await;
    let asked = auth.calls.load(Ordering::SeqCst);
    assert_eq!(
        asked, 5,
        "only five guesses may reach the directory, got {asked}"
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == StatusCode::TOO_MANY_REQUESTS)
            .count(),
        20
    );
}

#[tokio::test]
async fn a_directory_outage_does_not_use_up_the_users_attempts() {
    let auth = Arc::new(CountingAuth {
        down: true,
        ..CountingAuth::default()
    });
    let h = auth_harness(auth.clone());
    for _ in 0..12 {
        let r = h.try_login("alice", "right").await;
        assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
        // No host names or addresses of the directory in the answer.
        assert!(!String::from_utf8_lossy(&r.body).contains("corp.internal"));
    }
}

#[tokio::test]
async fn logins_in_flight_are_capped() {
    let auth = Arc::new(CountingAuth {
        delay: Duration::from_millis(300),
        ..CountingAuth::default()
    });
    let h = auth_harness(auth.clone());
    let attempts = (0..48).map(|i| {
        let h = &h;
        async move { h.try_login(&format!("user{i}"), "right").await.status }
    });
    let statuses = futures_util::future::join_all(attempts).await;
    let ok = statuses.iter().filter(|s| **s == StatusCode::OK).count();
    let busy = statuses
        .iter()
        .filter(|s| **s == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!(ok, ap_server::api::auth::MAX_CONCURRENT_LOGINS);
    assert_eq!(ok + busy, 48);
    assert_eq!(
        auth.calls.load(Ordering::SeqCst),
        ap_server::api::auth::MAX_CONCURRENT_LOGINS
    );
}

// ------------------------------------------------------------------ error messages

#[tokio::test]
async fn an_unreachable_cluster_does_not_leak_addresses() {
    let mut h = Harness::dev("http://127.0.0.1:1", "");
    h.login("alice", "pw").await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    let text = String::from_utf8_lossy(&r.body).into_owned();
    assert!(!text.contains("127.0.0.1"), "{text}");
    assert!(!text.contains("pw") || !text.contains("alice"), "{text}");
}

// ------------------------------------------------------------------ malformed input

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.' {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn nasty_values() -> Vec<String> {
    let mut v: Vec<String> = [
        "",
        " ",
        "0",
        "-1",
        "1",
        "2",
        "100",
        "500",
        "501",
        "100000",
        "100001",
        "4294967295",
        "4294967296",
        "18446744073709551616",
        "99999999999999999999999",
        "1.5",
        "NaN",
        "inf",
        "1e9",
        "0x10",
        "+1",
        "abc",
        "é",
        "日本語",
        "\0",
        "\u{7f}",
        "a\nb",
        "%",
        "%zz",
        "*",
        "**",
        "*a*b*",
        "[",
        "'",
        "\"",
        "<script>",
        "../..",
        "a,b,,c",
        ",",
        "asc",
        "desc",
        "ASC",
        "name",
        "docs",
        "store",
        "health",
        "status",
        "nope",
        "true",
        "false",
        "null",
        "green,red",
        "green,,",
        "open,close",
        "\u{202e}x",
        "\u{1f980}",
        "a\u{0}b",
        "q\\",
        "{}",
        "[]",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    v.push("a".repeat(3000));
    v.push("*a".repeat(1500));
    v
}

fn assert_sane(r: &Resp, what: &str) {
    assert!(
        r.status.as_u16() < 500,
        "{what}: {} {}",
        r.status,
        String::from_utf8_lossy(&r.body)
    );
    if r.status.as_u16() >= 400 {
        let v: Value = serde_json::from_slice(&r.body)
            .unwrap_or_else(|_| panic!("{what}: error without a JSON envelope"));
        assert!(v["error"]["kind"].is_string(), "{what}: {v}");
        assert!(v["error"]["message"].is_string(), "{what}: {v}");
    }
}

#[tokio::test]
async fn malformed_query_parameters_are_400_never_5xx_or_a_panic() {
    let h = dev_harness("").await;
    let nasty = nasty_values();
    let endpoints: &[(&str, &[&str])] = &[
        (
            "/api/c/mock/indices",
            &["offset", "limit", "sort", "dir", "q", "health", "status"],
        ),
        (
            "/api/c/mock/nodes",
            &["offset", "limit", "sort", "dir", "q", "health", "status"],
        ),
        (
            "/api/c/mock/grid",
            &[
                "offset",
                "limit",
                "sort",
                "dir",
                "q",
                "health",
                "status",
                "bucket",
                "node_bucket",
                "col_offset",
                "col_limit",
            ],
        ),
        (
            "/api/c/mock/overview",
            &["offset", "limit", "sort", "dir", "q", "health", "status"],
        ),
        ("/api/c/mock/shards", &["index"]),
        (
            "/api/c/mock/cat/shards",
            &["offset", "limit", "sort", "dir", "q", "h"],
        ),
        (
            "/api/c/mock/cat/nodes",
            &["offset", "limit", "sort", "dir", "q", "h"],
        ),
    ];
    let mut n = 0;
    for (path, params) in endpoints {
        for param in *params {
            for value in &nasty {
                let r = h.get(&format!("{path}?{param}={}", enc(value))).await;
                assert_sane(&r, &format!("{path}?{param}={value:?}"));
                n += 1;
            }
        }
        // Every parameter at once, with the same nasty value.
        for value in nasty.iter().filter(|v| v.len() < 1000) {
            let q: Vec<String> = params
                .iter()
                .map(|p| format!("{p}={}", enc(value)))
                .collect();
            let r = h.get(&format!("{path}?{}", q.join("&"))).await;
            assert_sane(&r, &format!("{path} all params {value:?}"));
            n += 1;
        }
        // Repeated and malformed query syntax.
        for q in [
            "limit=1&limit=2",
            "&&&",
            "=",
            "=1",
            "limit",
            "limit=",
            "%",
            "a=%FF",
            "q=%C3%28",
        ] {
            let r = h.get(&format!("{path}?{q}")).await;
            assert_sane(&r, &format!("{path}?{q}"));
            n += 1;
        }
    }
    assert!(n > 2000, "{n}");
}

#[tokio::test]
async fn malformed_path_parameters_are_refused_cleanly() {
    let h = dev_harness("").await;
    let names = [
        "%00",
        "%ff",
        "%C3%28",
        "%2e%2e",
        "..",
        ".",
        "%2F",
        "a%2Fb",
        "a%5Cb",
        "*",
        "a*",
        "_all",
        "_local",
        "-x",
        "+x",
        "é",
        "%",
        "%zz",
        "a%20b",
        "a%0Ab",
        "a,b",
        "a:b",
        "a?b",
        "a%3Fb",
        "a%23b",
        "%E2%80%AE",
        &"a".repeat(300),
        &"%41".repeat(300),
    ];
    for name in names {
        for path in [
            format!("/api/c/mock/indices/{name}"),
            format!("/api/c/mock/indices/{name}/settings"),
            format!("/api/c/mock/nodes/{name}"),
            format!("/api/c/mock/nodes/{name}/shards"),
            format!("/api/c/mock/cat/{name}"),
            format!("/api/c/{name}/summary"),
            format!("/api/c/{name}/events"),
            format!("/api/c/m.{name}/summary"),
        ] {
            let r = h.get(&path).await;
            assert_sane(&r, &path);
            let r = h
                .raw(
                    Method::PUT,
                    &path,
                    Some(br#"{"settings":{"index.number_of_replicas":1}}"#.to_vec()),
                    &[
                        ("x-requested-with", "aperio"),
                        ("content-type", "application/json"),
                        (
                            "cookie",
                            &format!("ap_session={}", h.cookie.clone().unwrap()),
                        ),
                    ],
                )
                .await;
            assert!(r.status.as_u16() < 500, "PUT {path}: {}", r.status);
        }
    }
}

fn json_bodies() -> Vec<Vec<u8>> {
    let long_name = "a".repeat(300);
    let many: Vec<String> = (0..1001).map(|i| format!("idx-{i}")).collect();
    let deep = format!("{}1{}", "[".repeat(300), "]".repeat(300));
    let mut v: Vec<Vec<u8>> = [
        json!(null),
        json!([]),
        json!({}),
        json!("x"),
        json!(1),
        json!(true),
        json!({"action": "delete"}),
        json!({"action": "delete", "target": {}}),
        json!({"action": "delete", "target": null}),
        json!({"action": "nope", "target": {"names": ["a"]}}),
        json!({"action": 5, "target": {"names": ["a"]}}),
        json!({"action": "delete", "target": {"names": []}}),
        json!({"action": "delete", "target": {"names": many}}),
        json!({"action": "delete", "target": {"names": [1, 2]}}),
        json!({"action": "delete", "target": {"names": [null]}}),
        json!({"action": "delete", "target": {"names": ["*"]}}),
        json!({"action": "delete", "target": {"names": ["_all"]}}),
        json!({"action": "delete", "target": {"names": [""]}}),
        json!({"action": "delete", "target": {"names": [long_name]}}),
        json!({"action": "delete", "target": {"names": ["a\u{0}b"]}}),
        json!({"action": "delete", "target": {"names": ["a,b"]}}),
        json!({"action": "delete", "target": {"names": "a"}}),
        json!({"action": "delete", "target": {"filter": {}}}),
        json!({"action": "delete", "target": {"filter": {"q": "x"}, "expected_count": -1}}),
        json!({"action": "delete", "target": {"filter": {"q": "x"}, "expected_count": 1e100}}),
        json!({"action": "delete", "target": {"filter": {"q": "x"}, "expected_count": "9"}}),
        json!({"action": "delete", "target": {"filter": {"q": "x"}, "expected_count": null}}),
        json!({"action": "delete", "target": {"filter": {"q": "x"}, "expected_count": 999999}}),
        json!({"action": "delete", "target": {"filter": {"health": ["green"]}, "expected_count": 1}}),
        json!({"action": "delete", "target": {"filter": {"health": "purple"}, "expected_count": 1}}),
        json!({"action": "delete", "target": {"filter": {"q": 5}, "expected_count": 1}}),
        json!({"action": "refresh", "target": {"names": ["a"]}, "params": {"max_num_segments": 1}}),
        json!({"action": "forcemerge", "target": {"names": ["a"]}, "params": {"max_num_segments": 0}}),
        json!({"action": "forcemerge", "target": {"names": ["a"]}, "params": {"max_num_segments": -1}}),
        json!({"action": "forcemerge", "target": {"names": ["a"]}, "params": {"max_num_segments": "x"}}),
        json!({"action": "forcemerge", "target": {"names": ["a"]}, "params": {"max_num_segments": 1e30}}),
        json!({"action": "forcemerge", "target": {"names": ["a"]}, "params": {"only_expunge_deletes": "yes"}}),
        json!({"action": "forcemerge", "target": {"names": ["a"]}, "params": 5}),
    ]
    .iter()
    .map(|v| serde_json::to_vec(v).unwrap())
    .collect();
    for raw in [
        "",
        "{",
        "}",
        "{\"action\":\"delete\",}",
        "\u{feff}{}",
        "{\"action\":\"delete\",\"action\":\"close\"}",
        "[[[[[[[[",
        &deep,
        "nul\0l",
        "{\"a\":1e999999999}",
        "{\"a\":\"\\ud800\"}",
    ] {
        v.push(raw.as_bytes().to_vec());
    }
    v.push(vec![0xff, 0xfe, 0x00, 0x80]);
    v.push(vec![b'{'; 5000]);
    v
}

#[tokio::test]
async fn malformed_write_bodies_are_rejected_and_nothing_reaches_elasticsearch() {
    let (url, mock) = start_mock_state(200, 6, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    mock.faults().clear_log();
    let cookie = format!("ap_session={}", h.cookie.clone().unwrap());
    let headers = [
        ("x-requested-with", "aperio"),
        ("content-type", "application/json"),
        ("cookie", cookie.as_str()),
    ];
    let mut n = 0;
    for (m, path) in [
        ("POST", "/api/c/mock/indices/ops"),
        ("POST", "/api/c/mock/shards/relocate"),
        ("PUT", "/api/c/mock/allocation"),
        ("PUT", "/api/c/mock/settings"),
        ("PUT", "/api/c/mock/indices/logs-1/settings"),
        ("POST", "/api/connect"),
        ("POST", "/api/auth/login"),
    ] {
        for body in json_bodies() {
            let r = h.raw(method(m), path, Some(body.clone()), &headers).await;
            let shown = String::from_utf8_lossy(&body[..body.len().min(80)]).into_owned();
            assert!(
                r.status.is_client_error(),
                "{m} {path} {shown:?}: {} {}",
                r.status,
                String::from_utf8_lossy(&r.body[..r.body.len().min(200)])
            );
            let v: Value = serde_json::from_slice(&r.body)
                .unwrap_or_else(|_| panic!("{m} {path} {shown:?}: not an envelope"));
            assert!(v["error"]["message"].is_string());
            n += 1;
        }
    }
    assert!(n > 300, "{n}");
    assert!(
        mock.faults().write_requests().is_empty(),
        "a rejected body reached ES: {:?}",
        mock.faults().write_requests()
    );
    // The wrong content type and a missing body are refused too.
    for ct in [
        None,
        Some("text/plain"),
        Some("application/x-www-form-urlencoded"),
    ] {
        let mut hs = vec![("x-requested-with", "aperio"), ("cookie", cookie.as_str())];
        if let Some(ct) = ct {
            hs.push(("content-type", ct));
        }
        let r = h
            .raw(
                Method::POST,
                "/api/c/mock/indices/ops",
                Some(br#"{"action":"delete","target":{"names":["a"]}}"#.to_vec()),
                &hs,
            )
            .await;
        assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{ct:?}");
    }
    assert!(mock.faults().write_requests().is_empty());
}

// ------------------------------------------------------------------ manual connections

#[tokio::test]
async fn manual_url_edge_cases_cannot_slip_past_the_allowlist() {
    let h = dev_harness("[safeguards]\ncustom_url_allowlist = [\"10.0.0.0/8\", \"*.corp.example\", \"es.example.com\"]").await;
    let state = &h.state;
    let allowed = [
        "https://10.1.2.3:9200",
        "http://10.255.255.255",
        "https://es.corp.example:9200/",
        "https://ES.CORP.EXAMPLE/",
        "https://es.example.com",
        "https://es.example.com.",
        "https://es.example.com:9200/prefix",
        "https://[::ffff:10.1.2.3]:9200",
    ];
    let denied = [
        // Loopback in every spelling the URL parser normalizes to 127.0.0.1.
        "http://127.0.0.1:9200",
        "http://127.1/",
        "http://0x7f.0.0.1/",
        "http://2130706433/",
        "http://0177.0.0.1/",
        "http://[::1]:9200",
        "http://[::ffff:127.0.0.1]/",
        "http://localhost:9200",
        // Cloud metadata and other private ranges outside 10/8.
        "http://169.254.169.254/latest/meta-data/",
        "http://192.168.1.1/",
        "http://172.16.0.1/",
        "http://100.64.0.1/",
        // Look-alike names.
        "https://corp.example",
        "https://evilcorp.example",
        "https://es.corp.example.evil.com",
        "https://es.example.com.evil.com",
        "https://xes.example.com",
        "https://es.example.com@evil.com",
        "https://evil.com\\@es.example.com/",
        "https://es.example.com%2eevil.com/",
        "https://10.0.0.1.evil.com/",
        "https://10.0.0.1%2eevil.com/",
        // Another scheme or userinfo.
        "ftp://10.1.2.3/",
        "https://user:pw@10.1.2.3/",
    ];
    for url in allowed {
        let r = state.check_manual_target(url, false, None, None);
        assert!(
            r.is_ok(),
            "{url} must pass: {:?}",
            r.err().map(|e| e.status())
        );
    }
    for url in denied {
        let r = state.check_manual_target(url, false, None, None);
        assert!(r.is_err(), "{url} must be refused");
    }
    // A name never satisfies a CIDR entry, even when it resolves into the range: no DNS here.
    assert!(
        state
            .check_manual_target("https://internal.example", false, None, None)
            .is_err()
    );
}

#[tokio::test]
async fn redirects_from_elasticsearch_are_never_followed() {
    use axum::Router;
    use axum::response::Redirect;
    use axum::routing::get;
    // A "cluster" that answers everything with a redirect to a second server; the second one
    // must never be contacted.
    let hit = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hit);
    let target = Router::new().fallback(move || {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            "{}"
        }
    });
    let l2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_url = format!("http://{}/", l2.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l2, target).await });
    let redirector = Router::new().fallback(get(move || {
        let to = target_url.clone();
        async move { Redirect::temporary(&to) }
    }));
    let l1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l1.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l1, redirector).await });

    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY);
    assert_eq!(hit.load(Ordering::SeqCst), 0, "a redirect was followed");
}

#[tokio::test]
async fn random_numeric_grid_and_window_combinations_never_5xx() {
    let h = dev_harness("").await;
    let numbers = [
        0u64,
        1,
        2,
        3,
        7,
        50,
        199,
        200,
        201,
        499,
        500,
        501,
        1000,
        1001,
        99_999,
        100_000,
        100_001,
        4_294_967_295,
    ];
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut pick = |n: usize| (next() % n as u64) as usize;
    for i in 0..1500 {
        let mut q = Vec::new();
        for p in [
            "offset",
            "limit",
            "bucket",
            "node_bucket",
            "col_offset",
            "col_limit",
        ] {
            if pick(3) != 0 {
                q.push(format!("{p}={}", numbers[pick(numbers.len())]));
            }
        }
        if pick(3) == 0 {
            q.push(format!(
                "sort={}",
                ["name", "store", "docs", "health", "created"][pick(5)]
            ));
            q.push(format!("dir={}", ["asc", "desc"][pick(2)]));
        }
        if pick(4) == 0 {
            q.push(format!("q={}", enc(["logs*", "*", "a*b*c", "é"][pick(4)])));
        }
        if pick(4) == 0 {
            q.push(format!(
                "health={}",
                ["red", "yellow,green", "red,red"][pick(3)]
            ));
        }
        let path = ["indices", "grid", "overview"][i % 3];
        let r = h.get(&format!("/api/c/mock/{path}?{}", q.join("&"))).await;
        assert_sane(&r, &format!("{path}?{}", q.join("&")));
    }
}

#[tokio::test]
async fn no_cors_headers_are_ever_sent() {
    let h = dev_harness("").await;
    for path in ["/", "/healthz", "/api/auth/me", "/api/c/mock/summary"] {
        let r = h
            .get_with(path, &[("origin", "https://evil.example")])
            .await;
        for name in [
            "access-control-allow-origin",
            "access-control-allow-credentials",
            "access-control-allow-methods",
        ] {
            assert!(r.header(name).is_none(), "{path}: {name}");
        }
    }
    let r = h
        .raw(
            Method::OPTIONS,
            "/api/c/mock/indices/ops",
            None,
            &[
                ("origin", "https://evil.example"),
                ("access-control-request-method", "POST"),
                ("access-control-request-headers", "x-requested-with"),
            ],
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "a pre-flight is never approved"
    );
    assert!(r.header("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn a_public_cluster_list_gates_only_the_clusters_that_use_the_application_login() {
    // The default: GET /clusters is open, a `login` cluster and the routes that always need the
    // application session (typed address, debug) still answer 401, a `basic` cluster asks for its
    // own account (401 `cluster_unauthenticated`), a `none` cluster is reached (the cluster is
    // down here, so 503 from Elasticsearch is the proof that no credentials were asked for).
    let h = all_modes_harness_with("");
    let r = h.get("/api/clusters").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["clusters"].as_array().map(Vec::len), Some(3));
    let r = h.get("/api/c/lg/summary").await;
    assert_eq!(
        (r.status, r.error_kind().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthorized")
    );
    assert!(r.value()["error"]["es"].is_null());
    let r = h.get("/api/c/bs/summary").await;
    assert_eq!(
        (r.status, r.error_kind().as_str()),
        (StatusCode::UNAUTHORIZED, "cluster_unauthenticated")
    );
    let r = h.get("/api/c/nn/summary").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    // An unknown cluster is a plain 404 (its name is not secret when the list is public).
    let r = h.get("/api/c/nosuchcluster/summary").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    for path in ["/api/debug", "/api/auth/me"] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let r = h
        .post(
            "/api/connect",
            &serde_json::json!({"url": "https://es.example.com:9200"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}
