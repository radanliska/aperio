//! `GET /c/{c}/nodes/{name}` and `GET /c/{c}/nodes/{name}/shards`: node detail (ARCHITECTURE 5.11).

use std::sync::Arc;

use ap_api::{NodeDetail, NodeShardsQuery};
use ap_es::nodestats::{node_info, node_stats, validate_node_name};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::detail::{ApiPath, es_context, settle, whole_failure};
use super::grid::{conditional, note_compute, with_etag};
use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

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

/// `GET /c/{c}/nodes/{name}/shards`: a window of the shards (or the indices) the node holds,
/// cut from the cached snapshot (no Elasticsearch call). Computed and serialized on the blocking
/// pool; a node can hold thousands of shards.
pub async fn node_shards(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<NodeShardsQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    validate_node_name(&name)?;
    let snapshot = load_snapshot(&state, &creds).await?;
    let (tag, fresh) = conditional(&headers, &uri, snapshot.version);
    if fresh {
        return Ok(with_etag(StatusCode::NOT_MODIFIED.into_response(), &tag));
    }
    let timed = ap_debug::on().then(std::time::Instant::now);
    let body = tokio::task::spawn_blocking(move || {
        let answer = ap_es::node_shards(&snapshot, &name, &query)?
            .ok_or_else(|| ApiErr::not_found("no such node in the current snapshot"))?;
        serde_json::to_vec(&answer)
            .map_err(|e| ApiErr::internal(format!("cannot serialize the node shards: {e}")))
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "node shards task failed");
        ApiErr::internal("internal error while listing the shards of the node")
    })??;
    note_compute(timed, body.len());
    let mut response = Response::new(axum::body::Body::from(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok(with_etag(response, &tag))
}
