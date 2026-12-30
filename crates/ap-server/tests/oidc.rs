//! The OpenID Connect login through the whole app: the redirect to the provider, the callback,
//! the cookies on both, and every refusal, against the mock identity provider.

mod common;
#[path = "support/oidc.rs"]
mod support;

use ap_mockidp::Fault;
use axum::http::{Method, StatusCode};
use common::{Harness, MASTER};
use serde_json::json;
use support::{APP, location, set_cookie, start, value_of, visit_idp};

fn host(host: &str) -> [(&str, &str); 1] {
    [("host", Box::leak(host.to_owned().into_boxed_str()) as &str)]
}

/// Opens the login route and returns the provider's authorization URL and the flow cookie value.
async fn begin(h: &Harness, query: &str) -> (String, String) {
    let r = h
        .raw(
            Method::GET,
            &format!("/api/auth/oidc/login{query}"),
            None,
            &host(APP),
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body_text());
    let cookie = set_cookie(&r, "ap_oidc").expect("flow cookie").to_owned();
    (location(&r), value_of(&cookie).to_owned())
}

async fn callback(h: &Harness, path_and_query: &str, flow_cookie: Option<&str>) -> common::Resp {
    let cookie = flow_cookie.map(|c| format!("ap_oidc={c}"));
    let mut headers = vec![("host", APP)];
    if let Some(c) = &cookie {
        headers.push(("cookie", c.as_str()));
    }
    h.raw(Method::GET, path_and_query, None, &headers).await
}

#[tokio::test]
async fn the_flow_signs_the_user_in_and_the_cookies_are_hardened() {
    let o = start("", "").await;
    let h = &o.harness;
    let (authorize_url, flow_cookie) = begin(h, "?next=%23%2Fc%2Fmock%2Findices").await;
    assert!(
        authorize_url.starts_with(&o.idp.issuer()),
        "{authorize_url}"
    );

    // The flow cookie: Lax (it has to come back with the provider's cross-site redirect), but
    // otherwise as locked down as the session cookie, and only for the callback's directory.
    let r = h
        .raw(
            Method::GET,
            "/api/auth/oidc/login?next=%23%2Fc%2Fmock%2Findices",
            None,
            &host(APP),
        )
        .await;
    let set = set_cookie(&r, "ap_oidc").unwrap();
    for part in [
        "HttpOnly",
        "SameSite=Lax",
        "Path=/api/auth/oidc/",
        "Max-Age=600",
        "Secure",
    ] {
        assert!(set.contains(part), "{part} missing in {set}");
    }
    assert!(!set.contains("Strict"));
    assert_eq!(r.header("cache-control"), Some("no-store"));

    let back = visit_idp(&authorize_url, None).await;
    assert!(back.starts_with("/api/auth/oidc/callback?code="), "{back}");
    let r = callback(h, &back, Some(&flow_cookie)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(location(&r), "https://localhost:9100/#/c/mock/indices");
    let session = set_cookie(&r, "ap_session").expect("session cookie");
    for part in ["HttpOnly", "SameSite=Strict", "Secure"] {
        assert!(session.contains(part), "{part} missing in {session}");
    }
    let cleared = set_cookie(&r, "ap_oidc").expect("flow cookie cleared");
    assert!(cleared.contains("Max-Age=0") && cleared.contains("SameSite=Lax"));

    // The session works, and carries no Elasticsearch password.
    let mut signed_in = Harness::new(o.state.clone());
    signed_in.cookie = Some(value_of(session).to_owned());
    let me = signed_in.get("/api/auth/me").await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.value()["username"], "alice");
    let codec = ap_auth::SessionCodec::new(
        ap_server::secret::MasterKey::from_bytes(MASTER).session_key(),
        std::time::Duration::from_secs(1800),
        std::time::Duration::from_secs(43_200),
    );
    let decoded = codec
        .decode(value_of(session), ap_auth::session::unix_now())
        .unwrap();
    assert_eq!(decoded.username(), "alice");
    assert_eq!(decoded.password(), "");
    // The cluster, which has no mode of its own, takes an account typed for it.
    let clusters = signed_in.get("/api/clusters").await.value();
    assert_eq!(clusters["clusters"][0]["auth"], "basic");
    let summary = signed_in.get("/api/c/mock/summary").await;
    assert_eq!(summary.error_kind(), "cluster_unauthenticated");
}

