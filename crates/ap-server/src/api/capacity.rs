//! The Capacity planner (ARCHITECTURE 5.29): three analysis POSTs, the estimate of a move of
//! indices between tiers, the ILM what-if, and the policy switch. Nothing is changed in the cluster. Everything runs
//! under the caller's own cluster account; the heavy loops over the snapshot run on the blocking
//! pool and the answers are small.

use std::sync::Arc;

use ap_api::{
    CapacityIlmRequest, CapacityIlmResult, CapacityMoveRequest, CapacityMoveResult,
    CapacitySwitchRequest, CapacitySwitchResult,
};
use ap_es::capacity::{
    CapacityError, IlmQuery, MoveQuery, PaceInput, SettingsPace, SwitchQuery, observed_samples,
    pace_from_settings, plan_ilm, plan_move, plan_switch,
};
use ap_es::datastreams::fetch_table;
use ap_es::error::EsError;
use ap_es::ilm::{ExplainFetch, fetch_explain, fetch_policies};
use ap_es::now_ms;
use axum::Json;
use axum::extract::State;

use super::detail::es_context;
use super::load_snapshot;
use crate::cluster_auth::ClusterCreds;
use crate::error::ApiErr;
use crate::extract::ApiJson;
use crate::state::AppState;

/// Body limit of both routes.
pub const BODY_LIMIT: usize = 64 * 1024;

fn api_err(e: CapacityError) -> ApiErr {
    match e {
        CapacityError::BadRequest(m) => ApiErr::bad_request(m),
        CapacityError::NotFound(m) => ApiErr::not_found(m),
    }
}

/// A refusal of a source the request needs becomes a 403 that says what it was for; any other
/// failure keeps its own answer.
fn needs(source: &str, error: EsError) -> ApiErr {
    match error.refusal(300) {
        Some((_, reason)) => ApiErr::forbidden(format!(
            "this request needs to read {source}, and the account is not allowed to: {reason}"
        )),
        None => ApiErr::from(error),
    }
}

fn blocking<T>(r: Result<T, tokio::task::JoinError>) -> Result<T, ApiErr> {
    r.map_err(|e| {
        tracing::error!(error = %e, "capacity task failed");
        ApiErr::internal("internal error in the capacity estimate")
    })
}

pub async fn move_estimate(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<CapacityMoveRequest>,
) -> Result<Json<CapacityMoveResult>, ApiErr> {
    let mut query = MoveQuery::parse(&request).map_err(api_err)?;
    let (client, auth) = es_context(&creds)?;

    if let Some(matcher) = query.data_stream_matcher() {
        let table = state
            .data_stream_cache
            .get(&creds.cluster, &creds.cache_key, || {
                fetch_table(&client, &auth)
            })
            .await
            .map_err(|e| needs("the data streams (_data_stream)", e))?;
        query.set_data_stream_indices(table.backing_of_streams(|n| matcher.is_match(n)));
    }
    if let Some(matcher) = query.ilm_policy_matcher() {
        let fetch = ExplainFetch {
            pattern: "*".to_owned(),
            only_managed: true,
            only_errors: false,
        };
        let key = format!("{}\u{1}{}", creds.cache_key, fetch.key());
        let table = state
            .ilm_cache
            .explain
            .get(&creds.cluster, &key, || {
                fetch_explain(&client, &auth, &fetch)
            })
            .await
            .map_err(|e| needs("the ILM explain of the indices (_ilm/explain)", e))?;
        query.set_ilm_indices(table.indices_of_policies(|p| matcher.is_match(p)));
    }

    // The speed of the recoveries running now and the limits; either failing only weakens the
    // estimate.
    let want_observed = query.manual_speed().is_none();
    let want_settings = query.manual_speed().is_none() || query.concurrent().is_none();
    let (snapshot, active, settings, watermarks) = tokio::join!(
        load_snapshot(&state, &creds),
        async {
            if want_observed {
                state
                    .relocation_cache
                    .active(&client, &auth, &creds.cluster, &creds.cache_key)
                    .await
                    .ok()
            } else {
                None
            }
        },
        async {
            if want_settings {
                state
                    .relocation_cache
                    .settings(&client, &auth, &creds.cluster, &creds.cache_key)
                    .await
                    .ok()
            } else {
                None
            }
        },
        state
            .relocation_cache
            .watermarks(&client, &auth, &creds.cluster, &creds.cache_key),
    );
    let snapshot = snapshot?;
    let pace = PaceInput {
        watermarks: Some((*watermarks).clone()),
        samples: active
            .map(|a| observed_samples(&a.rows))
            .unwrap_or_default(),
        settings: settings.map(|s| -> SettingsPace { pace_from_settings(&s) }),
    };
    let now = now_ms();
    let result = blocking(
        tokio::task::spawn_blocking(move || plan_move(&snapshot, &query, &pace, now)).await,
    )?;
    ap_debug::note("matched", u64::from(result.matched_indices));
    ap_debug::note("moving", u64::from(result.moving_indices));
    Ok(Json(result))
}

