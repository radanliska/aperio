//! Errors of the Elasticsearch client and their mapping to the API error contract
//! (`docs/ARCHITECTURE.md` 5.1). Errors never carry credentials, headers, or URLs with userinfo.

use ap_api::{ApiError, ErrorKind, EsErrorInfo};

/// What the body of a non-2xx answer looked like. Elasticsearch answers JSON; an HTML page, an
/// empty body, or plain text means a proxy, a load balancer, or something that is not
/// Elasticsearch produced the answer (the connection doctor, `diagnosis.rs`, tells them apart).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BodyShape {
    /// A JSON object (the Elasticsearch error envelope, or any other JSON).
    #[default]
    Json,
    Html,
    Empty,
    Text,
}

impl BodyShape {
    /// The shape of a response body.
    pub fn of(body: &[u8]) -> Self {
        if matches!(
            serde_json::from_slice(body),
            Ok(serde_json::Value::Object(_))
        ) {
            return Self::Json;
        }
        let head: Vec<u8> = body
            .iter()
            .copied()
            .skip_while(u8::is_ascii_whitespace)
            .take(16)
            .map(|b| b.to_ascii_lowercase())
            .collect();
        if head.is_empty() {
            Self::Empty
        } else if head.starts_with(b"<") {
            Self::Html
        } else {
            Self::Text
        }
    }

    /// `json`, `html`, `empty`, or `text`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Html => "html",
            Self::Empty => "empty",
            Self::Text => "text",
        }
    }
}

/// What Elasticsearch answered with a non-2xx status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EsFailure {
    pub status: u16,
    /// What the body looked like (not Elasticsearch's own error envelope unless `Json`).
    pub shape: BodyShape,
    /// `error.type`, for example `security_exception`.
    pub kind: Option<String>,
    /// `error.reason`.
    pub reason: Option<String>,
    /// On a 403, the privilege(s) ES says would grant the action (best effort).
    pub privilege: Option<String>,
}

impl EsFailure {
    fn summary(&self) -> String {
        match (&self.kind, &self.reason) {
            (Some(k), Some(r)) => format!("{k}: {r}"),
            (None, Some(r)) => r.clone(),
            (Some(k), None) => k.clone(),
            (None, None) => self
                .not_allowed_text()
                .unwrap_or_else(|| format!("HTTP {}", self.status)),
        }
    }

    /// A readable sentence for an answer that says the request is not allowed or not implemented
    /// on this cluster (405, 501), usually a proxy or a security layer in front of ES.
    fn not_allowed_text(&self) -> Option<String> {
        matches!(self.status, 405 | 501).then(|| {
            format!(
                "Elasticsearch (or a proxy in front of it) does not allow this request on this cluster (HTTP {}). The other parts of the screen still work.",
                self.status
            )
        })
    }

    fn info(&self) -> EsErrorInfo {
        EsErrorInfo {
            status: self.status,
            kind: self.kind.clone(),
            reason: self.reason.clone(),
            privilege: self.privilege.clone(),
        }
    }
}

/// Any failure of a request to Elasticsearch.
#[derive(Debug, Clone, thiserror::Error)]
pub enum EsError {
    /// 401: the credentials were rejected.
    #[error("Elasticsearch rejected the credentials: {}", .0.summary())]
    Unauthorized(EsFailure),
    /// 403: the user lacks a privilege.
    #[error("insufficient permissions: {}", .0.summary())]
    Forbidden(EsFailure),
    /// 404.
    #[error("not found: {}", .0.summary())]
    NotFound(EsFailure),
    /// 409.
    #[error("conflict: {}", .0.summary())]
    Conflict(EsFailure),
    /// Any other error status from ES.
    #[error("Elasticsearch error: {}", .0.summary())]
    Es(EsFailure),
    /// ES could not be reached (connect, TLS, timeout, broken connection).
    #[error("Elasticsearch is unavailable: {0}")]
    Unavailable(String),
    /// ES answered 2xx with a body that cannot be understood.
    #[error("unexpected Elasticsearch response: {0}")]
    Invalid(String),
    /// The client or its configuration is unusable (bad CA, bad URL).
    #[error("client configuration error: {0}")]
    Config(String),
}

