//! `GET /c/{c}/summary`.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::response::Response;

use super::{etagged_json, load_snapshot};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::state::AppState;

pub async fn summary(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let snapshot = load_snapshot(&state, &creds).await?;
    etagged_json(&headers, &uri, snapshot.version, || {
        Ok(ap_es::summary(&snapshot, state.refresh_interval_ms))
    })
}
