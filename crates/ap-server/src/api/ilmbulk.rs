//! The bulk ILM policy change (ARCHITECTURE 5.22): the impact preview, the streamed write, and
//! the plan of a template edit. The preview and the write resolve the target the same way, against
//! the cached tables, so the numbers the user confirmed are the numbers that are written (the
//! write answers 409 when the selection changed in between). The write is the bulk operation
//! machinery of `indices/ops` (batches, bisection, per-index results, NDJSON progress).
//!
//! Everything runs under the caller's own cluster account. Index names and policy names are never
//! logged, only counts.

use std::sync::Arc;

use ap_api::{
    ErrorKind, IlmBulkPreview, IlmBulkRequest, IlmTemplatePlan, IlmTemplatePlanRequest, OpEvent,
};
use ap_es::datastreams::fetch_table;
use ap_es::error::EsError;
use ap_es::ilm::{ExplainFetch, fetch_explain, fetch_policies};
use ap_es::ilmbulk::{BulkError, Plan, Tables, plan};
use ap_es::ilmtemplate::{TemplatePlanError, plan_template};
use ap_es::now_ms;
use ap_es::ops;
use ap_es::templates::fetch_tables;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use tokio::sync::mpsc;

use super::detail::es_context;
use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiJson;
use crate::state::AppState;

/// Body limit: up to 1000 index names plus the envelope.
pub const BODY_LIMIT: usize = 512 * 1024;

fn bulk_err(e: BulkError) -> ApiErr {
    match e {
        BulkError::BadRequest(m) => ApiErr::bad_request(m),
        BulkError::NotFound(m) => ApiErr::not_found(m),
    }
}

fn needs(source: &str, error: EsError) -> ApiErr {
    match error.refusal(300) {
        Some((_, reason)) => ApiErr::forbidden(format!(
            "this request needs to read {source}, and the account is not allowed to: {reason}"
        )),
        None => ApiErr::from(error),
    }
}

/// Reads the four cached tables and plans the change on the blocking pool.
async fn make_plan(
    state: &AppState,
    creds: &ClusterCreds,
    request: IlmBulkRequest,
) -> Result<Plan, ApiErr> {
    let (client, auth) = es_context(creds)?;
    let fetch = ExplainFetch {
        pattern: "*".to_owned(),
        only_managed: false,
        only_errors: false,
    };
    let key = format!("{}\u{1}{}", creds.cache_key, fetch.key());
    let (policies, explain, snapshot, streams) = tokio::join!(
        state
            .ilm_cache
            .policies
            .get(&creds.cluster, &creds.cache_key, || fetch_policies(
                &client, &auth
            )),
        state
            .ilm_cache
            .explain
            .get(&creds.cluster, &key, || fetch_explain(
                &client, &auth, &fetch
            )),
        load_snapshot(state, creds),
        state
            .data_stream_cache
            .get(&creds.cluster, &creds.cache_key, || fetch_table(
                &client, &auth
            )),
    );
    let policies = policies.map_err(|e| needs("the ILM policies (_ilm/policy)", e))?;
    let explain = explain.map_err(|e| needs("the ILM explain of the indices (_ilm/explain)", e))?;
    let snapshot = snapshot?;
    let streams = streams.map_err(|e| needs("the data streams (_data_stream)", e))?;
    let now = now_ms();
    tokio::task::spawn_blocking(move || {
        plan(
            &Tables {
                snapshot: &snapshot,
                explain: &explain,
                policies: &policies,
                streams: &streams,
            },
            &request,
            now,
        )
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "ilm bulk plan task failed");
        ApiErr::internal("internal error while planning the change")
    })?
    .map_err(bulk_err)
}

/// `POST ilm/bulk/preview`: what the change would do. Writes nothing.
pub async fn preview(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<IlmBulkRequest>,
) -> Result<Json<IlmBulkPreview>, ApiErr> {
    let plan = make_plan(&state, &creds, request).await?;
    ap_debug::note("matched", u64::from(plan.preview.matched));
    ap_debug::note("to_change", u64::from(plan.preview.to_change));
    Ok(Json(plan.preview))
}

/// `POST ilm/bulk/apply`: resolves the target again, checks it against what the user confirmed
/// (`expected_count`, `confirm_wide`), and streams the result of the run as NDJSON. A refusal
/// is a normal JSON error and nothing was written.
pub async fn apply(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<IlmBulkRequest>,
) -> Result<Response, ApiErr> {
    let Some(expected) = request.expected_count else {
        return Err(ApiErr::bad_request(
            "expected_count is required: send the to_change of the preview",
        ));
    };
    let confirm_wide = request.confirm_wide;
    let plan = make_plan(&state, &creds, request).await?;
    let count = plan.preview.to_change;
    if count != expected {
        return Err(ApiErr::new(
            StatusCode::CONFLICT,
            ErrorKind::Conflict,
            format!(
                "the selection resolves to {count} indices to change now, not the expected {expected}; nothing was changed"
            ),
        ));
    }
    if count == 0 {
        return Err(ApiErr::bad_request("there is nothing to change"));
    }
    if plan.preview.wide && !confirm_wide {
        return Err(ApiErr::bad_request(format!(
            "a change of more than {} indices needs the explicit wide-change confirmation (confirm_wide)",
            plan.preview.wide_threshold
        )));
    }
    let (client, auth) = es_context(&creds)?;
    tracing::info!(
        count,
        mode = plan.preview.mode.as_str(),
        "bulk ILM change started"
    );
    let (tx, rx) = mpsc::channel::<OpEvent>(32);
    let task_state = Arc::clone(&state);
    let stop = state.shutdown_rx();
    let (action, names) = (plan.action, plan.names);
    tokio::spawn(async move {
        ops::run_until(client, auth, action, names, tx, stop).await;
        task_state.caches.invalidate_cluster(&creds.cluster);
        task_state.ilm_cache.invalidate_cluster(&creds.cluster);
        task_state
            .data_stream_cache
            .invalidate_cluster(&creds.cluster);
    });
    Ok(super::ops::ndjson_response(rx))
}

/// `POST ilm/bulk/template-plan`: the template that gives new backing indices of a stream their
/// policy, and the edit that points it to another policy. Reads only.
pub async fn template_plan(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<IlmTemplatePlanRequest>,
) -> Result<Json<IlmTemplatePlan>, ApiErr> {
    let (client, auth) = es_context(&creds)?;
    let (tables, streams) = tokio::join!(
        state
            .template_cache
            .get(&creds.cluster, &creds.cache_key, || fetch_tables(
                &client, &auth
            )),
        state
            .data_stream_cache
            .get(&creds.cluster, &creds.cache_key, || fetch_table(
                &client, &auth
            )),
    );
    let tables = tables.map_err(|e| needs("the index templates (_index_template)", e))?;
    let streams = streams.map_err(|e| needs("the data streams (_data_stream)", e))?;
    plan_template(&client, &auth, &tables, &streams, &request)
        .await
        .map(Json)
        .map_err(|e| match e {
            TemplatePlanError::NotFound(m) => ApiErr::not_found(m),
            TemplatePlanError::Es(e) => ApiErr::from(e),
        })
}
