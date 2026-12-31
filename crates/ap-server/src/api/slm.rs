//! The SLM tab of the Snapshots screen (ARCHITECTURE 5.45): the paged policy list, one policy,
//! the operation mode with start and stop, the statistics, a policy write and delete, "execute
//! now", and the retention run.
//!
//! Everything runs under the caller's own cluster account. Bodies and names are never logged:
//! one line per write with the cluster id, the kind of write, the class of the result, and the
//! duration.

use std::sync::Arc;

use ap_api::{SlmPolicyDetail, SlmPolicyQuery, SlmPolicyWindow, SlmStats, SlmStatus};
use ap_es::ilm::{WriteCall, send, validate_policy_name};
use ap_es::slm::{
    delete_policy_call, execute_call, fetch_policies, mode_call, policy_detail, put_policy_call,
    retention_call, stats, status,
};
use ap_es::{etag, etag_matches};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// Body limit of a policy write: a policy is well under a KiB, with `metadata` a few more.
pub const WRITE_BODY_LIMIT: usize = 64 * 1024;

/// Sends a write, logs one line, and drops the caches the write made stale. `snapshots` also
/// drops the snapshot lists (a snapshot is being taken or deleted).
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
        "slm write"
    );
    let answer = result?;
    state.slm_cache.invalidate_cluster(&creds.cluster);
    if snapshots {
        state.snapshot_cache.invalidate_cluster(&creds.cluster);
    }
    Ok(Json(answer))
}

pub async fn get_status(creds: ClusterCreds) -> Result<Json<SlmStatus>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    Ok(Json(status(&client, &auth).await?))
}

pub async fn get_stats(creds: ClusterCreds) -> Result<Json<SlmStats>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    Ok(Json(stats(&client, &auth).await?))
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

/// `POST .../slm/retention`: runs the retention of every policy now (snapshots may be deleted).
pub async fn retention(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Json<Value>, ApiErr> {
    write(&state, &creds, "retention", retention_call(), true).await
}

pub async fn policies(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<SlmPolicyQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let fetched = state
        .slm_cache
        .get_swr(&creds.cluster, &creds.cache_key, move |bg| async move {
            fetch_policies(&client.scoped(bg), &auth).await
        })
        .await?;
    let (table, age) = (fetched.value, fetched.age);
    let version = u64::try_from(table.taken_at).unwrap_or(0);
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
        let window: SlmPolicyWindow = table.window(&query)?;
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

pub async fn policy(
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<SlmPolicyDetail>, ApiErr> {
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

pub async fn execute(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<Value>, ApiErr> {
    let call = execute_call(&name)?;
    write(&state, &creds, "execute", call, true).await
}
