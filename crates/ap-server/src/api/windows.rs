//! `GET /c/{c}/indices` and `GET /c/{c}/nodes`.

use std::sync::Arc;

use ap_api::WindowQuery;
use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::response::Response;

use super::{etagged_json, load_snapshot};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// What the debug layer reports about a window answer (counts only, never a row).
fn note_window(total: u32, matched: u32, rows: usize) {
    ap_debug::note("total", u64::from(total));
    ap_debug::note("matched", u64::from(matched));
    ap_debug::note("rows", rows as u64);
}

pub async fn indices(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<WindowQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let snapshot = load_snapshot(&state, &creds).await?;
    let age = super::snapshot_age(snapshot.taken_at);
    let mut response = etagged_json(&headers, &uri, snapshot.version, || {
        let window = ap_es::indices_window(&snapshot, &query)?;
        note_window(window.total, window.matched, window.rows.len());
        Ok(window)
    })?;
    super::set_data_age(&mut response, age);
    Ok(response)
}

pub async fn nodes(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<WindowQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    // The disk watermarks come from their own cache (one read per minute per user); they never
    // fail the request, a refusal gives the defaults, labeled. Asked first, so that the cache
    // outcome the debug log records for the request is the snapshot's.
    let watermarks = state
        .relocation_cache
        .watermarks(&creds.client, &creds.auth, &creds.cluster, &creds.cache_key)
        .await;
    // The rates of the nodes are read only for `sort=indexing` or `sort=search` (the same cheap
    // `_nodes/stats` read as Rates, shared with it); a refusal gives the name order.
    let (rates, rates_taken_at): (Option<ap_es::NodeRates>, i64) =
        if matches!(query.sort.as_deref(), Some("indexing" | "search")) {
            match state
                .ops_insight
                .rates(&creds.client, &creds.auth, &creds.cluster, &creds.cache_key)
                .await
            {
                Ok(r) => (
                    Some(
                        r.nodes
                            .into_iter()
                            .map(|n| (n.node, (n.indexing_per_s, n.search_per_s)))
                            .collect(),
                    ),
                    r.taken_at,
                ),
                Err(_) => (None, 0),
            }
        } else {
            (None, 0)
        };
    let snapshot = load_snapshot(&state, &creds).await;
    let snapshot = snapshot?;
    // The marks are part of the answer, so a change of the watermarks changes the tag, and so does a
    // new sample of the rates when the order depends on them.
    let tag_version = snapshot.version
        ^ ap_es::watermarks::fingerprint(&watermarks).rotate_left(21)
        ^ (rates_taken_at as u64).rotate_left(42);
    let age = super::snapshot_age(snapshot.taken_at);
    let mut response = etagged_json(&headers, &uri, tag_version, || {
        let window =
            ap_es::nodes_window_rated(&snapshot, &query, Some(&watermarks), rates.as_ref())?;
        note_window(window.total, window.matched, window.rows.len());
        Ok(window)
    })?;
    super::set_data_age(&mut response, age);
    Ok(response)
}