#[tokio::test]
async fn the_flow_cookie_is_encrypted_and_changes_every_time() {
    let o = start("", "").await;
    let (url, a) = begin(&o.harness, "").await;
    let (_, b) = begin(&o.harness, "").await;
    assert_ne!(a, b);
    let nonce = url::Url::parse(&url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "nonce")
        .unwrap()
        .1
        .into_owned();
    assert!(!a.contains(&nonce));
    assert!(!a.contains("state"));
}

#[tokio::test]
async fn failures_go_back_to_the_login_screen_with_a_code_and_set_no_session() {
    let o = start("", "").await;
    let h = &o.harness;
    // No cookie.
    let (url, flow) = begin(h, "").await;
    let back = visit_idp(&url, None).await;
    let r = callback(h, &back, None).await;
    assert_eq!(
        location(&r),
        "https://localhost:9100/#/login?error=state_mismatch"
    );
    assert!(set_cookie(&r, "ap_session").is_none());
    // A forged state.
    let forged = back.replace("state=", "state=x");
    let r = callback(h, &forged, Some(&flow)).await;
    assert_eq!(
        location(&r),
        "https://localhost:9100/#/login?error=state_mismatch"
    );
    // A cookie from the wrong key.
    let r = callback(
        h,
        &back,
        Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
    )
    .await;
    assert_eq!(
        location(&r),
        "https://localhost:9100/#/login?error=state_mismatch"
    );
    // The provider's refusals, each its own code.
    for (fault, code) in [
        (Fault::TamperSignature, "invalid_signature"),
        (Fault::WrongIssuer, "issuer_mismatch"),
        (Fault::WrongAudience, "audience_mismatch"),
        (Fault::WrongNonce, "nonce_mismatch"),
        (Fault::Expired, "expired_token"),
        (Fault::TokenRedirectMismatch, "redirect_uri_mismatch"),
        (Fault::TokenInvalidGrant, "token_exchange_failed"),
        (Fault::DiscoveryDown, "discovery_failed"),
    ] {
        // The discovery fault has to hit a fresh provider (the document is cached).
        let o = start("", "").await;
        o.idp.set_fault(fault.clone());
        let r = o
            .harness
            .raw(Method::GET, "/api/auth/oidc/login", None, &host(APP))
            .await;
        if code == "discovery_failed" {
            assert_eq!(
                location(&r),
                "https://localhost:9100/#/login?error=discovery_failed"
            );
            assert!(set_cookie(&r, "ap_oidc").is_none());
            continue;
        }
        let flow = value_of(set_cookie(&r, "ap_oidc").unwrap()).to_owned();
        let back = visit_idp(&location(&r), None).await;
        let r = callback(&o.harness, &back, Some(&flow)).await;
        assert_eq!(
            location(&r),
            format!("https://localhost:9100/#/login?error={code}"),
            "{fault:?}"
        );
        assert!(set_cookie(&r, "ap_session").is_none(), "{fault:?}");
        assert!(
            set_cookie(&r, "ap_oidc").is_some_and(|c| c.contains("Max-Age=0")),
            "the flow cookie is dropped after a failure too"
        );
    }
}

#[tokio::test]
async fn a_denied_sign_in_at_the_provider() {
    let o = start("", "").await;
    o.idp.set_fault(Fault::AuthorizeDenied);
    let (url, flow) = begin(&o.harness, "").await;
    let back = visit_idp(&url, None).await;
    assert!(back.contains("error=access_denied"));
    let r = callback(&o.harness, &back, Some(&flow)).await;
    assert_eq!(
        location(&r),
        "https://localhost:9100/#/login?error=access_denied"
    );
}

