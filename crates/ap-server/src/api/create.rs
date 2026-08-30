//! The Create index screen (ARCHITECTURE 5.20): `PUT /c/{c}/indices/{name}`,
//! `GET /c/{c}/indices/{name}/definition`, and `GET /c/{c}/index-template-preview`.
//!
//! Everything runs under the caller's own cluster account. Request bodies are never logged: one
//! line per create with the cluster id, the class of the result, and the duration.

use std::sync::Arc;

use ap_api::{CreateIndexAck, IndexDefinition, TemplatePreview, TemplatePreviewQuery};
use ap_es::create::{
    index_definition, parse_create_body, put_index, template_preview, validate_new_index_name,
};
use axum::Json;
use axum::extract::State;
use serde_json::Value;

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// Body limit of the create route: as big as the mappings the app reads (copy from existing).
pub const CREATE_BODY_LIMIT: usize = ap_es::detail::MAPPINGS_CAP_BYTES;

pub async fn create_index(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<CreateIndexAck>, ApiErr> {
    create_named(state, creds, name, body).await
}

/// `PUT /c/{c}/indices/ops`: the literal route of the bulk endpoint shadows `{name}`.
pub async fn create_index_ops(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<CreateIndexAck>, ApiErr> {
    create_named(state, creds, "ops".to_owned(), body).await
}

async fn create_named(
    state: Arc<AppState>,
    creds: ClusterCreds,
    name: String,
    body: Value,
) -> Result<Json<CreateIndexAck>, ApiErr> {
    validate_new_index_name(&name)?;
    let body = parse_create_body(body)?;
    let (client, auth) = es_context(&creds)?;
    let started = std::time::Instant::now();
    let result = put_index(&client, &auth, &name, &body).await;
    let cluster = if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    };
    tracing::info!(
        cluster,
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "create index"
    );
    let ack = result?;
    // The index list and the alias list show the new index at the next read.
    state.caches.invalidate_cluster(&creds.cluster);
    if body.aliases.as_ref().is_some_and(|a| !a.is_empty()) {
        state.alias_cache.invalidate_cluster(&creds.cluster);
    }
    Ok(Json(ack))
}

pub async fn definition(
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
) -> Result<Json<IndexDefinition>, ApiErr> {
    ap_es::detail::validate_index_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(index_definition(&client, &auth, &name).await?))
}

pub async fn preview(
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<TemplatePreviewQuery>,
) -> Result<Json<TemplatePreview>, ApiErr> {
    let name = query.name.unwrap_or_default();
    validate_new_index_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(template_preview(&client, &auth, &name).await?))
}
