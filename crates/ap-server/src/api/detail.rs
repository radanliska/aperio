//! `GET /c/{c}/indices/{name}` and `PUT /c/{c}/indices/{name}/settings` (ARCHITECTURE 5.7, 5.8).

use std::sync::Arc;

use ap_api::{ApiError, DetailSection, IndexDetail, IndexDetailQuery, IndexSettingsAck};
use ap_es::detail::{
    index_mappings, index_settings, index_stats, is_index_closed, put_index_settings,
    settings_affect_snapshot, validate_flat_settings, validate_index_name,
};
use ap_es::{BasicAuth, EsClient, EsError};
use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// Like `axum::extract::Path`, but a malformed or non-UTF-8 percent-encoding is a 400 envelope.
pub struct ApiPath<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned + Send> FromRequestParts<S> for ApiPath<T> {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiErr> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(v)) => Ok(Self(v)),
            Err(PathRejection::FailedToDeserializePathParams(_)) => {
                Err(ApiErr::bad_request("invalid path parameter encoding"))
            }
            Err(_) => Err(ApiErr::bad_request("invalid path")),
        }
    }
}

/// The client of the request's cluster and the credentials to use with it.
pub fn es_context(creds: &ClusterCreds) -> Result<(EsClient, BasicAuth), ApiErr> {
    Ok((creds.client.clone(), creds.auth.clone()))
}

/// Converts the outcome of one section: the section for the response, and the error (if any) so
/// the caller can decide whether the whole request failed.
pub fn settle<T>(result: Result<T, EsError>) -> (DetailSection<T>, Option<EsError>) {
    match result {
        Ok(data) => (DetailSection::ok(data), None),
        Err(error) => {
            let (_, api): (u16, ApiError) = error.to_api();
            (DetailSection::failed(api), Some(error))
        }
    }
}

/// A 401 anywhere, or every section failing, fails the whole request with that error (status
/// preserved). Otherwise the failures stay inside their sections.
pub fn whole_failure(errors: &[Option<&EsError>], requested: usize) -> Option<ApiErr> {
    if let Some(e) = errors
        .iter()
        .flatten()
        .find(|e| matches!(e, EsError::Unauthorized(_)))
    {
        return Some(ApiErr::from((*e).clone()));
    }
    let failed: Vec<&EsError> = errors.iter().flatten().copied().collect();
    if requested > 0 && failed.len() == requested {
        return Some(ApiErr::from(failed[0].clone()));
    }
    None
}

#[derive(Clone, Copy)]
struct Wanted {
    settings: bool,
    mappings: bool,
    stats: bool,
}

fn parse_sections(raw: Option<&str>) -> Result<Wanted, ApiErr> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Wanted {
            settings: true,
            mappings: true,
            stats: true,
        });
    };
    let mut wanted = Wanted {
        settings: false,
        mappings: false,
        stats: false,
    };
    for token in raw.split(',').map(str::trim) {
        match token {
            "settings" => wanted.settings = true,
            "mappings" => wanted.mappings = true,
            "stats" => wanted.stats = true,
            other => {
                return Err(ApiErr::bad_request(format!(
                    "unknown section {other:?} (use settings, mappings, stats)"
                )));
            }
        }
    }
    Ok(wanted)
}

