//! Credentials that belong to the cluster (ARCHITECTURE 4.2 and 5.15): the three modes, the
//! per-tab cookie (one cluster per browser tab), the sign-in and inherit endpoints, and a server
//! without an application login. Driven against the mock ES, which can require basic auth, answer
//! 401 on demand, and pretend to run without security. The harness plays one browser tab with the
//! id `common::DEFAULT_TAB`; tests of several tabs change `Harness::tab` between requests.

mod common;

use std::sync::Arc;
use std::time::Duration;

use ap_auth::session::unix_now;
use ap_auth::{Session, SessionCodec, TabId, cluster_cookie_name, tab_cookie_name};
use ap_config::Config;
use ap_es::BasicAuth;
use ap_server::devauth::DevAuthProvider;
use ap_server::secret::MasterKey;
use axum::http::{Method, StatusCode};
use common::sse::Stream;
use common::{Harness, Resp, start_mock, start_mock_state, state_with, state_without_login};
use serde_json::{Value, json};

const PW: &str = "Tr0ub4dor&3-cluster";

/// A config with one cluster per `(id, url, auth)`; an empty `auth` leaves the key out.
fn cfg(clusters: &[(&str, &str, &str)], extra: &str) -> Config {
    let mut text = format!("{extra}\n");
    for (id, url, auth) in clusters {
        text.push_str(&format!(
            "[[clusters]]\nid = \"{id}\"\nname = \"{id}\"\nurl = \"{url}\"\n"
        ));
        if !auth.is_empty() {
            text.push_str(&format!("auth = \"{auth}\"\n"));
        }
    }
    Config::from_toml(&text).expect("config")
}

fn codec() -> SessionCodec {
    SessionCodec::new(
        MasterKey::from_bytes(common::MASTER).session_key(),
        Duration::from_secs(30 * 60),
        Duration::from_secs(12 * 3600),
    )
}

async fn sign_in(h: &mut Harness, cluster: &str, user: &str, password: &str) -> Resp {
    let resp = h
        .post(
            &format!("/api/c/{cluster}/session"),
            &json!({"username": user, "password": password}),
        )
        .await;
    h.absorb(&resp);
    resp
}

/// A harness without an application login, one `basic` cluster `mock` on a mock that needs
/// `elastic` / [`PW`].
async fn basic_harness(extra: &str) -> Harness {
    let url = start_mock(150, 5, Some(("elastic", PW))).await;
    Harness::open(cfg(&[("mock", &url, "basic")], extra))
}

/// The tab the harness plays by default.
const TAB: &str = common::DEFAULT_TAB;

fn tab_id(id: &str) -> TabId {
    TabId::parse(id).expect("valid tab id")
}

/// The name of the cookie of tab `id`.
fn tab_name(id: &str) -> String {
    tab_cookie_name(&tab_id(id))
}

/// The cookie value of a session for `cluster` in tab `id`, as the server would issue it.
fn tab_value(session: &Session, cluster: &str, id: &str) -> String {
    codec()
        .encode_tab(session, cluster, &tab_id(id))
        .expect("encode")
}

fn cookie_name(resp: &Resp) -> String {
    resp.set_cookies()[0].split('=').next().unwrap().to_owned()
}

// ------------------------------------------------------------------ provider none

#[tokio::test]
async fn without_an_application_login_me_never_asks_for_one() {
    let h = basic_harness("").await;
    let r = h.get("/api/auth/me").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.value(),
        json!({"username": null, "login_required": false})
    );
    assert!(r.set_cookies().is_empty());
    // A leftover application cookie is ignored (and cleared), never a 401.
    let r = h
        .get_with("/api/auth/me", &[("cookie", "ap_session=garbage")])
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["username"], Value::Null);
    let cleared = r.set_cookies();
    assert_eq!(cleared.len(), 1);
    assert!(cleared[0].starts_with("ap_session=;") && cleared[0].contains("Max-Age=0"));
}

#[tokio::test]
async fn without_an_application_login_the_login_endpoints_are_not_found() {
    let h = basic_harness("").await;
    let r = h.try_login("alice", "secret").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.error_kind(), "not_found");
    assert!(
        r.value()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no application login")
    );
    assert!(r.set_cookies().is_empty());
    let r = h.post("/api/auth/logout", &json!({})).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(r.set_cookies().is_empty());
    // The CSRF rule still comes first.
    let r = h
        .raw(Method::POST, "/api/auth/login", Some(b"{}".to_vec()), &[])
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn clusters_list_reports_modes_and_needs_no_login_without_a_provider() {
    let url = "http://127.0.0.1:1";
    let h = Harness::open(cfg(
        &[
            ("unset", url, ""),
            ("typed", url, "basic"),
            ("open", url, "none"),
        ],
        "",
    ));
    let r = h.get("/api/clusters").await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.value();
    assert_eq!(v["login_required"], false);
    let by_id = |id: &str| {
        v["clusters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
            .clone()
    };
    // Default without a provider: `basic`. Whether anybody is signed in is not part of the list
    // (the cluster cookie never reaches this route): GET /c/{c}/session tells.
    assert_eq!(by_id("unset")["auth"], "basic");
    assert_eq!(by_id("typed")["auth"], "basic");
    assert_eq!(by_id("open")["auth"], "none");
    for c in v["clusters"].as_array().unwrap() {
        assert!(c.get("signed_in").is_none(), "{c}");
    }
}

#[tokio::test]
async fn a_login_cluster_without_an_application_login_is_a_startup_error() {
    let config = cfg(
        &[
            ("a", "http://127.0.0.1:1", ""),
            ("b", "http://127.0.0.1:1", "login"),
        ],
        "",
    );
    let err = match ap_server::AppState::new(
        config,
        None,
        ap_server::StateOptions {
            master_key: MasterKey::from_bytes(common::MASTER),
            secure_cookies: true,
        },
    ) {
        Ok(_) => panic!("must not start"),
        Err(e) => e,
    };
    let message = err.to_string();
    assert!(
        message.contains("\"b\"") && message.contains("auth = \"login\""),
        "{message}"
    );
    assert!(message.contains("no application login"), "{message}");
}

#[tokio::test]
async fn an_unset_mode_follows_the_login_provider() {
    // With a login provider the default is `login`.
    let url = "http://127.0.0.1:1";
    let mut h = Harness::new(state_with(
        cfg(
            &[("unset", url, ""), ("typed", url, "basic")],
            "[ui]\npublic_cluster_list = false",
        ),
        Arc::new(DevAuthProvider),
    ));
    assert_eq!(
        h.get("/api/clusters").await.status,
        StatusCode::UNAUTHORIZED
    );
    h.login("alice", "pw").await;
    let v = h.get("/api/clusters").await.value();
    assert_eq!(v["login_required"], true);
    assert_eq!(v["clusters"][0]["auth"], "login");
    assert_eq!(v["clusters"][1]["auth"], "basic");
}

// ------------------------------------------------------------------ mode none

#[tokio::test]
async fn mode_none_needs_no_credentials_and_all_visitors_share_one_snapshot() {
    let url = start_mock(150, 5, None).await;
    let h = Harness::open(cfg(&[("mock", &url, "none")], ""));
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["counts"]["indices"], 150);
    // Visitors with all sorts of cookies are the same anonymous caller: one cache entry.
    for cookie in ["ap_session=junk", "ap_c_0123456789abcdef=junk", "x=y"] {
        let r = h
            .get_with("/api/c/mock/indices?limit=3", &[("cookie", cookie)])
            .await;
        assert_eq!(r.status, StatusCode::OK);
    }
    assert_eq!(h.state.caches.len(), 1);
    let key = h.state.cache_key(&BasicAuth::anonymous());
    assert_eq!(key, ap_server::state::ANONYMOUS_CACHE_KEY);
    // No user, not even one named "anonymous", can land on that key.
    for user in ["anonymous", "", "\u{0}anonymous"] {
        assert_ne!(
            h.state.cache_key(&BasicAuth::new(user, "pw")),
            key,
            "{user:?}"
        );
    }
    // A sign-in makes no sense there.
    let r = h
        .post(
            "/api/c/mock/session",
            &json!({"username": "a", "password": "b"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn mode_none_against_a_cluster_that_wants_credentials_asks_for_them() {
    // The mock requires a password but the cluster is configured as open: ES answers 401.
    let url = start_mock(50, 3, Some(("elastic", PW))).await;
    let h = Harness::open(cfg(&[("mock", &url, "none")], ""));
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    assert!(r.value()["error"]["es"].is_null());
}

// ------------------------------------------------------------------ mode basic

#[tokio::test]
async fn basic_mode_without_a_cookie_is_cluster_unauthenticated() {
    let h = basic_harness("").await;
    for path in [
        "/api/c/mock/summary",
        "/api/c/mock/indices",
        "/api/c/mock/cat",
        "/api/c/mock/settings",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "cluster_unauthenticated", "{path}");
        assert_eq!(
            r.value()["error"]["message"],
            "this cluster needs credentials"
        );
    }
    let r = h.get("/api/c/mock/events").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
}

#[tokio::test]
async fn basic_sign_in_with_a_wrong_password_is_invalid_credentials_and_sets_no_cookie() {
    let mut h = basic_harness("").await;
    let r = sign_in(&mut h, "mock", "elastic", "wrong").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "invalid_credentials");
    assert_eq!(
        r.value()["error"]["message"],
        "wrong username or password for this cluster"
    );
    assert!(r.set_cookies().is_empty());
    assert!(h.jar.is_empty());
    assert_eq!(
        h.get("/api/c/mock/summary").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn basic_sign_in_sets_a_hardened_tab_cookie_and_data_flows() {
    let mut h = basic_harness("").await;
    let r = sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value(), json!({"username": "elastic"}));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 1);
    let c = &cookies[0];
    assert!(c.starts_with(&format!("{}=", tab_name(TAB))), "{c}");
    assert!(c.starts_with(&format!("ap_t_{TAB}=")));
    for attr in [
        "HttpOnly",
        "SameSite=Strict",
        "Secure",
        "Path=/api/;",
        "Max-Age=43200",
    ] {
        assert!(c.contains(attr), "{attr} missing from {c}");
    }
    // Not bound to the cluster by path any more: no cluster id in the cookie at all.
    assert!(!c.contains("/api/c/") && !c.contains("mock"));
    // Neither the password nor the user name is readable in the cookie.
    assert!(!c.contains(PW) && !c.contains("elastic"));

    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["counts"]["indices"], 150);
    assert!(
        r.set_cookies().is_empty(),
        "a fresh cookie needs no re-issue"
    );
    assert_eq!(
        h.get("/api/c/mock/indices?limit=2").await.status,
        StatusCode::OK
    );
    assert_eq!(h.get("/api/c/mock/cat/nodes").await.status, StatusCode::OK);

    // The list of clusters only says how the cluster gets its credentials.
    let v = h.get("/api/clusters").await.value();
    assert_eq!(v["clusters"][0]["auth"], "basic");
    assert!(v["clusters"][0].get("signed_in").is_none());
}

#[tokio::test]
async fn the_tab_cookie_path_includes_the_base_path() {
    let mut h = basic_harness("[server]\nbase_path = \"/aperio/\"").await;
    let r = sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.set_cookies()[0].contains("Path=/aperio/api/;"),
        "{}",
        r.set_cookies()[0]
    );
    assert_eq!(h.get("/api/c/mock/summary").await.status, StatusCode::OK);
    let out = h.delete("/api/c/mock/session").await;
    assert!(out.set_cookies()[0].contains("Path=/aperio/api/;"));
}