pub async fn ilm_what_if(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<CapacityIlmRequest>,
) -> Result<Json<CapacityIlmResult>, ApiErr> {
    let query = IlmQuery::parse(&request).map_err(api_err)?;
    let (client, auth) = es_context(&creds)?;
    let policies = state
        .ilm_cache
        .policies
        .get(&creds.cluster, &creds.cache_key, || {
            fetch_policies(&client, &auth)
        })
        .await
        .map_err(|e| needs("the ILM policies (_ilm/policy)", e))?;
    // Refuse an unknown policy before the big reads.
    query.matching(&policies).map_err(api_err)?;
    let fetch = ExplainFetch {
        pattern: "*".to_owned(),
        only_managed: true,
        only_errors: false,
    };
    let key = format!("{}\u{1}{}", creds.cache_key, fetch.key());
    let (explain, snapshot) = tokio::join!(
        state
            .ilm_cache
            .explain
            .get(&creds.cluster, &key, || fetch_explain(
                &client, &auth, &fetch
            )),
        load_snapshot(&state, &creds),
    );
    let explain = explain.map_err(|e| needs("the ILM explain of the indices (_ilm/explain)", e))?;
    let snapshot = snapshot?;
    let now = now_ms();
    let result = blocking(
        tokio::task::spawn_blocking(move || plan_ilm(&snapshot, &policies, &explain, &query, now))
            .await,
    )?
    .map_err(api_err)?;
    ap_debug::note("indices", u64::from(result.indices));
    Ok(Json(result))
}

pub async fn policy_switch(
    State(state): State<Arc<AppState>>,
    creds: ClusterCreds,
    ApiJson(request): ApiJson<CapacitySwitchRequest>,
) -> Result<Json<CapacitySwitchResult>, ApiErr> {
    let mut query = SwitchQuery::parse(&request).map_err(api_err)?;
    let (client, auth) = es_context(&creds)?;
    let policies = state
        .ilm_cache
        .policies
        .get(&creds.cluster, &creds.cache_key, || {
            fetch_policies(&client, &auth)
        })
        .await
        .map_err(|e| needs("the ILM policies (_ilm/policy)", e))?;
    // Refuse an unknown policy and bad ages before the big reads.
    query.check(&policies).map_err(api_err)?;
    if let Some(matcher) = query.data_stream_matcher() {
        let table = state
            .data_stream_cache
            .get(&creds.cluster, &creds.cache_key, || {
                fetch_table(&client, &auth)
            })
            .await
            .map_err(|e| needs("the data streams (_data_stream)", e))?;
        let names = table.backing_of_streams(|n| matcher.is_match(n));
        query.set_data_stream_indices(names);
    }
    let fetch = ExplainFetch {
        pattern: "*".to_owned(),
        only_managed: true,
        only_errors: false,
    };
    let key = format!("{}\u{1}{}", creds.cache_key, fetch.key());
    let (explain, snapshot) = tokio::join!(
        state
            .ilm_cache
            .explain
            .get(&creds.cluster, &key, || fetch_explain(
                &client, &auth, &fetch
            )),
        load_snapshot(&state, &creds),
    );
    let explain = explain.map_err(|e| needs("the ILM explain of the indices (_ilm/explain)", e))?;
    let snapshot = snapshot?;
    let now = now_ms();
    let result = blocking(
        tokio::task::spawn_blocking(move || {
            plan_switch(&snapshot, &policies, &explain, &query, now)
        })
        .await,
    )?
    .map_err(api_err)?;
    ap_debug::note("selected", u64::from(result.selected));
    Ok(Json(result))
}
