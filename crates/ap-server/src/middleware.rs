//! Middleware of the API router (ARCHITECTURE 5.1), outermost first: `no_store`, `csrf`,
//! `session_layer`.

use std::sync::Arc;

use ap_auth::proxy::Occurrence;
use ap_auth::{COOKIE_NAME, parse_cookie, session::unix_now};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::edge::ClientInfo;
use crate::error::ApiErr;
use crate::extract::CurrentSession;
use crate::state::AppState;

/// Header every non-GET/HEAD request must carry.
pub const CSRF_HEADER: &str = "x-requested-with";
/// Its required value.
pub const CSRF_VALUE: &str = "aperio";

/// Longest accepted request target (path and query), in bytes. The biggest legitimate ones are a
/// settings or window query with a long filter; hyper alone would accept about 400 KB.
pub const MAX_URI_LEN: usize = 8 * 1024;
/// Largest accepted size of all request headers together (names and values), in bytes. Cookies
/// alone are bounded by 4 KiB for the session cookie.
pub const MAX_HEADER_BYTES: usize = 32 * 1024;

/// Refuses oversized request targets (414) and header blocks (431) before any routing, so no
/// handler ever sees them. Bodies are limited per route (`DefaultBodyLimit`).
pub async fn request_limits(req: Request, next: Next) -> Response {
    if req.uri().path_and_query().map_or(0, |pq| pq.as_str().len()) > MAX_URI_LEN {
        return ApiErr::new(
            StatusCode::URI_TOO_LONG,
            ap_api::ErrorKind::BadRequest,
            "request URI too long",
        )
        .into_response();
    }
    let header_bytes: usize = req
        .headers()
        .iter()
        .map(|(name, value)| name.as_str().len() + value.len())
        .sum();
    if header_bytes > MAX_HEADER_BYTES {
        return ApiErr::new(
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            ap_api::ErrorKind::BadRequest,
            "request headers too large",
        )
        .into_response();
    }
    next.run(req).await
}

/// Adds `Cache-Control: no-store` unless the handler set its own (ETag responses do).
pub async fn no_store(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    response
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

/// Rejects mutating requests without `X-Requested-With: aperio` (403 `forbidden`). With
/// `SameSite=Strict` on the cookie this stops cross-site form posts and simple fetches.
pub async fn csrf(req: Request, next: Next) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        let ok = req
            .headers()
            .get(CSRF_HEADER)
            .is_some_and(|v| v.as_bytes() == CSRF_VALUE.as_bytes());
        if !ok {
            return ApiErr::forbidden("missing or invalid X-Requested-With header").into_response();
        }
    }
    next.run(req).await
}

/// How many times a request carries a header, as the proxy provider wants it.
pub fn occurrence<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Occurrence<'a> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (None, _) => Occurrence::Absent,
        (Some(v), None) => Occurrence::One(v.as_bytes()),
        (Some(_), Some(_)) => Occurrence::Many,
    }
}

/// The synthetic session of a request that a trusted proxy signed in (no password: the proxy
/// login never has one, and its clusters are `basic` or `none`). None when the peer may not assert
/// an identity (the headers were already removed by the edge), or the headers say nobody.
fn proxy_session(
    proxy: &ap_auth::ProxyProvider,
    req: &Request,
    now: u64,
) -> Option<ap_auth::Session> {
    let info = req.extensions().get::<ClientInfo>()?;
    if !info.login_peer_trusted {
        return None;
    }
    match proxy.identity(|name| occurrence(req.headers(), name)) {
        Ok(Some(found)) => Some(ap_auth::Session::new(found.identity.username, "", now)),
        Ok(None) => None,
        Err(rejection) => {
            // At most the reason, never the value: it came from outside.
            tracing::debug!(?rejection, "proxy login header refused");
            None
        }
    }
}

enum CookieAction {
    None,
    /// Re-issue the cookie with a renewed idle window.
    Refresh(String),
    /// The cookie was unusable: tell the browser to drop it.
    Clear,
}

/// Why a presented session cookie was rejected, as written to the log.
fn reason_of(error: &ap_auth::SessionError) -> &'static str {
    match error {
        ap_auth::SessionError::Expired => "expired",
        ap_auth::SessionError::IdleTimeout => "idle_timeout",
        _ => "invalid",
    }
}