#[tokio::test]
async fn sign_out_clears_the_tab_cookie() {
    let mut h = basic_harness("").await;
    sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(h.get("/api/c/mock/summary").await.status, StatusCode::OK);
    let out = h.delete("/api/c/mock/session").await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    let c = &out.set_cookies()[0];
    assert!(c.starts_with(&format!("{}=;", cookie_name(&out))), "{c}");
    for attr in ["Max-Age=0", "HttpOnly", "SameSite=Strict", "Path=/api/;"] {
        assert!(c.contains(attr), "{attr} missing from {c}");
    }
    h.absorb(&out);
    assert!(h.jar.is_empty());
    assert_eq!(
        h.get("/api/c/mock/summary").await.status,
        StatusCode::UNAUTHORIZED
    );
    // Signing out when not signed in is fine too.
    assert_eq!(
        h.delete("/api/c/mock/session").await.status,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn the_session_endpoints_need_the_csrf_header_and_a_basic_cluster() {
    let mut h = basic_harness("").await;
    for m in [Method::POST, Method::DELETE] {
        let r = h
            .raw(
                m,
                "/api/c/mock/session",
                Some(br#"{"username":"elastic","password":"x"}"#.to_vec()),
                &[("content-type", "application/json")],
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    // Unknown cluster, and clusters that are not in mode basic.
    let r = h
        .post(
            "/api/c/nope/session",
            &json!({"username": "a", "password": "b"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let url = "http://127.0.0.1:1";
    let mut other = Harness::new(state_with(
        cfg(&[("l", url, "login"), ("n", url, "none")], ""),
        Arc::new(DevAuthProvider),
    ));
    // (Signed in to the application: without that the sign-in is a 401, see further below.)
    other.login("alice", "pw").await;
    for cluster in ["l", "n"] {
        let r = other
            .post(
                &format!("/api/c/{cluster}/session"),
                &json!({"username": "a", "password": "b"}),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{cluster}");
        assert_eq!(r.error_kind(), "bad_request");
    }
    // Malformed input is refused before ES is asked.
    for body in [
        json!({"username": "", "password": "x"}),
        json!({"username": "a", "password": ""}),
        json!({"username": "a:b", "password": "x"}),
        json!({"username": "a\nb", "password": "x"}),
        json!({"username": "a"}),
        json!({"username": "a", "password": 5}),
    ] {
        let r = sign_in_raw(&mut h, &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
        assert!(r.set_cookies().is_empty());
    }
}

async fn sign_in_raw(h: &mut Harness, body: &Value) -> Resp {
    h.post("/api/c/mock/session", body).await
}

const TAB_2: &str = "second-tab-0000000000";

/// Looks at the jar like a browser would: the value of the cookie `name`.
fn jar_value(h: &Harness, name: &str) -> Option<String> {
    h.jar
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.clone())
}

#[tokio::test]
async fn two_clusters_in_two_tabs_stay_isolated() {
    let url_a = start_mock(80, 3, Some(("alice", "pw-for-a"))).await;
    let url_b = start_mock(90, 4, Some(("bob", "pw-for-b"))).await;
    // One cookie jar (one browser), two tabs.
    let mut h = Harness::open(cfg(&[("a", &url_a, "basic"), ("b", &url_b, "basic")], ""));

    // Each cluster takes only its own account.
    assert_eq!(
        sign_in(&mut h, "a", "bob", "pw-for-b").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        sign_in(&mut h, "a", "alice", "pw-for-a").await.status,
        StatusCode::OK
    );
    assert_eq!(
        h.get("/api/c/a/summary").await.value()["counts"]["indices"],
        80
    );
    // Signed in to A is not signed in to B.
    let r = h.get("/api/c/b/summary").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    // Who is signed in where is what each cluster's own session route says.
    assert_eq!(h.get("/api/c/a/session").await.status, StatusCode::OK);
    assert_eq!(
        h.get("/api/c/b/session").await.error_kind(),
        "cluster_unauthenticated"
    );

    // A second tab of the same browser signs in to B and keeps its own cluster.
    h.tab = Some(TAB_2.to_owned());
    assert_eq!(
        h.get("/api/c/a/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
    assert_eq!(
        sign_in(&mut h, "b", "bob", "pw-for-b").await.status,
        StatusCode::OK
    );
    assert_eq!(
        h.get("/api/c/b/summary").await.value()["counts"]["indices"],
        90
    );
    assert_eq!(
        h.get("/api/c/a/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
    // Back in the first tab: still A, not B.
    h.tab = Some(TAB.to_owned());
    assert_eq!(
        h.get("/api/c/a/summary").await.value()["counts"]["indices"],
        80
    );
    assert_eq!(
        h.get("/api/c/b/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
    assert_eq!(h.jar.len(), 2);
    assert_ne!(h.jar[0].0, h.jar[1].0);

    // Signing out of A in the first tab leaves the second tab's B.
    let out = h.delete("/api/c/a/session").await;
    h.absorb(&out);
    assert_eq!(
        h.get("/api/c/a/summary").await.status,
        StatusCode::UNAUTHORIZED
    );
    h.tab = Some(TAB_2.to_owned());
    assert_eq!(h.get("/api/c/b/summary").await.status, StatusCode::OK);
    // Two clusters, two snapshots: the caches are per cluster.
    assert_eq!(h.state.caches.len(), 2);
}

#[tokio::test]
async fn signing_in_to_another_cluster_replaces_the_tabs_cookie_and_leaves_the_first_cluster_signed_out()
 {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("a", &url, "basic"), ("b", &url, "basic")], ""));
    assert_eq!(
        sign_in(&mut h, "a", "elastic", PW).await.status,
        StatusCode::OK
    );
    let name = tab_name(TAB);
    let first = jar_value(&h, &name).expect("cookie after the first sign-in");
    assert_eq!(h.get("/api/c/a/summary").await.status, StatusCode::OK);

    // The sign-in to B overwrites the same cookie name: still one cookie in the jar.
    let r = sign_in(&mut h, "b", "elastic", PW).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.set_cookies().len(), 1);
    assert!(r.set_cookies()[0].starts_with(&format!("{name}=")));
    assert_eq!(h.jar.len(), 1);
    let second = jar_value(&h, &name).unwrap();
    assert_ne!(first, second);
    assert_eq!(h.get("/api/c/b/summary").await.status, StatusCode::OK);

    // Back to A in this tab: signed out, so the UI shows the sign-in form...
    for path in ["/api/c/a/summary", "/api/c/a/session", "/api/c/a/events"] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "cluster_unauthenticated", "{path}");
        // ...but the cookie is still good for B, so this request does not clear it, and nothing in
        // the answer says which cluster it is for.
        assert!(r.set_cookies().is_empty(), "{path}: {:?}", r.set_cookies());
        assert!(!r.body_text().contains("\"b\""), "{path}");
    }
    assert_eq!(jar_value(&h, &name), Some(second));
    assert_eq!(h.get("/api/c/b/summary").await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_tab_cookie_is_bound_to_its_tab_and_its_cluster_even_when_replayed_by_hand() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    // Two clusters on the very same Elasticsearch with the very same account.
    let mut h = Harness::open(cfg(&[("a", &url, "basic"), ("b", &url, "basic")], ""));
    sign_in(&mut h, "a", "elastic", PW).await;
    let (name, value) = h.jar[0].clone();
    assert_eq!(name, tab_name(TAB));

    // (5) Replayed for another cluster: the cookie names its cluster inside the ciphertext. No
    // matter what the harness claims, B does not take it, and does not clear it either.
    let r = h.get("/api/c/b/summary").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    assert!(r.set_cookies().is_empty());

    // (4) The cookie of tab 1 copied by hand to the cookie name of tab 2, with the header of tab 2.
    let forged = format!("{}={value}", tab_name(TAB_2));
    let r = h
        .raw(
            Method::GET,
            "/api/c/a/summary",
            None,
            &[("cookie", &forged), ("x-aperio-tab", TAB_2)],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    // The copy is told to go away: it is not valid for any cluster.
    let cleared = r.set_cookies();
    assert_eq!(cleared.len(), 1, "{cleared:?}");
    assert!(cleared[0].starts_with(&format!("{}=;", tab_name(TAB_2))));
    assert!(cleared[0].contains("Max-Age=0") && cleared[0].contains("Path=/api/;"));
    // The header of tab 2 with the cookie under tab 1's name: nothing is found for tab 2 at all.
    let own = format!("{name}={value}");
    let r = h
        .raw(
            Method::GET,
            "/api/c/a/summary",
            None,
            &[("cookie", &own), ("x-aperio-tab", TAB_2)],
        )
        .await;
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    assert!(r.set_cookies().is_empty());
    // And the header of tab 1 with the cookie only under the name of tab 2.
    let r = h
        .raw(
            Method::GET,
            "/api/c/a/summary",
            None,
            &[("cookie", &forged), ("x-aperio-tab", TAB)],
        )
        .await;
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    // Under its own name, tab and cluster it keeps working.
    let r = h
        .raw(
            Method::GET,
            "/api/c/a/summary",
            None,
            &[("cookie", &own), ("x-aperio-tab", TAB)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    // The application session cookie, an old per-cluster cookie, and a cookie scoped the old way
    // are not tab cookies either.
    let mut app = Harness::new(state_with(
        cfg(&[("a", &url, "basic")], ""),
        Arc::new(DevAuthProvider),
    ));
    app.login("elastic", PW).await;
    let as_tab = format!("{}={}", tab_name(TAB), app.cookie.clone().unwrap());
    let r = app
        .get_with("/api/c/a/summary", &[("cookie", &as_tab)])
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    let old_scope = codec()
        .encode_scoped(&Session::new("elastic", PW, unix_now()), "a")
        .unwrap();
    let old_scope_tab = codec()
        .encode_scoped(
            &Session::new("elastic", PW, unix_now()),
            &format!("a|{TAB}"),
        )
        .unwrap();
    for value in [old_scope, old_scope_tab] {
        let r = h
            .raw(
                Method::GET,
                "/api/c/a/summary",
                None,
                &[
                    ("cookie", &format!("{}={value}", tab_name(TAB))),
                    ("x-aperio-tab", TAB),
                ],
            )
            .await;
        assert_eq!(r.error_kind(), "cluster_unauthenticated");
    }
}

#[tokio::test]
async fn broken_expired_and_oversized_tab_cookies_are_refused_and_cleared() {
    let h = basic_harness("").await;
    let name = tab_name(TAB);
    let now = unix_now();
    let c = codec();
    let expired = tab_value(&Session::new("elastic", PW, now - 13 * 3600), "mock", TAB);
    let idle = {
        let mut s = Session::new("elastic", PW, now - 3600);
        s = c.touch(&s, now - 3600);
        tab_value(&s, "mock", TAB)
    };
    let good = tab_value(&Session::new("elastic", PW, now), "mock", TAB);
    let mut tampered = good.clone().into_bytes();
    let last = tampered.len() - 2;
    tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
    let tampered = String::from_utf8(tampered).unwrap();
    for value in [
        expired,
        idle,
        tampered,
        "garbage".to_owned(),
        String::new(),
        "A".repeat(4097),
    ] {
        let r = h
            .get_with(
                "/api/c/mock/summary",
                &[("cookie", &format!("{name}={value}"))],
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::UNAUTHORIZED,
            "{}",
            &value[..value.len().min(12)]
        );
        assert_eq!(r.error_kind(), "cluster_unauthenticated");
        assert!(
            r.set_cookies()
                .iter()
                .any(|s| s.starts_with(&format!("{name}=;")) && s.contains("Max-Age=0")),
            "not cleared"
        );
    }
    // The sound one works.
    let r = h
        .get_with(
            "/api/c/mock/summary",
            &[("cookie", &format!("{name}={good}"))],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn the_tab_cookie_slides_but_keeps_its_absolute_end() {
    let h = basic_harness("").await;
    let name = tab_name(TAB);
    let now = unix_now();
    let c = codec();
    // Issued 2 h ago, last used 20 min ago (more than a quarter of the 30 min idle timeout).
    let mut s = Session::new("elastic", PW, now - 2 * 3600);
    s = c.touch(&s, now - 20 * 60);
    let value = tab_value(&s, "mock", TAB);
    let r = h
        .get_with(
            "/api/c/mock/summary",
            &[("cookie", &format!("{name}={value}"))],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    let cookie = &cookies[0];
    assert!(cookie.starts_with(&format!("{name}=")) && cookie.contains("Path=/api/;"));
    // 12 h from login, 2 h are gone.
    let max_age: u64 = cookie
        .split("Max-Age=")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((10 * 3600 - 5..=10 * 3600).contains(&max_age), "{max_age}");
    // The renewed cookie is a tab cookie of the same tab and cluster, with fresh activity.
    let renewed = cookie.split(';').next().unwrap().split_once('=').unwrap().1;
    let back = c
        .decode_tab(renewed, unix_now(), &tab_id(TAB))
        .expect("decodes under the same tab");
    assert!(back.is_for("mock") && !back.is_for("other"));
    assert_eq!(back.session.username(), "elastic");
    assert_eq!(back.session.issued_at(), now - 2 * 3600);
    assert!(back.session.last_activity() >= now);
}

#[tokio::test]
async fn es_rejecting_the_stored_credentials_is_cluster_unauthenticated() {
    let (url, mock) = start_mock_state(80, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    sign_in(&mut h, "mock", "elastic", PW).await;
    mock.faults().set_reject_auth(true);
    for path in [
        "/api/c/mock/summary",
        "/api/c/mock/cat/nodes",
        "/api/c/mock/settings",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "cluster_unauthenticated", "{path}");
        assert!(r.value()["error"]["es"].is_null(), "{path}");
    }
    // The stream refuses before it starts, with the same kind.
    let s = h.get("/api/c/mock/events").await;
    assert_eq!(s.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.error_kind(), "cluster_unauthenticated");
    // A write endpoint answers the same (the bulk stream reports per index instead).
    let r = h
        .raw(
            Method::PUT,
            "/api/c/mock/allocation",
            Some(br#"{"enable":"all"}"#.to_vec()),
            &[
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
                (
                    "cookie",
                    &h.cookie_header_for("/api/c/mock/allocation").unwrap(),
                ),
            ],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
}

#[tokio::test]
async fn in_login_mode_es_rejecting_the_password_stays_as_before() {
    let (url, mock) = start_mock_state(50, 3, Some(("alice", "pw"))).await;
    let mut h = Harness::new(state_with(
        cfg(&[("mock", &url, "login")], ""),
        Arc::new(DevAuthProvider),
    ));
    h.login("alice", "pw").await;
    mock.faults().set_reject_auth(true);
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "unauthorized");
    assert_eq!(r.value()["error"]["es"]["status"], 401);
}

#[tokio::test]
async fn the_event_stream_follows_the_cluster_credentials() {
    let (url, _mock) = start_mock_state(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    let denied = Stream::open(&h, None).await;
    assert_eq!(denied.status, StatusCode::UNAUTHORIZED);
    sign_in(&mut h, "mock", "elastic", PW).await;
    let mut open = Stream::open(&h, None).await;
    assert_eq!(open.status, StatusCode::OK);
    assert!(
        open.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let hello = open
        .next_event(Duration::from_secs(5))
        .await
        .expect("hello");
    assert_eq!(hello.event, "hello");
}

#[tokio::test]
async fn sign_in_attempts_are_throttled_per_cluster_address_and_user() {
    let url = start_mock(40, 3, Some(("elastic", PW))).await;
    // Two cluster ids, one Elasticsearch: they share the counter.
    let mut h = Harness::open(cfg(&[("a1", &url, "basic"), ("a2", &url, "basic")], ""));
    for i in 0..5 {
        let cluster = if i % 2 == 0 { "a1" } else { "a2" };
        let r = sign_in(&mut h, cluster, "elastic", &format!("guess{i}")).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{i}");
    }
    for cluster in ["a1", "a2"] {
        let r = sign_in(&mut h, cluster, "elastic", PW).await;
        assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{cluster}");
        assert!(r.header("retry-after").is_some());
        assert!(r.set_cookies().is_empty());
    }
    // Another account is unaffected, and so is the application login throttle.
    let r = sign_in(&mut h, "a1", "other", "x").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(h.state.throttle.is_empty());
}

#[tokio::test]
async fn a_cluster_that_is_down_is_unavailable_and_does_not_use_up_attempts() {
    let mut h = Harness::open(cfg(&[("mock", "http://127.0.0.1:1", "basic")], ""));
    for _ in 0..8 {
        let r = sign_in(&mut h, "mock", "elastic", "x").await;
        assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(r.error_kind(), "unavailable");
    }
}

#[tokio::test]
async fn a_cluster_without_security_gets_the_hint_to_use_mode_none() {
    let (url, mock) = start_mock_state(40, 3, None).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    mock.faults().set_security_disabled(true);
    let r = sign_in(&mut h, "mock", "elastic", "x").await;
    // Elasticsearch's own answer (405 here) and error envelope, plus the hint; no cookie.
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    let v = r.value();
    assert_eq!(v["error"]["kind"], "es_error");
    assert_eq!(v["error"]["es"]["status"], 405);
    let message = v["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("security disabled") && message.contains("\"none\""),
        "{message}"
    );
    assert!(r.set_cookies().is_empty());
}

/// A cluster whose access control is ReadonlyREST has no `_security` API (the mock answers 405
/// there) but refuses a wrong account on every other path. `auth_check = "root"` verifies the
/// account with `GET /` instead.
#[tokio::test]
async fn auth_check_root_signs_in_to_a_cluster_without_a_security_api() {
    let (url, mock) = start_mock_state(40, 3, Some(("elastic", PW))).await;
    mock.faults().set_security_disabled(true);
    mock.faults().record_requests(true);
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"mock\"\nname = \"mock\"\nurl = \"{url}\"\nauth = \"basic\"\n\
         auth_check = \"root\"\n"
    ))
    .expect("config");
    let mut h = Harness::open(config);

    // A wrong password is refused like on any basic cluster, and sets no cookie.
    let r = sign_in(&mut h, "mock", "elastic", "wrong").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "invalid_credentials");
    assert!(r.set_cookies().is_empty());

    // The right one signs in, and the cluster then works under that account.
    let r = sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["username"], "elastic");
    assert_eq!(r.set_cookies().len(), 1);
    assert_eq!(
        h.get("/api/c/mock/summary").await.value()["counts"]["indices"],
        40
    );

    // The credentials were checked with `GET /`; `_security/_authenticate` was never asked.
    let seen = mock.faults().requests_seen();
    assert!(seen.iter().any(|p| p == "GET /"), "{seen:?}");
    assert!(
        !seen.iter().any(|p| p == "GET /_security/_authenticate"),
        "{seen:?}"
    );
}

/// A native account without any cluster privilege is refused `GET /` (`cluster:monitor/main`) but
/// `GET /_security/_authenticate` knows it: with `auth_check = "root"` it still signs in (the second
/// check), stays in the app with a partial view, and a wrong password is still a wrong password.
#[tokio::test]
async fn auth_check_root_also_accepts_an_account_that_only_authenticate_answers() {
    let (url, mock) = start_mock_state(60, 3, Some(("elastic", PW))).await;
    mock.restrict().restrict_all_cluster();
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"mock\"\nname = \"mock\"\nurl = \"{url}\"\nauth = \"basic\"\n\
         auth_check = \"root\"\n"
    ))
    .expect("config");
    let mut h = Harness::open(config);
    let r = sign_in(&mut h, "mock", "elastic", "wrong").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "invalid_credentials");
    assert!(r.set_cookies().is_empty());
    let r = sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.set_cookies().len(), 1);
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(
        r.value()["limits"]["unavailable"].as_array().map(Vec::len),
        Some(4)
    );
    // and the cluster stays signed in when a data endpoint is refused
    let r = h.get("/api/c/mock/ilm/policies").await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.error_kind(), "forbidden");
    assert_eq!(h.get("/api/c/mock/session").await.status, StatusCode::OK);
}

/// ReadonlyREST refuses an action that no rule allows with 401, the status of a wrong password.
/// With `auth_check = "root"` a refused request is a 403 and the user stays signed in; a password
/// that stopped being valid is still `cluster_unauthenticated`.
#[tokio::test]
async fn auth_check_root_tells_a_refused_action_from_rejected_credentials() {
    let (url, mock) = start_mock_state(40, 3, Some(("elastic", PW))).await;
    mock.faults().set_security_disabled(true);
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"mock\"\nname = \"mock\"\nurl = \"{url}\"\nauth = \"basic\"\n\
         auth_check = \"root\"\n"
    ))
    .expect("config");
    let mut h = Harness::open(config);
    assert_eq!(
        sign_in(&mut h, "mock", "elastic", PW).await.status,
        StatusCode::OK
    );

    // The account may not read the cluster settings: refused with 401 like ReadonlyREST does.
    mock.faults()
        .refuse_paths_containing_with_401(Some("/_cluster/settings"));
    let r = h.get("/api/c/mock/allocation").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.error_kind(), "forbidden");
    assert!(r.set_cookies().is_empty());
    // Still signed in, and the routes the account may use keep working.
    assert_eq!(h.get("/api/c/mock/session").await.status, StatusCode::OK);
    assert_eq!(
        h.get("/api/c/mock/summary").await.value()["counts"]["indices"],
        40
    );

    // The password stopped being valid: the account is tested again and rejected too.
    mock.faults().set_reject_auth(true);
    let r = h.get("/api/c/mock/allocation").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
}

/// ReadonlyREST 1.72 answers unknown credentials with 403 `forbidden_response`, the status of a
/// refused action (1.59 says 401 to both). With `auth_check = "root"` a 403 of `GET /` at sign-in
/// is a wrong password, a refused request stays a 403 for a signed-in account that still passes
/// `GET /`, and a password that stopped being valid is `cluster_unauthenticated` again.
#[tokio::test]
async fn auth_check_root_copes_with_a_cluster_that_answers_403_to_unknown_credentials() {
    let (url, mock) = start_mock_state(40, 3, Some(("elastic", PW))).await;
    mock.faults().set_security_disabled(true);
    mock.faults().set_refusals_as_403(true);
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"mock\"\nname = \"mock\"\nurl = \"{url}\"\nauth = \"basic\"\n\
         auth_check = \"root\"\n"
    ))
    .expect("config");
    let mut h = Harness::open(config);

    // A wrong password: 403 from the cluster, a wrong password for the user, no cookie.
    let r = sign_in(&mut h, "mock", "elastic", "wrong").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{:?}", r.value());
    assert_eq!(r.error_kind(), "invalid_credentials");
    assert!(r.set_cookies().is_empty());
    assert_eq!(
        sign_in(&mut h, "mock", "elastic", PW).await.status,
        StatusCode::OK
    );

    // A refused action: the cluster says 403, the account still passes `GET /`: shown as a refusal.
    mock.faults()
        .refuse_paths_containing_with_401(Some("/_cluster/settings"));
    let r = h.get("/api/c/mock/allocation").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.error_kind(), "forbidden");
    assert_eq!(h.get("/api/c/mock/session").await.status, StatusCode::OK);

    // The password stopped being valid: the same 403, but `GET /` rejects the account too.
    mock.faults().set_reject_auth(true);
    let r = h.get("/api/c/mock/allocation").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
}

/// The default check (`_security/_authenticate`) keeps a 403 as the refusal it is: nothing is
/// tested again and nobody is asked for credentials.
#[tokio::test]
async fn the_authenticate_check_does_not_retest_a_403() {
    let (url, mock) = start_mock_state(40, 3, Some(("elastic", PW))).await;
    mock.faults().record_requests(true);
    let config = cfg(&[("mock", &url, "basic")], "");
    let mut h = Harness::open(config);
    assert_eq!(
        sign_in(&mut h, "mock", "elastic", PW).await.status,
        StatusCode::OK
    );
    mock.faults().set_refusals_as_403(true);
    mock.faults()
        .refuse_paths_containing_with_401(Some("/_cluster/settings"));
    let before = mock.faults().requests_seen().len();
    let r = h.get("/api/c/mock/allocation").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let seen = mock.faults().requests_seen();
    assert!(
        !seen[before..].iter().any(|p| p == "GET /"),
        "no extra GET / for the authenticate check: {seen:?}"
    );
}

// ------------------------------------------------------------------ with an application login

/// Two mocks behind a server WITH an application login: `nn` (mode none, open) and `bs` (mode
/// basic, needs `elastic` / [`PW`]). Both record every request they receive.
async fn gated_harness() -> (
    Harness,
    Arc<ap_mockes::server::AppState>,
    Arc<ap_mockes::server::AppState>,
) {
    let (open_url, open_mock) = start_mock_state(60, 3, None).await;
    let (basic_url, basic_mock) = start_mock_state(70, 3, Some(("elastic", PW))).await;
    open_mock.faults().record_requests(true);
    basic_mock.faults().record_requests(true);
    let h = Harness::new(state_with(
        cfg(
            &[("nn", &open_url, "none"), ("bs", &basic_url, "basic")],
            "[ui]\npublic_cluster_list = false",
        ),
        Arc::new(DevAuthProvider),
    ));
    (h, open_mock, basic_mock)
}

#[tokio::test]
async fn with_an_application_login_a_stranger_reaches_no_cluster_in_any_mode() {
    let (h, open_mock, basic_mock) = gated_harness().await;
    let put_allocation = |cluster: &'static str, cookie: Option<String>| {
        let h = &h;
        async move {
            let mut headers = vec![
                ("x-requested-with", "aperio".to_owned()),
                ("content-type", "application/json".to_owned()),
            ];
            if let Some(cookie) = cookie {
                headers.push(("cookie", cookie));
            }
            let headers: Vec<(&str, &str)> =
                headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
            h.raw(
                Method::PUT,
                &format!("/api/c/{cluster}/allocation"),
                Some(br#"{"enable":"all"}"#.to_vec()),
                &headers,
            )
            .await
        }
    };
    // A mode none cluster is NOT open to a visitor without the application session.
    for path in [
        "/api/c/nn/summary",
        "/api/c/nn/indices",
        "/api/c/nn/cat/nodes",
        "/api/c/nn/settings",
        "/api/c/nn/events",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "unauthorized", "{path}");
        assert!(r.value()["error"]["es"].is_null(), "{path}");
    }
    let r = put_allocation("nn", None).await;
    assert_eq!(
        (r.status, r.error_kind().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthorized")
    );
    let stream = Stream::open_cluster(&h, "nn", None, &[]).await;
    assert_eq!(stream.status, StatusCode::UNAUTHORIZED);

    // A valid cookie of a basic cluster does not stand in for the application session.
    let name = tab_name(TAB);
    let value = tab_value(&Session::new("elastic", PW, unix_now()), "bs", TAB);
    let cookie = format!("{name}={value}");
    for path in [
        "/api/c/bs/summary",
        "/api/c/bs/indices",
        "/api/c/bs/cat/nodes",
    ] {
        let r = h.get_with(path, &[("cookie", &cookie)]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "unauthorized", "{path}");
    }
    let r = put_allocation("bs", Some(cookie.clone())).await;
    assert_eq!(
        (r.status, r.error_kind().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthorized")
    );
    let stream = Stream::open_cluster(&h, "bs", None, &[("cookie", &cookie)]).await;
    assert_eq!(stream.status, StatusCode::UNAUTHORIZED);

    // The sign-in is no password oracle for strangers: refused, no cookie, ES never asked.
    let r = h
        .post(
            "/api/c/bs/session",
            &json!({"username": "elastic", "password": PW}),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "unauthorized");
    assert!(r.set_cookies().is_empty());
    let r = h
        .post(
            "/api/c/bs/session",
            &json!({"username": "elastic", "password": "wrong"}),
        )
        .await;
    assert_eq!(r.error_kind(), "unauthorized");

    // Neither mock saw a single request, `_authenticate` included.
    assert_eq!(
        open_mock.faults().request_count(),
        0,
        "{:?}",
        open_mock.faults().requests_seen()
    );
    assert_eq!(
        basic_mock.faults().request_count(),
        0,
        "{:?}",
        basic_mock.faults().requests_seen()
    );
    // Clearing a cookie stays open to everybody.
    assert_eq!(
        h.delete("/api/c/bs/session").await.status,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn with_an_application_session_the_modes_behave_as_before() {
    let (mut h, open_mock, basic_mock) = gated_harness().await;
    h.login("alice", "pw").await;

    // none: anonymous toward ES, no cluster cookie needed.
    let r = h.get("/api/c/nn/summary").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["counts"]["indices"], 60);
    assert!(open_mock.faults().request_count() > 0);

    // basic: still needs the cluster's own cookie on top.
    let r = h.get("/api/c/bs/summary").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    let r = sign_in(&mut h, "bs", "elastic", "wrong").await;
    assert_eq!(r.error_kind(), "invalid_credentials");
    let r = sign_in(&mut h, "bs", "elastic", PW).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert!(
        basic_mock
            .faults()
            .requests_seen()
            .iter()
            .any(|p| p == "GET /_security/_authenticate")
    );
    let r = h.get("/api/c/bs/summary").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["counts"]["indices"], 70);

    // The streams too, with both credentials.
    let mut none_stream = Stream::open_cluster(&h, "nn", None, &[]).await;
    assert_eq!(none_stream.status, StatusCode::OK);
    assert_eq!(
        none_stream
            .next_event(Duration::from_secs(5))
            .await
            .expect("hello")
            .event,
        "hello"
    );
    let basic_stream = Stream::open_cluster(&h, "bs", None, &[]).await;
    assert_eq!(basic_stream.status, StatusCode::OK);
    // Without the cluster cookie the stream is refused by the cluster, not the application.
    let out = h.delete("/api/c/bs/session").await;
    h.absorb(&out);
    let denied = Stream::open_cluster(&h, "bs", None, &[]).await;
    assert_eq!(denied.status, StatusCode::UNAUTHORIZED);
}

// ------------------------------------------------------------------ who is signed in

#[tokio::test]
async fn the_tab_cookie_is_sent_to_the_api_only_and_names_no_cluster() {
    let url = start_mock(40, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("a", &url, "basic"), ("b", &url, "basic")], ""));
    assert_eq!(
        sign_in(&mut h, "a", "elastic", PW).await.status,
        StatusCode::OK
    );
    let name = tab_name(TAB);
    let sent = |path: &str| {
        h.cookie_header_for(path)
            .is_some_and(|c| c.contains(&format!("{name}=")))
    };
    // Every API route (the cookie is not scoped to one cluster by path: its content is), nothing
    // outside the API.
    for path in [
        "/api/c/a/summary",
        "/api/c/a/session",
        "/api/c/b/summary",
        "/api/c/b/session/inherit",
        "/api/clusters",
        "/api/auth/me",
    ] {
        assert!(sent(path), "{path}");
    }
    for path in ["/", "/assets/app.js", "/apix/c/a/summary"] {
        assert!(!sent(path), "{path}");
    }
    // At the HTTP level: B sees nobody, and the list says nothing about sign-ins.
    let r = h.get("/api/c/b/summary").await;
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    assert_eq!(h.get("/api/c/a/summary").await.status, StatusCode::OK);
    let v = h.get("/api/clusters").await.value();
    assert!(
        v["clusters"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c.get("signed_in").is_none())
    );
}

#[tokio::test]
async fn the_session_route_tells_who_is_signed_in_without_asking_elasticsearch() {
    let (url, mock) = start_mock_state(40, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    mock.faults().record_requests(true);

    // Before: nobody.
    let r = h.get("/api/c/mock/session").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    assert!(r.set_cookies().is_empty());
    // After the sign-in: the account, as a page reload would ask for it.
    sign_in(&mut h, "mock", "elastic", PW).await;
    let asked_es = mock.faults().request_count();
    for _ in 0..3 {
        let r = h.get("/api/c/mock/session").await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
        assert_eq!(r.value(), json!({"username": "elastic"}));
        assert!(
            r.set_cookies().is_empty(),
            "a fresh cookie needs no re-issue"
        );
        assert_eq!(r.header("cache-control"), Some("no-store"));
    }
    // It only reads the cookie: Elasticsearch saw nothing of these three calls.
    assert_eq!(mock.faults().request_count(), asked_es);
    // After the sign-out: nobody again.
    let out = h.delete("/api/c/mock/session").await;
    h.absorb(&out);
    let r = h.get("/api/c/mock/session").await;
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    assert_eq!(mock.faults().request_count(), asked_es);
}

#[tokio::test]
async fn the_session_route_refuses_and_clears_unusable_cookies_and_renews_stale_ones() {
    // (The unusable ones are cleared; one made for another cluster is only refused.)
    let (url, mock) = start_mock_state(40, 3, Some(("elastic", PW))).await;
    let h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    mock.faults().record_requests(true);
    let name = tab_name(TAB);
    let now = unix_now();
    let c = codec();
    let good = tab_value(&Session::new("elastic", PW, now), "mock", TAB);
    let mut tampered = good.clone().into_bytes();
    let last = tampered.len() - 2;
    tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
    let tampered = String::from_utf8(tampered).unwrap();
    let idle = tab_value(&Session::new("elastic", PW, now - 3600), "mock", TAB);
    let expired = tab_value(&Session::new("elastic", PW, now - 13 * 3600), "mock", TAB);
    let other_tab = tab_value(&Session::new("elastic", PW, now), "mock", TAB_2);
    for (what, value) in [
        ("tampered", tampered),
        ("idle window over", idle),
        ("expired", expired),
        ("made for another tab", other_tab),
        ("garbage", "garbage".to_owned()),
    ] {
        let r = h
            .get_with(
                "/api/c/mock/session",
                &[("cookie", &format!("{name}={value}"))],
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{what}");
        assert_eq!(r.error_kind(), "cluster_unauthenticated", "{what}");
        assert!(
            r.set_cookies()
                .iter()
                .any(|s| s.starts_with(&format!("{name}=;")) && s.contains("Max-Age=0")),
            "{what}: not cleared"
        );
    }
    // A stale but valid cookie is renewed on the way, with the same absolute end.
    let mut stale = Session::new("elastic", PW, now - 2 * 3600);
    stale = c.touch(&stale, now - 20 * 60);
    let value = tab_value(&stale, "mock", TAB);
    let r = h
        .get_with(
            "/api/c/mock/session",
            &[("cookie", &format!("{name}={value}"))],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value(), json!({"username": "elastic"}));
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    assert!(cookies[0].starts_with(&format!("{name}=")) && cookies[0].contains("Path=/api/;"));
    // A valid cookie of another cluster is no session here, and is not cleared by asking.
    let elsewhere = tab_value(&Session::new("elastic", PW, now), "other", TAB);
    let r = h
        .get_with(
            "/api/c/mock/session",
            &[("cookie", &format!("{name}={elsewhere}"))],
        )
        .await;
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    assert!(r.set_cookies().is_empty(), "{:?}", r.set_cookies());
    // Through all of this the cluster itself was never asked.
    assert_eq!(mock.faults().request_count(), 0);
}

#[tokio::test]
async fn the_session_route_is_for_basic_clusters_only() {
    let url = "http://127.0.0.1:1";
    let mut h = Harness::new(state_with(
        cfg(&[("l", url, "login"), ("n", url, "none")], ""),
        Arc::new(DevAuthProvider),
    ));
    h.login("alice", "pw").await;
    for cluster in ["l", "n"] {
        let r = h.get(&format!("/api/c/{cluster}/session")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{cluster}");
        assert_eq!(r.error_kind(), "bad_request");
        assert!(
            r.value()["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no credentials of its own")
        );
    }
    assert_eq!(
        h.get("/api/c/nope/session").await.status,
        StatusCode::NOT_FOUND
    );
    // Without an application login the same.
    let open = Harness::open(cfg(&[("n", url, "none")], ""));
    assert_eq!(
        open.get("/api/c/n/session").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        open.get("/api/c/nope/session").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn with_an_application_login_the_session_route_needs_the_application_session() {
    let (mut h, open_mock, basic_mock) = gated_harness().await;
    // A valid tab cookie in hand does not change that.
    let name = tab_name(TAB);
    let value = tab_value(&Session::new("elastic", PW, unix_now()), "bs", TAB);
    for cluster in ["bs", "nn", "nosuchcluster"] {
        let r = h
            .get_with(
                &format!("/api/c/{cluster}/session"),
                &[("cookie", &format!("{name}={value}"))],
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{cluster}");
        assert_eq!(r.error_kind(), "unauthorized", "{cluster}");
        assert!(r.value()["error"]["es"].is_null());
    }
    assert_eq!(open_mock.faults().request_count(), 0);
    assert_eq!(basic_mock.faults().request_count(), 0);
    // Signed in to the application, the cookie is what counts.
    h.login("alice", "pw").await;
    let r = h
        .get_with(
            "/api/c/bs/session",
            &[("cookie", &format!("{name}={value}"))],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value(), json!({"username": "elastic"}));
    assert_eq!(
        h.get("/api/c/bs/session").await.error_kind(),
        "cluster_unauthenticated"
    );
    assert_eq!(
        h.get("/api/c/nn/session").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(basic_mock.faults().request_count(), 0);
}

// ------------------------------------------------------------------ manual connections

#[tokio::test]
async fn a_manual_connection_carries_its_mode_in_the_token() {
    let url = start_mock(70, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[], ""));
    // No `auth`: `basic` without an application login.
    let r = h.post("/api/connect", &json!({"url": url})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["auth"], "basic");
    let basic = r.value()["cluster"].as_str().unwrap().to_owned();
    // Explicit null is the same as absent; `login` has nothing to forward.
    let r = h
        .post("/api/connect", &json!({"url": url, "auth": null}))
        .await;
    assert_eq!(r.value()["auth"], "basic");
    let r = h
        .post("/api/connect", &json!({"url": url, "auth": "login"}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "bad_request");
    let r = h
        .post("/api/connect", &json!({"url": url, "auth": "bogus"}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .post("/api/connect", &json!({"url": url, "auth": "none"}))
        .await;
    assert_eq!(r.value()["auth"], "none");
    let none = r.value()["cluster"].as_str().unwrap().to_owned();
    assert_ne!(none, basic, "the mode is part of the token");

    // Mode basic: needs a sign-in, and the cookie of the tab is bound to this very token.
    let r = h.get(&format!("/api/c/{basic}/summary")).await;
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    let r = sign_in(&mut h, &basic, "elastic", PW).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert!(r.set_cookies()[0].starts_with(&format!("{}=", tab_name(TAB))));
    assert_eq!(
        h.get(&format!("/api/c/{none}/session")).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.get(&format!("/api/c/{basic}/summary")).await.value()["counts"]["indices"],
        70
    );
    // The same URL in mode none sends no credentials, which this mock refuses.
    let r = h.get(&format!("/api/c/{none}/summary")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    // A token cannot be turned into another mode: the signature covers it.
    let forged = basic.replace(&basic[basic.len() - 6..], "AAAAAA");
    let r = h.get(&format!("/api/c/{forged}/summary")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

/// A typed URL can use the `root` account check too (ReadonlyREST or a proxy in front).
#[tokio::test]
async fn a_typed_url_can_verify_the_account_with_get_root() {
    let (url, mock) = start_mock_state(40, 3, Some(("elastic", PW))).await;
    mock.faults().set_security_disabled(true);
    mock.faults().record_requests(true);
    let mut h = Harness::open(cfg(&[], ""));

    // The default check asks `_security/_authenticate`, which this cluster does not have.
    let r = h.post("/api/connect", &json!({"url": url})).await;
    let plain = r.value()["cluster"].as_str().unwrap().to_owned();
    let r = sign_in(&mut h, &plain, "elastic", PW).await;
    assert_ne!(r.status, StatusCode::OK, "{:?}", r.value());
    assert!(r.set_cookies().is_empty());
    assert!(
        r.value()["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "{:?}",
        r.value()
    );

    // With `auth_check: "root"` the token carries the check and the account signs in.
    let r = h
        .post(
            "/api/connect",
            &json!({"url": url, "auth": "basic", "auth_check": "root"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let root = r.value()["cluster"].as_str().unwrap().to_owned();
    assert_ne!(root, plain, "the check is part of the token");
    let r = sign_in(&mut h, &root, "elastic", "wrong").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "invalid_credentials");
    let r = sign_in(&mut h, &root, "elastic", PW).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(
        h.get(&format!("/api/c/{root}/summary")).await.value()["counts"]["indices"],
        40
    );

    // The 401-retest rule of configured `root` clusters applies: a refused action is a 403.
    mock.faults()
        .refuse_paths_containing_with_401(Some("/_cluster/settings"));
    let r = h.get(&format!("/api/c/{root}/allocation")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.error_kind(), "forbidden");
}

#[tokio::test]
async fn a_typed_url_refuses_the_root_check_unless_the_mode_is_basic() {
    let url = start_mock(10, 3, None).await;
    let h = Harness::open(cfg(&[], ""));
    for auth in [json!("none"), json!("login"), Value::Null] {
        // Null means the default mode, which is basic here (no application login): accepted.
        let r = h
            .post(
                "/api/connect",
                &json!({"url": url, "auth": auth, "auth_check": "root"}),
            )
            .await;
        if auth.is_null() {
            assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
        } else {
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{auth}");
            assert_eq!(r.error_kind(), "bad_request");
        }
    }
    let r = h
        .post(
            "/api/connect",
            &json!({"url": url, "auth": "none", "auth_check": "authenticate"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let r = h
        .post(
            "/api/connect",
            &json!({"url": url, "auth": "basic", "auth_check": "bogus"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn with_a_login_provider_a_manual_connection_defaults_to_login() {
    let url = start_mock(30, 3, Some(("alice", "pw"))).await;
    let mut h = Harness::new(state_with(cfg(&[], ""), Arc::new(DevAuthProvider)));
    assert_eq!(
        h.post("/api/connect", &json!({"url": url})).await.status,
        StatusCode::UNAUTHORIZED
    );
    h.login("alice", "pw").await;
    let r = h.post("/api/connect", &json!({"url": url})).await;
    assert_eq!(r.value()["auth"], "login");
    let token = r.value()["cluster"].as_str().unwrap().to_owned();
    assert_eq!(
        h.get(&format!("/api/c/{token}/summary")).await.status,
        StatusCode::OK
    );
    let r = h
        .post("/api/connect", &json!({"url": url, "auth": "basic"}))
        .await;
    assert_eq!(r.value()["auth"], "basic");
}

#[tokio::test]
async fn a_server_without_login_still_applies_the_safeguards_to_manual_urls() {
    let h = Harness::open(cfg(&[], "[safeguards]\nallow_custom_urls = false"));
    let r = h
        .post("/api/connect", &json!({"url": "http://127.0.0.1:1"}))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let state = state_without_login(cfg(&[], ""));
    assert!(!state.login_required());
}

#[tokio::test]
async fn with_a_public_cluster_list_a_basic_cluster_is_used_without_the_application_login() {
    // The default: the application login (LDAP) is not asked for a `basic` or a `none` cluster.
    // A stranger signs in to the `basic` cluster with its own account, then reads its data;
    // a wrong password is refused and stays throttled; the `login` cluster stays locked.
    let (open_url, _open_mock) = start_mock_state(60, 3, None).await;
    let (basic_url, _basic_mock) = start_mock_state(70, 3, Some(("elastic", PW))).await;
    let mut h = Harness::new(state_with(
        cfg(
            &[
                ("nn", &open_url, "none"),
                ("bs", &basic_url, "basic"),
                ("lg", &open_url, "login"),
            ],
            "",
        ),
        Arc::new(DevAuthProvider),
    ));
    assert_eq!(h.get("/api/c/nn/summary").await.status, StatusCode::OK);
    let r = h.get("/api/c/bs/summary").await;
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
    let r = h
        .post(
            "/api/c/bs/session",
            &json!({"username": "elastic", "password": "wrong"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "invalid_credentials");
    let r = h
        .post(
            "/api/c/bs/session",
            &json!({"username": "elastic", "password": PW}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    h.absorb(&r);
    assert_eq!(h.get("/api/c/bs/session").await.status, StatusCode::OK);
    assert_eq!(h.get("/api/c/bs/summary").await.status, StatusCode::OK);
    // The login cluster still needs the application session, with or without a cluster cookie.
    let r = h.get("/api/c/lg/summary").await;
    assert_eq!(
        (r.status, r.error_kind().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthorized")
    );
}

// ------------------------------------------------------------------ the tab id

const TAB_3: &str = "third-tab-00000000000";

/// Every way a tab id can be wrong: sent as the `X-Aperio-Tab` header values (the empty header
/// included).
fn bad_tab_ids() -> Vec<String> {
    vec![
        String::new(),
        "short".to_owned(),
        "a".repeat(15),
        "a".repeat(65),
        format!("{} ", "a".repeat(16)),
        format!("{}.", "a".repeat(16)),
        format!("{};", "a".repeat(16)),
        format!("{}=", "a".repeat(16)),
        format!("{}/", "a".repeat(16)),
        format!("{}%41", "a".repeat(13)),
        format!("{}\u{e9}", "a".repeat(16)),
    ]
}

#[tokio::test]
async fn without_a_valid_tab_id_data_routes_are_unauthenticated_and_sign_in_is_a_400() {
    let (url, mock) = start_mock_state(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    sign_in(&mut h, "mock", "elastic", PW).await;
    let (name, value) = h.jar[0].clone();
    mock.faults().record_requests(true);
    let asked_before = mock.faults().request_count();
    let cookie = format!("{name}={value}");

    // The cookie is valid and in the request, but the request names no tab (or a bad one): no
    // credentials, and nothing is cleared on its behalf.
    let mut variants: Vec<Vec<(&str, String)>> = vec![vec![]];
    for bad in bad_tab_ids() {
        variants.push(vec![("x-aperio-tab", bad)]);
    }
    // Two tab headers are as good as none, whatever they say.
    variants.push(vec![
        ("x-aperio-tab", TAB.to_owned()),
        ("x-aperio-tab", TAB.to_owned()),
    ]);
    for headers in variants {
        let mut all: Vec<(&str, &str)> = vec![("cookie", cookie.as_str())];
        all.extend(headers.iter().map(|(k, v)| (*k, v.as_str())));
        for path in ["/api/c/mock/summary", "/api/c/mock/session"] {
            let r = h.raw(Method::GET, path, None, &all).await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path} {headers:?}");
            assert_eq!(r.error_kind(), "cluster_unauthenticated", "{headers:?}");
            assert!(r.set_cookies().is_empty(), "{headers:?}");
        }
        // The sign-in and the inherit say what is wrong, before Elasticsearch is asked anything.
        let csrf: Vec<(&str, &str)> = all
            .iter()
            .copied()
            .chain([
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
            ])
            .collect();
        let r = h
            .raw(
                Method::POST,
                "/api/c/mock/session",
                Some(br#"{"username":"elastic","password":"x"}"#.to_vec()),
                &csrf,
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{headers:?}");
        assert_eq!(r.error_kind(), "invalid_tab_id", "{headers:?}");
        assert!(r.set_cookies().is_empty());
        let r = h
            .raw(
                Method::POST,
                "/api/c/mock/session/inherit",
                Some(format!(r#"{{"from_tab":"{TAB_2}"}}"#).into_bytes()),
                &csrf,
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{headers:?}");
        assert_eq!(r.error_kind(), "invalid_tab_id", "{headers:?}");
        assert!(r.set_cookies().is_empty());
    }
    assert_eq!(
        mock.faults().request_count(),
        asked_before,
        "{:?}",
        mock.faults().requests_seen()
    );

    // With the tab id it is all there.
    assert_eq!(h.get("/api/c/mock/summary").await.status, StatusCode::OK);

    // The harness without a tab at all (a client that never heard of tabs).
    h.tab = None;
    assert_eq!(
        h.get("/api/c/mock/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
    let r = h
        .post(
            "/api/c/mock/session",
            &json!({"username": "elastic", "password": PW}),
        )
        .await;
    assert_eq!(
        (r.status, r.error_kind().as_str()),
        (StatusCode::BAD_REQUEST, "invalid_tab_id")
    );
    assert!(r.set_cookies().is_empty());
}

#[tokio::test]
async fn a_bad_body_or_a_gated_stranger_is_told_before_the_tab_id_is_looked_at() {
    // Gate first, then body, then the tab id: no oracle for strangers.
    let (mut h, _open, basic) = gated_harness().await;
    h.tab = None;
    for path in ["/api/c/bs/session", "/api/c/bs/session/inherit"] {
        let r = h
            .post(path, &json!({"username": "elastic", "password": PW}))
            .await;
        assert_eq!(
            (r.status, r.error_kind().as_str()),
            (StatusCode::UNAUTHORIZED, "unauthorized"),
            "{path}"
        );
    }
    assert_eq!(basic.faults().request_count(), 0);
}

#[tokio::test]
async fn the_event_stream_also_takes_the_tab_id_from_the_query() {
    let (url, _mock) = start_mock_state(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    sign_in(&mut h, "mock", "elastic", PW).await;
    let ok = |s: &Stream| s.status == StatusCode::OK;

    // No header, the tab in the query: that is what an EventSource sends.
    let mut s = Stream::open_at(
        &h,
        &format!("/api/c/mock/events?tab={TAB}"),
        false,
        None,
        &[],
    )
    .await;
    assert!(ok(&s), "{:?}", s.status);
    assert_eq!(
        s.next_event(Duration::from_secs(5))
            .await
            .expect("hello")
            .event,
        "hello"
    );
    // Other parameters of the stream do not disturb it.
    let s = Stream::open_at(
        &h,
        &format!("/api/c/mock/events?x=1&tab={TAB}&y=2"),
        false,
        None,
        &[],
    )
    .await;
    assert!(ok(&s));

    // Wrong, missing, repeated, encoded, or another tab's id in the query: unauthenticated.
    for query in [
        String::new(),
        "?tab=".to_owned(),
        "?tab=short".to_owned(),
        format!("?tab={TAB_2}"),
        format!("?tab={TAB}&tab={TAB}"),
        format!("?tab={}%41", &TAB[..TAB.len() - 1]),
        format!("?Tab={TAB}"),
        format!("?xtab={TAB}"),
    ] {
        let s = Stream::open_at(&h, &format!("/api/c/mock/events{query}"), false, None, &[]).await;
        assert_eq!(s.status, StatusCode::UNAUTHORIZED, "{query}");
    }
    // The header wins; a header that is present but wrong is not replaced by the query.
    let s = Stream::open_at(
        &h,
        &format!("/api/c/mock/events?tab={TAB}"),
        false,
        None,
        &[("x-aperio-tab", TAB_2)],
    )
    .await;
    assert_eq!(s.status, StatusCode::UNAUTHORIZED);
    let s = Stream::open_at(
        &h,
        &format!("/api/c/mock/events?tab={TAB}"),
        false,
        None,
        &[("x-aperio-tab", "bad")],
    )
    .await;
    assert_eq!(s.status, StatusCode::UNAUTHORIZED);

    // Only the event stream reads the query: every other route, and a route that merely ends in
    // `/events` (an index called "events"), needs the header.
    for path in [
        format!("/api/c/mock/summary?tab={TAB}"),
        format!("/api/c/mock/session?tab={TAB}"),
        format!("/api/c/mock/indices/events?tab={TAB}"),
    ] {
        let r = h
            .raw(
                Method::GET,
                &path,
                None,
                &[("cookie", &format!("{}={}", h.jar[0].0, h.jar[0].1))],
            )
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // The sign-in takes the header only.
    let r = h
        .raw(
            Method::POST,
            &format!("/api/c/mock/session?tab={TAB_3}"),
            Some(br#"{"username":"elastic","password":"x"}"#.to_vec()),
            &[
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
            ],
        )
        .await;
    assert_eq!(r.error_kind(), "invalid_tab_id");
}

// ------------------------------------------------------------------ sign-out and the old cookie

#[tokio::test]
async fn sign_out_clears_only_this_tabs_cookie_and_only_when_it_is_for_this_cluster() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("a", &url, "basic"), ("b", &url, "basic")], ""));
    sign_in(&mut h, "a", "elastic", PW).await;
    h.tab = Some(TAB_2.to_owned());
    sign_in(&mut h, "b", "elastic", PW).await;
    assert_eq!(h.jar.len(), 2);
    let jar_before = h.jar.clone();

    // Tab 2 is signed in to B: signing out of A there leaves the cookie alone (it belongs to B).
    let out = h.delete("/api/c/a/session").await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    assert!(out.set_cookies().is_empty(), "{:?}", out.set_cookies());
    assert_eq!(h.get("/api/c/b/summary").await.status, StatusCode::OK);

    // A tab with no cookie, no tab id, or a bad one: nothing to clear, still a plain 204.
    h.tab = Some(TAB_3.to_owned());
    let out = h.delete("/api/c/a/session").await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    assert!(out.set_cookies().is_empty());
    h.tab = None;
    let out = h.delete("/api/c/a/session").await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    assert!(out.set_cookies().is_empty());
    h.tab = Some("bad".to_owned());
    let out = h.delete("/api/c/a/session").await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    assert!(out.set_cookies().is_empty());
    // An unknown cluster is still a 404.
    assert_eq!(
        h.delete("/api/c/nope/session").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(h.jar, jar_before);

    // Signing out of the cluster the tab is signed in to clears that tab's cookie, and only it.
    h.tab = Some(TAB_2.to_owned());
    let out = h.delete("/api/c/b/session").await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    let cleared = out.set_cookies();
    assert_eq!(cleared.len(), 1);
    assert!(cleared[0].starts_with(&format!("{}=;", tab_name(TAB_2))));
    h.absorb(&out);
    assert_eq!(h.jar.len(), 1);
    assert_eq!(h.jar[0].0, tab_name(TAB));
    assert_eq!(
        h.get("/api/c/b/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
    h.tab = Some(TAB.to_owned());
    assert_eq!(h.get("/api/c/a/summary").await.status, StatusCode::OK);
}

#[tokio::test]
async fn the_cookie_of_earlier_releases_is_ignored_and_expired_at_sign_in() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    let legacy_name = cluster_cookie_name("mock");
    let legacy_value = codec()
        .encode_scoped(&Session::new("elastic", PW, unix_now()), "mock")
        .unwrap();
    let legacy = format!("{legacy_name}={legacy_value}");

    // A valid old cookie is no credentials any more, and asking with it clears nothing.
    for path in ["/api/c/mock/summary", "/api/c/mock/session"] {
        let r = h.get_with(path, &[("cookie", &legacy)]).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "cluster_unauthenticated");
        assert!(r.set_cookies().is_empty(), "{path}: {:?}", r.set_cookies());
    }
    // The sign-in expires it, with the path it was set with.
    let r = h
        .raw(
            Method::POST,
            "/api/c/mock/session",
            Some(serde_json::to_vec(&json!({"username": "elastic", "password": PW})).unwrap()),
            &[
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
                ("x-aperio-tab", TAB),
                ("cookie", &legacy),
            ],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 2, "{cookies:?}");
    assert!(cookies[0].starts_with(&format!("{}=", tab_name(TAB))));
    assert!(
        cookies[1].starts_with(&format!("{legacy_name}=;"))
            && cookies[1].contains("Max-Age=0")
            && cookies[1].contains("Path=/api/c/mock/;")
            && cookies[1].contains("HttpOnly"),
        "{}",
        cookies[1]
    );
    // Without an old cookie in the request there is nothing to expire.
    let r = sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(r.set_cookies().len(), 1);
    // Under a base path the old cookie had the base path in its own.
    let mut h = basic_harness("[server]\nbase_path = \"/aperio/\"").await;
    let r = h
        .raw(
            Method::POST,
            "/aperio/api/c/mock/session",
            Some(serde_json::to_vec(&json!({"username": "elastic", "password": PW})).unwrap()),
            &[
                ("x-requested-with", "aperio"),
                ("content-type", "application/json"),
                ("x-aperio-tab", TAB),
                ("cookie", &legacy),
            ],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert!(r.set_cookies()[1].contains("Path=/aperio/api/c/mock/;"));
    h.absorb(&r);
}

// ------------------------------------------------------------------ the cap on tab cookies

#[tokio::test]
async fn issuing_a_tab_cookie_expires_the_oldest_ones_beyond_the_cap() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    let now = unix_now();
    // 18 other tabs, tab `i` issued `i` minutes ago (so the highest numbers are the oldest), one
    // broken cookie, and one expired one: both count as the oldest.
    let mut names = Vec::new();
    for i in 0..18u64 {
        let id = format!("older-tab-{i:010}");
        let v = tab_value(&Session::new("elastic", PW, now - i * 60), "mock", &id);
        h.jar.push((tab_name(&id), v));
        names.push((i, tab_name(&id)));
    }
    let broken = tab_name("broken-tab-000000000");
    h.jar.push((broken.clone(), "garbage".to_owned()));
    let expired_id = "expired-tab-00000000";
    let expired = tab_value(
        &Session::new("elastic", PW, now - 13 * 3600),
        "mock",
        expired_id,
    );
    h.jar.push((tab_name(expired_id), expired));
    for (name, _) in h.jar.clone() {
        h.paths.insert(name, "/api/".to_owned());
    }
    // 20 cookies of other tabs: 15 stay, 5 go: the broken one, the expired one, and the three
    // oldest decodable ones (tabs 17, 16, 15).
    let r = sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 1 + 5, "{cookies:?}");
    assert!(cookies[0].starts_with(&format!("{}=", tab_name(TAB))));
    assert!(!cookies[0].contains("Max-Age=0"));
    let mut cleared: Vec<String> = cookies[1..]
        .iter()
        .map(|c| {
            assert!(c.contains("Max-Age=0") && c.contains("Path=/api/;"), "{c}");
            c.split('=').next().unwrap().to_owned()
        })
        .collect();
    cleared.sort();
    let mut expect = vec![
        broken,
        tab_name(expired_id),
        names[17].1.clone(),
        names[16].1.clone(),
        names[15].1.clone(),
    ];
    expect.sort();
    assert_eq!(cleared, expect);
    h.absorb(&r);
    // The browser now holds 15 others and this tab's: the cap, not one more.
    assert_eq!(h.jar.len(), 16);
    // The next sign-in changes nothing more.
    let r = sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(r.set_cookies().len(), 1);
    // The tab that signs in again does not count against itself.
    assert_eq!(h.get("/api/c/mock/summary").await.status, StatusCode::OK);

    // A tab at the cap with an old cookie of its own: replacing it is not a reason to expire any.
    h.tab = Some("older-tab-0000000005".to_owned());
    let r = sign_in(&mut h, "mock", "elastic", PW).await;
    assert_eq!(r.set_cookies().len(), 1, "{:?}", r.set_cookies());
}

#[tokio::test]
async fn an_inherit_expires_surplus_cookies_too() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    sign_in(&mut h, "mock", "elastic", PW).await;
    let now = unix_now();
    for i in 0..16u64 {
        let id = format!("older-tab-{i:010}");
        let v = tab_value(
            &Session::new("elastic", PW, now - 100 - i * 60),
            "mock",
            &id,
        );
        h.jar.push((tab_name(&id), v));
        h.paths.insert(tab_name(&id), "/api/".to_owned());
    }
    // 17 cookies of other tabs (16 plus the origin): 15 stay, 2 go: the oldest two.
    h.tab = Some(TAB_2.to_owned());
    let r = h
        .post("/api/c/mock/session/inherit", &json!({"from_tab": TAB}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 3, "{cookies:?}");
    assert!(cookies[0].starts_with(&format!("{}=", tab_name(TAB_2))));
    let cleared: Vec<&str> = cookies[1..]
        .iter()
        .map(|c| c.split('=').next().unwrap())
        .collect();
    assert!(cleared.contains(&tab_name("older-tab-0000000015").as_str()));
    assert!(cleared.contains(&tab_name("older-tab-0000000014").as_str()));
}

// ------------------------------------------------------------------ inherit

/// The answer every refusal of the inherit gives, whatever the reason.
fn assert_refused(r: &Resp, what: &str) {
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{what}");
    assert_eq!(r.error_kind(), "cluster_unauthenticated", "{what}");
    assert_eq!(
        r.value()["error"]["message"],
        "this cluster needs credentials",
        "{what}"
    );
    assert!(r.set_cookies().is_empty(), "{what}: {:?}", r.set_cookies());
}

async fn inherit(h: &mut Harness, cluster: &str, new_tab: &str, from_tab: &str) -> Resp {
    h.tab = Some(new_tab.to_owned());
    let r = h
        .post(
            &format!("/api/c/{cluster}/session/inherit"),
            &json!({"from_tab": from_tab}),
        )
        .await;
    h.absorb(&r);
    r
}

#[tokio::test]
async fn a_tab_opened_from_a_signed_in_tab_inherits_that_cluster_only() {
    let (url, mock) = start_mock_state(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("a", &url, "basic"), ("b", &url, "basic")], ""));
    sign_in(&mut h, "a", "elastic", PW).await;
    let origin_value = jar_value(&h, &tab_name(TAB)).unwrap();
    let origin_issued = codec()
        .decode_tab(&origin_value, unix_now(), &tab_id(TAB))
        .unwrap()
        .session
        .issued_at();
    mock.faults().record_requests(true);

    let r = inherit(&mut h, "a", TAB_2, TAB).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    // Nothing but `{}`: the credentials are never returned.
    assert_eq!(r.body_text().trim(), "{}");
    assert!(!r.body_text().contains(PW) && !r.body_text().contains("elastic"));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    let cookies = r.set_cookies();
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    let c = &cookies[0];
    assert!(c.starts_with(&format!("{}=", tab_name(TAB_2))), "{c}");
    for attr in ["HttpOnly", "SameSite=Strict", "Secure", "Path=/api/;"] {
        assert!(c.contains(attr), "{attr} missing from {c}");
    }
    assert!(!c.contains(PW) && !c.contains("elastic"));
    // Bound to the new tab and to this cluster; the same account and the same login time.
    let value = jar_value(&h, &tab_name(TAB_2)).unwrap();
    assert_ne!(value, origin_value);
    let c2 = codec();
    assert!(c2.decode_tab(&value, unix_now(), &tab_id(TAB)).is_err());
    let inherited = c2.decode_tab(&value, unix_now(), &tab_id(TAB_2)).unwrap();
    assert!(inherited.is_for("a") && !inherited.is_for("b"));
    assert_eq!(inherited.session.username(), "elastic");
    assert_eq!(inherited.session.password(), PW);
    assert_eq!(inherited.session.issued_at(), origin_issued);
    // The inherit itself asks Elasticsearch nothing.
    assert!(
        !mock
            .faults()
            .requests_seen()
            .iter()
            .any(|p| p.contains("_security")),
        "{:?}",
        mock.faults().requests_seen()
    );

    // The new tab works on A, not on B; the origin is unaffected.
    assert_eq!(h.get("/api/c/a/summary").await.status, StatusCode::OK);
    assert_eq!(
        h.get("/api/c/b/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
    h.tab = Some(TAB.to_owned());
    assert_eq!(h.get("/api/c/a/summary").await.status, StatusCode::OK);

    // The origin tab moves on to B (by signing in): the third tab opened from the second one
    // still gets only A, never anything of the origin's B.
    sign_in(&mut h, "b", "elastic", PW).await;
    let r = inherit(&mut h, "b", TAB_3, TAB_2).await;
    assert_refused(&r, "tab 2 is signed in to A, not B");
    let r = inherit(&mut h, "a", TAB_3, TAB).await;
    assert_refused(&r, "tab 1 is signed in to B now");
    let r = inherit(&mut h, "a", TAB_3, TAB_2).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(h.get("/api/c/a/summary").await.status, StatusCode::OK);
    assert_eq!(
        h.get("/api/c/b/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
}

#[tokio::test]
async fn an_inherit_never_extends_the_lifetime_of_the_origin() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    let now = unix_now();
    // Issued 3 h ago, used 10 min ago: 9 h of the 12 h are left.
    let mut s = Session::new("elastic", PW, now - 3 * 3600);
    s = codec().touch(&s, now - 600);
    h.jar.push((tab_name(TAB), tab_value(&s, "mock", TAB)));
    h.paths.insert(tab_name(TAB), "/api/".to_owned());
    let r = inherit(&mut h, "mock", TAB_2, TAB).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let c = &r.set_cookies()[0];
    let max_age: u64 = c
        .split("Max-Age=")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((9 * 3600 - 5..=9 * 3600).contains(&max_age), "{max_age}");
    let value = jar_value(&h, &tab_name(TAB_2)).unwrap();
    let back = codec()
        .decode_tab(&value, unix_now(), &tab_id(TAB_2))
        .unwrap();
    assert_eq!(back.session.issued_at(), now - 3 * 3600);
    // The end of the inherited cookie is the origin's end.
    let end = back.session.issued_at() + 12 * 3600;
    assert!(end <= now + 9 * 3600 + 5 && end >= now + 9 * 3600 - 5);

    // An origin 1 s from its end gives a cookie that ends with it, and one past it gives nothing.
    let mut h = Harness::open(cfg(&[("mock", &url, "basic")], ""));
    let nearly = codec().touch(&Session::new("elastic", PW, now - 12 * 3600 + 30), now);
    h.jar.push((tab_name(TAB), tab_value(&nearly, "mock", TAB)));
    h.paths.insert(tab_name(TAB), "/api/".to_owned());
    let r = inherit(&mut h, "mock", TAB_2, TAB).await;
    assert_eq!(r.status, StatusCode::OK);
    let c = &r.set_cookies()[0];
    let max_age: u64 = c
        .split("Max-Age=")
        .nth(1)
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(max_age <= 30, "{max_age}");
}

#[tokio::test]
async fn an_inherit_is_refused_alike_for_every_reason() {
    let (url, mock) = start_mock_state(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("a", &url, "basic"), ("b", &url, "basic")], ""));
    mock.faults().record_requests(true);
    let now = unix_now();
    let put = |h: &mut Harness, id: &str, value: String| {
        h.jar.retain(|(n, _)| *n != tab_name(id));
        h.jar.push((tab_name(id), value));
        h.paths.insert(tab_name(id), "/api/".to_owned());
    };

    // The origin is signed in to B.
    put(
        &mut h,
        TAB,
        tab_value(&Session::new("elastic", PW, now), "b", TAB),
    );
    let r = inherit(&mut h, "a", TAB_2, TAB).await;
    assert_refused(&r, "origin bound to another cluster");
    let reference = r.body_text();
    // No cookie of the origin at all.
    let r = inherit(&mut h, "a", TAB_2, TAB_3).await;
    assert_refused(&r, "origin has no cookie");
    assert_eq!(r.body_text(), reference);
    // Expired, idle, corrupt, copied from another tab's name, a cookie of another kind.
    put(
        &mut h,
        TAB,
        tab_value(&Session::new("elastic", PW, now - 13 * 3600), "a", TAB),
    );
    assert_refused(&inherit(&mut h, "a", TAB_2, TAB).await, "expired");
    let idle = codec().touch(&Session::new("elastic", PW, now - 3600), now - 3600);
    put(&mut h, TAB, tab_value(&idle, "a", TAB));
    assert_refused(&inherit(&mut h, "a", TAB_2, TAB).await, "idle");
    put(&mut h, TAB, "garbage".to_owned());
    assert_refused(&inherit(&mut h, "a", TAB_2, TAB).await, "corrupt");
    put(
        &mut h,
        TAB,
        tab_value(&Session::new("elastic", PW, now), "a", TAB_3),
    );
    assert_refused(
        &inherit(&mut h, "a", TAB_2, TAB).await,
        "bound to another tab",
    );
    put(
        &mut h,
        TAB,
        codec()
            .encode_scoped(&Session::new("elastic", PW, now), "a")
            .unwrap(),
    );
    assert_refused(
        &inherit(&mut h, "a", TAB_2, TAB).await,
        "old cluster cookie",
    );
    put(
        &mut h,
        TAB,
        codec().encode(&Session::new("elastic", PW, now)).unwrap(),
    );
    assert_refused(
        &inherit(&mut h, "a", TAB_2, TAB).await,
        "application cookie",
    );
    // Never the new tab's own cookie as the origin's.
    put(
        &mut h,
        TAB_2,
        tab_value(&Session::new("elastic", PW, now), "a", TAB_2),
    );
    assert_refused(&inherit(&mut h, "a", TAB_2, TAB_3).await, "no origin");
    // Nothing was asked of the cluster, and no refusal made a new cookie or touched the old ones
    // (the refusals set no cookie at all: the new tab's cookie, even an unusable one, stays).
    assert_eq!(mock.faults().request_count(), 0);
    assert!(h.jar.iter().any(|(n, _)| *n == tab_name(TAB_2)));

    // Equal ids are a 400, not a copy of a cookie onto itself.
    put(
        &mut h,
        TAB,
        tab_value(&Session::new("elastic", PW, now), "a", TAB),
    );
    let r = inherit(&mut h, "a", TAB, TAB).await;
    assert_eq!(
        (r.status, r.error_kind().as_str()),
        (StatusCode::BAD_REQUEST, "invalid_tab_id")
    );
    assert!(r.set_cookies().is_empty());
    // A bad origin id too, and a body without it, and a bad new tab id.
    for from in bad_tab_ids() {
        let r = inherit(&mut h, "a", TAB_2, &from).await;
        assert_eq!(
            (r.status, r.error_kind().as_str()),
            (StatusCode::BAD_REQUEST, "invalid_tab_id"),
            "{from:?}"
        );
        assert!(r.set_cookies().is_empty());
    }
    h.tab = Some(TAB_2.to_owned());
    let r = h
        .post("/api/c/a/session/inherit", &json!({"from": TAB}))
        .await;
    assert_eq!(r.status.as_u16() / 100, 4);
    assert!(r.set_cookies().is_empty());
    for bad in bad_tab_ids() {
        h.tab = Some(bad.clone());
        let r = h
            .post("/api/c/a/session/inherit", &json!({"from_tab": TAB}))
            .await;
        // The harness cannot send a value that is no valid header value; those are 400 as well.
        assert!(
            r.status.as_u16() / 100 == 4 || bad.contains('\u{e9}'),
            "{bad:?}"
        );
        assert!(r.set_cookies().is_empty());
    }

    // It succeeds for the right cluster, replaces whatever the new tab held before, and only then.
    h.tab = Some(TAB_2.to_owned());
    put(
        &mut h,
        TAB_2,
        tab_value(&Session::new("elastic", PW, now), "b", TAB_2),
    );
    let r = inherit(&mut h, "a", TAB_2, TAB).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(h.get("/api/c/a/summary").await.status, StatusCode::OK);
    assert_eq!(
        h.get("/api/c/b/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
}

#[tokio::test]
async fn a_refused_inherit_keeps_the_new_tabs_cookie_for_another_cluster() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("a", &url, "basic"), ("b", &url, "basic")], ""));
    sign_in(&mut h, "a", "elastic", PW).await;
    h.tab = Some(TAB_2.to_owned());
    sign_in(&mut h, "b", "elastic", PW).await;
    let before = jar_value(&h, &tab_name(TAB_2)).unwrap();
    // Tab 3 is signed in to B and asks for B from tab 1 (A): refused, and its B stays.
    h.tab = Some(TAB_3.to_owned());
    sign_in(&mut h, "b", "elastic", PW).await;
    let before3 = jar_value(&h, &tab_name(TAB_3)).unwrap();
    let r = inherit(&mut h, "b", TAB_3, TAB).await;
    assert_refused(&r, "tab 1 is signed in to A");
    assert_eq!(jar_value(&h, &tab_name(TAB_3)), Some(before3));
    assert_eq!(jar_value(&h, &tab_name(TAB_2)), Some(before));
    assert_eq!(h.get("/api/c/b/summary").await.status, StatusCode::OK);
}

#[tokio::test]
async fn the_inherit_endpoint_needs_csrf_a_basic_cluster_and_the_application_gate() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let mut h = Harness::open(cfg(&[("a", &url, "basic")], ""));
    sign_in(&mut h, "a", "elastic", PW).await;
    let cookie = h.cookie_header_for("/api/c/a/session/inherit").unwrap();
    let body = format!(r#"{{"from_tab":"{TAB}"}}"#).into_bytes();
    // No CSRF header.
    let r = h
        .raw(
            Method::POST,
            "/api/c/a/session/inherit",
            Some(body.clone()),
            &[
                ("content-type", "application/json"),
                ("cookie", &cookie),
                ("x-aperio-tab", TAB_2),
            ],
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.set_cookies().is_empty());
    // Only POST.
    for m in [Method::GET, Method::PUT, Method::DELETE] {
        let r = h
            .raw(
                m,
                "/api/c/a/session/inherit",
                None,
                &[
                    ("x-requested-with", "aperio"),
                    ("cookie", &cookie),
                    ("x-aperio-tab", TAB_2),
                ],
            )
            .await;
        assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    }
    // Unknown cluster, and clusters that do not take credentials of their own.
    let r = inherit(&mut h, "nope", TAB_2, TAB).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let u = "http://127.0.0.1:1";
    let mut other = Harness::new(state_with(
        cfg(&[("l", u, "login"), ("n", u, "none")], ""),
        Arc::new(DevAuthProvider),
    ));
    other.login("alice", "pw").await;
    for cluster in ["l", "n"] {
        let r = inherit(&mut other, cluster, TAB_2, TAB).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{cluster}");
        assert_eq!(r.error_kind(), "bad_request");
        assert!(r.set_cookies().is_empty());
    }
    // With an application login the sign-in route's gate applies: no session, no answer about the
    // cluster (and the origin cookie is not even looked at).
    let (mut g, _open, basic) = gated_harness().await;
    let now = unix_now();
    g.jar.push((
        tab_name(TAB),
        tab_value(&Session::new("elastic", PW, now), "bs", TAB),
    ));
    g.paths.insert(tab_name(TAB), "/api/".to_owned());
    let r = inherit(&mut g, "bs", TAB_2, TAB).await;
    assert_eq!(
        (r.status, r.error_kind().as_str()),
        (StatusCode::UNAUTHORIZED, "unauthorized")
    );
    assert!(r.set_cookies().is_empty());
    // Signed in to the application, the same inherit works.
    g.login("alice", "pw").await;
    let r = inherit(&mut g, "bs", TAB_2, TAB).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(basic.faults().request_count(), 0);
}
