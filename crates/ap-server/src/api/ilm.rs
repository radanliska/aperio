//! The ILM screen (ARCHITECTURE 5.20): the global status with start and stop, the paged policy
//! list, one policy, a policy write and delete, the paged explain table of indices, the ILM
//! summary of one index, and the four actions on an index (retry, move to a step, remove the
//! policy, assign a policy).
//!
//! Everything runs under the caller's own cluster account. Bodies and names are never logged:
//! one line per write with the cluster id, the kind of write, the class of the result, and the
//! duration.

use std::future::Future;
use std::sync::Arc;

use ap_api::{
    IlmIndexDetail, IlmIndexQuery, IlmIndexWindow, IlmPolicyDetail, IlmPolicyQuery, IlmStatus,
};
use ap_es::detail::validate_index_name;
use ap_es::ilm::{
    ExplainFetch, WriteCall, assign_call, delete_policy_call, fetch_explain, fetch_policies,
    index_detail, index_window, mode_call, move_call, parse_assign, parse_move, policy_detail,
    policy_window, policy_window_usage, put_policy_call, remove_call, retry_call, send, status,
    validate_index_query, validate_policy_name,
};
use ap_es::{etag, etag_matches};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::Value;

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// Body limit of the writes: a policy is a few KiB, the other bodies a few hundred bytes.
pub const WRITE_BODY_LIMIT: usize = 256 * 1024;

/// Answers a table read with `ETag` handling: 304 without building the window when
/// `If-None-Match` matches, else 200 with the JSON of `build()`.
async fn etagged<T, F, Fut>(
    headers: &HeaderMap,
    uri: &Uri,
    version: u64,
    build: F,
) -> Result<Response, ApiErr>
where
    T: Serialize,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, ApiErr>>,
{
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
        Json(build().await?).into_response()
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

/// Sends a write, logs one line, and drops the caches the write made stale. `snapshots` also
/// drops the cluster snapshots (a write that can change an index or its settings).
async fn write(
    state: &AppState,
    creds: &ClusterCreds,
    kind: &'static str,
    call: WriteCall,
    snapshots: bool,
) -> Result<Json<Value>, ApiErr> {
    let (client, auth) = es_context(creds)?;
    let started = std::time::Instant::now();
    let result = send(&client, &auth, &call).await;
    let cluster = if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    };
    tracing::info!(
        cluster,
        kind,
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "ilm write"
    );
    let answer = result?;
    state.ilm_cache.invalidate_cluster(&creds.cluster);
    if snapshots {
        state.caches.invalidate_cluster(&creds.cluster);
    }
    Ok(Json(answer))
}

// ---- status ----

pub async fn get_status(creds: ClusterCreds) -> Result<Json<IlmStatus>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    Ok(Json(status(&client, &auth).await?))
}

pub async fn start(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Json<Value>, ApiErr> {
    write(&state, &creds, "start", mode_call(true), false).await
}

pub async fn stop(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Json<Value>, ApiErr> {
    write(&state, &creds, "stop", mode_call(false), false).await
}

// ---- policies ----

pub async fn policies(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<IlmPolicyQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let fetched = state
        .ilm_cache
        .policies
        .get_swr(&creds.cluster, &creds.cache_key, move |bg| async move {
            fetch_policies(&client.scoped(bg), &auth).await
        })
        .await?;
    let (table, age) = (fetched.value, fetched.age);
    let version = u64::try_from(table.taken_at).unwrap_or(0);
    if !ap_es::ilm::wants_usage(&query) {
        let mut response = etagged(&headers, &uri, version, || async {
            Ok(policy_window(table, query).await?)
        })
        .await?;
        super::set_data_age(&mut response, age);
        return Ok(response);
    }
    // The sizes come from the cluster snapshot (cached as everywhere); a snapshot that cannot be
    // loaded only leaves the sizes out. Whether it was there is part of the tag.
    let snapshot = super::load_snapshot(&state, &creds)
        .await
        .map_err(|e| tracing::debug!(error = ?e.kind(), "no snapshot for the policy sizes"))
        .ok();
    let tag_version = version.wrapping_mul(2) + u64::from(snapshot.is_some());
    let mut response = etagged(&headers, &uri, tag_version, || async {
        Ok(policy_window_usage(table, query, snapshot).await?)
    })
    .await?;
    super::set_data_age(&mut response, age);
    Ok(response)
}

pub async fn policy(
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<IlmPolicyDetail>, ApiErr> {
    validate_policy_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(policy_detail(&client, &auth, &name).await?))
}

pub async fn put_policy(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, ApiErr> {
    let call = put_policy_call(&name, body)?;
    write(&state, &creds, "put policy", call, false).await
}

pub async fn delete_policy(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<Value>, ApiErr> {
    let call = delete_policy_call(&name)?;
    write(&state, &creds, "delete policy", call, false).await
}

// ---- indices ----

pub async fn indices(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<IlmIndexQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    // Refuse a bad query before Elasticsearch is asked anything.
    validate_index_query(&query)?;
    let fetch = ExplainFetch::from_query(&query)?;
    let (client, auth) = es_context(&creds)?;
    let key = format!("{}\u{1}{}", creds.cache_key, fetch.key());
    let fetched = state
        .ilm_cache
        .explain
        .get_swr(&creds.cluster, &key, move |bg| async move {
            fetch_explain(&client.scoped(bg), &auth, &fetch).await
        })
        .await?;
    let (table, age) = (fetched.value, fetched.age);
    let version = u64::try_from(table.taken_at).unwrap_or(0);
    let mut response = etagged(&headers, &uri, version, || async {
        let window: IlmIndexWindow = index_window(table, query).await?;
        Ok(window)
    })
    .await?;
    super::set_data_age(&mut response, age);
    Ok(response)
}

pub async fn of_index(
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<IlmIndexDetail>, ApiErr> {
    validate_index_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(index_detail(&client, &auth, &name).await?))
}

pub async fn retry(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<Value>, ApiErr> {
    let call = retry_call(&name)?;
    write(&state, &creds, "retry", call, true).await
}

pub async fn move_step(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, ApiErr> {
    let request = parse_move(body)?;
    let call = move_call(&name, &request)?;
    write(&state, &creds, "move", call, true).await
}

pub async fn remove(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<Value>, ApiErr> {
    let call = remove_call(&name)?;
    write(&state, &creds, "remove", call, true).await
}

pub async fn assign(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, ApiErr> {
    let request = parse_assign(body)?;
    let call = assign_call(&name, &request)?;
    write(&state, &creds, "assign", call, true).await
}
