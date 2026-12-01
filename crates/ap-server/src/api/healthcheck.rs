//! The cluster health check page: `GET /c/{c}/healthcheck`. Read-only; the run is cached for a
//! few seconds per (cluster, user) and every check is isolated (see `ap_es::healthcheck`).

use std::sync::Arc;

use ap_es::healthcheck::Inputs;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};

use super::detail::es_context;
use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::state::AppState;

/// `GET /c/{c}/healthcheck`: the list of check results with the counts per status.
pub async fn health_check(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let snapshot = load_snapshot(&state, &creds).await?;
    let run = state
        .health_check
        .run(Inputs {
            client: &client,
            auth: &auth,
            cluster: &creds.cluster,
            user_key: &creds.cache_key,
            snapshot,
            ops: &state.ops_insight,
            relocation: &state.relocation_cache,
            ilm: &state.ilm_cache,
            streams: &state.data_stream_cache,
            config: &state.config.health_check,
        })
        .await?;
    let mut response = Json(&*run).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    Ok(response)
}
