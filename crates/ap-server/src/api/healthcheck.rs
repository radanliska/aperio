//! The cluster health check page: `GET /c/{c}/healthcheck`. Read-only; the run is cached for a
//! few seconds per (cluster, user) and every check is isolated (see `ap_es::healthcheck`).

use std::sync::Arc;

use ap_api::DatedStreamsQuery;
use ap_es::datedstreams;
use ap_es::healthcheck::{Inputs, dated_streams_page};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};

use super::detail::es_context;
use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// `GET /c/{c}/healthcheck`: the list of check results with the counts per status.
pub async fn health_check(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
) -> Result<Response, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let snapshot = load_snapshot(&state, &creds).await?;
    let run = state
        .health_check
        .run(Inputs {
            client: &client,
            auth: &auth,
            cluster: &creds.cluster,
            user_key: &creds.cache_key,
            snapshot,
            ops: &state.ops_insight,
            relocation: &state.relocation_cache,
            ilm: &state.ilm_cache,
            streams: &state.data_stream_cache,
            config: &state.config.health_check,
        })
        .await?;
    let mut response = Json(&*run).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    Ok(response)
}

/// `GET /c/{c}/healthcheck/dated-streams`: a window of all groups of dated data streams (see
/// `ap_es::healthcheck::dated_streams_page`). It reads what the check reads, so the same
/// privileges cover it.
pub async fn dated_streams(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiQuery(query): ApiQuery<DatedStreamsQuery>,
) -> Result<Response, ApiErr> {
    if let Some(sort) = query.sort.as_deref().filter(|s| !s.is_empty())
        && !datedstreams::SORT_KEYS.contains(&sort)
    {
        return Err(ApiErr::bad_request(format!(
            "unknown sort key {sort:?}; valid keys: {}",
            datedstreams::SORT_KEYS.join(", ")
        )));
    }
    if let Some(dir) = query.dir.as_deref()
        && dir != "asc"
        && dir != "desc"
    {
        return Err(ApiErr::bad_request("dir must be asc or desc"));
    }
    let (client, auth) = es_context(&creds)?;
    let snapshot = load_snapshot(&state, &creds).await?;
    let page = dated_streams_page(
        &Inputs {
            client: &client,
            auth: &auth,
            cluster: &creds.cluster,
            user_key: &creds.cache_key,
            snapshot,
            ops: &state.ops_insight,
            relocation: &state.relocation_cache,
            ilm: &state.ilm_cache,
            streams: &state.data_stream_cache,
            config: &state.config.health_check,
        },
        &query,
    )
    .await?;
    let Some(page) = page else {
        return Err(ApiErr::bad_request(
            "the index list (_cat/indices) is not readable with this account",
        ));
    };
    let mut response = Json(page).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    Ok(response)
}
