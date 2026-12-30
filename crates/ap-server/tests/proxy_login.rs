//! `auth.provider = "proxy"`: the user comes from the headers of a trusted reverse proxy. The
//! headers count only when the TCP peer is in the trusted list; from anyone else they are removed
//! and the request is not signed in.

mod common;

use std::sync::Arc;

use ap_auth::{AuthProvider, ProxyProvider};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Method, Request, StatusCode};
use common::{Harness, Resp, config, start_mock, state_with};
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;

const PROXY: &str = "10.0.0.5";
const STRANGER: &str = "203.0.113.9";

fn auth_toml(extra: &str) -> String {
    format!(
        "[auth]\nprovider = \"proxy\"\n[auth.proxy]\ntrusted_proxies = [\"10.0.0.0/24\"]\n\
         groups_header = \"X-Groups\"\nemail_header = \"X-Email\"\n\
         logout_url = \"/oauth2/sign_out\"\n{extra}"
    )
}

fn harness_from(config: ap_config::Config) -> Harness {
    let section = config.auth.proxy.clone().expect("proxy section");
    let provider: Arc<dyn AuthProvider> =
        Arc::new(ProxyProvider::new(&section, &config.server).expect("provider"));
    Harness::new(state_with(config, provider))
}

async fn harness(extra: &str) -> Harness {
    let url = start_mock(20, 3, None).await;
    harness_from(config(&url, &auth_toml(extra)))
}

/// A request that comes from `peer` (port 40000) and carries `headers` (raw values allowed).
async fn call(
    h: &Harness,
    peer: Option<&str>,
    method: Method,
    path: &str,
    headers: &[(&str, &[u8])],
) -> Resp {
    let mut req = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        req = req.header(*name, HeaderValue::from_bytes(value).expect("header value"));
    }
    let mut req = req.body(Body::empty()).unwrap();
    if let Some(ip) = peer {
        let addr = std::net::SocketAddr::new(ip.parse().unwrap(), 40000);
        req.extensions_mut()
            .insert(ConnectInfo(ap_server::edge::PeerAddr(addr)));
    }
    let resp = h.app.clone().oneshot(req).await.expect("response");
    let (parts, body) = resp.into_parts();
    Resp {
        status: parts.status,
        headers: parts.headers,
        body: body.collect().await.unwrap().to_bytes().to_vec(),
    }
}

async fn me(h: &Harness, peer: Option<&str>, headers: &[(&str, &[u8])]) -> serde_json::Value {
    let r = call(h, peer, Method::GET, "/api/auth/me", headers).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    r.value()
}

#[tokio::test]
async fn the_login_screen_is_told_there_is_no_form() {
    let h = harness("").await;
    let r = call(&h, None, Method::GET, "/api/ui", &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.value()["login"],
        json!({"kind": "proxy", "display_name": null})
    );
}

