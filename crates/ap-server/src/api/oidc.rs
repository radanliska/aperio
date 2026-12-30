//! `GET /auth/oidc/login` and `GET /auth/oidc/callback`: single sign-on with an OpenID Connect
//! provider (ARCHITECTURE chapter 4).
//!
//! Both are plain GET navigations of the browser, not calls of the SPA: the first sends the
//! browser to the identity provider, the second receives it back with `?code=...&state=...` and
//! answers with a redirect into the application. Nothing is rendered here; a failure redirects to
//! `#/login?error=<code>` and the web app shows the message for that code.
//!
//! The state of the sign-in in progress lives in the cookie `ap_oidc`. It is `SameSite=Lax` on
//! purpose: the callback is a cross-site top-level navigation (it comes from the identity
//! provider's site), where a `Strict` cookie is not sent. It is `HttpOnly`, `Secure` like the
//! session cookie, limited to the directory of the callback route, and lives ten minutes. The
//! callback answers with the normal session cookie (`SameSite=Strict`) and deletes it.

use std::sync::Arc;
use std::time::Duration;

use ap_auth::oidc::{CallbackParams, FLOW_COOKIE_NAME, FLOW_TTL_SECS, OidcProvider, Origin};
use ap_auth::session::unix_now;
use ap_auth::{
    OidcError, OidcErrorCode, SameSite, Session, clear_cookie_header_with, parse_cookie,
    set_cookie_header_with,
};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::edge::ClientInfo;
use crate::error::ApiErr;
use crate::extract::{ApiQuery, Client};
use crate::state::AppState;

fn oidc_of(state: &AppState) -> Result<&OidcProvider, ApiErr> {
    state
        .auth
        .as_deref()
        .and_then(|a| a.as_oidc())
        .ok_or_else(|| ApiErr::not_found("this server does not use single sign-on"))
}

/// How the browser reached this request: the scheme and host a trusted proxy reported
/// ([`ClientInfo::origin`], from `server.trusted_proxies` only), else the `Host` header with the
/// scheme the server itself speaks (https, unless `--insecure-cookies` on loopback). Only used when
/// `auth.oidc.external_url` / `redirect_url` is not set. Forwarded headers of any other peer are
/// ignored.
pub(crate) fn origin_of(
    state: &AppState,
    client: &ClientInfo,
    headers: &HeaderMap,
) -> (String, String) {
    if let Some(host) = &client.host {
        let scheme = if client.https { "https" } else { "http" };
        return (scheme.to_owned(), host.clone());
    }
    let scheme = if client.https || state.secure_cookies {
        "https"
    } else {
        "http"
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    (scheme.to_owned(), host.to_owned())
}

fn flow_cookie_in(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| parse_cookie(v, FLOW_COOKIE_NAME))
}

