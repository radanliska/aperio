//! `GET` and `PUT /c/{c}/settings`: cluster settings (ARCHITECTURE 5.9).

use std::sync::Arc;

use ap_api::{ClusterSettings, ClusterSettingsAck, ClusterSettingsQuery, SettingsCatalogQuery};
use ap_es::detail::{cluster_settings, put_cluster_settings, validate_flat_settings};
use ap_es::{catalog, etag, etag_matches};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};

use super::detail::es_context;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

pub async fn get_settings(
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<ClusterSettingsQuery>,
) -> Result<Json<ClusterSettings>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    Ok(Json(
        cluster_settings(&client, &auth, query.defaults.unwrap_or(false)).await?,
    ))
}

/// The settings of one target (`persistent` or `transient`), when it has any.
type Target = Option<Map<String, Value>>;

/// Splits the body of `PUT /settings` into the persistent and transient objects (flat keys
/// validated). An empty object counts as not sent; at least one must have settings.
fn split_body(body: Value) -> Result<(Target, Target), ApiErr> {
    let Value::Object(mut root) = body else {
        return Err(ApiErr::bad_request("the body must be a JSON object"));
    };
    if let Some(other) = root
        .keys()
        .find(|k| *k != "persistent" && *k != "transient")
    {
        return Err(ApiErr::bad_request(format!(
            "unexpected field {other:?}; the body is {{\"persistent\": {{...}}, \"transient\": {{...}}}} (at least one)"
        )));
    }
    let mut take = |key: &str| -> Result<Option<Map<String, Value>>, ApiErr> {
        match root.remove(key) {
            None => Ok(None),
            Some(Value::Object(map)) if map.is_empty() => Ok(None),
            Some(Value::Object(map)) => {
                validate_flat_settings(&map)?;
                Ok(Some(map))
            }
            Some(_) => Err(ApiErr::bad_request(format!("{key:?} must be an object"))),
        }
    };
    let persistent = take("persistent")?;
    let transient = take("transient")?;
    if persistent.is_none() && transient.is_none() {
        return Err(ApiErr::bad_request(
            "no settings given: send a non-empty \"persistent\" or \"transient\" object",
        ));
    }
    Ok((persistent, transient))
}

pub async fn put_settings(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<ClusterSettingsAck>, ApiErr> {
    let (persistent, transient) = split_body(body)?;
    let (client, auth) = es_context(&creds)?;
    let ack = put_cluster_settings(&client, &auth, persistent.as_ref(), transient.as_ref()).await?;
    // The limits strip of the Relocating tab reads its own cached copy of these settings.
    state.relocation_cache.settings_changed(&creds.cluster);
    state.allocation_cache.changed(&creds.cluster);
    Ok(Json(ack))
}

/// `GET /settings/catalog?major=9`: the dynamic cluster settings the app knows for that
/// Elasticsearch major version. Static data, cacheable (ETag), same for every cluster.
pub async fn get_catalog(
    // Only the login is needed (the data is the same for every cluster).
    _creds: ClusterCreds,
    headers: HeaderMap,
    ApiQuery(query): ApiQuery<SettingsCatalogQuery>,
) -> Result<Response, ApiErr> {
    let served = catalog::for_major(query.major).map_err(|e| {
        tracing::error!(error = e, "the embedded settings catalog is invalid");
        ApiErr::internal("the settings catalog is unavailable")
    })?;
    let tag = etag(served.hash, "");
    let not_modified = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag));
    let mut response = if not_modified {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        (
            [(header::CONTENT_TYPE, "application/json")],
            served.body.clone(),
        )
            .into_response()
    };
    let out = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&tag) {
        out.insert(header::ETAG, value);
    }
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    Ok(response)
}
