//! The "Tasks and thread pools" page: `GET /c/{c}/threadpools`, `/tasks`, `/pending-tasks`,
//! `/indexing-pressure`, `/hot-threads`, and `POST /c/{c}/tasks/{task_id}/cancel` (the only
//! mutation; CSRF is enforced by the router middleware).

use std::sync::Arc;
use std::time::Instant;

use ap_api::{
    CancelTaskResponse, DataStreamRatesResponse, HotNodesResponse, HotShardsQuery,
    HotShardsResponse, HotThreadsQuery, HotThreadsResponse, IndexRateResponse, IndexRatesQuery,
    IndexRatesResponse, IndexingPressureResponse, NodeDiskFillResponse, NodeNetworkQuery,
    NodeNetworkResponse, PendingTasksQuery, PendingTasksResponse, PlacementResponse, RatesQuery,
    RatesResponse, SkewQuery, SkewResponse, TasksQuery, TasksResponse, ThreadPoolsQuery,
    ThreadPoolsResponse,
};
use ap_es::aliases::fetch_table as fetch_aliases;
use ap_es::datastreams::fetch_table as fetch_data_streams;
use ap_es::detail::validate_index_name;
use ap_es::hotspots::{CandidateLists, HotShardsParsed, build_placement, data_nodes, fetch_skew};
use ap_es::nodenet::NetKind;
use ap_es::nodestats::validate_node_name;
use ap_es::opsinsight::{
    TasksParsed, ThreadPoolsParsed, cancel_task, fetch_hot_threads, parse_pending_limit,
    validate_task_id,
};
use ap_es::rates::{IndexRatesParsed, RatesParsed};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::detail::{ApiPath, es_context};
use super::load_snapshot;
use super::progress::{self, Streaming};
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

/// `GET /c/{c}/rates?sort=&dir=&q=`: cluster totals with a short history and one row per node
/// (filtered by name and ordered as asked).
pub async fn rates(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<RatesQuery>,
) -> Result<Response, ApiErr> {
    let parsed = RatesParsed::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let body: RatesResponse = state
        .ops_insight
        .rates_ordered(&client, &auth, &creds.cluster, &creds.cache_key, parsed)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/node-network?kind=transport|http`: the traffic of every node, as rates and totals.
/// One `_nodes/stats/{transport|http}` read (single-flight, 2 s). It is the only handler of the
/// route, so the traffic of the Nodes table, the node detail, and Relocating share one source.
pub async fn node_network(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<NodeNetworkQuery>,
) -> Result<Response, ApiErr> {
    let kind = NetKind::parse(query.kind.as_deref())?;
    let (client, auth) = es_context(&creds)?;
    let body: NodeNetworkResponse = state
        .ops_insight
        .node_network(&client, &auth, &creds.cluster, &creds.cache_key, kind)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/node-disk-fill`: for every node, the margin to each disk watermark and the time
/// until it is reached at the current growth. One `_nodes/stats/fs` read (single-flight, 2 s).
pub async fn node_disk_fill(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let body: NodeDiskFillResponse = state
        .ops_insight
        .node_disk_fill(&client, &auth, &creds.cluster, &creds.cache_key)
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
    let parsed = IndexRatesParsed::parse_data_streams(&query)?;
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

/// `GET /c/{c}/hotspots/nodes`: per data node the indexing rate, its share and deviation from
/// the tier average, the write pool, and the indexing pressure. No new Elasticsearch call beyond
/// the cached sources of the rates, thread pool, and pressure views and the snapshot.
pub async fn hotspot_nodes(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let snapshot = load_snapshot(&state, &creds).await?;
    let nodes = data_nodes(&snapshot);
    let body: HotNodesResponse = state
        .ops_insight
        .hot_nodes(&client, &auth, &creds.cluster, &creds.cache_key, nodes)
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/hotspots/shards?limit=&primary=`: the top shards by indexing rate over the
/// sampled candidate indices only (never the shards of the whole cluster).
pub async fn hotspot_shards(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    streaming: Streaming,
    ApiQuery(query): ApiQuery<HotShardsQuery>,
) -> Result<Response, ApiErr> {
    let parsed = HotShardsParsed::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let key = streaming.key(&creds.cluster, &creds.cache_key, "hotspots/shards");
    let task_state = Arc::clone(&state);
    progress::respond(&state, &streaming, key, move |progress| async move {
        let state = task_state;
        // Best effort: a source that cannot be read is reported as unavailable in the answer.
        progress.indeterminate("Reading the data stream and alias lists");
        let (streams, aliases) = tokio::join!(
            state
                .data_stream_cache
                .get(&creds.cluster, &creds.cache_key, || {
                    fetch_data_streams(&client, &auth)
                }),
            state
                .alias_cache
                .get(&creds.cluster, &creds.cache_key, || fetch_aliases(
                    &client, &auth
                )),
        );
        let lists = CandidateLists {
            data_stream_write: streams
                .ok()
                .map(|t| t.newest_backing().into_iter().map(str::to_owned).collect()),
            alias_write: aliases.ok().map(|t| t.write_indices()),
        };
        let body: HotShardsResponse = state
            .ops_insight
            .hot_shards(
                &client,
                &auth,
                &creds.cluster,
                &creds.cache_key,
                parsed,
                lists,
                &progress,
            )
            .await?;
        Ok(body)
    })
    .await
}

/// `GET /c/{c}/hotspots/skew?index=`: docs and size per primary shard of one index, from one
/// `_cat/shards/<index>` call.
pub async fn hotspot_skew(
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<SkewQuery>,
) -> Result<Response, ApiErr> {
    let index = query
        .index
        .as_deref()
        .ok_or_else(|| ApiErr::bad_request("index is required"))?;
    validate_index_name(index)?;
    let (client, auth) = es_context(&creds)?;
    let body: SkewResponse = fetch_skew(&client, &auth, index).await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/hotspots/placement`: shard counts per data node and tier, and write indices with
/// fewer primaries than their tier has data nodes, from the snapshot and the data stream list.
pub async fn hotspot_placement(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let (snapshot, streams, active) = tokio::join!(
        load_snapshot(&state, &creds),
        state
            .data_stream_cache
            .get(&creds.cluster, &creds.cache_key, || {
                fetch_data_streams(&client, &auth)
            }),
        state
            .ops_insight
            .placement_activity(&client, &auth, &creds.cluster, &creds.cache_key),
    );
    let snapshot = snapshot?;
    let newest: Option<Vec<String>> = streams
        .ok()
        .map(|t| t.newest_backing().into_iter().map(str::to_owned).collect());
    let body: PlacementResponse = tokio::task::spawn_blocking(move || {
        build_placement(&snapshot, newest.as_deref(), active.as_ref())
    })
    .await
    .map_err(|e| ApiErr::internal(format!("placement task failed: {e}")))?;
    Ok(private_json(body))
}
