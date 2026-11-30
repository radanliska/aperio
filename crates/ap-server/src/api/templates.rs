//! The Templates screen (ARCHITECTURE 5.20): the paged lists of composable, component, and legacy
//! templates, one template with its body, writes and deletes (legacy templates are read-only),
//! and the simulation of a template.
//!
//! Everything runs under the caller's own cluster account. Bodies are never logged: one line per
//! write with the cluster id, the kind, the class of the result, and the duration.

use std::sync::Arc;

use ap_api::{TemplateDetail, TemplateQuery, TemplateSimulation};
use ap_es::templates::{
    Kind, delete_template, fetch_tables, legacy_error, parse_template_body, put_template, simulate,
    template_detail, template_window, validate_template_name,
};
use ap_es::{etag, etag_matches};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::Value;

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// Body limit of the writes and the simulation: as big as the mappings the app reads.
pub const TEMPLATE_BODY_LIMIT: usize = ap_es::detail::MAPPINGS_CAP_BYTES;

#[derive(Deserialize, Default)]
pub struct WriteQuery {
    /// Elasticsearch refuses an existing name (so "create new" cannot overwrite).
    pub create: Option<bool>,
}

fn cluster_label(creds: &ClusterCreds) -> &str {
    if creds.cluster.starts_with("m.") {
        "manual"
    } else {
        creds.cluster.as_str()
    }
}

pub async fn list(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, kind)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<TemplateQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    let kind = Kind::parse(&kind)?;
    let (client, auth) = es_context(&creds)?;
    let fetched = state
        .template_cache
        .get_swr(&creds.cluster, &creds.cache_key, move |bg| async move {
            fetch_tables(&client.scoped(bg), &auth).await
        })
        .await?;
    let (table, age) = (fetched.value, fetched.age);
    if kind == Kind::Legacy
        && let Some(error) = legacy_error(&table)
    {
        return Err(error.into());
    }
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
        Json(template_window(table, kind, query).await?).into_response()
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

pub async fn detail(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, kind, name)): ApiPath<(String, String, String)>,
) -> Result<Json<TemplateDetail>, ApiErr> {
    let kind = Kind::parse(&kind)?;
    validate_template_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    // The users of a component template come from the same cached lists as the list view; a
    // failure to read them must not hide the template itself.
    let used_by = if kind == Kind::Component {
        match state
            .template_cache
            .get(&creds.cluster, &creds.cache_key, || {
                fetch_tables(&client, &auth)
            })
            .await
        {
            Ok(table) => table.used_by(&name),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    Ok(Json(
        template_detail(&client, &auth, kind, &name, used_by).await?,
    ))
}

pub async fn put(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, kind, name)): ApiPath<(String, String, String)>,
    ApiQuery(query): ApiQuery<WriteQuery>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<Value>, ApiErr> {
    let kind = Kind::parse(&kind)?;
    kind.writable()?;
    validate_template_name(&name)?;
    let body = parse_template_body(body)?;
    let (client, auth) = es_context(&creds)?;
    let started = std::time::Instant::now();
    let result = put_template(
        &client,
        &auth,
        kind,
        &name,
        &body,
        query.create.unwrap_or(false),
    )
    .await;
    tracing::info!(
        cluster = cluster_label(&creds),
        kind = kind.as_str(),
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "template write"
    );
    let answer = result?;
    state.template_cache.invalidate_cluster(&creds.cluster);
    Ok(Json(answer))
}

pub async fn delete(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, kind, name)): ApiPath<(String, String, String)>,
) -> Result<Json<Value>, ApiErr> {
    let kind = Kind::parse(&kind)?;
    kind.writable()?;
    validate_template_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    let started = std::time::Instant::now();
    let result = delete_template(&client, &auth, kind, &name).await;
    tracing::info!(
        cluster = cluster_label(&creds),
        kind = kind.as_str(),
        result = if result.is_ok() { "ok" } else { "failed" },
        ms = started.elapsed().as_millis() as u64,
        "template delete"
    );
    let answer = result?;
    state.template_cache.invalidate_cluster(&creds.cluster);
    Ok(Json(answer))
}

#[derive(Deserialize, Default)]
pub struct SimulateQuery {
    /// The stored template the body replaces for this simulation. Needed when editing an
    /// existing template: simulated alone, the body would clash with the stored one (same
    /// patterns, same priority).
    pub name: Option<String>,
}

/// `POST /c/{c}/template-simulate[?name=]`: the template body being edited.
pub async fn simulate_body(
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<SimulateQuery>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<TemplateSimulation>, ApiErr> {
    let body = parse_template_body(body)?;
    if let Some(name) = &query.name {
        validate_template_name(name)?;
    }
    let (client, auth) = es_context(&creds)?;
    Ok(Json(
        simulate(&client, &auth, query.name.as_deref(), Some(&body)).await?,
    ))
}

/// `POST /c/{c}/templates/composable/{name}/simulate`: a stored template.
pub async fn simulate_named(
    creds: ClusterCreds,
    ApiPath((_cluster, kind, name)): ApiPath<(String, String, String)>,
) -> Result<Json<TemplateSimulation>, ApiErr> {
    if Kind::parse(&kind)? != Kind::Composable {
        return Err(ApiErr::bad_request(
            "only composable templates can be simulated",
        ));
    }
    validate_template_name(&name)?;
    let (client, auth) = es_context(&creds)?;
    Ok(Json(simulate(&client, &auth, Some(&name), None).await?))
}
