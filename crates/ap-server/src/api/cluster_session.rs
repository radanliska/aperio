//! `POST`, `GET`, and `DELETE /c/{c}/session` and `POST /c/{c}/session/inherit`: signing in to a
//! cluster that has its own credentials (mode `basic`), asking who is signed in, signing out, and
//! taking the sign-in of another browser tab over (ARCHITECTURE 5.15).
//!
//! The credentials live in one cookie per browser tab (`ap_t_<tab id>`), bound to the tab and to
//! one cluster: signing in to a cluster replaces whatever the tab held before.

use std::sync::Arc;

use ap_api::{ClusterAuthMode, ClusterInheritRequest, ClusterSessionInfo, ClusterSignInRequest};
use ap_auth::session::{MAX_PASSWORD_LEN, MAX_USERNAME_LEN, unix_now};
use ap_auth::{Session, SessionError, TabId, cluster_cookie_name, parse_cookie};
use ap_config::CredentialCheck;
use ap_es::{BasicAuth, EsError};
use axum::Json;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::detail::ApiPath;
use crate::cluster_auth::{
    ClusterGate, ClusterSession, RequestTab, TabLookup, expire_surplus_tab_cookies,
    lookup_tab_cookie,
};
use crate::error::ApiErr;
use crate::extract::ApiJson;
use crate::state::AppState;

/// Appended to the message when the cluster answers the credentials check with a client error
/// that is neither a refusal nor a throttle: a cluster without security does not know the
/// endpoint (the status differs between versions: 400, 404, 405).
const SECURITY_HINT: &str =
    "; the cluster may have security disabled: connect with authentication mode \"none\"";

fn set_cookie(response: &mut Response, value: &str) {
    if let Ok(value) = HeaderValue::from_str(value) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

/// The tab id of a sign-in route: required, from the header only.
fn required_tab(tab: Option<Extension<RequestTab>>) -> Result<TabId, ApiErr> {
    tab.and_then(|Extension(RequestTab(tab))| tab)
        .ok_or_else(ApiErr::invalid_tab_id)
}

/// Adds the cookies of a newly issued tab cookie to the answer: the cookie itself, the expiry of
/// the oldest tab cookies when the browser holds too many, and the expiry of a per-cluster cookie
/// of earlier releases for this cluster when the request carries one (those cookies are no longer
/// read).
fn issue_tab_cookie(
    response: &mut Response,
    state: &AppState,
    headers: &HeaderMap,
    cluster: &str,
    tab: &TabId,
    cookie: &str,
    now: u64,
) {
    set_cookie(response, cookie);
    for clear in expire_surplus_tab_cookies(state, headers, tab, now) {
        set_cookie(response, &clear);
    }
    let legacy = cluster_cookie_name(cluster);
    let has_legacy = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| parse_cookie(v, &legacy).is_some());
    if has_legacy && let Some(clear) = state.clear_legacy_cluster_cookie(cluster) {
        set_cookie(response, &clear);
    }
}

/// Throttle key of a sign-in: the cluster's address and the user name, never the `{c}` string
/// (a user can mint any number of tokens for one address), so one cluster cannot be used to
/// guess passwords faster than the limit however it is reached.
pub(crate) fn throttle_key(client: &ap_es::EsClient, username: &str) -> String {
    format!("{}#{username}", client.base_url())
}

/// Turns the failure of the credentials check into the answer. A 401 is a wrong password, and so
/// is a 403 of the `GET /` check (`auth_check = "root"`): ReadonlyREST 1.72 answers unknown
/// credentials with 403, and an account that may not read `GET /` cannot use the cluster through
/// this check either. Any other 4xx that is not a refusal or a throttle (400, 404, 405, ...) is
/// Elasticsearch's own error plus the hint about security being disabled; the rest is passed
/// through as it is.
fn sign_in_error(error: EsError, check: CredentialCheck) -> ApiErr {
    let root_refusal = check == CredentialCheck::Root && matches!(error, EsError::Forbidden(_));
    if matches!(error, EsError::Unauthorized(_)) || root_refusal {
        return ApiErr::invalid_credentials();
    }
    let hint = error
        .failure()
        .is_some_and(|f| (400..500).contains(&f.status) && !matches!(f.status, 401 | 403 | 429));
    let (status, mut api) = error.to_api();
    if hint {
        api.message.push_str(SECURITY_HINT);
    }
    let mut err = ApiErr::new(
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        api.kind,
        api.message,
    );
    err.set_es(api.es);
    err.set_diagnosis(api.diagnosis);
    err
}