pub async fn index_detail(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<IndexDetailQuery>,
) -> Result<Json<IndexDetail>, ApiErr> {
    validate_index_name(&name)?;
    let wanted = parse_sections(query.sections.as_deref())?;
    let defaults = query.defaults.unwrap_or(false);
    let (client, auth) = es_context(&creds)?;

    // The sections are independent: fetched concurrently (the client's in-flight cap applies).
    let (settings, mappings, stats, data_stream) = tokio::join!(
        async {
            if wanted.settings {
                Some(index_settings(&client, &auth, &name, defaults).await)
            } else {
                None
            }
        },
        async {
            if wanted.mappings {
                Some(index_mappings(&client, &auth, &name).await)
            } else {
                None
            }
        },
        async {
            if wanted.stats {
                Some(index_stats(&client, &auth, &name).await)
            } else {
                None
            }
        },
        data_stream_of(&state, &creds, &name),
    );

    let mut closed = None;
    let mut errors: Vec<Option<EsError>> = Vec::new();
    fn collect<T>(
        result: Option<Result<T, EsError>>,
        errors: &mut Vec<Option<EsError>>,
    ) -> Option<DetailSection<T>> {
        result.map(|r| {
            let (section, error) = settle(r);
            errors.push(error);
            section
        })
    }
    let settings = collect(settings, &mut errors);
    let mappings = collect(mappings, &mut errors);
    // The stats of a closed index are not an error, just not available.
    let stats = match stats {
        Some(Err(e)) if is_index_closed(&e) => {
            closed = Some(true);
            Some(DetailSection::empty())
        }
        Some(r) => {
            closed = closed.or(Some(false));
            let (section, error) = settle(r);
            errors.push(error);
            Some(section)
        }
        None => None,
    };
    let requested = usize::from(wanted.settings)
        + usize::from(wanted.mappings)
        + usize::from(wanted.stats && closed != Some(true));
    let refs: Vec<Option<&EsError>> = errors.iter().map(Option::as_ref).collect();
    if let Some(error) = whole_failure(&refs, requested) {
        return Err(error);
    }
    Ok(Json(IndexDetail {
        name,
        closed,
        settings,
        mappings,
        stats,
        data_stream,
    }))
}

/// The data stream `name` is a backing index of, from the cached data stream list (an index added
/// to a stream with `_data_stream/_modify` keeps its name, so every index is looked up). Whatever
/// goes wrong (a restricted account, a failed call) leaves it out: the detail never fails because
/// of it.
async fn data_stream_of(state: &AppState, creds: &ClusterCreds, name: &str) -> Option<String> {
    let table = state
        .data_stream_cache
        .get(&creds.cluster, &creds.cache_key, || {
            ap_es::datastreams::fetch_table(&creds.client, &creds.auth)
        })
        .await
        .ok()?;
    table.stream_of(name).map(str::to_owned)
}

/// Pulls the flat settings object out of `{"<key>": {...}}` and rejects any other shape.
pub fn settings_object(body: Value, key: &str) -> Result<serde_json::Map<String, Value>, ApiErr> {
    let Value::Object(mut root) = body else {
        return Err(ApiErr::bad_request("the body must be a JSON object"));
    };
    if let Some(other) = root.keys().find(|k| *k != key) {
        return Err(ApiErr::bad_request(if other == "transient" {
            "transient settings are deprecated and not supported; use persistent".to_owned()
        } else {
            format!("unexpected field {other:?}; the body is {{\"{key}\": {{...}}}}")
        }));
    }
    match root.remove(key) {
        Some(Value::Object(map)) => {
            validate_flat_settings(&map)?;
            Ok(map)
        }
        Some(_) => Err(ApiErr::bad_request(format!("{key:?} must be an object"))),
        None => Err(ApiErr::bad_request(format!("missing {key:?}"))),
    }
}

pub async fn put_settings(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, name)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<Value>,
) -> Result<Json<IndexSettingsAck>, ApiErr> {
    validate_index_name(&name)?;
    let settings = settings_object(body, "settings")?;
    let (client, auth) = es_context(&creds)?;
    let ack = put_index_settings(&client, &auth, &name, &settings).await?;
    // Allocation filters and limits are index settings: the explanations may differ now.
    state.allocation_cache.changed(&creds.cluster);
    if settings_affect_snapshot(settings.keys()) {
        // The list shows replica counts and health: make the next read refetch.
        state.caches.invalidate_cluster(&creds.cluster);
    }
    Ok(Json(ack))
}