fn append_cookie(response: &mut Response, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

fn redirect(to: &str) -> Response {
    let value = HeaderValue::from_str(to).unwrap_or_else(|_| HeaderValue::from_static("/"));
    let mut response = StatusCode::SEE_OTHER.into_response();
    response.headers_mut().insert(header::LOCATION, value);
    response
}

/// Where the web app shows the reason of a failed sign-in.
fn error_target(app_url: &str, code: OidcErrorCode) -> String {
    format!("{app_url}/#/login?error={}", code.as_str())
}

fn note_oidc(
    event: &'static str,
    code: Option<OidcErrorCode>,
    started: std::time::Instant,
    username: Option<&str>,
    groups: Option<usize>,
) {
    ap_debug::emit(ap_debug::Level::Debug, "auth", event, |f| {
        f.str("provider", "oidc")
            .str("outcome", code.map_or("ok", OidcErrorCode::as_str))
            .ms("ms", started.elapsed());
        if let Some(user) = username {
            f.str("username", user);
        }
        if let Some(groups) = groups {
            f.u("groups", groups as u64);
        }
    });
}

fn log_failure(error: &OidcError) {
    // The code and what exactly was wrong (claim and endpoint names). Never a token, a code, the
    // state, or the secret: the detail strings are built without them.
    tracing::warn!(
        code = %error.code,
        detail = %error.detail,
        "single sign-on failed: {}",
        error.code.hint()
    );
}

#[derive(Debug, Default, Deserialize)]
pub struct LoginQuery {
    /// A `#/...` route to return to after signing in.
    pub next: Option<String>,
}

/// `GET /auth/oidc/login[?next=#/route]`: starts a sign-in.
pub async fn login(
    State(state): State<Arc<AppState>>,
    Client(client): Client,
    headers: HeaderMap,
    ApiQuery(query): ApiQuery<LoginQuery>,
) -> Result<Response, ApiErr> {
    let oidc = oidc_of(&state)?;
    let started = std::time::Instant::now();
    let (scheme, host) = origin_of(&state, &client, &headers);
    let urls = oidc
        .resolve_urls(Some(Origin {
            scheme: &scheme,
            host: &host,
        }))
        .map_err(|e| {
            log_failure(&e);
            ApiErr::bad_request("cannot work out the public address of this application")
        })?;
    let Ok(_slot) = state.login_slots.try_acquire() else {
        return Err(ApiErr::too_many_requests(
            "the server is busy with other logins, try again shortly",
            1,
        ));
    };
    let app_url = urls.app_url.clone();
    let cookie_path = urls.cookie_path.clone();
    match oidc.begin(urls, query.next.as_deref(), unix_now()).await {
        Ok(begin) => {
            note_oidc("login_start", None, started, None, None);
            let mut response = redirect(&begin.authorize_url);
            append_cookie(
                &mut response,
                &set_cookie_header_with(
                    FLOW_COOKIE_NAME,
                    &begin.cookie_value,
                    Duration::from_secs(FLOW_TTL_SECS),
                    &cookie_path,
                    state.secure_cookies,
                    SameSite::Lax,
                ),
            );
            Ok(response)
        }
        Err(error) => {
            log_failure(&error);
            note_oidc("login_start", Some(error.code), started, None, None);
            Ok(redirect(&error_target(&app_url, error.code)))
        }
    }
}

/// `GET /auth/oidc/callback`: the identity provider's answer. Issues the session on success.
pub async fn callback(
    State(state): State<Arc<AppState>>,
    Client(client): Client,
    headers: HeaderMap,
    ApiQuery(params): ApiQuery<CallbackParams>,
) -> Result<Response, ApiErr> {
    let oidc = oidc_of(&state)?;
    let started = std::time::Instant::now();
    let (scheme, host) = origin_of(&state, &client, &headers);
    let urls = oidc
        .resolve_urls(Some(Origin {
            scheme: &scheme,
            host: &host,
        }))
        .map_err(|e| {
            log_failure(&e);
            ApiErr::bad_request("cannot work out the public address of this application")
        })?;
    let clear_flow = clear_cookie_header_with(
        FLOW_COOKIE_NAME,
        &urls.cookie_path,
        state.secure_cookies,
        SameSite::Lax,
    );
    let Ok(_slot) = state.login_slots.try_acquire() else {
        return Err(ApiErr::too_many_requests(
            "the server is busy with other logins, try again shortly",
            1,
        ));
    };
    let result = oidc
        .complete(&params, flow_cookie_in(&headers), unix_now())
        .await;
    let mut response = match result {
        Ok(done) => {
            let username = done.identity.username.clone();
            ap_debug::set_user(&username);
            let session = Session::new(&username, "", unix_now());
            let Ok(encoded) = state.sessions.encode(&session) else {
                let error = OidcError::new(OidcErrorCode::MissingUsernameClaim, "name too long");
                log_failure(&error);
                let mut response = redirect(&error_target(&urls.app_url, error.code));
                append_cookie(&mut response, &clear_flow);
                return Ok(response);
            };
            note_oidc(
                "login",
                None,
                started,
                Some(&username),
                Some(done.identity.groups.len()),
            );
            let target = format!(
                "{}/{}",
                done.app_url,
                done.next.as_deref().unwrap_or("#/login")
            );
            let mut response = redirect(&target);
            append_cookie(
                &mut response,
                &state.session_cookie(&encoded, state.sessions.max_age()),
            );
            response
        }
        Err(error) => {
            log_failure(&error);
            note_oidc("login", Some(error.code), started, None, None);
            redirect(&error_target(&urls.app_url, error.code))
        }
    };
    append_cookie(&mut response, &clear_flow);
    Ok(response)
}

/// The address to leave for when signing out also ends the session at the provider, if that is
/// configured and the provider has an end-session endpoint.
pub(crate) async fn logout_target(
    state: &AppState,
    client: &ClientInfo,
    headers: &HeaderMap,
) -> Option<String> {
    let oidc = state.auth.as_deref()?.as_oidc()?;
    let (scheme, host) = origin_of(state, client, headers);
    let urls = oidc
        .resolve_urls(Some(Origin {
            scheme: &scheme,
            host: &host,
        }))
        .ok()?;
    oidc.logout_url(&urls.app_url).await
}