#[tokio::test]
async fn groups_decide_who_may_sign_in() {
    let o = start(
        "groups_claim = \"groups\"\nallowed_groups = [\"aperio-admins\"]",
        "",
    )
    .await;
    let h = &o.harness;
    for (user, expected) in [
        ("alice", "https://localhost:9100/#/login"),
        (
            "bob",
            "https://localhost:9100/#/login?error=not_in_allowed_groups",
        ),
    ] {
        let (url, flow) = begin(h, "").await;
        let back = visit_idp(&url, Some(user)).await;
        let r = callback(h, &back, Some(&flow)).await;
        assert_eq!(location(&r), expected, "{user}");
        assert_eq!(set_cookie(&r, "ap_session").is_some(), user == "alice");
    }
}

#[tokio::test]
async fn a_next_target_outside_the_app_is_dropped() {
    let o = start("", "").await;
    for evil in [
        "https%3A%2F%2Fevil.example%2F",
        "%2F%2Fevil.example",
        "%23%2Flogin",
        "%23%2F%0d%0aSet-Cookie%3Ax%3D1",
    ] {
        let (url, flow) = begin(&o.harness, &format!("?next={evil}")).await;
        let back = visit_idp(&url, None).await;
        let r = callback(&o.harness, &back, Some(&flow)).await;
        assert_eq!(location(&r), "https://localhost:9100/#/login", "{evil}");
    }
}

