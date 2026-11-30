//! The Snapshots screen (ARCHITECTURE 5.23): repositories, the paged snapshot list, the detail of
//! one snapshot, create, delete, restore with its dry preview, and the running snapshots and
//! restores.
//!
//! Everything runs under the caller's own cluster account. Bodies, settings, and names are never
//! logged: one line per write with the cluster id, the kind of write, a count, the class of the
//! result, and the duration.

use std::sync::Arc;
use std::time::Instant;

use ap_api::{
    ErrorKind, RepositoryCleanup, RepositoryList, RepositoryVerify, RestorePreview,
    RestorePreviewQuery, RestoresResponse, SnapshotDelete, SnapshotDeleteResult, SnapshotDetail,
    SnapshotQuery, SnapshotStatusResponse,
};
use ap_es::snapshots::{
    DeletePlan, check_confirmation, cleanup_repository, delete_repository, delete_snapshots,
    existing_indices, fetch_detail, fetch_repositories, fetch_snapshot_indices, fetch_status,
    fetch_table, parse_create, parse_repository_put, parse_restore, plan_delete, post_restore,
    preview_restore, put_repository, put_snapshot, resolve_names, restores_from, snapshot_window,
    validate_preview_query, validate_repository_name, validate_snapshot_name, verify_repository,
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

/// Body limit of the writes: repository settings, snapshot options, restore options with index
/// settings, and up to 1000 names to delete.
pub const BODY_LIMIT: usize = 512 * 1024;

fn cluster_label(creds: &ClusterCreds) -> &str {
    if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    }
}

/// One line per write: the kind, a count, and the result; never a name or a body.
fn log_write(creds: &ClusterCreds, op: &str, count: usize, ok: bool, started: Instant) {
    tracing::info!(
        cluster = cluster_label(creds),
        op,
        count,
        result = if ok { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "snapshot write"
    );
}

/// The snapshot lists and recoveries show a change at the next read.
fn invalidate(state: &AppState, creds: &ClusterCreds) {
    state.snapshot_cache.invalidate_cluster(&creds.cluster);
    state.repository_cache.invalidate_cluster(&creds.cluster);
}

// ---- repositories ----

pub async fn repositories(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let fetched = state
        .repository_cache
        .get_swr(&creds.cluster, &creds.cache_key, move |bg| async move {
            fetch_repositories(&client.scoped(bg), &auth).await
        })
        .await?;
    let mut response = Json(RepositoryList::clone(&fetched.value)).into_response();
    super::set_data_age(&mut response, fetched.age);
    Ok(response)
}

pub async fn put_repo(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, repo)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, ApiErr> {
    validate_repository_name(&repo)?;
    let put = parse_repository_put(body)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let result = put_repository(&client, &auth, &repo, &put).await;
    log_write(&creds, "repository put", 1, result.is_ok(), started);
    let answer = result?;
    invalidate(&state, &creds);
    Ok(Json(answer))
}

pub async fn delete_repo(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, repo)): ApiPath<(String, String)>,
) -> Result<Json<Value>, ApiErr> {
    validate_repository_name(&repo)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let result = delete_repository(&client, &auth, &repo).await;
    log_write(&creds, "repository delete", 1, result.is_ok(), started);
    let answer = result?;
    invalidate(&state, &creds);
    Ok(Json(answer))
}

pub async fn verify(
    creds: ClusterCreds,
    ApiPath((_cluster, repo)): ApiPath<(String, String)>,
) -> Result<Json<RepositoryVerify>, ApiErr> {
    validate_repository_name(&repo)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let result = verify_repository(&client, &auth, &repo).await;
    log_write(&creds, "repository verify", 1, result.is_ok(), started);
    Ok(Json(result?))
}

pub async fn cleanup(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, repo)): ApiPath<(String, String)>,
) -> Result<Json<RepositoryCleanup>, ApiErr> {
    validate_repository_name(&repo)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let result = cleanup_repository(&client, &auth, &repo).await;
    log_write(&creds, "repository cleanup", 1, result.is_ok(), started);
    let answer = result?;
    invalidate(&state, &creds);
    Ok(Json(answer))
}

// ---- snapshots ----

