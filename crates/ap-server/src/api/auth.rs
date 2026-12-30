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
use crate::extract::{ApiJson, AppGate};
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

/// Records the outcome of a login attempt (debug mode only). The user name is what was typed;
/// the password never comes here.
fn note_login(
    provider: &str,
    username: &str,
    outcome: &'static str,
    started: std::time::Instant,
    groups: Option<usize>,
) {
    ap_debug::emit(ap_debug::Level::Debug, "auth", "login", |f| {
        f.str("provider", provider)
            .str("username", username)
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
    let started = std::time::Instant::now();
    let provider_name = provider.name();
    ap_debug::set_user(&request.username);
    if request.username.len() > MAX_USERNAME_LEN
        || request.password.len() > MAX_PASSWORD_LEN
        || !valid_username(&request.username)
    {
        note_login(provider_name, "", "bad_format", started, None);
        return Err(ApiErr::bad_request("invalid username or password format"));
    }
    let Ok(_slot) = state.login_slots.try_acquire() else {
        note_login(provider_name, &request.username, "busy", started, None);
        return Err(ApiErr::too_many_requests(
            "the server is busy with other logins, try again shortly",
            1,
        ));
    };
    // The attempt is counted now (before the directory is asked), so parallel guesses cannot
    // all pass the check.
    if let Err(wait) = state.throttle.begin(&request.username) {
        note_login(provider_name, &request.username, "throttled", started, None);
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
            );
            return Err(ApiErr::unauthorized("invalid username or password"));
        }
        Err(AuthError::Unavailable(_)) => {
            state.throttle.refund(&credentials.username);
            note_login(
                provider_name,
                &credentials.username,
                "unavailable",
                started,
                None,
            );
            return Err(ApiErr::unavailable("authentication backend unavailable"));
        }
        Err(AuthError::Config(_)) => {
            state.throttle.refund(&credentials.username);
            note_login(
                provider_name,
                &credentials.username,
                "misconfigured",
                started,
                None,
            );
            return Err(ApiErr::internal("authentication is misconfigured"));
        }
    };
    state.throttle.succeed(&credentials.username);
    note_login(
        provider_name,
        &identity.username,
        "ok",
        started,
        Some(identity.groups.len()),
    );

    let session = Session::new(&identity.username, &credentials.password, unix_now());
    let encoded = state.sessions.encode(&session).map_err(|e| match e {
        SessionError::TooLarge => ApiErr::bad_request("username or password too long"),
        _ => ApiErr::internal("cannot create session"),
    })?;
    let mut response = Json(Me {
        username: Some(identity.username),
        login_required: true,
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
    headers: HeaderMap,
) -> Result<Response, ApiErr> {
    if !state.login_required() {
        return Err(no_login());
    }
    let mut response = match super::oidc::logout_target(&state, &headers).await {
        Some(redirect_url) => Json(LogoutRedirect { redirect_url }).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    };
    set_cookie(&mut response, &state.clear_session_cookie());
    Ok(response)
}

/// Who is signed in to the application. Without an application login it is always
/// `{username: null, login_required: false}`, never a 401.
pub async fn me(State(state): State<Arc<AppState>>, AppGate(session): AppGate) -> Json<Me> {
    Json(Me {
        username: session.map(|s| s.username().to_owned()),
        login_required: state.login_required(),
    })
}
