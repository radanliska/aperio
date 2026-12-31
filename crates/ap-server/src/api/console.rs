//! `POST /c/{c}/console`: the REST console's one proxy endpoint (ARCHITECTURE 5.17).
//!
//! The request runs under the caller's own cluster account like every other call; Elasticsearch
//! decides what is allowed. What this module adds are the rules that keep the proxy on the
//! cluster and bounded (method allowlist, path validation, size and time caps), plus the
//! server-side half of the confirmation for destructive requests. Bodies, paths, and headers are
//! never logged: one line per request with the method, the cluster id, the status class, and the
//! duration.

use std::sync::Arc;

use ap_api::{ConsoleRequest, ConsoleResponse, ErrorKind};
use ap_es::console::{ConsoleMethod, body_content_type, needs_confirmation, validate_path};
use ap_es::{ConsoleCall, ConsoleReply};
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;

use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiJson;
use crate::state::AppState;

/// A request that passed every check and is ready to be sent.
#[derive(Debug)]
struct Checked {
    method: ConsoleMethod,
    path: String,
    body: Option<Bytes>,
    content_type: &'static str,
}

/// Validates a console request against the rules of ARCHITECTURE 5.17 without sending it.
fn check(request: ConsoleRequest, max_request_bytes: usize) -> Result<Checked, ApiErr> {
    let method = ConsoleMethod::parse(&request.method).map_err(ApiErr::bad_request)?;
    validate_path(&request.path).map_err(ApiErr::bad_request)?;
    let content_type = body_content_type(&request.path);
    let mut body = request.body.filter(|b| !b.trim().is_empty());
    if let Some(text) = &body {
        if method == ConsoleMethod::Head {
            return Err(ApiErr::bad_request("a HEAD request has no body"));
        }
        if text.len() > max_request_bytes {
            return Err(ApiErr::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorKind::BadRequest,
                format!("the request body is larger than {max_request_bytes} bytes"),
            ));
        }
    }
    // The bulk-style endpoints want every line, the last one too, to end with a newline.
    if content_type == "application/x-ndjson"
        && let Some(text) = &mut body
        && !text.ends_with('\n')
    {
        text.push('\n');
    }
    if needs_confirmation(method, &request.path) && request.confirmed != Some(true) {
        return Err(ApiErr::new(
            StatusCode::BAD_REQUEST,
            ErrorKind::ConfirmationRequired,
            "this request deletes data: send it with \"confirmed\": true after the user confirmed it",
        ));
    }
    Ok(Checked {
        method,
        path: request.path,
        body: body.map(Bytes::from),
        content_type,
    })
}

