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
    // The rates are read only when the table shows them (`rates=true`): one shared counter read
    // (single-flight, 2 s). A refusal or a timeout leaves the table without rate columns, it never
    // fails the list.
    let want_rates = query.rates.unwrap_or(false);
    let (snapshot, rates) = tokio::join!(load_snapshot(&state, &creds), async {
        if !want_rates {
            return None;
        }
        match state
            .ops_insight
            .index_table_rates(&creds.client, &creds.auth, &creds.cluster, &creds.cache_key)
            .await
        {
            Ok(r) => Some(Arc::new(r)),
            Err(error) => {
                tracing::debug!(error = %error, "index rates unavailable");
                ap_debug::note("index_rates_failed", 1);
                None
            }
        }
    });
    let snapshot = snapshot?;
    let age = super::snapshot_age(snapshot.taken_at);
    // A new sample of the rates changes the answer, so it changes the tag.
    let version = snapshot.version
        ^ rates
            .as_ref()
            .map_or(0, |r| (r.at_ms as u64).rotate_left(42));
    // Sorting or filtering by a rate walks every index (50,000 name lookups): off the runtime.
    let heavy = rates.is_some() && ap_es::index_window_needs_rates(&query);
    let prepared = if heavy && !super::is_not_modified(&headers, &uri, version) {
        let (snapshot, rates, query) = (Arc::clone(&snapshot), rates.clone(), query.clone());
        let window = tokio::task::spawn_blocking(move || {
            ap_es::indices_window_rated(&snapshot, &query, rates.as_deref())
        })
        .await
        .map_err(|e| ApiErr::internal(format!("index window task failed: {e}")))??;
        Some(window)
    } else {
        None
    };
    let mut response = etagged_json(&headers, &uri, version, || {
        let window = match prepared {
            Some(w) => w,
            None => ap_es::indices_window_rated(&snapshot, &query, rates.as_deref())?,
        };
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
    // The network traffic is read only for the four `net_*` sorts: one `_nodes/stats/transport|http`
    // read, shared with the columns of the screen (single-flight, 2 s). `net=http` picks the client
    // traffic, anything else the node-to-node traffic. A refusal gives the name order.
    let (net_values, net_taken_at): (Option<ap_es::NodeSortValues>, i64) =
        match ap_es::NodeSort::parse(query.sort.as_deref()) {
            Ok(ap_es::NodeSort::Fill) => match state
                .ops_insight
                .node_disk_fill(&creds.client, &creds.auth, &creds.cluster, &creds.cache_key)
                .await
            {
                Ok(r) => (Some(ap_es::nodefill::sort_values(&r)), r.taken_at),
                Err(_) => (None, 0),
            },
            Ok(sort) if ap_es::node_sort_needs_values(sort) => {
                let kind = ap_es::nodenet::NetKind::parse(query.net.as_deref())?;
                match state
                    .ops_insight
                    .node_network(
                        &creds.client,
                        &creds.auth,
                        &creds.cluster,
                        &creds.cache_key,
                        kind,
                    )
                    .await
                {
                    Ok(r) => (Some(ap_es::nodenet::sort_values(&r, sort)), r.taken_at),
                    Err(_) => (None, 0),
                }
            }
            _ => (None, 0),
        };
    let snapshot = load_snapshot(&state, &creds).await;
    let snapshot = snapshot?;
    // The marks are part of the answer, so a change of the watermarks changes the tag, and so does a
    // new sample of the rates or of the traffic when the order depends on them.
    let tag_version = snapshot.version
        ^ ap_es::watermarks::fingerprint(&watermarks).rotate_left(21)
        ^ (rates_taken_at as u64).rotate_left(42)
        ^ (net_taken_at as u64).rotate_left(7);
    let age = super::snapshot_age(snapshot.taken_at);
    let mut response = etagged_json(&headers, &uri, tag_version, || {
        let window = ap_es::nodes_window_sorted(
            &snapshot,
            &query,
            Some(&watermarks),
            rates.as_ref(),
            net_values.as_ref(),
        )?;
        note_window(window.total, window.matched, window.rows.len());
        Ok(window)
    })?;
    super::set_data_age(&mut response, age);
    Ok(response)
}