impl EsError {
    /// Builds the error for a non-2xx response from its status and (decoded) body.
    pub fn from_response(status: u16, body: &[u8]) -> Self {
        let failure = parse_failure(status, body);
        match status {
            401 => Self::Unauthorized(failure),
            403 => Self::Forbidden(failure),
            404 => Self::NotFound(failure),
            409 => Self::Conflict(failure),
            _ => Self::Es(failure),
        }
    }

    /// For a 401 or 403: the status and Elasticsearch's own reason, cut to `max_chars`. This is
    /// what is shown to explain a refused source; it never holds credentials (the reason names
    /// the user and the action, never a password).
    pub fn refusal(&self, max_chars: usize) -> Option<(u16, String)> {
        let (Self::Unauthorized(f) | Self::Forbidden(f)) = self else {
            return None;
        };
        let text = f.summary();
        let message = match text.char_indices().nth(max_chars) {
            Some((cut, _)) => format!("{}...", &text[..cut]),
            None => text,
        };
        Some((f.status, message))
    }

    /// The ES answer, when ES answered.
    pub fn failure(&self) -> Option<&EsFailure> {
        match self {
            Self::Unauthorized(f)
            | Self::Forbidden(f)
            | Self::NotFound(f)
            | Self::Conflict(f)
            | Self::Es(f) => Some(f),
            _ => None,
        }
    }

    /// True when serving an older snapshot is acceptable: ES is down, overloaded, or failing,
    /// as opposed to refusing this user (401/403 must never be masked by stale data).
    pub fn allows_stale(&self) -> bool {
        match self {
            Self::Unavailable(_) | Self::Invalid(_) => true,
            Self::Es(f) => f.status >= 500 || f.status == 429,
            _ => false,
        }
    }

    /// The HTTP status aperio answers with and the body of the error envelope.
    pub fn to_api(&self) -> (u16, ApiError) {
        let (status, mut api) = self.to_api_plain();
        api.diagnosis = crate::diagnosis::diagnose(self);
        (status, api)
    }

    fn to_api_plain(&self) -> (u16, ApiError) {
        match self {
            Self::Unauthorized(f) => (
                401,
                ApiError {
                    kind: ErrorKind::Unauthorized,
                    message: "Elasticsearch rejected the credentials".to_owned(),
                    es: Some(f.info()),
                    diagnosis: None,
                },
            ),
            Self::Forbidden(f) => {
                let message = match &f.privilege {
                    Some(p) => format!("Insufficient permissions (required privilege: {p})"),
                    None => "Insufficient permissions".to_owned(),
                };
                (
                    403,
                    ApiError {
                        kind: ErrorKind::Forbidden,
                        message,
                        es: Some(f.info()),
                        diagnosis: None,
                    },
                )
            }
            Self::NotFound(f) => (404, with_es(ErrorKind::NotFound, f)),
            Self::Conflict(f) => (409, with_es(ErrorKind::Conflict, f)),
            // Only 4xx and 5xx are passed through. A redirect (never followed) or any other
            // status ES should not answer an API call with is a bad gateway for the client;
            // `es.status` still shows what ES said.
            Self::Es(f) => {
                let status = if (400..=599).contains(&f.status) {
                    f.status
                } else {
                    502
                };
                (status, with_es(ErrorKind::EsError, f))
            }
            Self::Unavailable(m) => (
                503,
                ApiError {
                    kind: ErrorKind::Unavailable,
                    message: format!("Elasticsearch is unavailable: {m}"),
                    es: None,
                    diagnosis: None,
                },
            ),
            Self::Invalid(m) => (
                502,
                ApiError {
                    kind: ErrorKind::EsError,
                    message: format!("unexpected Elasticsearch response: {m}"),
                    es: None,
                    diagnosis: None,
                },
            ),
            Self::Config(m) => (
                500,
                ApiError {
                    kind: ErrorKind::Internal,
                    message: m.clone(),
                    es: None,
                    diagnosis: None,
                },
            ),
        }
    }
}

fn with_es(kind: ErrorKind, f: &EsFailure) -> ApiError {
    ApiError {
        kind,
        message: f.not_allowed_text().unwrap_or_else(|| f.summary()),
        es: Some(f.info()),
        diagnosis: None,
    }
}

