//! Credentials of requests to `/api/c/{c}/...` (ARCHITECTURE 4.2). The credentials belong to the
//! cluster: its mode decides where they come from.
//!
//! - `login`: the application session (401 `unauthorized` without it),
//! - `basic`: the cookie of this cluster, made by `POST /c/{c}/session` and bound to `{c}`
//!   (401 `cluster_unauthenticated` without it),
//! - `none`: nothing; requests to Elasticsearch carry no `Authorization` header.
//!
//! When the server has an application login, its session is required for every mode, first: the
//! cluster's credentials are in addition to it, never instead of it.
//!
//! Two pieces: [`cluster_layer`] runs on every `/c/{c}/...` route, decrypts the cluster cookie
//! (and renews or clears it on the way out), and maps Elasticsearch's own 401 to
//! `cluster_unauthenticated` for clusters that do not use the application login; the
//! [`ClusterCreds`] extractor turns what the layer found into the [`BasicAuth`] a handler uses.

use std::sync::Arc;

use ap_api::ClusterAuthMode;
use ap_auth::session::unix_now;
use ap_auth::{Session, SessionError, cluster_cookie_name, parse_cookie};
use ap_config::CredentialCheck;
use ap_es::{BasicAuth, EsClient, EsError};
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::api::detail::ApiPath;
use crate::error::{ApiErr, EsRefused, EsRejectedCredentials};
use crate::extract::CurrentSession;
use crate::state::{AppState, ResolvedCluster};

/// The decrypted credentials cookie of the request's cluster, put there by [`cluster_layer`].
#[derive(Clone)]
pub struct ClusterSession(pub Arc<Session>);

/// What a handler needs to talk to the cluster `{c}` on behalf of the caller.
pub struct ClusterCreds {
    /// The `{c}` path segment.
    pub cluster: String,
    pub client: EsClient,
    pub mode: ClusterAuthMode,
    /// The credentials to send to Elasticsearch (anonymous in mode `none`).
    pub auth: BasicAuth,
    /// Key of the caller's snapshot cache for this cluster ([`AppState::cache_key`]).
    pub cache_key: String,
    /// The session whose lifetime bounds an event stream: the application session in mode
    /// `login`, the cluster cookie in mode `basic`, none in mode `none`.
    pub session: Option<Arc<Session>>,
    /// The application session, when the caller has one (always, for a `login` cluster; a
    /// `basic` or `none` cluster may be used without it when the cluster list is public); an
    /// event stream ends with it too.
    pub app_session: Option<Arc<Session>>,
}

impl FromRequestParts<Arc<AppState>> for ClusterCreds {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, ApiErr> {
        let app_session = parts
            .extensions
            .get::<CurrentSession>()
            .map(|s| s.0.clone());
        // With `[ui] public_cluster_list = false` the application login gates every route first,
        // before `{c}` is looked at, so a stranger learns nothing about which clusters exist.
        // With the default `true` the cluster names are public and only a `login` cluster needs
        // the application session (below: `AppState::check_cluster_gate`).
        if state.login_required() && app_session.is_none() && !state.config.ui.public_cluster_list {
            return Err(ApiErr::unauthorized("authentication required"));
        }
        let ApiPath(ClusterParam { c: cluster }) =
            ApiPath::<ClusterParam>::from_request_parts(parts, state).await?;
        ap_debug::set_cluster(&cluster);
        state.check_cluster_gate(&cluster, app_session.is_some())?;
        let target = state.resolve_target(&cluster)?;
        let (auth, session) = match target.mode {
            ClusterAuthMode::Login => {
                // The gate above has ensured the session (a login exists in this mode).
                let session = app_session
                    .clone()
                    .ok_or_else(|| ApiErr::unauthorized("authentication required"))?;
                (
                    BasicAuth::new(session.username(), session.password()),
                    Some(session),
                )
            }
            ClusterAuthMode::Basic => {
                let session = parts
                    .extensions
                    .get::<ClusterSession>()
                    .map(|s| s.0.clone())
                    .ok_or_else(ApiErr::cluster_unauthenticated)?;
                (
                    BasicAuth::new(session.username(), session.password()),
                    Some(session),
                )
            }
            ClusterAuthMode::None => (BasicAuth::anonymous(), None),
        };
        Ok(Self {
            cache_key: state.cache_key(&auth),
            cluster,
            client: target.client,
            mode: target.mode,
            auth,
            session,
            app_session,
        })
    }
}