pub async fn list(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, repo)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<SnapshotQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    validate_repository_name(&repo)?;
    let (client, auth) = es_context(&creds)?;
    // One table per (cluster, user, repository); the unit separator cannot be in a user key.
    let key = format!("{}\u{1f}{repo}", creds.cache_key);
    let fetched = state
        .snapshot_cache
        .get_swr(&creds.cluster, &key, {
            let repo = repo.clone();
            move |bg| async move { fetch_table(&client.scoped(bg), &auth, &repo).await }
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
        Json(snapshot_window(table, query).await?).into_response()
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
    creds: ClusterCreds,
    ApiPath((_cluster, repo, snapshot)): ApiPath<(String, String, String)>,
) -> Result<Json<SnapshotDetail>, ApiErr> {
    validate_repository_name(&repo)?;
    validate_snapshot_name(&snapshot, false)?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(fetch_detail(&client, &auth, &repo, &snapshot).await?))
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, repo, snapshot)): ApiPath<(String, String, String)>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, ApiErr> {
    validate_repository_name(&repo)?;
    validate_snapshot_name(&snapshot, true)?;
    let body = parse_create(body)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let result = put_snapshot(&client, &auth, &repo, &snapshot, &body).await;
    log_write(&creds, "snapshot create", 1, result.is_ok(), started);
    let answer = result?;
    invalidate(&state, &creds);
    Ok(Json(answer))
}

/// `POST .../snapshots/_delete`. The server enforces that a deletion names concrete snapshots
/// (see `plan_delete`); a wildcard is resolved here and deleted only when it matches exactly
/// what the caller confirmed.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, repo)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<SnapshotDelete>,
) -> Result<Json<SnapshotDeleteResult>, ApiErr> {
    validate_repository_name(&repo)?;
    let plan = plan_delete(&body)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let names = match plan {
        DeletePlan::Names(names) => names,
        DeletePlan::Patterns {
            patterns,
            names,
            confirm,
        } => {
            let resolved = resolve_names(&client, &auth, &repo, &patterns, &names).await?;
            check_confirmation(&resolved, &confirm)
                .map_err(|m| ApiErr::new(StatusCode::CONFLICT, ErrorKind::Conflict, m))?
        }
    };
    if names.is_empty() {
        return Err(ApiErr::bad_request(
            "no snapshot matches: nothing to delete",
        ));
    }
    let result = delete_snapshots(&client, &auth, &repo, &names).await;
    let count = result.as_ref().map_or(0, |o| o.deleted.len());
    log_write(&creds, "snapshot delete", count, count > 0, started);
    let outcome = result?;
    // Something may have been deleted even when another snapshot failed.
    invalidate(&state, &creds);
    if outcome.deleted.is_empty()
        && let Some((_, first)) = outcome.failed.first()
    {
        // Nothing was deleted: the error of Elasticsearch, status preserved.
        return Err(first.clone().into());
    }
    Ok(Json(SnapshotDeleteResult {
        failed: outcome.to_failures(),
        deleted: outcome.deleted,
    }))
}

pub async fn restore(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, repo, snapshot)): ApiPath<(String, String, String)>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, ApiErr> {
    validate_repository_name(&repo)?;
    validate_snapshot_name(&snapshot, false)?;
    let body = parse_restore(body)?;
    let (client, auth) = es_context(&creds)?;
    let started = Instant::now();
    let result = post_restore(&client, &auth, &repo, &snapshot, &body).await;
    log_write(&creds, "snapshot restore", 1, result.is_ok(), started);
    let answer = result?;
    // The restored indices show up in the lists, and the recoveries start.
    state.caches.invalidate_cluster(&creds.cluster);
    state
        .relocation_cache
        .active
        .invalidate_cluster(&creds.cluster);
    Ok(Json(answer))
}

/// `GET .../snapshots/{snap}/restore-preview`: a read, nothing is changed.
pub async fn restore_preview(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, repo, snapshot)): ApiPath<(String, String, String)>,
    ApiQuery(query): ApiQuery<RestorePreviewQuery>,
) -> Result<Json<RestorePreview>, ApiErr> {
    validate_repository_name(&repo)?;
    validate_snapshot_name(&snapshot, false)?;
    validate_preview_query(&query)?;
    let (client, auth) = es_context(&creds)?;
    let (indices, cluster) = tokio::try_join!(
        async {
            fetch_snapshot_indices(&client, &auth, &repo, &snapshot)
                .await
                .map_err(ApiErr::from)
        },
        super::load_snapshot(&state, &creds)
    )?;
    // Matching, renaming, and the lookup of 50,000 existing names are CPU work.
    let preview = tokio::task::spawn_blocking(move || {
        let existing = existing_indices(&cluster.indices);
        preview_restore(&indices, &query, |name| existing.get(name).copied())
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "restore preview task failed");
        ApiErr::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorKind::Internal,
            "internal error while computing the preview",
        )
    })?;
    Ok(Json(preview))
}

// ---- running snapshots and restores ----

pub async fn status(creds: ClusterCreds) -> Result<Json<SnapshotStatusResponse>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    Ok(Json(fetch_status(&client, &auth).await?))
}

pub async fn restores(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Json<RestoresResponse>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let active = state
        .relocation_cache
        .active(&client, &auth, &creds.cluster, &creds.cache_key)
        .await?;
    Ok(Json(restores_from(&active)))
}
