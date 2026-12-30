//! `GET /api/c/{c}/mapping-fields?index=` (ARCHITECTURE 5.17): the flat, bounded field list the
//! REST console completes field names from. Runs under the caller's own account; cached 30 s per
//! (cluster, user, target) and coalesced. Field names are never logged.

use std::sync::Arc;

use ap_api::{MappingFields, MappingFieldsQuery};
use ap_es::mappingfields::{check_target, load_fields};
use axum::Json;
use axum::extract::State;

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

pub async fn fields(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath(_cluster): ApiPath<String>,
    ApiQuery(query): ApiQuery<MappingFieldsQuery>,
) -> Result<Json<MappingFields>, ApiErr> {
    let Some(target) = query.index.as_deref().map(str::trim) else {
        return Err(ApiErr::bad_request("index is required"));
    };
    check_target(target)?;
    let (client, auth) = es_context(&creds)?;
    let key = format!("{}\u{0}{target}", creds.cache_key);
    let answer = state
        .mapping_fields_cache
        .get(&creds.cluster, &key, || async move {
            load_fields(&client, &auth, target).await
        })
        .await?;
    Ok(Json((*answer).clone()))
}
