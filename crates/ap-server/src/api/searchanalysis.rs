//! The "Search analysis" screen: `GET /c/{c}/searchanalysis/shapes` and `/indices`, and
//! `POST /c/{c}/searchanalysis/profile` (the query inspector: a read-only profiled search, a POST
//! so that CSRF protection applies), `GET .../slowlog` (the optional slow-log source) and
//! `GET .../slowlog-thresholds`. Query bodies are never logged.

use std::sync::Arc;
use std::time::Instant;

use ap_api::{
    ProfileRequest, ProfileResponse, SearchIndexStatsQuery, SearchIndexStatsResponse,
    SearchShapesQuery, SearchShapesResponse, SlowlogQuery, SlowlogResponse, SlowlogThresholdsQuery,
    SlowlogThresholdsResponse,
};
use ap_es::searchanalysis::profile::{self, MAX_BODY_BYTES};
use ap_es::searchanalysis::shapes::{ShapeSort, parse_limit};
use ap_es::searchanalysis::slowlog;
use ap_es::searchanalysis::stats::IndexStatsParsed;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::detail::es_context;
use super::progress::{self, Streaming};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// Room for the pasted query, the indices, and the JSON around them.
pub const PROFILE_BODY_LIMIT: usize = MAX_BODY_BYTES + 4 * 1024;

/// JSON with `Cache-Control: private, no-cache`.
fn private_json<T: Serialize>(body: T) -> Response {
    let mut response = Json(body).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    response
}

/// `GET /c/{c}/searchanalysis/shapes?sort=&limit=`.
pub async fn shapes(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<SearchShapesQuery>,
) -> Result<Response, ApiErr> {
    let sort = ShapeSort::parse(query.sort.as_deref())?;
    let limit = parse_limit(query.limit)?;
    let (client, auth) = es_context(&creds)?;
    let body: SearchShapesResponse = state
        .ops_insight
        .search_shapes(
            &client,
            &auth,
            &creds.cluster,
            &creds.cache_key,
            sort,
            limit,
        )
        .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/searchanalysis/indices?sort=&limit=&q=`.
pub async fn indices(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    streaming: Streaming,
    ApiQuery(query): ApiQuery<SearchIndexStatsQuery>,
) -> Result<Response, ApiErr> {
    let parsed = IndexStatsParsed::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let key = streaming.key(&creds.cluster, &creds.cache_key, "searchanalysis/indices");
    let task_state = Arc::clone(&state);
    progress::respond(&state, &streaming, key, move |progress| async move {
        let body: SearchIndexStatsResponse = task_state
            .ops_insight
            .search_index_stats(
                &client,
                &auth,
                &creds.cluster,
                &creds.cache_key,
                parsed,
                &progress,
            )
            .await?;
        Ok(body)
    })
    .await
}

/// `POST /c/{c}/searchanalysis/profile`: logs the fact of the call, never the query.
pub async fn profile(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<ProfileRequest>,
) -> Result<Response, ApiErr> {
    let prepared = profile::prepare(&request)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let result: Result<ProfileResponse, _> = state
        .ops_insight
        .search_profile(&client, &auth, &creds.cluster, &creds.cache_key, prepared)
        .await;
    tracing::info!(
        cluster = if creds.cluster.starts_with("m.") {
            "manual"
        } else {
            creds.cluster.as_str()
        },
        op = "search profile",
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "search profile"
    );
    Ok(private_json(result?))
}

/// `GET /c/{c}/searchanalysis/slowlog?hours=&sort=&limit=`: the slow-log documents of the
/// configured index pattern, grouped by masked shape. Reads, never logs, the query text.
pub async fn slowlog(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<SlowlogQuery>,
) -> Result<Response, ApiErr> {
    let hours = slowlog::parse_hours(query.hours)?;
    let sort = ShapeSort::parse(query.sort.as_deref())?;
    let limit = parse_limit(query.limit)?;
    let (client, auth) = es_context(&creds)?;
    let body: SlowlogResponse = slowlog::read_slowlog(
        &client,
        &auth,
        &state.config.search_analysis,
        hours,
        sort,
        limit,
    )
    .await?;
    Ok(private_json(body))
}

/// `GET /c/{c}/searchanalysis/slowlog-thresholds?index=`: the search slow-log settings of one
/// exact index.
pub async fn slowlog_thresholds(
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<SlowlogThresholdsQuery>,
) -> Result<Response, ApiErr> {
    let index = slowlog::validate_index(query.index.as_deref())?;
    let (client, auth) = es_context(&creds)?;
    let body: SlowlogThresholdsResponse = slowlog::read_thresholds(&client, &auth, &index).await?;
    Ok(private_json(body))
}
