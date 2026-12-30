//! Helpers for the tests of the OpenID Connect login: an app wired to the mock identity provider,
//! and the part of a browser that follows its redirects.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use ap_auth::OidcProvider;
use ap_mockidp::{IdpOptions, MockIdp};
use ap_server::AppState;
use ap_server::secret::MasterKey;

use crate::common::{Harness, MASTER, Resp, state_with};

/// The address the browser uses for the application in these tests.
pub const APP: &str = "localhost:9100";

pub struct Oidc {
    pub idp: MockIdp,
    pub harness: Harness,
    pub state: Arc<AppState>,
}

/// An app with `provider = "oidc"` against a fresh mock provider. `oidc_extra` is added to
/// `[auth.oidc]`, `extra` to the top level (before `[auth]`, so a `[ui]` table works).
pub async fn start(oidc_extra: &str, extra: &str) -> Oidc {
    let idp = MockIdp::start(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        None,
        IdpOptions::default(),
    )
    .await
    .expect("mock idp");
    let config = ap_config::Config::from_toml(&format!(
        "{extra}\n[auth]\nprovider = \"oidc\"\n[auth.oidc]\nissuer = \"{}\"\nclient_id = \"aperio\"\n\
         client_secret = \"mock-client-secret\"\n{oidc_extra}\n\
         [[clusters]]\nid = \"mock\"\nname = \"Mock\"\nurl = \"http://127.0.0.1:1\"\n",
        idp.issuer()
    ))
    .expect("config");
    let provider = OidcProvider::new_with_env(
        config.auth.oidc.as_ref().expect("oidc section"),
        &config.server.base_path,
        &MasterKey::from_bytes(MASTER).session_key(),
        None,
    )
    .expect("provider");
    let state = state_with(config, Arc::new(provider));
    Oidc {
        idp,
        harness: Harness::new(state.clone()),
        state,
    }
}

/// `Set-Cookie` header of `name` in a response.
pub fn set_cookie<'a>(resp: &'a Resp, name: &str) -> Option<&'a str> {
    // The set_cookies() of the response are owned strings: find by prefix.
    resp.headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with(&format!("{name}=")))
}

/// The value of a cookie in a `Set-Cookie` header.
pub fn value_of(set_cookie: &str) -> &str {
    set_cookie
        .split(';')
        .next()
        .and_then(|kv| kv.split_once('='))
        .map_or("", |(_, v)| v)
}

/// Follows what a browser does at the identity provider: opens the authorization URL and returns
/// the `path?query` of the redirect back to the application (the application is not a real server
/// here, the harness is called with it).
pub async fn visit_idp(authorize_url: &str, login_hint: Option<&str>) -> String {
    let mut url = url::Url::parse(authorize_url).expect("authorize url");
    if let Some(user) = login_hint {
        url.query_pairs_mut().append_pair("login_hint", user);
    }
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let response = http.get(url).send().await.expect("authorize");
    assert_eq!(response.status(), 303, "authorize answers with a redirect");
    let location = response.headers()["location"].to_str().unwrap().to_owned();
    let back = url::Url::parse(&location).expect("callback url");
    assert_eq!(back.host_str(), Some("localhost"));
    format!("{}?{}", back.path(), back.query().unwrap_or(""))
}

pub fn location(resp: &Resp) -> String {
    resp.header("location").unwrap_or("").to_owned()
}
