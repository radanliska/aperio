//! The force merge advisor: `GET /c/{c}/forcemerge/advice` (per index, windowed) and
//! `GET /c/{c}/forcemerge/ilm` (per ILM policy). Read-only; the merge itself goes through the
//! operations of the Indices screen.

use std::sync::Arc;

use ap_api::{ForceMergeQuery, RunningMergesQuery};
use ap_es::forcemerge::{Inputs, ParsedQuery, Sources, add_pile_up_findings, build_ilm};
use ap_es::mergewatch::{self, RunningParsed};
use ap_es::snapshot::now_ms;
use ap_es::workprogress::Progress;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::detail::es_context;
use super::load_snapshot;
use super::progress::{self, Shared, Streaming};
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

/// `GET /c/{c}/forcemerge/advice?offset=&limit=&verdict=&q=`: a window of indices with a verdict.
/// Segments are read only for the candidates of the window (see `ap_es::forcemerge`).
pub async fn advice(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    streaming: Streaming,
    ApiQuery(query): ApiQuery<ForceMergeQuery>,
) -> Result<Response, ApiErr> {
    let parsed = ParsedQuery::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let key = streaming.key(&creds.cluster, &creds.cache_key, "forcemerge/advice");
    let task_state = Arc::clone(&state);
    progress::respond(&state, &streaming, key, move |progress| async move {
        let state = task_state;
        progress.indeterminate("Reading the cluster snapshot");
        let snapshot = load_snapshot(&state, &creds).await?;
        let body = state
            .force_merge
            .advice(
                Inputs {
                    client: &client,
                    auth: &auth,
                    cluster: &creds.cluster,
                    user_key: &creds.cache_key,
                    snapshot,
                    sources: Sources {
                        streams: &state.data_stream_cache,
                        aliases: &state.alias_cache,
                        ilm: &state.ilm_cache,
                        ops: &state.ops_insight,
                        relocation: &state.relocation_cache,
                    },
                    config: &state.config.force_merge,
                    progress,
                },
                &parsed,
            )
            .await?;
        Ok(Shared(body))
    })
    .await
}

/// `GET /c/{c}/forcemerge/ilm`: policies with a forcemerge action and what is wrong with them,
/// from the cached policy list.
pub async fn ilm(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let table = state
        .ilm_cache
        .policies
        .get(&creds.cluster, &creds.cache_key, || {
            ap_es::ilm::fetch_policies(&client, &auth)
        })
        .await?;
    let config = state.config.force_merge.clone();
    // The piling-segments finding reads the sampled segments (cached 10 s); when that fails the
    // other findings are still shown.
    let groups = match load_snapshot(&state, &creds).await {
        Ok(snapshot) => state
            .force_merge
            .pile_ups(Inputs {
                client: &client,
                auth: &auth,
                cluster: &creds.cluster,
                user_key: &creds.cache_key,
                snapshot,
                sources: Sources {
                    streams: &state.data_stream_cache,
                    aliases: &state.alias_cache,
                    ilm: &state.ilm_cache,
                    ops: &state.ops_insight,
                    relocation: &state.relocation_cache,
                },
                config: &state.config.force_merge,
                progress: Progress::none(),
            })
            .await
            .ok(),
        Err(_) => None,
    };
    let body = tokio::task::spawn_blocking(move || {
        let mut body = build_ilm(&table, &config, now_ms());
        if let Some(groups) = groups {
            add_pile_up_findings(&mut body, &table, &groups);
        }
        body
    })
    .await
    .map_err(|e| ApiErr::internal(format!("force merge ilm task failed: {e}")))?;
    Ok(private_json(body))
}

/// `GET /c/{c}/forcemerge/running?sort=&dir=&offset=&limit=`: the force merges running now (one
/// row per index) with their phase, segment count, and merges in flight, plus the ones that ended
/// while this user was watching. One task list and one stats call per two seconds per user.
pub async fn running(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<RunningMergesQuery>,
) -> Result<Response, ApiErr> {
    let parsed = RunningParsed::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let observed = state
        .merge_monitor
        .running(&client, &auth, &creds.cluster, &creds.cache_key)
        .await?;
    Ok(private_json(mergewatch::build(&observed, &parsed)))
}
