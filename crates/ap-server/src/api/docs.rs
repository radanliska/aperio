//! The Data explorer routes (ARCHITECTURE 5.38): the columns of a target, one window of its
//! documents, one document, and insert, replace, and delete under optimistic concurrency.
//!
//! Everything runs under the caller's own cluster account. Documents, ids, and search texts are
//! never logged: one line per write with the cluster id, the operation, the class of the result,
//! and the duration. The routes are not prefetchable (they are not in the prefetch allowlist).

use std::sync::Arc;

use ap_api::{
    DocColumns, DocDetail, DocQuery, DocWindow, DocWriteOp, DocWritePolicy, DocWriteRequest,
    DocWriteResult, ErrorKind,
};
use ap_es::EsError;
use ap_es::docs::{
    DocsError, DocsMeta, INLINE_PARSE_LIMIT, WRITES_DISABLED, conflict_message, ensure_editable,
    execute_write, fetch_detail, fetch_window, load_meta, plan_window, validate_target,
    validate_write,
};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, Request, State};
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// Body limit of insert and edit: a 1 MiB document plus the envelope, with room for escapes.
pub const WRITE_BODY_LIMIT: usize = 2 * 1024 * 1024;
/// Body limit of delete: an index, an id, tokens, and a flag.
pub const DELETE_BODY_LIMIT: usize = 8 * 1024;

/// A JSON body of a write, answered with the standard envelope; one over
/// [`ap_es::docs::INLINE_PARSE_LIMIT`] is parsed on the blocking pool (a 2 MiB parse must not
/// stall the runtime). The message is generic: serde's detail can echo submitted values.
pub struct DocsJson<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned + Send + 'static> FromRequest<S> for DocsJson<T> {
    type Rejection = ApiErr;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiErr> {
        let is_json = req
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|m| {
                m.trim()
                    .to_ascii_lowercase()
                    .starts_with("application/json")
            });
        if !is_json {
            return Err(ApiErr::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                ErrorKind::BadRequest,
                "expected Content-Type: application/json",
            ));
        }
        let bytes = Bytes::from_request(req, state).await.map_err(|r| {
            if r.status() == StatusCode::PAYLOAD_TOO_LARGE {
                ApiErr::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    ErrorKind::BadRequest,
                    "request body too large",
                )
            } else {
                ApiErr::bad_request("invalid request body")
            }
        })?;
        let invalid = || ApiErr::bad_request("invalid JSON body");
        let value = if bytes.len() > INLINE_PARSE_LIMIT {
            tokio::task::spawn_blocking(move || serde_json::from_slice::<T>(&bytes))
                .await
                .map_err(|_| invalid())?
        } else {
            serde_json::from_slice::<T>(&bytes)
        };
        value.map(Self).map_err(|_| invalid())
    }
}

/// Query of `GET .../docs/{id}`.
#[derive(Debug, Deserialize)]
pub struct DetailQuery {
    pub index: Option<String>,
    pub routing: Option<String>,
}

impl From<DocsError> for ApiErr {
    fn from(e: DocsError) -> Self {
        match e {
            DocsError::Bad(m) => ApiErr::bad_request(m),
            DocsError::TooLarge(m) => {
                ApiErr::new(StatusCode::PAYLOAD_TOO_LARGE, ErrorKind::BadRequest, m)
            }
            DocsError::ConfirmationRequired => ApiErr::new(
                StatusCode::BAD_REQUEST,
                ErrorKind::ConfirmationRequired,
                "this write changes data: send it with \"confirmed\": true after the user confirmed it",
            ),
            DocsError::ConfirmIdMismatch => ApiErr::new(
                StatusCode::BAD_REQUEST,
                ErrorKind::ConfirmationRequired,
                "type the id of the document in `confirm_id` to confirm its deletion",
            ),
            DocsError::EditBlocked(m) => {
                ApiErr::new(StatusCode::CONFLICT, ErrorKind::EditBlocked, m)
            }
            DocsError::Gone(m) => ApiErr::not_found(m),
            DocsError::Es(e) => ApiErr::from(e),
        }
    }
}

/// An error with a message of our own and the Elasticsearch answer it is about.
fn with_es(status: StatusCode, kind: ErrorKind, message: String, source: &EsError) -> ApiErr {
    let mut err = ApiErr::new(status, kind, message);
    err.set_es(source.to_api().1.es);
    err
}

/// A search Elasticsearch refused as malformed (a `query_string` syntax error) is a 400
/// `bad_request` with its reason; everything else passes through as usual.
fn search_error(e: EsError) -> ApiErr {
    match &e {
        EsError::Es(f) if f.status == 400 => {
            let message = e.to_api().1.message;
            with_es(StatusCode::BAD_REQUEST, ErrorKind::BadRequest, message, &e)
        }
        _ => ApiErr::from(e),
    }
}

/// A failed write: 409 gets the sentence of 5.38, a missing document is a 404.
fn write_error(e: DocsError, op: DocWriteOp) -> ApiErr {
    match e {
        DocsError::Es(EsError::Conflict(f)) => {
            let message = conflict_message(&f, op);
            with_es(
                StatusCode::CONFLICT,
                ErrorKind::Conflict,
                message,
                &EsError::Conflict(f),
            )
        }
        e => ApiErr::from(e),
    }
}

