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
    etagged_json(&headers, &uri, snapshot.version, || {
        let window = ap_es::indices_window(&snapshot, &query)?;
        note_window(window.total, window.matched, window.rows.len());
        Ok(window)
    })
}

pub async fn nodes(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<WindowQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let snapshot = load_snapshot(&state, &creds).await?;
    etagged_json(&headers, &uri, snapshot.version, || {
        let window = ap_es::nodes_window(&snapshot, &query)?;
        note_window(window.total, window.matched, window.rows.len());
        Ok(window)
    })
}
