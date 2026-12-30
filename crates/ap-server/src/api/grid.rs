//! `GET /c/{c}/grid`, `GET /c/{c}/overview`, `GET /c/{c}/shards`, and
//! `GET /c/{c}/snapshot/progress` (ARCHITECTURE 5.2, 5.12, 5.14).

use std::sync::Arc;

use ap_api::{GridQuery, OverviewQuery, ShardsQuery, SnapshotProgress};
use ap_es::gridrate::Freshness;
use ap_es::{etag, etag_matches};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::{etagged_json, load_snapshot_swr, set_data_state};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// `ETag` of this request, and whether the client already holds it.
pub(super) fn conditional(headers: &HeaderMap, uri: &Uri, version: u64) -> (String, bool) {
    let tag = etag(
        version,
        &format!("{}?{}", uri.path(), uri.query().unwrap_or("")),
    );
    let fresh = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag));
    (tag, fresh)
}

pub(super) fn with_etag(mut response: Response, tag: &str) -> Response {
    let out = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(tag) {
        out.insert(header::ETAG, value);
    }
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    response
}

/// `ETag` of a request whose answer also follows the counter samples (`metric=rate`): the
/// version, the URL and the sample stamp, so it is never validated by the version alone.
fn conditional_scoped(headers: &HeaderMap, uri: &Uri, version: u64, scope: &str) -> (String, bool) {
    let tag = etag(
        version,
        &format!("{}?{}{scope}", uri.path(), uri.query().unwrap_or("")),
    );
    let fresh = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag));
    (tag, fresh)
}

/// The answer is computed and serialized on the blocking pool: an aggregate walks every shard of
/// the selected rows and can be a few hundred KB of JSON.
///
/// `metric=rate` reads the counter pair that the Rates screen keeps (no Elasticsearch call here)
/// and is validated by the version plus the sample stamp instead of the version alone.
pub async fn grid(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<GridQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let metric = ap_es::grid::Metric::parse(query.metric.as_deref())?;
    let (snapshot, data_state) = load_snapshot_swr(&state, &creds).await?;
    let taken_at = snapshot.taken_at;
    let rates = (metric == ap_es::grid::Metric::Rate)
        .then(|| {
            state
                .ops_insight
                .index_rate_source(&creds.cluster, &creds.cache_key)
        })
        .flatten();
    let freshness = match (metric, &rates) {
        (ap_es::grid::Metric::Rate, Some(src)) => Freshness::Sampled(src.stamp()),
        (ap_es::grid::Metric::Rate, None) => Freshness::Sampled("none".to_owned()),
        _ => Freshness::Snapshot,
    };
    let (tag, fresh) =
        conditional_scoped(&headers, &uri, snapshot.version, &freshness.etag_scope());
    if fresh {
        let mut response = with_etag(StatusCode::NOT_MODIFIED.into_response(), &tag);
        set_data_state(&mut response, data_state, taken_at);
        return Ok(response);
    }
    let timed = ap_debug::on().then(std::time::Instant::now);
    let body = tokio::task::spawn_blocking(move || {
        let answer = ap_es::grid_with(&snapshot, &query, rates.as_ref())?;
        serde_json::to_vec(&answer)
            .map_err(|e| ApiErr::internal(format!("cannot serialize the grid: {e}")))
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "grid task failed");
        ApiErr::internal("internal error while computing the grid")
    })??;
    note_compute(timed, body.len());
    let mut response = Response::new(axum::body::Body::from(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let mut response = with_etag(response, &tag);
    set_data_state(&mut response, data_state, taken_at);
    Ok(response)
}

/// The shards of one index: small (one index), answered inline.
pub async fn shards(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<ShardsQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let index = query
        .index
        .filter(|i| !i.is_empty())
        .ok_or_else(|| ApiErr::bad_request("the index query parameter is required"))?;
    let (snapshot, data_state) = load_snapshot_swr(&state, &creds).await?;
    let mut response = etagged_json(&headers, &uri, snapshot.version, || {
        ap_es::shards_of(&snapshot, &index)
            .ok_or_else(|| ApiErr::not_found("no such index in the current snapshot"))
    })?;
    set_data_state(&mut response, data_state, snapshot.taken_at);
    Ok(response)
}

/// A page of the Cerebro-style overview (5.14): the selection of up to 60 indices with their
/// shards and all nodes. Computed and serialized on the blocking pool like the grid.
pub async fn overview(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<OverviewQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let (snapshot, data_state) = load_snapshot_swr(&state, &creds).await?;
    let taken_at = snapshot.taken_at;
    let (tag, fresh) = conditional(&headers, &uri, snapshot.version);
    if fresh {
        let mut response = with_etag(StatusCode::NOT_MODIFIED.into_response(), &tag);
        set_data_state(&mut response, data_state, taken_at);
        return Ok(response);
    }
    let timed = ap_debug::on().then(std::time::Instant::now);
    let body = tokio::task::spawn_blocking(move || {
        let answer = ap_es::overview(&snapshot, &query)?;
        serde_json::to_vec(&answer)
            .map_err(|e| ApiErr::internal(format!("cannot serialize the overview: {e}")))
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "overview task failed");
        ApiErr::internal("internal error while computing the overview")
    })??;
    note_compute(timed, body.len());
    let mut response = Response::new(axum::body::Body::from(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let mut response = with_etag(response, &tag);
    set_data_state(&mut response, data_state, taken_at);
    Ok(response)
}

/// What the debug layer reports about an answer computed on the blocking pool.
pub(super) fn note_compute(started: Option<std::time::Instant>, body_bytes: usize) {
    if let Some(started) = started {
        ap_debug::note(
            "compute_ms",
            (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
        );
        ap_debug::note("body_bytes", body_bytes as u64);
    }
}

/// What the snapshot build of the calling account is doing (the loading text of the first load).
/// Reads memory only: it never starts a build and makes no Elasticsearch call.
pub async fn snapshot_progress(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Response {
    let cache = state
        .caches
        .get_or_create(&creds.cluster, &creds.cache_key, &creds.client);
    let view = cache.progress();
    let owned = |names: Vec<&'static str>| names.into_iter().map(str::to_owned).collect();
    let body = SnapshotProgress {
        phase: view.phase.map(|p| p.as_str().to_owned()),
        elapsed_ms: u64::try_from(view.elapsed.as_millis()).unwrap_or(u64::MAX),
        done: owned(view.done),
        pending: owned(view.pending),
    };
    let mut response = axum::Json(body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