fn write_policy(state: &AppState) -> DocWritePolicy {
    if state.config.features.data_explorer_write {
        DocWritePolicy {
            allowed: true,
            reason_code: None,
            reason: None,
            insert_target: None,
        }
    } else {
        DocWritePolicy {
            allowed: false,
            reason_code: Some("safeguard".to_owned()),
            reason: Some(WRITES_DISABLED.to_owned()),
            insert_target: None,
        }
    }
}

/// The mapping and the resolved indices of a target: cached 30 seconds per (cluster, user,
/// target) and coalesced, so concurrent windows of one screen share one fetch.
async fn meta_of(
    state: &AppState,
    creds: &ClusterCreds,
    target: &str,
) -> Result<Arc<DocsMeta>, ApiErr> {
    validate_target(target)?;
    let (client, auth) = es_context(creds)?;
    let key = format!("{}\u{0}{target}", creds.cache_key);
    Ok(state
        .docs_cache
        .get(&creds.cluster, &key, || async move {
            load_meta(&client, &auth, target).await
        })
        .await?)
}

pub async fn columns(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<DocColumns>, ApiErr> {
    let meta = meta_of(&state, &creds, &name).await?;
    Ok(Json(meta.to_columns(write_policy(&state))))
}

pub async fn window(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<DocQuery>,
) -> Result<Json<DocWindow>, ApiErr> {
    let meta = meta_of(&state, &creds, &name).await?;
    let plan = plan_window(&meta, &query)?;
    let (client, auth) = es_context(&creds)?;
    let window = fetch_window(&client, &auth, &name, plan)
        .await
        .map_err(search_error)?;
    Ok(Json(window))
}

pub async fn detail(
    creds: ClusterCreds,
    ApiPath((_cluster, _name, id)): ApiPath<(String, String, String)>,
    ApiQuery(query): ApiQuery<DetailQuery>,
) -> Result<Json<DocDetail>, ApiErr> {
    let Some(index) = query.index.as_deref() else {
        return Err(ApiErr::bad_request(
            "index is required: the concrete index of the row",
        ));
    };
    let (client, auth) = es_context(&creds)?;
    Ok(Json(
        fetch_detail(&client, &auth, index, &id, query.routing.as_deref()).await?,
    ))
}

pub async fn insert(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, _name)): ApiPath<(String, String)>,
    DocsJson(req): DocsJson<DocWriteRequest>,
) -> Result<(StatusCode, Json<DocWriteResult>), ApiErr> {
    let result = write(&state, &creds, DocWriteOp::Create, None, req).await?;
    Ok((StatusCode::CREATED, Json(result)))
}

pub async fn replace(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, _name, id)): ApiPath<(String, String, String)>,
    DocsJson(req): DocsJson<DocWriteRequest>,
) -> Result<Json<DocWriteResult>, ApiErr> {
    Ok(Json(
        write(&state, &creds, DocWriteOp::Update, Some(&id), req).await?,
    ))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, _name, id)): ApiPath<(String, String, String)>,
    DocsJson(req): DocsJson<DocWriteRequest>,
) -> Result<Json<DocWriteResult>, ApiErr> {
    Ok(Json(
        write(&state, &creds, DocWriteOp::Delete, Some(&id), req).await?,
    ))
}

async fn write(
    state: &AppState,
    creds: &ClusterCreds,
    op: DocWriteOp,
    path_id: Option<&str>,
    req: DocWriteRequest,
) -> Result<DocWriteResult, ApiErr> {
    // The safeguard comes first: nothing is validated or sent while writes are off.
    if !state.config.features.data_explorer_write {
        return Err(ApiErr::forbidden(WRITES_DISABLED));
    }
    let valid = validate_write(op, path_id, req)?;
    let (client, auth) = es_context(creds)?;
    if op == DocWriteOp::Update {
        let id = valid.id.as_deref().unwrap_or_default();
        ensure_editable(&client, &auth, &valid.index, id, valid.routing.as_deref())
            .await
            .map_err(|e| write_error(e, op))?;
    }
    let started = std::time::Instant::now();
    let result = execute_write(&client, &auth, &valid).await;
    let cluster = if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    };
    tracing::info!(
        cluster,
        op = match op {
            DocWriteOp::Create => "insert",
            DocWriteOp::Update => "edit",
            DocWriteOp::Delete => "delete",
        },
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "data explorer write"
    );
    let answer = result.map_err(|e| write_error(e, op))?;
    // A new document can add fields to the mapping.
    state.docs_cache.invalidate_cluster(&creds.cluster);
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_syntax_error_is_a_400_bad_request_with_the_reason() {
        let body = br#"{"error":{"type":"search_phase_execution_exception","reason":"all shards failed","caused_by":{"type":"query_shard_exception","reason":"Failed to parse query [id:(]"}},"status":400}"#;
        let err = search_error(EsError::from_response(400, body));
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(err.kind(), ErrorKind::BadRequest);
        assert!(
            err.message().contains("Failed to parse query"),
            "{}",
            err.message()
        );
        // Other statuses keep their own kind.
        let err = search_error(EsError::from_response(503, b"{}"));
        assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn a_conflict_carries_the_sentence_and_the_es_answer() {
        let body = br#"{"error":{"type":"version_conflict_engine_exception","reason":"[1]: version conflict, current version [4] is different than the one provided [2]"},"status":409}"#;
        let err = write_error(
            DocsError::Es(EsError::from_response(409, body)),
            DocWriteOp::Update,
        );
        assert_eq!(err.status(), StatusCode::CONFLICT);
        assert!(err.message().contains("(now version 4)"));
        assert_eq!(err.kind(), ErrorKind::Conflict);
    }
}
