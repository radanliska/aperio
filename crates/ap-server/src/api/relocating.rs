//! The Relocating tab (ARCHITECTURE 5.16): `GET /c/{c}/relocations`, `.../planned`,
//! `.../settings`, and `.../explain`. All GET, all read-only.

use std::sync::Arc;

use ap_api::{ExplainQuery, ExplainResponse, PlannedQuery, RelocationQuery, RelocationSettings};
use ap_es::relocating::{
    ActiveQuery, PlannedWindowQuery, active_window, fetch_explain, planned_window, relocation_set,
    validate_explain,
};
use ap_es::{etag, etag_matches};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::detail::es_context;
use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// Tables with more rows than this are cut on the blocking pool.
const INLINE_ROWS: usize = 2_000;

/// 304 when `If-None-Match` matches the tag, else 200 with the JSON of `body`.
fn tagged<T: Serialize>(headers: &HeaderMap, tag: &str, body: impl FnOnce() -> T) -> Response {
    let not_modified = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, tag));
    let mut response = if not_modified {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Json(body()).into_response()
    };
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

fn tag_of(version: i64, uri: &Uri, extra: u64) -> String {
    etag(
        u64::try_from(version).unwrap_or(0),
        &format!("{}?{}#{extra}", uri.path(), uri.query().unwrap_or("")),
    )
}

/// `GET /c/{c}/relocations`: the active recoveries of the cluster, with totals and per-node counts.
pub async fn active(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<RelocationQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    // 400 before anything is fetched.
    let parsed = ActiveQuery::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let raw = state
        .relocation_cache
        .active(&client, &auth, &creds.cluster, &creds.cache_key)
        .await?;
    // The snapshot tells relocations from other peer recoveries; its version is part of the tag.
    let snapshot = load_snapshot(&state, &creds).await?;
    let tag = tag_of(raw.taken_at, &uri, snapshot.version);
    let not_modified = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag));
    if not_modified {
        return Ok(tagged(&headers, &tag, || ()));
    }
    let build = {
        let raw = Arc::clone(&raw);
        move || active_window(&raw, &relocation_set(&snapshot), &parsed)
    };
    let window = if raw.rows.len() > INLINE_ROWS {
        tokio::task::spawn_blocking(build).await.map_err(|e| {
            tracing::error!(error = %e, "relocations task failed");
            ApiErr::internal("internal task failed")
        })?
    } else {
        build()
    };
    Ok(tagged(&headers, &tag, || window))
}

/// `GET /c/{c}/relocations/planned`: the master's planned moves (internal desired-balance API).
pub async fn planned(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<PlannedQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let parsed = PlannedWindowQuery::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    // The shard sizes of the estimate come from the cluster snapshot; a snapshot that cannot be
    // loaded only leaves the sizes unknown. The future runs only when the cached moves are stale.
    let snapshot = async {
        load_snapshot(&state, &creds)
            .await
            .map_err(|e| tracing::debug!(error = ?e.kind(), "no snapshot for the planned sizes"))
            .ok()
    };
    let data = state
        .relocation_cache
        .planned(&client, &auth, &creds.cluster, &creds.cache_key, snapshot)
        .await?;
    let tag = tag_of(data.taken_at, &uri, 0);
    // At most 5,000 moves: cutting a page is a sort over a few thousand rows.
    Ok(tagged(&headers, &tag, || planned_window(&data, &parsed)))
}

/// `GET /c/{c}/relocations/settings`: the throttling settings behind "why is nothing moving".
pub async fn settings(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Json<RelocationSettings>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let cache = &state.relocation_cache;
    // The permission pre-check never fails the request: unknown is `can_edit: null`. It is the
    // `relocating.limits` verdict of the shared capability check (ARCHITECTURE 5.25).
    let (settings, can_edit) = tokio::join!(
        cache.settings(&client, &auth, &creds.cluster, &creds.cache_key),
        state.capability_cache.can(
            &client,
            &auth,
            &creds.cluster,
            &creds.cache_key,
            "relocating.limits"
        ),
    );
    let mut out = (*settings?).clone();
    out.can_edit = can_edit;
    Ok(Json(out))
}

/// `GET /c/{c}/relocations/explain?index=&shard=&primary=`: why a shard is where it is.
pub async fn explain(
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<ExplainQuery>,
) -> Result<Json<ExplainResponse>, ApiErr> {
    let (index, shard) = validate_explain(query.index.as_deref(), query.shard)?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(
        fetch_explain(&client, &auth, &index, shard, query.primary.unwrap_or(true)).await?,
    ))
}