#[tokio::test]
async fn a_trusted_proxy_signs_the_user_in_by_header() {
    let h = harness("").await;
    let v = me(
        &h,
        Some(PROXY),
        &[
            ("x-forwarded-user", b"alice"),
            ("x-groups", b"ops, dev"),
            ("x-email", b"alice@example.com"),
        ],
    )
    .await;
    assert_eq!(v["username"], "alice");
    assert_eq!(v["login_required"], true);
    assert_eq!(v["provider"], "proxy");
    assert_eq!(v["logout_url"], "/oauth2/sign_out");
    assert_eq!(v["email"], "alice@example.com");
    assert_eq!(v["groups"], json!(["ops", "dev"]));
    // A route that needs the application session works for that request.
    let r = call(
        &h,
        Some(PROXY),
        Method::GET,
        "/api/clusters",
        &[("x-forwarded-user", b"alice")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn the_headers_of_anyone_else_are_ignored() {
    let h = harness("").await;
    // A client that reaches the port directly, and a request without a known peer.
    for peer in [Some(STRANGER), None] {
        let v = me(
            &h,
            peer,
            &[("x-forwarded-user", b"root"), ("x-groups", b"admins")],
        )
        .await;
        assert_eq!(v["username"], json!(null), "{peer:?}");
        assert_eq!(v["provider"], "proxy");
        assert_eq!(v["groups"], json!(null), "no group of a stranger either");
        let r = call(
            &h,
            peer,
            Method::POST,
            "/api/connect",
            &[
                ("x-forwarded-user", b"root"),
                ("x-requested-with", b"aperio"),
                ("content-type", b"application/json"),
            ],
        )
        .await;
        assert_eq!(
            r.status,
            StatusCode::UNAUTHORIZED,
            "{peer:?}: {}",
            r.body_text()
        );
    }
    // 10.0.1.1 is in the same /8 as the proxy but not in the configured /24.
    let v = me(&h, Some("10.0.1.1"), &[("x-forwarded-user", b"root")]).await;
    assert_eq!(v["username"], json!(null));
}

#[tokio::test]
async fn spoofed_forwarding_headers_do_not_make_a_peer_a_proxy() {
    let h = harness("[server]\ntrusted_proxies = [\"10.0.0.0/24\"]\n").await;
    // The proxy list is the TCP peer's business; none of these can promote a stranger.
    let v = me(
        &h,
        Some(STRANGER),
        &[
            ("x-forwarded-for", b"10.0.0.5"),
            ("forwarded", b"for=10.0.0.5"),
            ("x-real-ip", b"10.0.0.5"),
            ("x-forwarded-user", b"root"),
        ],
    )
    .await;
    assert_eq!(v["username"], json!(null));
}

#[tokio::test]
async fn a_changed_or_missing_header_ends_the_session_at_once() {
    let h = harness("").await;
    let hdr = |u: &'static [u8]| [("x-forwarded-user", u)];
    assert_eq!(
        me(&h, Some(PROXY), &hdr(b"alice")).await["username"],
        "alice"
    );
    assert_eq!(me(&h, Some(PROXY), &hdr(b"bob")).await["username"], "bob");
    assert_eq!(me(&h, Some(PROXY), &[]).await["username"], json!(null));
    assert_eq!(
        me(&h, Some(PROXY), &hdr(b"  ")).await["username"],
        json!(null)
    );
    assert_eq!(
        me(&h, Some(PROXY), &hdr(b"alice")).await["username"],
        "alice"
    );
}

#[tokio::test]
async fn ambiguous_and_hostile_header_values_are_not_a_login() {
    let h = harness("").await;
    // Two user headers: the proxy's and a client's copy.
    let v = me(
        &h,
        Some(PROXY),
        &[
            ("x-forwarded-user", b"alice"),
            ("x-forwarded-user", b"root"),
        ],
    )
    .await;
    assert_eq!(v["username"], json!(null));
    for bad in [&b"al\tice"[..], b"a:b", b"\xff\xfe", &[b'a'; 300][..]] {
        let v = me(&h, Some(PROXY), &[("x-forwarded-user", bad)]).await;
        assert_eq!(v["username"], json!(null), "{bad:?}");
    }
    // Header names are case-insensitive on the wire (HTTP/1.1 clients may send any case).
    let v = me(&h, Some(PROXY), &[("X-Forwarded-User", b"alice")]).await;
    assert_eq!(v["username"], "alice");
}

#[tokio::test]
async fn there_is_no_login_form_and_no_session_of_its_own() {
    let h = harness("").await;
    let r = h.try_login("alice", "pw").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body_text());
    let r = h.post("/api/auth/logout", &json!({})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // A leftover cookie is not honored (and is deleted).
    let r = call(
        &h,
        Some(STRANGER),
        Method::GET,
        "/api/auth/me",
        &[("cookie", b"ap_session=abc")],
    )
    .await;
    assert!(
        r.set_cookies()
            .iter()
            .any(|c| c.starts_with("ap_session=") && c.contains("Max-Age=0")),
        "{:?}",
        r.set_cookies()
    );
}

#[tokio::test]
async fn the_cluster_list_can_stay_behind_the_proxy_login() {
    let h = harness("[ui]\npublic_cluster_list = false\n").await;
    let r = call(
        &h,
        Some(STRANGER),
        Method::GET,
        "/api/clusters",
        &[("x-forwarded-user", b"root")],
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = call(
        &h,
        Some(PROXY),
        Method::GET,
        "/api/clusters",
        &[("x-forwarded-user", b"alice")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["clusters"][0]["auth"], "basic");
    assert_eq!(r.value()["login_forwards_credentials"], false);
}

#[tokio::test]
async fn the_server_wide_trusted_list_stands_in_when_the_section_has_none() {
    let url = start_mock(20, 3, None).await;
    let toml = "[server]\ntrusted_proxies = [\"10.0.0.0/24\"]\n[auth]\nprovider = \"proxy\"\n[auth.proxy]\n";
    let h = harness_from(config(&url, toml));
    assert_eq!(
        me(&h, Some(PROXY), &[("x-forwarded-user", b"alice")]).await["username"],
        "alice"
    );
    assert_eq!(
        me(&h, Some(STRANGER), &[("x-forwarded-user", b"alice")]).await["username"],
        json!(null)
    );
}

#[test]
fn a_cluster_in_login_mode_is_refused_at_start() {
    let url = "http://127.0.0.1:1";
    let mut cfg = config(url, &auth_toml(""));
    cfg.clusters[0].auth = Some(ap_api::ClusterAuthMode::Login);
    let section = cfg.auth.proxy.clone().unwrap();
    let provider: Arc<dyn AuthProvider> =
        Arc::new(ProxyProvider::new(&section, &cfg.server).unwrap());
    let err = ap_server::AppState::new(
        cfg,
        Some(provider),
        ap_server::StateOptions {
            master_key: ap_server::secret::MasterKey::from_bytes(common::MASTER),
            secure_cookies: true,
        },
    )
    .err()
    .expect("refused");
    let text = err.to_string();
    assert!(
        text.contains("login") && text.contains("proxy") && text.contains("mock"),
        "{text}"
    );
}