/// The credentials check of the sign-in. `authenticate` asks `GET /_security/_authenticate`; `root`
/// asks `GET /`, and when that answers 403 (an account whose rights do not include the main
/// endpoint, as a native role without cluster privileges is) it asks `GET /_security/_authenticate`
/// too: an account that only one of the two answers is still a valid one, and a refusal of the
/// data endpoints is shown on the screens, never at sign-in. The error returned is the one of the
/// configured check.
async fn check_account(
    client: &ap_es::EsClient,
    auth: &BasicAuth,
    check: CredentialCheck,
) -> Result<(), EsError> {
    match check {
        CredentialCheck::Authenticate => client
            .get_bytes(auth, "/_security/_authenticate")
            .await
            .map(drop),
        CredentialCheck::Root => match client.get_bytes(auth, "/").await {
            Ok(_) => Ok(()),
            // A 401 is a wrong password on every stack; only a refusal of `GET /` (403) is asked
            // again, which keeps ReadonlyREST (no such API, 403 for unknown credentials) as it was.
            Err(error @ EsError::Forbidden(_)) => client
                .get_bytes(auth, "/_security/_authenticate")
                .await
                .map(drop)
                .map_err(|_| error),
            Err(error) => Err(error),
        },
    }
}

/// Whether a typed account can be sent as basic-auth credentials: both parts present and not
/// oversized, and no control character or `:` in the name (it could not be told apart from the
/// separator). Shared by the cluster sign-in and the connection test.
pub(crate) fn account_format_ok(username: &str, password: &str) -> bool {
    !(username.is_empty()
        || password.is_empty()
        || username.len() > MAX_USERNAME_LEN
        || password.len() > MAX_PASSWORD_LEN
        || username.chars().any(|c| c.is_control() || c == ':'))
}

pub async fn sign_in(
    // The application login gates the sign-in too when the list is not public (no password
    // oracle for strangers); with a public list a `basic` cluster is signed in to directly,
    // and the failed attempts are throttled per cluster address and user name.
    _gate: ClusterGate,
    State(state): State<Arc<AppState>>,
    ApiPath(cluster): ApiPath<String>,
    tab: Option<Extension<RequestTab>>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<ClusterSignInRequest>,
) -> Result<Response, ApiErr> {
    let target = state.resolve_target(&cluster)?;
    if target.mode != ClusterAuthMode::Basic {
        return Err(ApiErr::bad_request(
            "this cluster does not take credentials of its own (its authentication mode is not \
             \"basic\")",
        ));
    }
    if !account_format_ok(&request.username, &request.password) {
        return Err(ApiErr::bad_request("invalid username or password format"));
    }
    // Before Elasticsearch is asked anything: a sign-in without a tab could not be kept.
    let tab = required_tab(tab)?;
    let Ok(_slot) = state.login_slots.try_acquire() else {
        return Err(ApiErr::too_many_requests(
            "the server is busy with other sign-ins, try again shortly",
            1,
        ));
    };
    let key = throttle_key(&target.client, &request.username);
    if let Err(wait) = state.cluster_throttle.begin(&key) {
        return Err(ApiErr::too_many_requests(
            "too many failed sign-ins to this cluster, try again later",
            wait.as_secs().max(1),
        ));
    }
    let auth = BasicAuth::new(&request.username, &request.password);
    match check_account(&target.client, &auth, target.check).await {
        Ok(()) => state.cluster_throttle.succeed(&key),
        Err(error) => {
            // A wrong password stays counted; an outage or a server error did not test it.
            if !matches!(error, EsError::Unauthorized(_))
                && error.failure().is_none_or(|f| f.status >= 500)
            {
                state.cluster_throttle.refund(&key);
            }
            return Err(sign_in_error(error, target.check));
        }
    }

    let now = unix_now();
    let session = Session::new(&request.username, &request.password, now);
    let encoded = state
        .sessions
        .encode_tab(&session, &cluster, &tab)
        .map_err(|e| match e {
            SessionError::TooLarge => ApiErr::bad_request("username or password too long"),
            _ => ApiErr::internal("cannot create session"),
        })?;
    let mut response = Json(ClusterSessionInfo {
        username: request.username,
    })
    .into_response();
    // This overwrites the cookie of the tab, which is what makes one tab hold one cluster.
    let cookie = state.tab_cookie(&tab, &encoded, state.sessions.max_age());
    issue_tab_cookie(
        &mut response,
        &state,
        &headers,
        &cluster,
        &tab,
        &cookie,
        now,
    );
    Ok(response)
}