#[tokio::test]
async fn the_public_address_comes_from_the_configuration_when_it_is_set() {
    let o = start("external_url = \"https://aperio.example.com/tools\"", "").await;
    let (url, flow) = begin(&o.harness, "?next=%23%2Fconnect").await;
    let q: std::collections::HashMap<_, _> = url::Url::parse(&url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(
        q["redirect_uri"],
        "https://aperio.example.com/tools/api/auth/oidc/callback"
    );
    let r = o
        .harness
        .raw(
            Method::GET,
            "/api/auth/oidc/login",
            None,
            &host("evil.example"),
        )
        .await;
    assert!(
        set_cookie(&r, "ap_oidc")
            .unwrap()
            .contains("Path=/tools/api/auth/oidc/")
    );
    let _ = flow;
}

#[tokio::test]
async fn behind_a_trusted_proxy_the_forwarded_headers_give_the_address() {
    let o = start("", "[server]\ntrusted_proxies = [\"10.0.0.5\"]\n").await;
    let forwarded = [
        ("host", "internal:9000"),
        ("x-forwarded-proto", "https"),
        ("x-forwarded-host", "aperio.example.com"),
    ];
    let redirect_uri = |r: &common::Resp| {
        let q: std::collections::HashMap<_, _> = url::Url::parse(&location(r))
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        q["redirect_uri"].clone()
    };
    // From the proxy in `server.trusted_proxies` the forwarded scheme and host count.
    let h = o.harness.with_peer("10.0.0.5");
    let r = h
        .raw(Method::GET, "/api/auth/oidc/login", None, &forwarded)
        .await;
    assert_eq!(
        redirect_uri(&r),
        "https://aperio.example.com/api/auth/oidc/callback"
    );
    // A host that is not a host is refused instead of being put into a redirect.
    let r = h
        .raw(
            Method::GET,
            "/api/auth/oidc/login",
            None,
            &host("a.com/evil?x"),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // From any other peer (a client that reaches the port directly) they are ignored: the
    // callback is built from the Host header.
    let h = h.with_peer("203.0.113.9");
    let r = h
        .raw(Method::GET, "/api/auth/oidc/login", None, &forwarded)
        .await;
    assert_eq!(
        redirect_uri(&r),
        "https://internal:9000/api/auth/oidc/callback"
    );
}

#[tokio::test]
async fn the_base_path_is_part_of_the_callback_and_of_the_cookie_path() {
    let o = start("", "[server]\nbase_path = \"/aperio/\"").await;
    let r = o
        .harness
        .raw(Method::GET, "/aperio/api/auth/oidc/login", None, &host(APP))
        .await;
    let set = set_cookie(&r, "ap_oidc").unwrap();
    assert!(set.contains("Path=/aperio/api/auth/oidc/"), "{set}");
    let q: std::collections::HashMap<_, _> = url::Url::parse(&location(&r))
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(
        q["redirect_uri"],
        "https://localhost:9100/aperio/api/auth/oidc/callback"
    );
}

#[tokio::test]
async fn the_password_login_is_closed_and_the_login_screen_is_told() {
    let o = start("display_name = \"Acme SSO\"", "").await;
    let r = o.harness.try_login("alice", "secret").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(r.body_text().contains("single sign-on"));
    let ui = o.harness.get("/api/ui").await.value();
    assert_eq!(
        ui["login"],
        json!({"kind": "oidc", "display_name": "Acme SSO"})
    );
    let me = o.harness.get("/api/auth/me").await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_server_without_oidc_has_no_oidc_routes() {
    let h = Harness::dev("http://127.0.0.1:1", "");
    for path in ["/api/auth/oidc/login", "/api/auth/oidc/callback"] {
        assert_eq!(h.get(path).await.status, StatusCode::NOT_FOUND, "{path}");
    }
    let ui = h.get("/api/ui").await.value();
    assert_eq!(
        ui["login"],
        json!({"kind": "password", "display_name": null})
    );
}

#[tokio::test]
async fn a_login_cluster_is_refused_with_single_sign_on() {
    let o = start("", "").await;
    let config = ap_config::Config::from_toml(&format!(
        "[auth]\nprovider = \"oidc\"\n[auth.oidc]\nissuer = \"{}\"\nclient_id = \"a\"\n\
         [[clusters]]\nid = \"c\"\nname = \"C\"\nurl = \"http://127.0.0.1:1\"\nauth = \"login\"\n",
        o.idp.issuer()
    ))
    .unwrap();
    let provider = ap_auth::OidcProvider::new_with_env(
        config.auth.oidc.as_ref().unwrap(),
        "/",
        &ap_server::secret::MasterKey::from_bytes(MASTER).session_key(),
        None,
    )
    .unwrap();
    let err = ap_server::AppState::new(
        config,
        Some(std::sync::Arc::new(provider)),
        ap_server::StateOptions {
            master_key: ap_server::secret::MasterKey::from_bytes(MASTER),
            secure_cookies: true,
        },
    )
    .err()
    .expect("a login cluster must stop the start")
    .to_string();
    assert!(
        err.contains("\"c\"") && err.contains("\"oidc\"") && err.contains("basic"),
        "{err}"
    );
    // A typed URL cannot ask for it either.
    let mut signed_in = Harness::new(o.state.clone());
    let (url, flow) = begin(&signed_in, "").await;
    let back = visit_idp(&url, None).await;
    let r = callback(&signed_in, &back, Some(&flow)).await;
    signed_in.cookie = Some(value_of(set_cookie(&r, "ap_session").unwrap()).to_owned());
    let r = signed_in
        .post(
            "/api/connect",
            &json!({"url": "http://127.0.0.1:1", "auth": "login"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body_text().contains("Elasticsearch password"),
        "{}",
        r.body_text()
    );
}

#[tokio::test]
async fn sign_out_ends_the_session_and_can_leave_for_the_provider() {
    // Off by default: 204 and the cookie is cleared.
    let o = start("", "").await;
    let r = o.harness.post("/api/auth/logout", &json!({})).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(set_cookie(&r, "ap_session").is_some_and(|c| c.contains("Max-Age=0")));
    // On: 200 with the end-session address, and the cookie is cleared as well.
    let o = start(
        "logout_redirect = true\nexternal_url = \"https://aperio.example.com/a\"",
        "",
    )
    .await;
    let r = o.harness.post("/api/auth/logout", &json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    let target = r.value()["redirect_url"].as_str().unwrap().to_owned();
    let url = url::Url::parse(&target).unwrap();
    let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(url.path(), "/logout");
    assert_eq!(q["client_id"], "aperio");
    assert_eq!(
        q["post_logout_redirect_uri"],
        "https://aperio.example.com/a/"
    );
    assert!(!q.contains_key("id_token_hint"));
    assert!(set_cookie(&r, "ap_session").is_some_and(|c| c.contains("Max-Age=0")));
}