/// Text of a body cut at an arbitrary byte: a character cut in half at the end is dropped, any
/// other invalid byte becomes U+FFFD.
fn lossy_text(mut bytes: &[u8], truncated: bool) -> String {
    if truncated
        && let Err(e) = std::str::from_utf8(bytes)
        && e.error_len().is_none()
    {
        bytes = &bytes[..e.valid_up_to()];
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn to_response(reply: ConsoleReply) -> ConsoleResponse {
    let ConsoleReply {
        status,
        headers,
        body,
        truncated,
        took,
    } = reply;
    ConsoleResponse {
        status,
        status_text: StatusCode::from_u16(status)
            .ok()
            .and_then(|s| s.canonical_reason())
            .map(str::to_owned),
        headers: headers.into_iter().collect(),
        body_bytes: body.len() as u64,
        body: lossy_text(&body, truncated),
        truncated,
        took_ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
    }
}

pub async fn console(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<ConsoleRequest>,
) -> Result<Json<ConsoleResponse>, ApiErr> {
    let limits = &state.config.console;
    let checked = check(request, limits.max_request_bytes)?;
    let started = std::time::Instant::now();
    let result = creds
        .client
        .console(
            &creds.auth,
            ConsoleCall {
                method: checked.method,
                path_and_query: checked.path,
                body: checked.body,
                content_type: checked.content_type,
                timeout: limits.timeout,
                max_response_bytes: limits.max_response_bytes,
            },
        )
        .await;
    // Nothing but the method, the cluster, the class of the status, and the time.
    let cluster = if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    };
    match &result {
        Ok(reply) => {
            tracing::info!(
                cluster,
                method = checked.method.as_str(),
                status_class = format_args!("{}xx", reply.status / 100),
                ms = started.elapsed().as_millis() as u64,
                "console request"
            );
            // A write may have changed what the lists show: the next read refreshes.
            if !matches!(checked.method, ConsoleMethod::Get | ConsoleMethod::Head)
                && (200..300).contains(&reply.status)
            {
                state.invalidate_cluster_data(&creds.cluster);
                state.alias_cache.invalidate_cluster(&creds.cluster);
                state
                    .mapping_fields_cache
                    .invalidate_cluster(&creds.cluster);
                state.snapshot_cache.invalidate_cluster(&creds.cluster);
                state.repository_cache.invalidate_cluster(&creds.cluster);
                state.ilm_cache.invalidate_cluster(&creds.cluster);
                state.slm_cache.invalidate_cluster(&creds.cluster);
                state.template_cache.invalidate_cluster(&creds.cluster);
                state.data_stream_cache.invalidate_cluster(&creds.cluster);
                state
                    .data_stream_stats_cache
                    .invalidate_cluster(&creds.cluster);
                state.relocation_cache.settings_changed(&creds.cluster);
                state.allocation_cache.changed(&creds.cluster);
            }
        }
        Err(_) => tracing::info!(
            cluster,
            method = checked.method.as_str(),
            status_class = "failed",
            ms = started.elapsed().as_millis() as u64,
            "console request"
        ),
    }
    Ok(Json(to_response(result?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: usize = 1024;

    fn req(
        method: &str,
        path: &str,
        body: Option<&str>,
        confirmed: Option<bool>,
    ) -> ConsoleRequest {
        ConsoleRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body: body.map(str::to_owned),
            confirmed,
        }
    }

    fn refused(request: ConsoleRequest) -> ApiErr {
        check(request, CAP).expect_err("must be refused")
    }

    #[test]
    fn a_plain_read_passes_unchanged() {
        let c = check(req("get", "/_cluster/health", None, None), CAP).unwrap();
        assert_eq!(c.method, ConsoleMethod::Get);
        assert_eq!(c.path, "/_cluster/health");
        assert!(c.body.is_none());
        assert_eq!(c.content_type, "application/json");
    }

    #[test]
    fn bad_methods_and_paths_are_400() {
        for method in ["PATCH", "OPTIONS", "TRACE", "", "GET /x"] {
            let e = refused(req(method, "/x", None, None));
            assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{method:?}");
            assert_eq!(e.kind(), ErrorKind::BadRequest);
        }
        for path in [
            "http://evil/",
            "//evil",
            "/a/../b",
            "/a\\b",
            "/u@h",
            "/a#b",
            "x",
        ] {
            let e = refused(req("GET", path, None, None));
            assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{path}");
        }
    }

    #[test]
    fn the_body_cap_and_head_without_a_body() {
        let at_cap = "x".repeat(CAP);
        assert!(check(req("POST", "/x", Some(&at_cap), None), CAP).is_ok());
        let over = "x".repeat(CAP + 1);
        let e = refused(req("POST", "/x", Some(&over), None));
        assert_eq!(e.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let e = refused(req("HEAD", "/x", Some("{}"), None));
        assert_eq!(e.status(), StatusCode::BAD_REQUEST);
        // An empty or blank body means no body.
        for blank in ["", "  \n "] {
            let c = check(req("HEAD", "/x", Some(blank), None), CAP).unwrap();
            assert!(c.body.is_none());
        }
    }

    #[test]
    fn ndjson_paths_get_the_media_type_and_a_final_newline() {
        let c = check(
            req(
                "POST",
                "/idx/_bulk",
                Some("{\"index\":{}}\n{\"a\":1}"),
                None,
            ),
            CAP,
        )
        .unwrap();
        assert_eq!(c.content_type, "application/x-ndjson");
        assert_eq!(c.body.unwrap(), Bytes::from("{\"index\":{}}\n{\"a\":1}\n"));
        let c = check(req("POST", "/_msearch", Some("{}\n{}\n"), None), CAP).unwrap();
        assert_eq!(c.body.unwrap(), Bytes::from("{}\n{}\n"));
        let c = check(req("POST", "/_search", Some("{}"), None), CAP).unwrap();
        assert_eq!(c.content_type, "application/json");
        assert_eq!(c.body.unwrap(), Bytes::from("{}"));
    }

    #[test]
    fn confirmation_is_enforced_for_delete_and_delete_by_query() {
        for (method, path, body) in [
            ("DELETE", "/idx", None),
            ("delete", "/_cat", None),
            (
                "POST",
                "/idx/_delete_by_query",
                Some("{\"query\":{\"match_all\":{}}}"),
            ),
            ("GET", "/idx/_delete_by_query", None),
            ("PUT", "/_delete_by_query", None),
        ] {
            for confirmed in [None, Some(false)] {
                let e = refused(req(method, path, body, confirmed));
                assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{method} {path}");
                assert_eq!(e.kind(), ErrorKind::ConfirmationRequired, "{method} {path}");
            }
            assert!(
                check(req(method, path, body, Some(true)), CAP).is_ok(),
                "{method} {path}"
            );
        }
        for (method, path) in [
            ("POST", "/idx/_update_by_query"),
            ("POST", "/idx/_close"),
            ("PUT", "/_cluster/settings"),
            ("POST", "/idx/_forcemerge"),
            ("GET", "/_search"),
            ("HEAD", "/idx"),
        ] {
            assert!(
                check(req(method, path, None, None), CAP).is_ok(),
                "{method} {path}"
            );
        }
    }

    #[test]
    fn validation_comes_before_confirmation() {
        // A path that is not allowed is a plain 400 even when the request also lacks a
        // confirmation: it can never be confirmed into working.
        let e = refused(req("DELETE", "/a/../b", None, None));
        assert_eq!(e.kind(), ErrorKind::BadRequest);
    }

    #[test]
    fn a_cut_character_is_dropped_but_other_garbage_is_replaced() {
        let text = "caf\u{e9}".as_bytes(); // 63 61 66 c3 a9
        assert_eq!(lossy_text(&text[..4], true), "caf");
        assert_eq!(lossy_text(text, true), "caf\u{e9}");
        assert_eq!(lossy_text(&text[..4], false), "caf\u{fffd}");
        assert_eq!(lossy_text(b"a\xffb", false), "a\u{fffd}b");
        assert_eq!(lossy_text(b"a\xffb", true), "a\u{fffd}b");
    }

    #[test]
    fn the_response_keeps_the_status_text_and_the_headers() {
        let reply = ConsoleReply {
            status: 404,
            headers: vec![("content-type".into(), "application/json".into())],
            body: b"{}".to_vec(),
            truncated: false,
            took: std::time::Duration::from_millis(12),
        };
        let r = to_response(reply);
        assert_eq!(r.status, 404);
        assert_eq!(r.status_text.as_deref(), Some("Not Found"));
        assert_eq!(r.body_bytes, 2);
        assert_eq!(r.took_ms, 12);
        assert_eq!(r.headers["content-type"], "application/json");
        let odd = to_response(ConsoleReply {
            status: 599,
            headers: vec![],
            body: vec![],
            truncated: false,
            took: std::time::Duration::ZERO,
        });
        assert_eq!(odd.status_text, None);
    }
}
