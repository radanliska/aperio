//! `GET /clusters` and `POST /connect`.

use std::sync::Arc;

use ap_api::{ClusterInfo, ClustersResponse, ConnectRequest, ConnectResponse, SafeguardFlags};
use axum::Json;
use axum::extract::State;

use crate::error::ApiErr;
use crate::extract::{ApiJson, AppGate, MaybeSession};
use crate::state::AppState;
use crate::token::PREFIX;

/// The predefined clusters with their credentials mode. Needs the application session when the
/// server has an application login. Whether the caller is signed in to a `basic` cluster is not
/// reported: signed in is a property of one browser tab and one cluster (the tab cookie), which a
/// list of all clusters cannot express (see `GET /c/{c}/session`).
pub async fn list(
    MaybeSession(session): MaybeSession,
    State(state): State<Arc<AppState>>,
) -> Result<Json<ClustersResponse>, ApiErr> {
    // `[ui] public_cluster_list = false` hides the names until sign-in. By default they are
    // public (names, ids, and modes only; never a URL).
    if state.login_required() && session.is_none() && !state.config.ui.public_cluster_list {
        return Err(ApiErr::unauthorized("authentication required"));
    }
    let signed_in = session.is_some() || !state.login_required();
    let safeguards = &state.config.safeguards;
    let mut clusters = Vec::with_capacity(state.config.clusters.len());
    for cluster in &state.config.clusters {
        clusters.push(ClusterInfo {
            id: cluster.id.clone(),
            name: cluster.name.clone(),
            insecure: cluster.insecure,
            auth: state.resolve_target(&cluster.id)?.mode,
            prefetch: state.config.prefetch_enabled(&cluster.id),
        });
    }
    Ok(Json(ClustersResponse {
        clusters,
        safeguards: SafeguardFlags {
            allow_custom_urls: safeguards.allow_custom_urls,
            allow_insecure: safeguards.allow_insecure,
            // The names of the CA bundles are for the manual connection, which needs a sign-in.
            ca_bundles: if signed_in {
                state.ca_bundle_names()
            } else {
                Vec::new()
            },
        },
        login_required: state.login_required(),
        login_forwards_credentials: state.login_forwards_credentials(),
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
        prefetch: state.config.ui.prefetch,
    }))
}
