//! The "Tasks and thread pools" page: `GET /c/{c}/threadpools`, `/tasks`, `/pending-tasks`,
//! `/indexing-pressure`, `/hot-threads`, and `POST /c/{c}/tasks/{task_id}/cancel` (the only
//! mutation; CSRF is enforced by the router middleware).

use std::sync::Arc;
use std::time::Instant;

use ap_api::{
    CancelTaskResponse, DataStreamRatesResponse, HotThreadsQuery, HotThreadsResponse,
    IndexRateResponse, IndexRatesQuery, IndexRatesResponse, IndexingPressureResponse,
    PendingTasksQuery, PendingTasksResponse, RatesResponse, TasksQuery, TasksResponse,
    ThreadPoolsQuery, ThreadPoolsResponse,
};
use ap_es::detail::validate_index_name;
use ap_es::nodestats::validate_node_name;
use ap_es::opsinsight::{
    TasksParsed, ThreadPoolsParsed, cancel_task, fetch_hot_threads, parse_pending_limit,
    validate_task_id,
};
use ap_es::rates::IndexRatesParsed;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// JSON with `Cache-Control: private, no-cache`.
fn private_json<T: Serialize>(body: T) -> Response {
    let mut response = Json(body).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    response
}

/// `GET /c/{c}/threadpools`: node x pool rows, per-pool cluster view, history, and findings.
pub async fn thread_pools(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<ThreadPoolsQuery>,
) -> Result<Response, ApiErr> {
    let parsed = ThreadPoolsParsed::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let body: ThreadPoolsResponse = state
        .ops_insight
        .thread_pools(&client, &auth, &creds.cluster, &creds.cache_key, parsed)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/tasks`: the running tasks with presets, filters, and summaries.
pub async fn tasks(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<TasksQuery>,
) -> Result<Response, ApiErr> {
    let parsed = TasksParsed::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let body: TasksResponse = state
        .ops_insight
        .tasks(&client, &auth, &creds.cluster, &creds.cache_key, parsed)
        .await?;
    Ok(private_json(body))
}

/// `POST /c/{c}/tasks/{task_id}/cancel`: asks ES to cancel one task. The id is validated as
/// `nodeId:number` before anything is sent. Logs the fact of the call, never the id.
pub async fn cancel(
    creds: ClusterCreds,
    ApiPath((_cluster, task_id)): ApiPath<(String, String)>,
) -> Result<Json<CancelTaskResponse>, ApiErr> {
    validate_task_id(&task_id)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let result = cancel_task(&client, &auth, &task_id).await;
    tracing::info!(
        cluster = if creds.cluster.starts_with("m.") {
            "manual"
        } else {
            creds.cluster.as_str()
        },
        op = "task cancel",
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "task write"
    );
    Ok(Json(result?))
}

/// `GET /c/{c}/pending-tasks`: the master's queue.
pub async fn pending_tasks(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<PendingTasksQuery>,
) -> Result<Response, ApiErr> {
    let limit = parse_pending_limit(&query)?;
    let (client, auth) = es_context(&creds)?;
    let body: PendingTasksResponse = state
        .ops_insight
        .pending_tasks(&client, &auth, &creds.cluster, &creds.cache_key, limit)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/indexing-pressure`: coordinating, primary, and replica memory per node.
pub async fn indexing_pressure(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let body: IndexingPressureResponse = state
        .ops_insight
        .indexing_pressure(&client, &auth, &creds.cluster, &creds.cache_key)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/hot-threads?node=`: on demand, never cached.
pub async fn hot_threads(
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<HotThreadsQuery>,
) -> Result<Response, ApiErr> {
    let node = query
        .node
        .as_deref()
        .ok_or_else(|| ApiErr::bad_request("node is required"))?;
    validate_node_name(node)?;
    let (client, auth) = es_context(&creds)?;
    let body: HotThreadsResponse = fetch_hot_threads(&client, &auth, node).await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/rates`: cluster totals with a short history and one row per node.
pub async fn rates(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let body: RatesResponse = state
        .ops_insight
        .rates(&client, &auth, &creds.cluster, &creds.cache_key)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/rates/indices?sort=&limit=&q=`: the busiest indices.
pub async fn index_rates(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<IndexRatesQuery>,
) -> Result<Response, ApiErr> {
    let parsed = IndexRatesParsed::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let body: IndexRatesResponse = state
        .ops_insight
        .index_rates(&client, &auth, &creds.cluster, &creds.cache_key, parsed)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/rates/datastreams?sort=&limit=&q=`: the busiest data streams.
pub async fn data_stream_rates(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<IndexRatesQuery>,
) -> Result<Response, ApiErr> {
    let parsed = IndexRatesParsed::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let body: DataStreamRatesResponse = state
        .ops_insight
        .data_stream_rates(&client, &auth, &creds.cluster, &creds.cache_key, parsed)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/rates/index/{name}`: the rates of one index.
pub async fn index_rate(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Response, ApiErr> {
    validate_index_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    let body: IndexRateResponse = state
        .ops_insight
        .index_rate(&client, &auth, &creds.cluster, &creds.cache_key, &name)
        .await?;
    Ok(private_json(body))
}
