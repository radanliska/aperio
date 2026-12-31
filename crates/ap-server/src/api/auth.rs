//! `POST /auth/login`, `POST /auth/logout`, `GET /auth/me`.

use std::sync::Arc;

use ap_api::{LoginRequest, LogoutRedirect, Me};
use ap_auth::session::{MAX_PASSWORD_LEN, MAX_USERNAME_LEN, unix_now};
use ap_auth::{AuthError, Credentials, Session, SessionError};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::error::ApiErr;
use crate::extract::{ApiJson, Client, MaybeSession};
use crate::state::AppState;

fn set_cookie(response: &mut Response, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

/// Logins in flight at the same time (each holds an LDAP connection for up to 15 s). Beyond
/// this the answer is 429 at once, so a flood cannot exhaust sockets or hammer the directory.
pub const MAX_CONCURRENT_LOGINS: usize = 32;

/// A username that cannot belong to a real account and could confuse the layers below: control
/// characters, and `:` (which splits a basic-auth credential into user and password).
fn valid_username(username: &str) -> bool {
    !username.chars().any(|c| c.is_control() || c == ':')
}

/// The refusal of the login endpoints on a server without an application login.
fn no_login() -> ApiErr {
    ApiErr::not_found("no application login is configured on this server")
}

/// The refusal of the login endpoints when a proxy signs users in: there is no form and no
/// session of Aperio's own.
fn proxy_login() -> ApiErr {
    ApiErr::not_found("sign-in is done by the authenticating proxy in front of this server")
}

/// Records the outcome of a login attempt (debug mode only). The user name is what was typed;
/// the password never comes here.
fn note_login(
    provider: &str,
    username: &str,
    outcome: &'static str,
    started: std::time::Instant,
    groups: Option<usize>,
    client_ip: &str,
) {
    ap_debug::emit(ap_debug::Level::Debug, "auth", "login", |f| {
        f.str("provider", provider)
            .str("username", username)
            .str("client_ip", client_ip)
            .str("outcome", outcome)
            .ms("ms", started.elapsed());
        if let Some(groups) = groups {
            // There is no group filter: the directory only decides whether the bind works, and
            // Elasticsearch decides what the account may do.
            f.u("groups", groups as u64).b("group_filter", false);
        }
    });
}

pub async fn login(
    State(state): State<Arc<AppState>>,
    Client(client): Client,
    ApiJson(request): ApiJson<LoginRequest>,
) -> Result<Response, ApiErr> {
    let Some(provider) = state.auth.as_ref() else {
        return Err(no_login());
    };
    if provider.as_oidc().is_some() {
        return Err(ApiErr::not_found(
            "this server signs in with single sign-on: use the sign-in button of the login \
             page (GET /api/auth/oidc/login)",
        ));
    }
    if provider.proxy().is_some() {
        return Err(proxy_login());
    }
    let started = std::time::Instant::now();
    let provider_name = provider.name();
    let client_ip = client.ip_text();
    ap_debug::set_user(&request.username);
    if request.username.len() > MAX_USERNAME_LEN
        || request.password.len() > MAX_PASSWORD_LEN
        || !valid_username(&request.username)
    {
        note_login(provider_name, "", "bad_format", started, None, &client_ip);
        return Err(ApiErr::bad_request("invalid username or password format"));
    }
    let Ok(_slot) = state.login_slots.try_acquire() else {
        note_login(
            provider_name,
            &request.username,
            "busy",
            started,
            None,
            &client_ip,
        );
        return Err(ApiErr::too_many_requests(
            "the server is busy with other logins, try again shortly",
            1,
        ));
    };
    // The per-address throttle guards the local accounts, whose password check is a local hash
    // an address can try as fast as the server allows. It counts failures only: a success takes
    // the attempt back, so a valid account cannot be used to reset the counter of guesses.
    let by_address = provider_name == "local";
    if by_address && let Err(wait) = state.ip_throttle.begin(&client_ip) {
        note_login(
            provider_name,
            &request.username,
            "throttled_address",
            started,
            None,
            &client_ip,
        );
        return Err(ApiErr::too_many_requests(
            "too many failed logins from this address, try again later",
            wait.as_secs().max(1),
        ));
    }
    let refund_address = |state: &AppState| {
        if by_address {
            state.ip_throttle.refund(&client_ip);
        }
    };
    // The attempt is counted now (before the directory is asked), so parallel guesses cannot
    // all pass the check.
    if let Err(wait) = state.throttle.begin(&request.username) {
        refund_address(&state);
        note_login(
            provider_name,
            &request.username,
            "throttled",
            started,
            None,
            &client_ip,
        );
        return Err(ApiErr::too_many_requests(
            "too many failed logins, try again later",
            wait.as_secs().max(1),
        ));
    }
    let credentials = Credentials {
        username: request.username,
        password: request.password,
    };
    let identity = match provider.authenticate(&credentials).await {
        Ok(identity) => identity,
        // Same answer for a wrong password, an unknown user, and a disallowed user; the
        // attempt stays counted.
        Err(AuthError::InvalidCredentials | AuthError::NotAllowed) => {
            note_login(
                provider_name,
                &credentials.username,
                "invalid",
                started,
                None,
                &client_ip,
            );
            return Err(ApiErr::unauthorized("invalid username or password"));
        }
        Err(AuthError::Unavailable(_)) => {
            state.throttle.refund(&credentials.username);
            refund_address(&state);
            note_login(
                provider_name,
                &credentials.username,
                "unavailable",
                started,
                None,
                &client_ip,
            );
            return Err(ApiErr::unavailable("authentication backend unavailable"));
        }
        Err(AuthError::Config(_)) => {
            state.throttle.refund(&credentials.username);
            refund_address(&state);
            note_login(
                provider_name,
                &credentials.username,
                "misconfigured",
                started,
                None,
                &client_ip,
            );
            return Err(ApiErr::internal("authentication is misconfigured"));
        }
    };
    state.throttle.succeed(&credentials.username);
    refund_address(&state);
    note_login(
        provider_name,
        &identity.username,
        "ok",
        started,
        Some(identity.groups.len()),
        &client_ip,
    );

    // A login whose password is not an Elasticsearch password keeps none in the cookie: the
    // session proves who signed in, and nothing else.
    let kept_password = if provider.forwards_credentials() {
        credentials.password.as_str()
    } else {
        ""
    };
    let session = Session::new(&identity.username, kept_password, unix_now());
    let encoded = state.sessions.encode(&session).map_err(|e| match e {
        SessionError::TooLarge => ApiErr::bad_request("username or password too long"),
        _ => ApiErr::internal("cannot create session"),
    })?;
    let mut response = Json(Me {
        username: Some(identity.username),
        login_required: true,
        groups: identity.groups,
        ..Me::default()
    })
    .into_response();
    set_cookie(
        &mut response,
        &state.session_cookie(&encoded, state.sessions.max_age()),
    );
    Ok(response)
}

/// Ends the Aperio session. With single sign-on and `auth.oidc.logout_redirect` the answer is 200
/// with the address of the provider's end-session endpoint for the browser to go to; otherwise 204.
pub async fn logout(
    State(state): State<Arc<AppState>>,
    Client(client): Client,
    headers: HeaderMap,
) -> Result<Response, ApiErr> {
    if !state.login_required() {
        return Err(no_login());
    }
    if state.proxy_login().is_some() {
        return Err(proxy_login());
    }
    let mut response = match super::oidc::logout_target(&state, &client, &headers).await {
        Some(redirect_url) => Json(LogoutRedirect { redirect_url }).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    };
    set_cookie(&mut response, &state.clear_session_cookie());
    Ok(response)
}

/// Who is signed in to the application. Without an application login it is always
/// `{username: null, login_required: false}`, never a 401. With a proxy login the answer is 200
/// either way (`username: null` says the proxy sent no identity), so the page can tell "the proxy
/// signs users in" from "the session ended".
pub async fn me(
    State(state): State<Arc<AppState>>,
    MaybeSession(session): MaybeSession,
    headers: HeaderMap,
) -> Result<Json<Me>, ApiErr> {
    if let Some(proxy) = state.proxy_login() {
        let found = session.as_ref().and_then(|_| {
            proxy
                .identity(|name| crate::middleware::occurrence(&headers, name))
                .ok()
                .flatten()
        });
        return Ok(Json(Me {
            username: session.map(|s| s.username().to_owned()),
            login_required: true,
            provider: Some("proxy".to_owned()),
            logout_url: proxy.logout_url().map(str::to_owned),
            email: found.as_ref().and_then(|f| f.email.clone()),
            groups: found.map(|f| f.identity.groups).unwrap_or_default(),
        }));
    }
    if state.login_required() && session.is_none() {
        return Err(ApiErr::unauthorized("authentication required"));
    }
    Ok(Json(Me {
        username: session.map(|s| s.username().to_owned()),
        login_required: state.login_required(),
        ..Me::default()
    }))
}
