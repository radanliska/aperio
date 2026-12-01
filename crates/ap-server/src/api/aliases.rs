//! The Aliases screen (ARCHITECTURE 5.18): `GET /c/{c}/aliases` (the paged list),
//! `POST /c/{c}/aliases` (one atomic `POST _aliases`), and
//! `GET /c/{c}/indices/{name}/aliases` (the aliases of one index, with their filters).
//!
//! Everything runs under the caller's own cluster account. Action bodies are never logged: one
//! line per write with the cluster id, the number of actions, the class of the result, and the
//! duration.

use std::sync::Arc;

use ap_api::{AliasQuery, IndexAliases, IndexAliasesQuery};
use ap_es::aliases::{
    alias_window, fetch_table, index_aliases, parse_actions, post_actions, validate_name,
};
use ap_es::detail::validate_index_name;
use ap_es::{etag, etag_matches};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// Body limit of the write: 100 actions, each possibly with a filter.
pub const ACTIONS_BODY_LIMIT: usize = 4 * 1024 * 1024;

pub async fn list(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<AliasQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let fetched = state
        .alias_cache
        .get_swr(&creds.cluster, &creds.cache_key, move |bg| async move {
            fetch_table(&client.scoped(bg), &auth).await
        })
        .await?;
    let (table, age) = (fetched.value, fetched.age);
    let version = u64::try_from(table.taken_at).unwrap_or(0);
    let tag = etag(
        version,
        &format!("{}?{}", uri.path(), uri.query().unwrap_or("")),
    );
    let not_modified = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag));
    let mut response = if not_modified {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Json(alias_window(table, query).await?).into_response()
    };
    super::set_data_age(&mut response, age);
    let out = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&tag) {
        out.insert(header::ETAG, value);
    }
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    Ok(response)
}

pub async fn of_index(
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<IndexAliasesQuery>,
) -> Result<Json<IndexAliases>, ApiErr> {
    validate_index_name(&name)?;
    if let Some(alias) = &query.alias {
        validate_name("alias name", alias, false, false)?;
    }
    let (client, auth) = es_context(&creds)?;
    Ok(Json(
        index_aliases(&client, &auth, &name, query.alias.as_deref()).await?,
    ))
}

pub async fn write(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, ApiErr> {
    let request = parse_actions(body)?;
    let (client, auth) = es_context(&creds)?;
    let started = std::time::Instant::now();
    let result = post_actions(&client, &auth, &request).await;
    let cluster = if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    };
    tracing::info!(
        cluster,
        actions = request.actions.len(),
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "alias actions"
    );
    let answer = result?;
    // The alias list shows the change at the next read.
    state.alias_cache.invalidate_cluster(&creds.cluster);
    Ok(Json(answer))
}
