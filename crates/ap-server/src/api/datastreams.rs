//! The Data Streams screen (ARCHITECTURE 5.28): the paged list of data streams and one data stream
//! with its backing indices, and the one write: adding existing indices to a stream. Everything
//! runs under the caller's own cluster account.
//!
//! The list is the cached `_data_stream` table joined with the cluster snapshot (size, documents,
//! health of the backing indices); the time of the last write comes from a separate cache entry
//! that is only read when the request asks for it, and its failure leaves the column empty.

use std::sync::Arc;

use ap_api::{
    DataStreamAssignRequest, DataStreamAssignResponse, DataStreamCandidatesQuery,
    DataStreamDeleteResponse, DataStreamDetail, DataStreamDetailQuery, DataStreamQuery,
    DataStreamRolloverRequest, DataStreamRolloverResponse,
};
use ap_es::datastreams::{
    LastWrites, data_stream_detail, data_stream_window, fetch_last_writes, fetch_table,
};
use ap_es::dsactions::{delete_call, parse_delete, parse_rollover, rollover_call};
use ap_es::dsassign::{candidates, plan_assign, run_assign};
use ap_es::ilm::send;
use ap_es::rates::StreamRates;
use ap_es::{etag, etag_matches};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::detail::{ApiPath, es_context};
use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// The last-write map, or `None` when `_data_stream/_stats` failed (any reason: a restricted
/// account, a timeout, a cluster that is too busy): the column is then empty.
async fn last_writes(state: &AppState, creds: &ClusterCreds) -> Option<Arc<LastWrites>> {
    match state
        .data_stream_stats_cache
        .get(&creds.cluster, &creds.cache_key, || {
            fetch_last_writes(&creds.client, &creds.auth)
        })
        .await
    {
        Ok(last) => Some(last),
        Err(error) => {
            tracing::debug!(error = %error, "data stream stats unavailable");
            ap_debug::note("last_write_failed", 1);
            None
        }
    }
}

/// The rate of every data stream, or `None` when the counters cannot be read (a restricted account,
/// a timeout): the columns are then hidden, the list itself is never affected.
async fn stream_rates(
    state: &AppState,
    creds: &ClusterCreds,
    client: &ap_es::client::EsClient,
    auth: &ap_es::client::BasicAuth,
) -> Option<Arc<StreamRates>> {
    match state
        .ops_insight
        .stream_rates(client, auth, &creds.cluster, &creds.cache_key)
        .await
    {
        Ok(rates) => Some(Arc::new(rates)),
        Err(error) => {
            tracing::debug!(error = %error, "data stream rates unavailable");
            ap_debug::note("ds_rates_failed", 1);
            None
        }
    }
}

pub async fn list(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<DataStreamQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let want_last = query.last_write.unwrap_or(false);
    let want_rates = query.rates.unwrap_or(false);
    // The sources are independent; the snapshot, the last writes, and the rates are optional
    // (without them the columns are empty), the table is not.
    let (table, snapshot, last, rates) = tokio::join!(
        state
            .data_stream_cache
            .get_swr(&creds.cluster, &creds.cache_key, {
                let (client, auth) = (client.clone(), auth.clone());
                move |bg| async move { fetch_table(&client.scoped(bg), &auth).await }
            }),
        load_snapshot(&state, &creds),
        async {
            if want_last {
                last_writes(&state, &creds).await
            } else {
                None
            }
        },
        async {
            if want_rates {
                stream_rates(&state, &creds, &client, &auth).await
            } else {
                None
            }
        },
    );
    let table = table?;
    let (table, age) = (table.value, table.age);
    let snapshot = snapshot.ok();
    let last = last.filter(|_| want_last);
    let version = table.version_with(snapshot.as_deref(), last.as_deref(), rates.as_deref());
    let tag = etag(
        version,
        &format!("{}?{}", uri.path(), uri.query().unwrap_or("")),
    );
    let not_modified = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag));
    let mut response = if not_modified {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let window = data_stream_window(table, snapshot, last, rates, query).await?;
        ap_debug::note("total", u64::from(window.total));
        ap_debug::note("matched", u64::from(window.matched));
        ap_debug::note("rows", window.rows.len() as u64);
        Json(window).into_response()
    };
    super::set_data_age(&mut response, age);
    let out = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&tag) {
        out.insert(header::ETAG, value);
    }
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    Ok(response)
}

pub async fn detail(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<DataStreamDetailQuery>,
) -> Result<Json<DataStreamDetail>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let want_rates = query.rates.unwrap_or(false);
    let (table, snapshot, rates) = tokio::join!(
        state
            .data_stream_cache
            .get(&creds.cluster, &creds.cache_key, || fetch_table(
                &client, &auth
            )),
        load_snapshot(&state, &creds),
        async {
            if want_rates {
                stream_rates(&state, &creds, &client, &auth).await
            } else {
                None
            }
        },
    );
    let table = table?;
    let snapshot = snapshot.ok();
    let mut detail = data_stream_detail(&client, &auth, &table, snapshot.as_deref(), &name)
        .await
        .ok_or_else(|| ApiErr::not_found(format!("no data stream named {name:?}")))?;
    if let Some(rates) = rates {
        detail.rates_loaded = true;
        if let Some((indexing, search)) = rates.get(&name) {
            detail.indexing_per_s = indexing;
            detail.search_per_s = search;
        }
    }
    Ok(Json(detail))
}

