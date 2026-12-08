//! The Allocation screen (ARCHITECTURE 5.41): `GET /c/{c}/allocation-problems`. Read-only.

use std::sync::Arc;

use ap_api::{AllocationQuery, AllocationResponse, PlannedReasonsQuery, PlannedReasonsResponse};
use ap_es::EsError;
use ap_es::allocation::{ParsedQuery, parse_moves, planned_reasons as explain_planned, window};
use axum::Json;
use axum::extract::State;

use super::detail::es_context;
use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// `GET /c/{c}/allocation-problems?index=&node=&sort=&dir=&offset=&limit=&pick_index=&pick_shard=&pick_primary=`:
/// the unassigned shards and the ones the master wants elsewhere, filtered, sorted, and paged on
/// the server; the shards of the page (at most 30) are explained.
pub async fn problems(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<AllocationQuery>,
) -> Result<Json<AllocationResponse>, ApiErr> {
    // 400 before anything is fetched.
    let parsed = ParsedQuery::parse(&query)?;
    let (client, auth) = es_context(&creds)?;
    let snapshot = load_snapshot(&state, &creds).await?;
    // The desired balance shares its cache with the Relocating tab. A refusal or a missing API is
    // an answer (`available: false`); only a rejected account fails the request, any other
    // failure just leaves the "wants to move" shards out.
    let planned = match state
        .relocation_cache
        .planned(
            &client,
            &auth,
            &creds.cluster,
            &creds.cache_key,
            std::future::ready(Some(Arc::clone(&snapshot))),
        )
        .await
    {
        Ok(p) => Some(p),
        Err(e @ EsError::Unauthorized(_)) => return Err(e.into()),
        Err(e) => {
            tracing::debug!(error = %e, "no desired balance for the allocation screen");
            None
        }
    };
    let answer = window(
        &client,
        &auth,
        &state.allocation_cache,
        &creds.cluster,
        &creds.cache_key,
        snapshot,
        planned,
        parsed,
    )
    .await?;
    Ok(Json(answer))
}

/// `GET /c/{c}/relocations/planned-reasons?moves=index:shard:p|r,...`: why the planned moves of
/// the visible window have not started (at most 30 explain calls, 6 at a time, cached for 10 s,
/// shared with the Allocation screen). Best effort: a refused or failed explain is in the answer,
/// never a failure of the request.
pub async fn planned_reasons(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<PlannedReasonsQuery>,
) -> Result<Json<PlannedReasonsResponse>, ApiErr> {
    let moves = parse_moves(&query)?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(
        explain_planned(
            &client,
            &auth,
            &state.allocation_cache,
            &creds.cluster,
            &creds.cache_key,
            &moves,
        )
        .await,
    ))
}