/// The application-session gate of a route of cluster `{c}` that does not use [`ClusterCreds`]
/// (the cluster sign-in and its check): an extractor, so it answers 401 before the body is read
/// (a bad body must not be told apart from a missing session). The rule is
/// [`AppState::check_cluster_gate`].
pub struct ClusterGate;

impl FromRequestParts<Arc<AppState>> for ClusterGate {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, ApiErr> {
        let has_session = parts.extensions.get::<CurrentSession>().is_some();
        if state.login_required() && !has_session && !state.config.ui.public_cluster_list {
            return Err(ApiErr::unauthorized("authentication required"));
        }
        let ApiPath(ClusterParam { c: cluster }) =
            ApiPath::<ClusterParam>::from_request_parts(parts, state).await?;
        state.check_cluster_gate(&cluster, has_session)?;
        Ok(Self)
    }
}

/// The `{c}` segment (routes with more parameters have them too; only this one is read).
#[derive(serde::Deserialize)]
struct ClusterParam {
    c: String,
}

/// The cookie of cluster `c` in the request's `Cookie` headers, decrypted and checked for
/// lifetime. `Err` when there is a cookie that is unusable (invalid, other cluster, expired),
/// `Ok(None)` when there is none.
fn cluster_session_from_headers(
    state: &AppState,
    headers: &HeaderMap,
    c: &str,
    now: u64,
) -> Result<Option<Session>, SessionError> {
    let name = cluster_cookie_name(c);
    let Some(value) = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| parse_cookie(v, &name))
    else {
        return Ok(None);
    };
    state.sessions.decode_scoped(value, now, c).map(Some)
}

enum CookieAction {
    None,
    /// Re-issue the cookie with a renewed idle window.
    Refresh(String),
    /// The cookie was unusable: tell the browser to drop it.
    Clear(String),
}

/// The answer to Elasticsearch's 401 on a data request of a cluster with credentials of its own.
/// Usually the credentials were rejected: `cluster_unauthenticated`, the UI asks for them again.
///
/// A cluster that sets `auth_check = "root"` has its access control in ReadonlyREST (or a proxy),
/// which refuses an action that no rule allows with the same 401 as a wrong password, so the
/// answer alone cannot tell the two apart. There the account is tested again with the sign-in
/// check ([`root_check_rejects`]): when it is not rejected, the request was refused and the account
/// was not, so the answer is a 403 and the user stays signed in.
async fn answer_to_es_401(target: Option<&ResolvedCluster>, session: Option<&Session>) -> Response {
    if let (Some(target), Some(session)) = (target, session)
        && root_check_cluster(target)
        && !root_check_rejects(target, session).await
    {
        return ApiErr::forbidden(
            "the cluster's access control refused this request for the signed-in account \
             (ReadonlyREST answers a refused action with 401)",
        )
        .into_response();
    }
    ApiErr::cluster_unauthenticated().into_response()
}

/// The answer to a 403 of Elasticsearch on a data request of a cluster with `auth_check = "root"`.
/// ReadonlyREST 1.72 answers credentials it does not know with the same 403 as an action no rule
/// allows, so the account is tested again with the sign-in check: still accepted, the 403 is a
/// refusal and is shown as it is; rejected (a changed password, a disabled account), the UI asks
/// for the credentials again.
async fn answer_to_es_403(
    response: Response,
    target: Option<&ResolvedCluster>,
    session: Option<&Session>,
) -> Response {
    if let (Some(target), Some(session)) = (target, session)
        && root_check_cluster(target)
        && root_check_rejects(target, session).await
    {
        return ApiErr::cluster_unauthenticated().into_response();
    }
    response
}

fn root_check_cluster(target: &ResolvedCluster) -> bool {
    target.mode == ClusterAuthMode::Basic && target.check == CredentialCheck::Root
}

