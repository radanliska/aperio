//! Debug events of the Elasticsearch client (ARCHITECTURE 5.26): one `es.call` per request with
//! the shape of its path, timings, sizes, the in-flight state, and the outcome, and one
//! `es.error` per error answer. Credentials, headers, and bodies never come here; the path goes
//! through [`ap_debug::redact::path_template`] and the query through
//! [`ap_debug::redact::query_shape`].

use std::time::Duration;

use ap_debug::{Level, redact};

use crate::error::EsError;

/// What a call learned on the way, filled in only while debug mode is on.
#[derive(Default)]
pub(crate) struct CallProbe {
    /// Time waiting for an in-flight permit.
    pub permit_wait: Duration,
    /// Requests in flight to this cluster once the permit was held (this one included).
    pub inflight: usize,
    /// HTTP status of the answer, 0 when there was none.
    pub status: u16,
    /// Time from the start of the request to the response headers.
    pub first_byte: Duration,
    /// Bytes read from the wire (compressed size when gzip).
    pub wire_bytes: usize,
    pub gzip: bool,
    /// Bytes sent as the request body.
    pub request_bytes: usize,
}

/// Facts about the client that do not change per call.
pub(crate) struct Meta {
    pub insecure: bool,
    pub https: bool,
    pub max_inflight: usize,
}

/// The failure category of an error that is not an HTTP status of Elasticsearch, for the
/// per-endpoint error counts: `timeout`, `tls`, `dns`, `refused`, `reset`, `connect`, `body`,
/// `body_too_large`, `gzip`, `invalid`, `config`, `unavailable`.
pub fn error_category(error: &EsError) -> Option<&'static str> {
    match error {
        EsError::Unavailable(message) => Some(ap_debug::net_error_category(message)),
        EsError::Invalid(message) => Some(if message.contains("too large") {
            "body_too_large"
        } else if message.contains("gzip") {
            "gzip"
        } else {
            "invalid"
        }),
        EsError::Config(_) => Some("config"),
        _ => None,
    }
}

/// Emits `es.call` (and `es.error` for an error answer) for one finished request.
pub(crate) fn call(
    method: &str,
    path_and_query: &str,
    elapsed: Duration,
    probe: &CallProbe,
    error: Option<&EsError>,
    meta: &Meta,
) {
    ap_debug::note_es_call(elapsed.as_secs_f64() * 1000.0);
    let status = error
        .and_then(|e| e.failure().map(|f| f.status))
        .unwrap_or(probe.status);
    let category = error.and_then(error_category);
    // The reason of a failed document call may quote values and the id: type and status only.
    let quiet = redact::is_document_path(path_and_query.split('?').next().unwrap_or(""));
    ap_debug::emit(Level::Debug, "es", "call", |f| {
        let (path, query) = path_and_query
            .split_once('?')
            .unwrap_or((path_and_query, ""));
        f.str("method", method)
            .str("path", &redact::path_template(path))
            .ms("ms", elapsed)
            .u("status", u64::from(status))
            .ms("permit_wait_ms", probe.permit_wait)
            .u("inflight", probe.inflight as u64)
            .u("max_inflight", meta.max_inflight as u64)
            .u("resp_bytes", probe.wire_bytes as u64)
            .b("gzip", probe.gzip)
            .b("tls", meta.https)
            .b("insecure", meta.insecure)
            .u("retries", 0);
        if !query.is_empty() {
            f.str("query", &redact::query_shape(query));
        }
        if let Some(category) = category {
            f.str("error", category);
            if let Some(e) = error.filter(|_| !quiet) {
                f.text("message", &e.to_string(), 500);
            }
        }
        if ap_debug::trace_on() {
            f.ms("first_byte_ms", probe.first_byte)
                .u("req_bytes", probe.request_bytes as u64);
        }
    });
    if let Some(failure) = error.and_then(EsError::failure) {
        ap_debug::emit(Level::Debug, "es", "error", |f| {
            f.u("status", u64::from(failure.status))
                .str(
                    "path",
                    &redact::path_template(path_and_query.split('?').next().unwrap_or("")),
                )
                .opt_str("type", failure.kind.as_deref())
                .opt_str("privilege", failure.privilege.as_deref());
            if let Some(reason) = failure.reason.as_ref().filter(|_| !quiet) {
                f.text("reason", reason, 500);
            }
        });
    }
}

/// `hit` for a fresh cached value, `coalesced` when the caller had to queue behind a fetch that
/// was running and found its answer (`waited` is the start of the wait, set only in debug mode).
pub(crate) fn cache_outcome(waited: Option<std::time::Instant>) -> &'static str {
    match waited {
        Some(at) if at.elapsed() >= Duration::from_micros(500) => "coalesced",
        _ => "hit",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_categorized_without_the_wording() {
        let unavailable = |m: &str| error_category(&EsError::Unavailable(m.to_owned()));
        assert_eq!(unavailable("request timed out"), Some("timeout"));
        assert_eq!(
            unavailable("connection failed: invalid peer certificate: UnknownIssuer"),
            Some("tls")
        );
        assert_eq!(
            unavailable("connection failed: Connection refused (os error 61)"),
            Some("refused")
        );
        assert_eq!(
            unavailable("connection failed: dns error: failed to lookup address"),
            Some("dns")
        );
        assert_eq!(
            unavailable("connection broke while reading the response: eof"),
            Some("body")
        );
        assert_eq!(
            error_category(&EsError::Invalid("response body too large".into())),
            Some("body_too_large")
        );
        // An HTTP status of Elasticsearch is not a transport category.
        assert_eq!(error_category(&EsError::from_response(403, b"{}")), None);
    }

    #[test]
    fn an_error_answer_is_recorded_with_a_truncated_reason_and_no_names() {
        let _guard = ap_debug::test_lock();
        let sink = ap_debug::capture_sink();
        ap_debug::enable(Level::Debug, None);
        let body = format!(
            r#"{{"error":{{"type":"security_exception","reason":"action [indices:data/read/search] is unauthorized {}"}}}}"#,
            "x".repeat(900)
        );
        let error = EsError::from_response(403, body.as_bytes());
        call(
            "GET",
            "/secret-index/_search?api_key=sk-1&size=3",
            Duration::from_millis(5),
            &CallProbe {
                status: 403,
                ..CallProbe::default()
            },
            Some(&error),
            &Meta {
                insecure: false,
                https: true,
                max_inflight: 4,
            },
        );
        ap_debug::disable();
        let text = sink.text();
        ap_debug::set_sink(None);
        assert!(
            text.contains("\"path\":\"/*/_search\"") && text.contains("size=3"),
            "{text}"
        );
        assert!(
            !text.contains("secret-index") && !text.contains("sk-1"),
            "{text}"
        );
        assert!(text.contains("security_exception") && text.contains("indices:data/read/search"));
        let longest = text.lines().map(str::len).max().unwrap();
        assert!(longest < 1500, "{longest}");
    }
}
