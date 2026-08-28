//! `GET /c/{c}/nodes/{name}`: node detail (ARCHITECTURE 5.11).

use ap_api::NodeDetail;
use ap_es::nodestats::{node_info, node_stats, validate_node_name};
use axum::Json;

use super::detail::{ApiPath, es_context, settle, whole_failure};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;

pub async fn node_detail(
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<NodeDetail>, ApiErr> {
    validate_node_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    let (info, stats) = tokio::join!(
        node_info(&client, &auth, &name),
        node_stats(&client, &auth, &name)
    );
    let errors = [info.as_ref().err(), stats.as_ref().err()];
    // Unknown node: both calls say 404 and so does the response. 401 or both failing fails all.
    if let Some(error) = whole_failure(&errors, 2) {
        return Err(error);
    }
    Ok(Json(NodeDetail {
        name,
        info: settle(info).0,
        stats: settle(stats).0,
    }))
}
