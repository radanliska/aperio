//! The API error type: the standard envelope (`ap_api::ErrorBody`) with the right HTTP status.
//! Bodies never contain credentials, cookies, or headers.

use ap_api::{ApiError, ErrorBody, ErrorKind};
use ap_es::{EsError, QueryError};
use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Marker on the response of an error that is Elasticsearch rejecting the request's credentials
/// (401 `unauthorized` with an `es` object). The cluster layer turns it into
/// `cluster_unauthenticated` for clusters that do not use the application login.
#[derive(Debug, Clone, Copy)]
pub struct EsRejectedCredentials;

/// Marker on the response of an error that is Elasticsearch (or the access control in front of it)
/// refusing the request with 403 (kind `forbidden` with an `es` object). The cluster layer uses it
/// for clusters with `auth_check = "root"`, where a 403 may also be the answer to credentials that
/// are no longer accepted (ReadonlyREST 1.72 answers unknown credentials with 403).
#[derive(Debug, Clone, Copy)]
pub struct EsRefused;

/// What the debug layer reports about an error answer: the kind and the (envelope) message,
/// attached to the response only while debug mode is on.
#[derive(Debug, Clone)]
pub struct ErrorNote {
    pub kind: &'static str,
    pub message: String,
}

/// An error answered as `{"error": {...}}`.
#[derive(Debug)]
pub struct ApiErr(Box<Inner>);

#[derive(Debug)]
struct Inner {
    status: StatusCode,
    error: ApiError,
    retry_after: Option<u64>,
}

impl ApiErr {
    pub fn new(status: StatusCode, kind: ErrorKind, message: impl Into<String>) -> Self {
        Self(Box::new(Inner {
            status,
            error: ApiError {
                kind,
                message: message.into(),
                es: None,
                diagnosis: None,
            },
            retry_after: None,
        }))
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, ErrorKind::BadRequest, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, ErrorKind::Unauthorized, message)
    }

    /// 401 for a cluster in mode `basic` or `none` that has no (valid) credentials: the UI asks
    /// for them. The application login being missing is [`ApiErr::unauthorized`].
    pub fn cluster_unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ErrorKind::ClusterUnauthenticated,
            "this cluster needs credentials",
        )
    }

    /// 401 for credentials typed for a cluster that Elasticsearch refused.
    pub fn invalid_credentials() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ErrorKind::InvalidCredentials,
            "wrong username or password for this cluster",
        )
    }

    /// 400 for a missing or malformed tab id (never says which of the two).
    pub fn invalid_tab_id() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            ErrorKind::InvalidTabId,
            "missing or invalid tab id (16 to 64 characters of A-Z, a-z, 0-9, _ and -)",
        )
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, ErrorKind::Forbidden, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, ErrorKind::NotFound, message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorKind::Unavailable,
            message,
        )
    }

    /// The status and the envelope body, for an error that has to travel inside a 200 stream
    /// (the NDJSON progress answer, which cannot change its status once it has started).
    pub fn into_parts(self) -> (StatusCode, ApiError) {
        let Inner { status, error, .. } = *self.0;
        (status, error)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorKind::Internal,
            message,
        )
    }

    /// 429 with `Retry-After`. The kind is `forbidden`: the error contract has no dedicated kind.
    pub fn too_many_requests(message: impl Into<String>, retry_after_secs: u64) -> Self {
        let mut err = Self::new(StatusCode::TOO_MANY_REQUESTS, ErrorKind::Forbidden, message);
        err.0.retry_after = Some(retry_after_secs);
        err
    }

    /// Attaches the Elasticsearch answer the error is about.
    pub fn set_es(&mut self, es: Option<ap_api::EsErrorInfo>) {
        self.0.error.es = es;
    }

    /// Attaches what the connection doctor made of the failure (ARCHITECTURE 5.42).
    pub fn set_diagnosis(&mut self, diagnosis: Option<ap_api::Diagnosis>) {
        self.0.error.diagnosis = diagnosis;
    }

    pub fn status(&self) -> StatusCode {
        self.0.status
    }

    pub fn message(&self) -> &str {
        &self.0.error.message
    }

    pub fn kind(&self) -> ErrorKind {
        self.0.error.kind
    }
}