/// `POST /c/{c}/session/inherit`: a tab opened from another one takes over the sign-in of the
/// origin tab, for this cluster only. The new tab id is the `X-Aperio-Tab` header, the origin's
/// is `from_tab`; the browser sends the origin tab's cookie too. Only a cookie that decrypts under
/// `from_tab`, is not expired, and was issued for exactly this cluster is passed on; the new cookie
/// is bound to the new tab and ends when the origin's does. Every other case, every reason, is the
/// same 401 `cluster_unauthenticated`. The credentials never appear in the answer, and nothing is
/// asked of Elasticsearch.
pub async fn inherit(
    _gate: ClusterGate,
    State(state): State<Arc<AppState>>,
    ApiPath(cluster): ApiPath<String>,
    tab: Option<Extension<RequestTab>>,
    headers: HeaderMap,
    ApiJson(request): ApiJson<ClusterInheritRequest>,
) -> Result<Response, ApiErr> {
    let target = state.resolve_target(&cluster)?;
    if target.mode != ClusterAuthMode::Basic {
        return Err(ApiErr::bad_request(
            "this cluster does not take credentials of its own (its authentication mode is not \
             \"basic\")",
        ));
    }
    let new_tab = required_tab(tab)?;
    let from_tab = TabId::parse(&request.from_tab).ok_or_else(ApiErr::invalid_tab_id)?;
    if from_tab == new_tab {
        return Err(ApiErr::invalid_tab_id());
    }
    let now = unix_now();
    let TabLookup::Mine(origin) = lookup_tab_cookie(&state, &headers, &cluster, &from_tab, now)
    else {
        return Err(ApiErr::cluster_unauthenticated());
    };
    // The same account and the same absolute end as the origin: nothing is extended.
    let inherited = state.sessions.touch(&origin, now);
    let max_age = state.sessions.remaining_lifetime(&inherited, now);
    if max_age.is_zero() {
        return Err(ApiErr::cluster_unauthenticated());
    }
    let encoded = state
        .sessions
        .encode_tab(&inherited, &cluster, &new_tab)
        .map_err(|_| ApiErr::internal("cannot create session"))?;
    let mut response = Json(serde_json::json!({})).into_response();
    let cookie = state.tab_cookie(&new_tab, &encoded, max_age);
    issue_tab_cookie(
        &mut response,
        &state,
        &headers,
        &cluster,
        &new_tab,
        &cookie,
        now,
    );
    Ok(response)
}

/// `GET /c/{c}/session`: who is signed in to this cluster in the caller's tab, from the tab cookie
/// alone: signed in only when the cookie of the tab named by `X-Aperio-Tab` is bound to this
/// cluster. This is how the UI learns, after a page reload or a Back navigation, whether it must
/// show the sign-in form. It never asks Elasticsearch; the sliding renewal of the cookie is done by
/// the cluster layer like on any other route of the cluster.
pub async fn current(
    _gate: ClusterGate,
    ApiPath(cluster): ApiPath<String>,
    State(state): State<Arc<AppState>>,
    session: Option<Extension<ClusterSession>>,
) -> Result<Json<ClusterSessionInfo>, ApiErr> {
    let target = state.resolve_target(&cluster)?;
    if target.mode != ClusterAuthMode::Basic {
        return Err(ApiErr::bad_request(
            "this cluster has no credentials of its own (its authentication mode is not \
             \"basic\")",
        ));
    }
    let Some(Extension(ClusterSession(session))) = session else {
        return Err(ApiErr::cluster_unauthenticated());
    };
    Ok(Json(ClusterSessionInfo {
        username: session.username().to_owned(),
    }))
}

