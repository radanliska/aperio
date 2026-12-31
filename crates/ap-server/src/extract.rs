//! Request extractors that answer rejections with the standard error envelope.

use std::sync::Arc;

use ap_auth::Session;
use axum::Json;
use axum::extract::{FromRequest, FromRequestParts, Query, Request};
use axum::http::StatusCode;
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

use crate::error::ApiErr;
use crate::state::AppState;

/// The decrypted session of the request, put there by [`crate::middleware::session_layer`].
/// Using this extractor makes a handler require a valid session (401 otherwise).
#[derive(Clone)]
pub struct CurrentSession(pub Arc<Session>);

impl<S: Send + Sync> FromRequestParts<S> for CurrentSession {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiErr> {
        parts
            .extensions
            .get::<CurrentSession>()
            .cloned()
            .ok_or_else(|| ApiErr::unauthorized("authentication required"))
    }
}

/// The application session when the server has an application login: signed in or not. Handlers
/// that are only for signed-in users when a login exists (`/clusters`, `/connect`) use this one;
/// without an application login it is always `Ok(None)` and nothing is required.
pub struct AppGate(pub Option<Arc<Session>>);

impl FromRequestParts<Arc<AppState>> for AppGate {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, ApiErr> {
        let session = parts
            .extensions
            .get::<CurrentSession>()
            .map(|s| s.0.clone());
        if state.login_required() && session.is_none() {
            return Err(ApiErr::unauthorized("authentication required"));
        }
        Ok(Self(session))
    }
}

/// The gate of `POST /api/connection-test` that can be applied before the body is read: with an
/// application login and `[ui] public_cluster_list = false` nothing is open without a session
/// (401), exactly as for the cluster routes. With the default (`true`) the handler decides per
/// target, because what an anonymous caller may probe depends on it: a predefined cluster that
/// does not use the application login, never a typed URL.
pub struct ProbeGate;

impl FromRequestParts<Arc<AppState>> for ProbeGate {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, ApiErr> {
        let has_session = parts.extensions.get::<CurrentSession>().is_some();
        if state.login_required() && !has_session && !state.config.ui.public_cluster_list {
            return Err(ApiErr::unauthorized("authentication required"));
        }
        Ok(Self)
    }
}

/// The application session when there is one, without requiring it: a handler using this one
/// applies its own gate ([`AppState::check_cluster_gate`], the cluster list), because what an
/// anonymous caller may do depends on the cluster.
pub struct MaybeSession(pub Option<Arc<Session>>);

impl<S: Send + Sync> FromRequestParts<S> for MaybeSession {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<CurrentSession>()
                .map(|s| s.0.clone()),
        ))
    }
}

/// Like `axum::extract::Query`, but a bad value is a 400 `bad_request` envelope.
pub struct ApiQuery<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiErr> {
        Query::<T>::try_from_uri(&parts.uri)
            .map(|Query(v)| Self(v))
            .map_err(|e| {
                ApiErr::bad_request(format!("invalid query parameters: {}", e.body_text()))
            })
    }
}

/// Like `axum::Json`, but rejections use the error envelope. The message is generic on
/// purpose: serde's detail can echo submitted values (for example a password of the wrong
/// type), and request bodies must never reach responses or logs.
pub struct ApiJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiErr;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiErr> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => {
                let (status, message) = match rejection.status() {
                    StatusCode::PAYLOAD_TOO_LARGE => {
                        (StatusCode::PAYLOAD_TOO_LARGE, "request body too large")
                    }
                    StatusCode::UNSUPPORTED_MEDIA_TYPE => (
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                        "expected Content-Type: application/json",
                    ),
                    _ => (StatusCode::BAD_REQUEST, "invalid JSON body"),
                };
                Err(ApiErr::new(status, ap_api::ErrorKind::BadRequest, message))
            }
        }
    }
}

/// What the edge learned about the connection of this request ([`crate::edge::ClientInfo`]):
/// the effective client address, the effective scheme, and the forwarded host. Always available;
/// a request without a known peer (an in-process test) has nothing trusted.
pub struct Client(pub crate::edge::ClientInfo);

impl<S: Send + Sync> FromRequestParts<S> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<crate::edge::ClientInfo>()
                .cloned()
                .unwrap_or_default(),
        ))
    }
}
