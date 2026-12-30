//! Writes of stage 3: `POST /c/{c}/indices/ops` (NDJSON stream), `POST /c/{c}/shards/relocate`,
//! and `GET`/`PUT /c/{c}/allocation` (ARCHITECTURE 5.3).

use std::convert::Infallible;
use std::sync::Arc;

use ap_api::{
    AllocationState, ErrorKind, IndexOpRequest, OpEvent, OpTarget, RelocateRequest,
    RelocateResponse,
};
use ap_es::ops::{self, Action, MAX_NAMES};
use ap_es::routing::{self, ALLOCATION_VALUES};
use ap_es::{BasicAuth, EsClient, count_filter, resolve_filter};
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::ReceiverStream;

use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// The client of the request's cluster and the credentials to use with it.
fn context(creds: &ClusterCreds) -> (EsClient, BasicAuth) {
    (creds.client.clone(), creds.auth.clone())
}

/// Resolves the target of an index operation into concrete names.
async fn resolve_target(
    state: &AppState,
    creds: &ClusterCreds,
    target: OpTarget,
) -> Result<Vec<String>, ApiErr> {
    match target {
        OpTarget::Names { names } => {
            if names.is_empty() {
                return Err(ApiErr::bad_request("no indices selected"));
            }
            if names.len() > MAX_NAMES {
                return Err(ApiErr::bad_request(format!(
                    "at most {MAX_NAMES} names per request; select with a filter instead"
                )));
            }
            if let Some((i, reason)) = names
                .iter()
                .enumerate()
                .find_map(|(i, n)| ops::validate_name(n).err().map(|r| (i, r)))
            {
                return Err(ApiErr::bad_request(format!("names[{i}]: {reason}")));
            }
            Ok(names)
        }
        OpTarget::Filter {
            filter,
            expected_count,
        } => {
            let snapshot = load_snapshot(state, creds).await?;
            // 50k names are materialized: off the async workers.
            let resolved = tokio::task::spawn_blocking(move || {
                let count = count_filter(&snapshot, &filter)?;
                if count != expected_count {
                    return Err(ApiErr::new(
                        StatusCode::CONFLICT,
                        ErrorKind::Conflict,
                        format!(
                            "the filter matches {count} indices now, not the expected {expected_count}; nothing was changed"
                        ),
                    ));
                }
                Ok(resolve_filter(&snapshot, &filter)?
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<String>>())
            })
            .await
            .map_err(|e| {
                tracing::error!(error = %e, "filter task failed");
                ApiErr::internal("internal error while resolving the filter")
            })??;
            if resolved.is_empty() {
                return Err(ApiErr::bad_request("the filter matches no indices"));
            }
            Ok(resolved)
        }
    }
}

fn ndjson(event: &OpEvent) -> Bytes {
    let mut line = serde_json::to_vec(event).unwrap_or_default();
    line.push(b'\n');
    Bytes::from(line)
}

/// `GET /c/{c}/indices/ops` is the detail of an index that happens to be called `ops` (the
/// literal route of the bulk endpoint shadows the `{name}` route).
pub async fn index_named_ops(
    state: State<Arc<AppState>>,
    creds: ClusterCreds,
    query: ApiQuery<ap_api::IndexDetailQuery>,
) -> Result<Json<ap_api::IndexDetail>, ApiErr> {
    let cluster = creds.cluster.clone();
    super::detail::index_detail(
        state,
        creds,
        super::detail::ApiPath((cluster, "ops".to_owned())),
        query,
    )
    .await
}

/// `POST /c/{c}/indices/ops`. Validation problems answer a normal JSON error; once the run starts
/// the answer is `200 application/x-ndjson` and per-index problems are reported in the stream.
/// The run is a spawned task that stops starting batches when the client disconnects, and the
/// cluster's snapshots are invalidated when it ends.
pub async fn indices_ops(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<IndexOpRequest>,
) -> Result<Response, ApiErr> {
    let action = Action::parse(&request.action, &request.params).map_err(ApiErr::bad_request)?;
    let (client, auth) = context(&creds);
    let names = resolve_target(&state, &creds, request.target).await?;
    tracing::info!(count = names.len(), "bulk index operation started");

    let (tx, rx) = mpsc::channel::<OpEvent>(32);
    let task_state = Arc::clone(&state);
    let stop = state.shutdown_rx();
    tokio::spawn(async move {
        ops::run_until(client, auth, action, names, tx, stop).await;
        task_state.caches.invalidate_cluster(&creds.cluster);
    });
    Ok(ndjson_response(rx))
}

/// The streamed answer of a bulk run: one JSON line per event.
pub(super) fn ndjson_response(rx: mpsc::Receiver<OpEvent>) -> Response {
    let stream = ReceiverStream::new(rx).map(|event| Ok::<Bytes, Infallible>(ndjson(&event)));
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// `POST /c/{c}/shards/relocate`.
pub async fn relocate(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<RelocateRequest>,
) -> Result<Json<RelocateResponse>, ApiErr> {
    routing::validate_relocate(&request).map_err(ApiErr::bad_request)?;
    let (client, auth) = context(&creds);
    let acknowledged = routing::relocate(&client, &auth, &request).await?;
    state.caches.invalidate_cluster(&creds.cluster);
    state.allocation_cache.changed(&creds.cluster);
    Ok(Json(RelocateResponse { acknowledged }))
}

/// `GET /c/{c}/allocation`.
pub async fn get_allocation(creds: ClusterCreds) -> Result<Json<AllocationState>, ApiErr> {
    let (client, auth) = context(&creds);
    Ok(Json(routing::get_allocation(&client, &auth).await?))
}

/// `PUT /c/{c}/allocation`: `{"enable": "all"|"primaries"|"new_primaries"|"none"|null}`; the key
/// is mandatory so an empty body can never reset the setting by accident. Answers the new state.
pub async fn put_allocation(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<AllocationState>, ApiErr> {
    let object = body
        .as_object()
        .ok_or_else(|| ApiErr::bad_request("the body must be an object"))?;
    let enable = match object.get("enable") {
        None => return Err(ApiErr::bad_request("the enable key is required")),
        Some(Value::Null) => None,
        Some(Value::String(s)) if ALLOCATION_VALUES.contains(&s.as_str()) => Some(s.clone()),
        Some(_) => {
            return Err(ApiErr::bad_request(
                "enable must be one of all, primaries, new_primaries, none, or null",
            ));
        }
    };
    if object.len() > 1 {
        return Err(ApiErr::bad_request("unknown field in the body"));
    }
    let (client, auth) = context(&creds);
    routing::set_allocation(&client, &auth, enable.as_deref()).await?;
    state.caches.invalidate_cluster(&creds.cluster);
    state.allocation_cache.changed(&creds.cluster);
    Ok(Json(routing::get_allocation(&client, &auth).await?))
}