/// At most one log line per reason in this window, so a flood of requests with a stale cookie
/// does not flood the log.
const REJECTION_LOG_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// Remembers when each rejection reason was last logged.
#[derive(Default)]
struct RejectionThrottle {
    last: std::collections::HashMap<&'static str, std::time::Instant>,
}

impl RejectionThrottle {
    fn allow(&mut self, reason: &'static str, now: std::time::Instant) -> bool {
        match self.last.get(reason) {
            Some(prev) if now.duration_since(*prev) < REJECTION_LOG_WINDOW => false,
            _ => {
                self.last.insert(reason, now);
                true
            }
        }
    }
}

fn log_rejection(reason: &'static str, age: Option<u64>) {
    static THROTTLE: std::sync::LazyLock<std::sync::Mutex<RejectionThrottle>> =
        std::sync::LazyLock::new(Default::default);
    let allowed = THROTTLE
        .lock()
        .map(|mut t| t.allow(reason, std::time::Instant::now()))
        .unwrap_or(false);
    if allowed {
        // Never the cookie, the username, or anything decrypted from it.
        tracing::info!(
            reason,
            age_secs = age,
            "session cookie rejected (at most one line per reason per minute)"
        );
    }
}

/// Decrypts the session cookie, if any, and makes the session available to the
/// [`CurrentSession`] extractor. Whether a route needs a session is up to the handler. Without
/// an application login no session exists: a leftover cookie is ignored and cleared.
///
/// On the way out it re-issues the cookie when the sliding idle window needs renewing (the
/// absolute lifetime stays fixed from login time), or clears it when it was expired or invalid.
/// A handler that sets its own cookie (login, logout) is left alone.
pub async fn session_layer(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let now = unix_now();
    let mut action = CookieAction::None;
    let cookie = req
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| parse_cookie(v, COOKIE_NAME))
        .map(str::to_owned);
    if let Some(proxy) = state.proxy_login() {
        // Proxy login: the identity comes from the headers of THIS request (there is no session
        // cookie to expire or revoke), so a changed or missing header ends the session at once. A
        // cookie left over from another provider is ignored and deleted.
        if cookie.is_some() {
            action = CookieAction::Clear;
        }
        if let Some(session) = proxy_session(proxy, &req, now) {
            ap_debug::set_user(session.username());
            req.extensions_mut()
                .insert(CurrentSession(Arc::new(session)));
        }
    } else if let Some(value) = cookie {
        if !state.login_required() {
            action = CookieAction::Clear;
        } else {
            match state.sessions.decode_explained(&value, now) {
                Ok(session) => {
                    if state.sessions.needs_refresh(&session, now) {
                        let touched = state.sessions.touch(&session, now);
                        if let Ok(encoded) = state.sessions.encode(&touched) {
                            let max_age = state.sessions.remaining_lifetime(&touched, now);
                            action = CookieAction::Refresh(state.session_cookie(&encoded, max_age));
                        }
                    }
                    ap_debug::set_user(session.username());
                    req.extensions_mut()
                        .insert(CurrentSession(Arc::new(session)));
                }
                Err((error, age)) => {
                    log_rejection(reason_of(&error), age);
                    action = CookieAction::Clear;
                }
            }
        }
    }
    let mut response = next.run(req).await;
    // A handler that sets the application cookie itself (login, logout) is left alone. Other
    // cookies (a cluster's) do not count.
    let sets_app_cookie = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.starts_with(&format!("{COOKIE_NAME}=")));
    if !sets_app_cookie {
        let header_value = match action {
            CookieAction::None => None,
            CookieAction::Refresh(value) => Some(value),
            CookieAction::Clear => Some(state.clear_session_cookie()),
        };
        if let Some(value) = header_value.and_then(|v| HeaderValue::from_str(&v).ok()) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn rejection_log_is_throttled_per_reason() {
        let mut t = RejectionThrottle::default();
        let t0 = Instant::now();
        assert!(t.allow("expired", t0));
        assert!(!t.allow("expired", t0 + Duration::from_secs(30)));
        assert!(t.allow("invalid", t0 + Duration::from_secs(30)));
        assert!(t.allow("expired", t0 + Duration::from_secs(61)));
    }
}