/// Does `GET /` reject the signed-in account (401, or 403 which ReadonlyREST 1.72 answers to
/// unknown credentials)? Any other answer, also an outage, counts as "not rejected". A 403 is
/// asked once more of `GET /_security/_authenticate`: a native account without any cluster
/// privilege is refused `GET /` (`cluster:monitor/main`) and is still a valid account, which that
/// endpoint says (ReadonlyREST has no such API, so there a 403 stays a rejection).
async fn root_check_rejects(target: &ResolvedCluster, session: &Session) -> bool {
    let auth = BasicAuth::new(session.username(), session.password());
    match target.client.get_bytes(&auth, "/").await {
        Err(EsError::Unauthorized(_)) => true,
        Err(EsError::Forbidden(_)) => target
            .client
            .get_bytes(&auth, "/_security/_authenticate")
            .await
            .is_err(),
        _ => false,
    }
}

/// Layer of every `/c/{c}/...` route. On the way in it decrypts the cluster cookie of a `basic`
/// cluster for [`ClusterCreds`]; on the way out it renews that cookie when the idle window needs
/// it (the absolute end stays fixed) or clears it when it was unusable, and answers
/// Elasticsearch's own 401 as `cluster_unauthenticated` when the cluster does not use the
/// application login (for mode `login` the answer stays as it is: Elasticsearch's refusal shown
/// to the user).
///
/// A response that sets the cookie itself (`POST` and `DELETE /c/{c}/session`) is left alone.
pub async fn cluster_layer(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let (mut parts, body) = req.into_parts();
    let cluster = ApiPath::<ClusterParam>::from_request_parts(&mut parts, &state)
        .await
        .ok()
        .map(|ApiPath(p)| p.c);
    req = Request::from_parts(parts, body);
    // Anything wrong with `{c}` is the handler's to report (it knows the order of its checks).
    let target = cluster
        .as_deref()
        .and_then(|c| state.resolve_target(c).ok());
    let mode = target.as_ref().map(|t| t.mode);
    if let Some(refusal) = crate::prefetch::gate(
        req.headers(),
        req.method(),
        req.uri().path(),
        target.as_ref(),
    ) {
        return refusal.into_response();
    }

    let mut action = CookieAction::None;
    let mut signed_in: Option<Arc<Session>> = None;
    if let (Some(c), Some(ClusterAuthMode::Basic)) = (cluster.as_deref(), mode) {
        let now = unix_now();
        match cluster_session_from_headers(&state, req.headers(), c, now) {
            Ok(Some(session)) => {
                if state.sessions.needs_refresh(&session, now) {
                    let touched = state.sessions.touch(&session, now);
                    if let Ok(encoded) = state.sessions.encode_scoped(&touched, c) {
                        let max_age = state.sessions.remaining_lifetime(&touched, now);
                        if let Ok(value) = state.cluster_cookie(c, &encoded, max_age) {
                            action = CookieAction::Refresh(value);
                        }
                    }
                }
                let session = Arc::new(session);
                signed_in = Some(session.clone());
                req.extensions_mut().insert(ClusterSession(session));
            }
            Ok(None) => {}
            Err(_) => {
                if let Ok(value) = state.clear_cluster_cookie(c) {
                    action = CookieAction::Clear(value);
                }
            }
        }
    }

    let mut response = next.run(req).await;

    if matches!(mode, Some(ClusterAuthMode::Basic | ClusterAuthMode::None))
        && response.status() == axum::http::StatusCode::UNAUTHORIZED
        && response
            .extensions()
            .get::<EsRejectedCredentials>()
            .is_some()
    {
        response = answer_to_es_401(target.as_ref(), signed_in.as_deref()).await;
    } else if mode == Some(ClusterAuthMode::Basic)
        && response.status() == axum::http::StatusCode::FORBIDDEN
        && response.extensions().get::<EsRefused>().is_some()
    {
        response = answer_to_es_403(response, target.as_ref(), signed_in.as_deref()).await;
    }
    if let Some(c) = cluster.as_deref() {
        let name = cluster_cookie_name(c);
        let sets_it = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| v.starts_with(&format!("{name}=")));
        let value = match action {
            CookieAction::Refresh(v) | CookieAction::Clear(v) if !sets_it => Some(v),
            _ => None,
        };
        if let Some(value) = value.and_then(|v| HeaderValue::from_str(&v).ok()) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}