/// Signs the tab out: clears the tab's cookie, and only when it is bound to this cluster (a cookie
/// of another cluster belongs to a sign-in that happened later in this tab and stays). Needs no
/// credentials, not even the application session (clearing a cookie is harmless); works for any
/// known cluster. A request without a valid tab id has nothing to clear.
pub async fn sign_out(
    State(state): State<Arc<AppState>>,
    ApiPath(cluster): ApiPath<String>,
    tab: Option<Extension<RequestTab>>,
    session: Option<Extension<ClusterSession>>,
) -> Result<Response, ApiErr> {
    state.resolve_target(&cluster)?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    // The layer found a cookie that is valid for this cluster and this tab.
    if session.is_some()
        && let Some(Extension(RequestTab(Some(tab)))) = tab
    {
        set_cookie(&mut response, &state.clear_tab_cookie(&tab));
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ap_api::ErrorKind;

    fn failure(status: u16) -> EsError {
        EsError::from_response(status, br#"{"error":{"type":"x","reason":"y"},"status":0}"#)
    }

    fn hinted(error: &ApiErr) -> bool {
        // The hint is part of the message of the error envelope.
        error.message().contains("security disabled")
    }

    #[test]
    fn a_401_is_a_wrong_password() {
        let e = sign_in_error(failure(401), CredentialCheck::Authenticate);
        assert_eq!(e.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(e.kind(), ErrorKind::InvalidCredentials);
        assert!(!hinted(&e));
    }

    #[test]
    fn a_403_of_the_root_check_is_a_wrong_password_but_not_of_the_authenticate_check() {
        // ReadonlyREST 1.72 answers unknown credentials with 403 `forbidden_response`.
        let e = sign_in_error(failure(403), CredentialCheck::Root);
        assert_eq!(e.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(e.kind(), ErrorKind::InvalidCredentials);
        let e = sign_in_error(failure(403), CredentialCheck::Authenticate);
        assert_eq!(e.status(), StatusCode::FORBIDDEN);
        assert_eq!(e.kind(), ErrorKind::Forbidden);
        // Everything else about the root check stays as it was.
        assert_eq!(
            sign_in_error(failure(401), CredentialCheck::Root).kind(),
            ErrorKind::InvalidCredentials
        );
        assert_eq!(
            sign_in_error(failure(429), CredentialCheck::Root)
                .status()
                .as_u16(),
            429
        );
    }

    #[test]
    fn the_hint_does_not_depend_on_one_status_code() {
        for status in [400, 404, 405, 406, 409, 410, 415, 422] {
            let e = sign_in_error(failure(status), CredentialCheck::Authenticate);
            assert_eq!(e.status().as_u16(), status);
            assert!(hinted(&e), "{status}");
            assert!(e.message().contains("\"none\""), "{status}");
        }
    }

    #[test]
    fn refusals_throttles_and_server_errors_get_no_hint() {
        for status in [403, 429, 500, 502, 503] {
            let e = sign_in_error(failure(status), CredentialCheck::Authenticate);
            assert_eq!(e.status().as_u16(), status);
            assert!(!hinted(&e), "{status}");
        }
        for e in [
            sign_in_error(EsError::Unavailable("down".into()), CredentialCheck::Root),
            sign_in_error(EsError::Invalid("junk".into()), CredentialCheck::Root),
        ] {
            assert!(!hinted(&e));
        }
    }

    #[test]
    fn the_throttle_key_is_the_cluster_address_not_the_path_segment() {
        let client = |url: &str| {
            ap_es::EsClient::new(
                &ap_es::EsTarget {
                    base_url: url.to_owned(),
                    insecure: false,
                    ca_pem: None,
                    client_identity: None,
                },
                ap_es::ClientOptions::default(),
            )
            .unwrap()
        };
        assert_eq!(
            throttle_key(&client("https://es.example:9200/"), "alice"),
            throttle_key(&client("https://es.example:9200"), "alice")
        );
        assert_ne!(
            throttle_key(&client("https://es.example:9200"), "alice"),
            throttle_key(&client("https://other.example:9200"), "alice")
        );
    }
}