/// Appends the `caused_by` chain of an error: Elasticsearch often hides the useful part there
/// (a repository that cannot be created says only "failed to create repository" at the top and
/// names `path.repo` in the cause). Repeated texts are skipped; the whole reason stays under
/// 2,000 characters.
fn with_causes(reason: String, err: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut out = reason;
    let mut node = err.get("caused_by");
    for _ in 0..4 {
        let Some(serde_json::Value::Object(cause)) = node else {
            break;
        };
        if let Some(text) = cause.get("reason").and_then(|v| v.as_str())
            && !out.contains(text)
        {
            out.push_str("; caused by: ");
            out.push_str(text);
        }
        node = cause.get("caused_by");
    }
    if out.len() > 2000 {
        let mut cut = 2000;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out
}

fn parse_failure(status: u16, body: &[u8]) -> EsFailure {
    let mut failure = EsFailure {
        status,
        shape: BodyShape::of(body),
        kind: None,
        reason: None,
        privilege: None,
    };
    if let Ok(serde_json::Value::Object(root)) = serde_json::from_slice(body) {
        match root.get("error") {
            Some(serde_json::Value::Object(err)) => {
                failure.kind = err.get("type").and_then(|v| v.as_str()).map(str::to_owned);
                failure.reason = err
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .or_else(|| {
                        err.get("root_cause")?
                            .get(0)?
                            .get("reason")?
                            .as_str()
                            .map(str::to_owned)
                    })
                    .map(|reason| with_causes(reason, err));
            }
            Some(serde_json::Value::String(s)) => failure.reason = Some(s.clone()),
            _ => {}
        }
    }
    if status == 403 {
        failure.privilege = failure.reason.as_deref().and_then(extract_privilege);
    }
    failure
}

/// Extracts the missing privilege from an ES 403 reason, best effort.
///
/// Prefers the list ES offers (`... granted by the index privileges [monitor,manage,all]`
/// gives `monitor,manage,all`); falls back to the action name (`action [indices:monitor/stats]`).
pub fn extract_privilege(reason: &str) -> Option<String> {
    if let Some(at) = reason.find("granted by the ") {
        let rest = &reason[at..];
        if let Some(open) = rest.find("privileges [").map(|p| p + "privileges [".len())
            && let Some(len) = rest[open..].find(']')
        {
            let list = rest[open..open + len].trim();
            if !list.is_empty() {
                return Some(list.to_owned());
            }
        }
    }
    let at = reason.find("action [")? + "action [".len();
    let len = reason[at..].find(']')?;
    let action = reason[at..at + len].trim();
    (!action.is_empty()).then(|| action.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "action [indices:monitor/stats] is unauthorized for user [alice] with effective roles [viewer] on indices [logs-1], this action is granted by the index privileges [monitor,manage,all]";

    #[test]
    fn the_cause_chain_is_part_of_the_reason() {
        let body = br#"{"error":{"root_cause":[{"type":"repository_exception","reason":"[r] failed to create repository"}],"type":"repository_exception","reason":"[r] failed to create repository","caused_by":{"type":"repository_exception","reason":"[r] location [/x] doesn't match any of the locations specified by path.repo because this setting is empty","caused_by":{"type":"x","reason":"[r] failed to create repository"}}},"status":500}"#;
        let f = parse_failure(500, body);
        assert_eq!(
            f.reason.as_deref(),
            Some(
                "[r] failed to create repository; caused by: [r] location [/x] doesn't match any of the locations specified by path.repo because this setting is empty"
            )
        );
        // No cause: unchanged.
        let f = parse_failure(
            404,
            br#"{"error":{"type":"a","reason":"plain"},"status":404}"#,
        );
        assert_eq!(f.reason.as_deref(), Some("plain"));
    }

    #[test]
    fn extracts_privilege_list() {
        assert_eq!(
            extract_privilege(SAMPLE).as_deref(),
            Some("monitor,manage,all")
        );
    }

    #[test]
    fn extracts_cluster_privilege_list() {
        let r = "action [cluster:monitor/health] is unauthorized for user [x] with effective roles [], this action is granted by the cluster privileges [monitor,manage,all]";
        assert_eq!(extract_privilege(r).as_deref(), Some("monitor,manage,all"));
    }

    #[test]
    fn extracts_privilege_from_a_real_es_8_message() {
        // Captured from ES 8.19 for a user without roles (`_cat/indices`).
        let r = "action [indices:monitor/settings/get] is unauthorized for user [apnoroles] with effective roles [], this action is granted by the index privileges [monitor,view_index_metadata,manage,all]";
        assert_eq!(
            extract_privilege(r).as_deref(),
            Some("monitor,view_index_metadata,manage,all")
        );
    }

    #[test]
    fn falls_back_to_action_name() {
        let r = "action [indices:admin/close] is unauthorized for user [x]";
        assert_eq!(extract_privilege(r).as_deref(), Some("indices:admin/close"));
        assert_eq!(extract_privilege("nothing useful"), None);
    }

    #[test]
    fn maps_403_with_privilege() {
        let body = serde_json::json!({
            "error": {
                "root_cause": [{"type": "security_exception", "reason": SAMPLE}],
                "type": "security_exception",
                "reason": SAMPLE,
            },
            "status": 403
        })
        .to_string();
        let err = EsError::from_response(403, body.as_bytes());
        assert!(matches!(err, EsError::Forbidden(_)));
        let (status, api) = err.to_api();
        assert_eq!(status, 403);
        assert_eq!(api.kind, ErrorKind::Forbidden);
        let es = api.es.expect("es info");
        assert_eq!(es.status, 403);
        assert_eq!(es.kind.as_deref(), Some("security_exception"));
        assert_eq!(es.privilege.as_deref(), Some("monitor,manage,all"));
        assert!(api.message.contains("monitor,manage,all"));
        assert!(!err.allows_stale());
    }

    #[test]
    fn method_not_allowed_and_not_implemented_are_readable() {
        for status in [405u16, 501] {
            for body in [
                &b""[..],
                &br#"{"error":"Incorrect HTTP method","status":405}"#[..],
            ] {
                let (code, api) = EsError::from_response(status, body).to_api();
                assert_eq!(code, status);
                assert!(
                    api.message.starts_with(
                        "Elasticsearch (or a proxy in front of it) does not allow this request on this cluster"
                    ),
                    "{}",
                    api.message
                );
                assert!(api.message.contains(&format!("(HTTP {status})")));
                assert!(
                    api.message
                        .ends_with("The other parts of the screen still work.")
                );
                assert_eq!(api.es.expect("es").status, status);
            }
        }
        // Other statuses keep their own summary.
        let (_, api) = EsError::from_response(418, b"").to_api();
        assert_eq!(api.message, "HTTP 418");
    }

    #[test]
    fn maps_statuses() {
        let body = br#"{"error":{"type":"index_not_found_exception","reason":"no such index [x]"},"status":404}"#;
        let (s, a) = EsError::from_response(404, body).to_api();
        assert_eq!((s, a.kind), (404, ErrorKind::NotFound));
        let (s, a) = EsError::from_response(409, body).to_api();
        assert_eq!((s, a.kind), (409, ErrorKind::Conflict));
        let (s, a) = EsError::from_response(401, b"not json").to_api();
        assert_eq!((s, a.kind), (401, ErrorKind::Unauthorized));
        let e = EsError::from_response(503, body);
        assert!(e.allows_stale());
        let (s, a) = e.to_api();
        assert_eq!((s, a.kind), (503, ErrorKind::EsError));
        let (s, a) = EsError::from_response(400, body).to_api();
        assert_eq!((s, a.kind), (400, ErrorKind::EsError));
        let (s, a) = EsError::Unavailable("timeout".into()).to_api();
        assert_eq!((s, a.kind), (503, ErrorKind::Unavailable));
    }

    #[test]
    fn redirects_and_odd_statuses_become_bad_gateway() {
        for status in [100u16, 204, 301, 307, 399, 600, 999] {
            let (s, a) = EsError::from_response(status, b"{}").to_api();
            assert_eq!(s, 502, "{status}");
            assert_eq!(a.es.expect("es").status, status);
        }
        for status in [400u16, 418, 429, 500, 503, 599] {
            assert_eq!(EsError::from_response(status, b"{}").to_api().0, status);
        }
    }

    #[test]
    fn string_error_body() {
        let e = EsError::from_response(500, br#"{"error":"boom","status":500}"#);
        assert_eq!(e.failure().and_then(|f| f.reason.as_deref()), Some("boom"));
    }
}
