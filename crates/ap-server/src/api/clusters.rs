//! `GET /clusters` and `POST /connect`.

use std::sync::Arc;

use ap_api::{ClusterInfo, ClustersResponse, ConnectRequest, ConnectResponse, SafeguardFlags};
use axum::Json;
use axum::extract::State;

use crate::error::ApiErr;
use crate::extract::{ApiJson, AppGate};
use crate::state::AppState;
use crate::token::PREFIX;

/// The predefined clusters with their credentials mode. Needs the application session when the
/// server has an application login. Whether the caller is signed in to a `basic` cluster is not
/// reported: the cluster's cookie is scoped to that cluster's own routes, so this route never
/// receives it (see `GET /c/{c}/session`).
pub async fn list(
    _gate: AppGate,
    State(state): State<Arc<AppState>>,
) -> Result<Json<ClustersResponse>, ApiErr> {
    let safeguards = &state.config.safeguards;
    let mut clusters = Vec::with_capacity(state.config.clusters.len());
    for cluster in &state.config.clusters {
        clusters.push(ClusterInfo {
            id: cluster.id.clone(),
            name: cluster.name.clone(),
            insecure: cluster.insecure,
            auth: state.resolve_target(&cluster.id)?.mode,
        });
    }
    Ok(Json(ClustersResponse {
        clusters,
        safeguards: SafeguardFlags {
            allow_custom_urls: safeguards.allow_custom_urls,
            allow_insecure: safeguards.allow_insecure,
            ca_bundles: state.ca_bundle_names(),
        },
        login_required: state.login_required(),
    }))
}

pub async fn connect(
    _gate: AppGate,
    State(state): State<Arc<AppState>>,
    ApiJson(request): ApiJson<ConnectRequest>,
) -> Result<Json<ConnectResponse>, ApiErr> {
    let payload = state.check_manual_target_with(
        &request.url,
        request.insecure,
        request.ca_bundle.as_deref(),
        request.auth,
        request.auth_check.unwrap_or_default(),
    )?;
    Ok(Json(ConnectResponse {
        cluster: format!("{PREFIX}{}", state.tokens.sign(&payload)),
        auth: payload.auth,
    }))
}
