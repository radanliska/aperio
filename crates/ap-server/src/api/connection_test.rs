//! `POST /api/connection-test`: the staged connection test (ARCHITECTURE 5.42). It probes a
//! predefined cluster, a `m.<token>` connection, or a typed URL stage by stage (DNS, TCP, TLS,
//! HTTP, account, Elasticsearch identity, a minimal read) and answers one line per stage.
//!
//! It makes the server connect to an address a user typed, so everything the normal connect path
//! enforces is enforced here by the same code: `allow_custom_urls`, the host allowlist and
//! `allow_insecure` through [`AppState::probe_client_for_url`] (which calls
//! `check_manual_target`, the validation of `POST /api/connect`), and the safeguards again for a
//! token through `resolve_target`. Beyond that: redirects are not followed, every stage and the
//! whole test are time capped ([`ap_es::connprobe::Limits`]), at most one test per caller and
//! four in total run at once (429 otherwise), and the body of an answer that is not
//! Elasticsearch's never leaves the server, only its classification.
//!
//! Credentials are optional and used for this one test: they are checked for the same format as a
//! sign-in, counted by the same throttle (keyed by the cluster address and the user name, so the
//! test is no faster way to guess a password than the sign-in), never logged, and never echoed.

use std::sync::Arc;
use std::time::Duration;

use ap_api::{ConnectionTestRequest, ConnectionTestResponse};
use ap_es::BasicAuth;
use ap_es::connprobe::{AccountOutcome, Facts, Limits, run};
use axum::Json;
use axum::extract::State;

use super::cluster_session::{account_format_ok, throttle_key};
use crate::error::ApiErr;
use crate::extract::{ApiJson, MaybeSession, ProbeGate};
use crate::state::AppState;

pub async fn connection_test(
    _gate: ProbeGate,
    MaybeSession(session): MaybeSession,
    State(state): State<Arc<AppState>>,
    ApiJson(request): ApiJson<ConnectionTestRequest>,
) -> Result<Json<ConnectionTestResponse>, ApiErr> {
    let has_session = session.is_some();

    // The account, if one was given: both parts or neither. Empty strings count as not given
    // (a form that was left blank).
    let username = request.username.as_deref().filter(|u| !u.is_empty());
    let password = request.password.as_deref().filter(|p| !p.is_empty());
    let account = match (username, password) {
        (None, None) => None,
        (Some(u), Some(p)) if account_format_ok(u, p) => Some((u, p)),
        _ => return Err(ApiErr::bad_request("invalid username or password format")),
    };

    // The target. Exactly one of `cluster` and `url`.
    let client = match (request.cluster.as_deref(), request.url.as_deref()) {
        (Some(cluster), None) => {
            if request.insecure || request.ca_bundle.is_some() {
                return Err(ApiErr::bad_request(
                    "insecure and ca_bundle only go with a url, not with a cluster",
                ));
            }
            // The rule of the cluster sign-in: a cluster that does not use the application login
            // can be probed before it, a `login` cluster and a hidden list need the session.
            state.check_cluster_gate(cluster, has_session)?;
            state.resolve_target(cluster)?.client
        }
        (None, Some(url)) => {
            // A typed address makes the server connect anywhere the safeguards allow: never
            // for a stranger.
            if state.login_required() && !has_session {
                return Err(ApiErr::unauthorized("authentication required"));
            }
            state.probe_client_for_url(url, request.insecure, request.ca_bundle.as_deref())?
        }
        _ => {
            return Err(ApiErr::bad_request(
                "give either a cluster or a url to test",
            ));
        }
    };

    let caller = session
        .as_ref()
        .map_or("\u{0}anonymous".to_owned(), |s| s.username().to_owned());
    let Some(_slot) = state.probe_limiter.try_acquire(&caller) else {
        return Err(ApiErr::too_many_requests(
            "a connection test is already running, try again in a moment",
            2,
        ));
    };

    // The same throttle as the cluster sign-in, counted before the account is tried.
    let key = account.map(|(u, _)| throttle_key(&client, u));
    if let Some(key) = &key
        && let Err(wait) = state.cluster_throttle.begin(key)
    {
        return Err(ApiErr::too_many_requests(
            "too many failed sign-ins to this cluster, try again later",
            wait.as_secs().max(1),
        ));
    }

    let auth = match account {
        Some((u, p)) => BasicAuth::new(u, p),
        None => BasicAuth::anonymous(),
    };
    let facts = Facts {
        insecure_allowed: state.config.safeguards.allow_insecure,
        client_cert: client.has_client_identity(),
        client_cert_problem: client.client_cert_date_problem(),
    };
    let limits = Limits::default();
    // `run` keeps to its own limits; this is the belt over the braces.
    let result = tokio::time::timeout(
        limits.total + Duration::from_secs(2),
        run(&client, &auth, &facts, &limits),
    )
    .await;

    let Ok(done) = result else {
        if let Some(key) = &key {
            state.cluster_throttle.refund(key);
        }
        return Err(ApiErr::unavailable("the connection test took too long"));
    };
    if let Some(key) = &key {
        match done.account {
            AccountOutcome::Accepted => state.cluster_throttle.succeed(key),
            // A rejected password stays counted; an outage or an answer that says nothing about
            // the account did not test it.
            AccountOutcome::Rejected => {}
            AccountOutcome::NotTested => state.cluster_throttle.refund(key),
        }
    }
    Ok(Json(done.response))
}