/// Body limit of the assign request: 100 index names of at most 255 bytes, plus the envelope.
pub const ASSIGN_BODY_LIMIT: usize = 64 * 1024;

/// `GET data-streams/{name}/candidates`: a window of the indices that can be added to the stream
/// (no hidden index, none that already backs a stream), searched by name on the server. The scan
/// of the snapshot runs on the blocking pool.
pub async fn candidates_of(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<DataStreamCandidatesQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let (table, snapshot) = tokio::join!(
        state
            .data_stream_cache
            .get(&creds.cluster, &creds.cache_key, || fetch_table(
                &client, &auth
            )),
        load_snapshot(&state, &creds),
    );
    let (table, snapshot) = (table?, snapshot?);
    let version = table.version(Some(&snapshot), None);
    let tag = etag(
        version,
        &format!("{}?{}", uri.path(), uri.query().unwrap_or("")),
    );
    let not_modified = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag));
    let mut response = if not_modified {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let window =
            tokio::task::spawn_blocking(move || candidates(&table, &snapshot, &name, &query))
                .await
                .map_err(|e| {
                    tracing::error!(error = %e, "data stream candidates task failed");
                    ApiErr::internal("internal error while listing the candidate indices")
                })??
                .ok_or_else(|| ApiErr::not_found("no such data stream"))?;
        ap_debug::note("matched", u64::from(window.matched));
        ap_debug::note("rows", window.rows.len() as u64);
        Json(window).into_response()
    };
    let out = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&tag) {
        out.insert(header::ETAG, value);
    }
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    Ok(response)
}

/// `POST data-streams/{name}/assign`: adds the named indices to the stream, one request each, and
/// optionally writes the stream's ILM policy to them. The stream is read fresh (not from the
/// cache) so that the checks see what Elasticsearch has now. Names are never logged.
pub async fn assign(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiJson(request): ApiJson<DataStreamAssignRequest>,
) -> Result<Json<DataStreamAssignResponse>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let table = fetch_table(&client, &auth).await?;
    let plan = plan_assign(&table, &name, &request)?
        .ok_or_else(|| ApiErr::not_found(format!("no data stream named {name:?}")))?;
    let started = std::time::Instant::now();
    let result = run_assign(&client, &auth, &plan).await;
    let cluster = if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    };
    match &result {
        Ok(r) => tracing::info!(
            cluster,
            requested = plan.indices.len(),
            added = r.added,
            failed = r.failed,
            policy_failed = r.policy_failed,
            ms = started.elapsed().as_millis() as u64,
            "data stream assign"
        ),
        Err(_) => tracing::info!(
            cluster,
            requested = plan.indices.len(),
            result = "failed",
            "data stream assign"
        ),
    }
    let answer = result?;
    // The stream list, the policy usage, and the snapshots (settings changed) are stale now.
    state.data_stream_cache.invalidate_cluster(&creds.cluster);
    state.ilm_cache.invalidate_cluster(&creds.cluster);
    state.caches.invalidate_cluster(&creds.cluster);
    Ok(Json(answer))
}

/// Body limit of the rollover request: a few conditions.
pub const ROLLOVER_BODY_LIMIT: usize = 8 * 1024;

fn cluster_label(creds: &ClusterCreds) -> &str {
    if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    }
}

/// The caches a data stream write makes stale: the stream list, the policy usage, the snapshots,
/// and the per-stream statistics.
fn invalidate(state: &AppState, creds: &ClusterCreds) {
    state.data_stream_cache.invalidate_cluster(&creds.cluster);
    state
        .data_stream_stats_cache
        .invalidate_cluster(&creds.cluster);
    state.ilm_cache.invalidate_cluster(&creds.cluster);
    state.caches.invalidate_cluster(&creds.cluster);
}

/// `POST data-streams/{name}/rollover`: `POST {stream}/_rollover`, optionally as a dry run and
/// with conditions. Nothing is cached; a real rollover drops the cached tables. Names are never
/// logged.
pub async fn rollover(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiJson(request): ApiJson<DataStreamRolloverRequest>,
) -> Result<Json<DataStreamRolloverResponse>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let call = rollover_call(&name, &request)?;
    let started = std::time::Instant::now();
    let result = send(&client, &auth, &call).await;
    tracing::info!(
        cluster = cluster_label(&creds),
        dry_run = request.dry_run,
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "data stream rollover"
    );
    let answer = parse_rollover(&name, request.dry_run, &result?)?;
    if !request.dry_run {
        invalidate(&state, &creds);
    }
    Ok(Json(answer))
}

/// `DELETE data-streams/{name}`: `DELETE _data_stream/{name}` for one literal name; Elasticsearch
/// deletes the stream and all its backing indices.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<DataStreamDeleteResponse>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let call = delete_call(&name)?;
    let started = std::time::Instant::now();
    let result = send(&client, &auth, &call).await;
    tracing::info!(
        cluster = cluster_label(&creds),
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "data stream delete"
    );
    let answer = parse_delete(&name, &result?);
    invalidate(&state, &creds);
    Ok(Json(answer))
}