impl From<EsError> for ApiErr {
    fn from(error: EsError) -> Self {
        let (status, api) = error.to_api();
        Self(Box::new(Inner {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            error: api,
            retry_after: None,
        }))
    }
}

impl From<QueryError> for ApiErr {
    fn from(error: QueryError) -> Self {
        match error {
            QueryError::BadRequest(message) => Self::bad_request(message),
        }
    }
}

fn kind_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::BadRequest => "bad_request",
        ErrorKind::Unauthorized => "unauthorized",
        ErrorKind::Forbidden => "forbidden",
        ErrorKind::NotFound => "not_found",
        ErrorKind::Conflict => "conflict",
        ErrorKind::EsError => "es_error",
        ErrorKind::Unavailable => "unavailable",
        ErrorKind::Internal => "internal",
        ErrorKind::ClusterUnauthenticated => "cluster_unauthenticated",
        ErrorKind::InvalidCredentials => "invalid_credentials",
        ErrorKind::InvalidTabId => "invalid_tab_id",
        #[allow(unreachable_patterns)]
        _ => "other",
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let Inner {
            status,
            error,
            retry_after,
        } = *self.0;
        if status.is_server_error() {
            tracing::warn!(status = status.as_u16(), message = %error.message, "request failed");
        }
        let note = ap_debug::on().then(|| ErrorNote {
            kind: kind_name(error.kind),
            message: error.message.clone(),
        });
        let es_rejected = error.kind == ErrorKind::Unauthorized && error.es.is_some();
        let es_refused = error.kind == ErrorKind::Forbidden && error.es.is_some();
        let mut response = (status, Json(ErrorBody { error })).into_response();
        if let Some(note) = note {
            response.extensions_mut().insert(note);
        }
        if es_rejected {
            response.extensions_mut().insert(EsRejectedCredentials);
        }
        if es_refused {
            response.extensions_mut().insert(EsRefused);
        }
        if let Some(secs) = retry_after
            && let Ok(value) = HeaderValue::from_str(&secs.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kinds that answer 401 and the status each constructor uses: the table the UI relies on.
    #[test]
    fn the_401_kinds_and_their_constructors() {
        for (error, kind) in [
            (ApiErr::unauthorized("x"), ErrorKind::Unauthorized),
            (
                ApiErr::cluster_unauthenticated(),
                ErrorKind::ClusterUnauthenticated,
            ),
            (ApiErr::invalid_credentials(), ErrorKind::InvalidCredentials),
        ] {
            assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(error.kind(), kind);
        }
        assert_eq!(
            ApiErr::cluster_unauthenticated().message(),
            "this cluster needs credentials"
        );
        assert_eq!(
            ApiErr::invalid_credentials().message(),
            "wrong username or password for this cluster"
        );
    }

    #[test]
    fn only_es_rejections_carry_the_marker() {
        let es = ApiErr::from(EsError::from_response(
            401,
            br#"{"error":{"type":"security_exception","reason":"x"}}"#,
        ));
        assert!(
            es.into_response()
                .extensions()
                .get::<EsRejectedCredentials>()
                .is_some()
        );
        for plain in [
            ApiErr::unauthorized("authentication required"),
            ApiErr::cluster_unauthenticated(),
            ApiErr::invalid_credentials(),
            ApiErr::forbidden("x"),
        ] {
            assert!(
                plain
                    .into_response()
                    .extensions()
                    .get::<EsRejectedCredentials>()
                    .is_none()
            );
        }
    }

    #[test]
    fn only_es_refusals_carry_the_refused_marker() {
        let es = ApiErr::from(EsError::from_response(
            403,
            br#"{"error":{"type":"forbidden_response","reason":"Forbidden by ReadonlyREST"},"status":403}"#,
        ));
        assert!(es.into_response().extensions().get::<EsRefused>().is_some());
        assert!(
            ApiErr::forbidden("x")
                .into_response()
                .extensions()
                .get::<EsRefused>()
                .is_none()
        );
    }
}
