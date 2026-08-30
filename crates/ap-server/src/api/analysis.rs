//! `POST /c/{c}/analyze` and `GET /c/{c}/analysis/{index}` (ARCHITECTURE 5.19): the Analysis
//! screen's two calls. Both run under the caller's own cluster account. The text of a request is
//! never logged: one line per request with the cluster id and the duration.

use ap_api::{AnalyzeRequest, AnalyzeResponse, IndexAnalysis};
use ap_es::analysis::{analyze as run_analyze, index_analysis, prepare};
use ap_es::detail::validate_index_name;
use axum::Json;

use crate::api::detail::ApiPath;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiJson;

/// Body limit of `analyze`: 64 KiB of text can grow six-fold as JSON escapes, plus chain
/// definitions and the envelope.
pub const ANALYZE_BODY_LIMIT: usize = 512 * 1024;

/// The cluster name for log lines: manual clusters are not named.
fn cluster_label(creds: &ClusterCreds) -> &str {
    if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    }
}

pub async fn analyze(
    creds: ClusterCreds,
    ApiJson(request): ApiJson<AnalyzeRequest>,
) -> Result<Json<AnalyzeResponse>, ApiErr> {
    let prepared = prepare(&request)?;
    drop(request);
    let started = std::time::Instant::now();
    let result = run_analyze(&creds.client, &creds.auth, prepared).await;
    tracing::info!(
        cluster = cluster_label(&creds),
        ok = result.is_ok(),
        ms = started.elapsed().as_millis() as u64,
        "analyze request"
    );
    Ok(Json(result?))
}

pub async fn index_analysis_info(
    creds: ClusterCreds,
    ApiPath((_cluster, index)): ApiPath<(String, String)>,
) -> Result<Json<IndexAnalysis>, ApiErr> {
    validate_index_name(&index)?;
    Ok(Json(
        index_analysis(&creds.client, &creds.auth, &index).await?,
    ))
}
