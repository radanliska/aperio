//! `GET /c/{c}/cat` and `GET /c/{c}/cat/{api}`: the Cat browser (ARCHITECTURE 5.10).

use std::sync::Arc;

use ap_api::{CatApis, CatQuery};
use ap_es::cat::{CAT_APIS, cat_path_with, cat_window};
use ap_es::{etag, etag_matches};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::detail::{ApiPath, es_context};
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

pub async fn list(_creds: ClusterCreds) -> Json<CatApis> {
    Json(CatApis {
        apis: CAT_APIS.iter().map(|a| (*a).to_owned()).collect(),
    })
}

pub async fn table(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiPath((_cluster, api)): ApiPath<(String, String)>,
    ApiQuery(query): ApiQuery<CatQuery>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, ApiErr> {
    // Validates the api name, `h`, and `active_only` before anything else (400, never a request to ES).
    cat_path_with(&api, query.h.as_deref(), query.active_only)?;
    let (client, auth) = es_context(&creds)?;
    let served = state
        .cat_cache
        .get_swr(
            &client,
            &auth,
            &creds.cluster,
            &creds.cache_key,
            &api,
            query.h.as_deref(),
            query.active_only,
        )
        .await?;
    let (table, data_state) = (served.table, served.state);
    let taken_at = table.taken_at;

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
        Json(cat_window(table, api, query).await?).into_response()
    };
    let out = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&tag) {
        out.insert(header::ETAG, value);
    }
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    super::set_data_state(&mut response, data_state, taken_at);
    Ok(response)
}
