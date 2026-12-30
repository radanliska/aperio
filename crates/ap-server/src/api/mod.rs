//! The JSON API under `{base_path}/api` (ARCHITECTURE chapter 5).

use std::sync::Arc;

use ap_es::{ClusterSnapshot, etag, etag_matches};
use axum::Json;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::handler::Handler;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::Serialize;
use serde_json::json;

use crate::cluster_auth::{ClusterCreds, cluster_layer};
use crate::error::ApiErr;
use crate::middleware;
use crate::state::AppState;

pub mod aliases;
pub mod allocation;
pub mod analysis;
pub mod auth;
pub mod capabilities;
pub mod capacity;
pub mod cat;
pub mod cluster_session;
pub mod clusters;
pub mod connection_test;
pub mod console;
pub mod create;
pub mod datastreams;
pub mod debug;
pub mod detail;
pub mod docs;
pub mod events;
pub mod forcemerge;
pub mod grid;
pub mod healthcheck;
pub mod ilm;
pub mod ilmbulk;
pub mod mappingfields;
pub mod node_detail;
pub mod oidc;
pub mod ops;
pub mod opsinsight;
pub mod progress;
pub mod relocating;
pub mod searchanalysis;
pub mod settings;
pub mod slm;
pub mod snapshots;
pub mod summary;
pub mod templates;
pub mod ui;
pub mod windows;

/// Body limit of the endpoints that take credentials or a URL.
const SMALL_BODY_LIMIT: usize = 8 * 1024;
/// Body limit of `indices/ops`: at most 1000 names of at most 255 bytes, plus the envelope.
const OPS_BODY_LIMIT: usize = 512 * 1024;
/// Body limit of the settings updates (index and cluster).
const SETTINGS_BODY_LIMIT: usize = ap_es::detail::MAX_SETTINGS_BODY;

/// Body limit of the console route: the request body travels as a string inside a JSON object,
/// where escapes (quotes, newlines) make it longer, so the envelope may be twice the body cap.
fn console_body_limit(state: &AppState) -> usize {
    state
        .config
        .console
        .max_request_bytes
        .saturating_mul(2)
        .saturating_add(8 * 1024)
}

pub fn router(state: Arc<AppState>) -> Router {
    // Every route of a cluster goes through `cluster_layer`: it reads the tab's credentials
    // cookie and answers Elasticsearch's own 401 as `cluster_unauthenticated` where that applies.
    let cluster_routes = Router::new()
        .route("/c/{c}/summary", get(summary::summary))
        .route("/c/{c}/capabilities", get(capabilities::cluster))
        .route("/c/{c}/capabilities/indices", get(capabilities::indices))
        .route("/c/{c}/indices", get(windows::indices))
        .route("/c/{c}/nodes", get(windows::nodes))
        .route("/c/{c}/grid", get(grid::grid))
        .route("/c/{c}/overview", get(grid::overview))
        .route("/c/{c}/snapshot/progress", get(grid::snapshot_progress))
        .route("/c/{c}/shards", get(grid::shards))
        .route(
            "/c/{c}/shards/relocate",
            post(ops::relocate).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/allocation",
            get(ops::get_allocation)
                .put(ops::put_allocation)
                .layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route("/c/{c}/events", get(events::events))
        // `ops` also matches the `{name}` route below: keep an index called "ops" readable.
        .route(
            "/c/{c}/indices/ops",
            post(ops::indices_ops)
                .get(ops::index_named_ops)
                .put(create::create_index_ops)
                .layer(DefaultBodyLimit::max(OPS_BODY_LIMIT)),
        )
        .route("/c/{c}/nodes/{name}", get(node_detail::node_detail))
        .route("/c/{c}/nodes/{name}/shards", get(node_detail::node_shards))
        .route(
            "/c/{c}/indices/{name}",
            get(detail::index_detail)
                .put(create::create_index)
                .layer(DefaultBodyLimit::max(create::CREATE_BODY_LIMIT)),
        )
        .route("/c/{c}/indices/{name}/definition", get(create::definition))
        .route("/c/{c}/index-template-preview", get(create::preview))
        .route(
            "/c/{c}/indices/{name}/settings",
            put(detail::put_settings).layer(DefaultBodyLimit::max(SETTINGS_BODY_LIMIT)),
        )
        .route("/c/{c}/healthcheck", get(healthcheck::health_check))
        .route(
            "/c/{c}/healthcheck/dated-streams",
            get(healthcheck::dated_streams),
        )
        .route("/c/{c}/forcemerge/advice", get(forcemerge::advice))
        .route("/c/{c}/forcemerge/ilm", get(forcemerge::ilm))
        .route("/c/{c}/forcemerge/running", get(forcemerge::running))
        .route("/c/{c}/threadpools", get(opsinsight::thread_pools))
        .route("/c/{c}/tasks", get(opsinsight::tasks))
        .route("/c/{c}/tasks/{task_id}/cancel", post(opsinsight::cancel))
        .route("/c/{c}/pending-tasks", get(opsinsight::pending_tasks))
        .route(
            "/c/{c}/indexing-pressure",
            get(opsinsight::indexing_pressure),
        )
        .route("/c/{c}/hot-threads", get(opsinsight::hot_threads))
        .route("/c/{c}/node-network", get(opsinsight::node_network))
        .route("/c/{c}/node-disk-fill", get(opsinsight::node_disk_fill))
        .route("/c/{c}/rates", get(opsinsight::rates))
        .route("/c/{c}/rates/indices", get(opsinsight::index_rates))
        .route(
            "/c/{c}/rates/datastreams",
            get(opsinsight::data_stream_rates),
        )
        .route("/c/{c}/rates/index/{name}", get(opsinsight::index_rate))
        .route("/c/{c}/hotspots/nodes", get(opsinsight::hotspot_nodes))
        .route("/c/{c}/hotspots/shards", get(opsinsight::hotspot_shards))
        .route("/c/{c}/hotspots/skew", get(opsinsight::hotspot_skew))
        .route(
            "/c/{c}/hotspots/placement",
            get(opsinsight::hotspot_placement),
        )
        .route("/c/{c}/searchanalysis/shapes", get(searchanalysis::shapes))
        .route(
            "/c/{c}/searchanalysis/slowlog",
            get(searchanalysis::slowlog),
        )
        .route(
            "/c/{c}/searchanalysis/slowlog-thresholds",
            get(searchanalysis::slowlog_thresholds),
        )
        .route(
            "/c/{c}/searchanalysis/indices",
            get(searchanalysis::indices),
        )
        .route(
            "/c/{c}/searchanalysis/profile",
            post(searchanalysis::profile)
                .layer(DefaultBodyLimit::max(searchanalysis::PROFILE_BODY_LIMIT)),
        )
        .route("/c/{c}/relocations", get(relocating::active))
        .route("/c/{c}/relocations/planned", get(relocating::planned))
        .route("/c/{c}/relocations/settings", get(relocating::settings))
        .route("/c/{c}/relocations/explain", get(relocating::explain))
        .route(
            "/c/{c}/relocations/planned-reasons",
            get(allocation::planned_reasons),
        )
        .route("/c/{c}/allocation-problems", get(allocation::problems))
        .route("/c/{c}/cat", get(cat::list))
        .route("/c/{c}/cat/{api}", get(cat::table))
        .route(
            "/c/{c}/settings",
            get(settings::get_settings)
                .put(settings::put_settings)
                .layer(DefaultBodyLimit::max(SETTINGS_BODY_LIMIT)),
        )
        .route("/c/{c}/settings/catalog", get(settings::get_catalog))
        .route(
            "/c/{c}/console",
            post(console::console).layer(DefaultBodyLimit::max(console_body_limit(&state))),
        )
        .route(
            "/c/{c}/analyze",
            post(analysis::analyze).layer(DefaultBodyLimit::max(analysis::ANALYZE_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/analysis/{index}",
            get(analysis::index_analysis_info),
        )
        .route(
            "/c/{c}/aliases",
            get(aliases::list)
                .post(aliases::write)
                .layer(DefaultBodyLimit::max(aliases::ACTIONS_BODY_LIMIT)),
        )
        .route("/c/{c}/indices/{name}/aliases", get(aliases::of_index))
        .route("/c/{c}/mapping-fields", get(mappingfields::fields))
        .route("/c/{c}/indices/{name}/docs/columns", get(docs::columns))
        .route(
            "/c/{c}/indices/{name}/docs",
            get(docs::window)
                .post(docs::insert.layer(DefaultBodyLimit::max(docs::WRITE_BODY_LIMIT))),
        )
        .route(
            "/c/{c}/indices/{name}/docs/{id}",
            get(docs::detail)
                .put(docs::replace.layer(DefaultBodyLimit::max(docs::WRITE_BODY_LIMIT)))
                .delete(docs::delete.layer(DefaultBodyLimit::max(docs::DELETE_BODY_LIMIT))),
        )
        .route("/c/{c}/repositories", get(snapshots::repositories))
        .route(
            "/c/{c}/repositories/{repo}",
            put(snapshots::put_repo)
                .delete(snapshots::delete_repo)
                .layer(DefaultBodyLimit::max(snapshots::BODY_LIMIT)),
        )
        .route("/c/{c}/repositories/{repo}/verify", post(snapshots::verify))
        .route(
            "/c/{c}/repositories/{repo}/cleanup",
            post(snapshots::cleanup),
        )
        .route("/c/{c}/repositories/{repo}/snapshots", get(snapshots::list))
        .route(
            "/c/{c}/repositories/{repo}/snapshots/_delete",
            post(snapshots::delete).layer(DefaultBodyLimit::max(snapshots::BODY_LIMIT)),
        )
        .route(
            "/c/{c}/repositories/{repo}/snapshots/{snap}",
            get(snapshots::detail)
                .put(snapshots::create)
                .layer(DefaultBodyLimit::max(snapshots::BODY_LIMIT)),
        )
        .route(
            "/c/{c}/repositories/{repo}/snapshots/{snap}/restore",
            post(snapshots::restore).layer(DefaultBodyLimit::max(snapshots::BODY_LIMIT)),
        )
        .route(
            "/c/{c}/repositories/{repo}/snapshots/{snap}/restore-preview",
            get(snapshots::restore_preview),
        )
        .route("/c/{c}/snapshot-status", get(snapshots::status))
        .route("/c/{c}/restores", get(snapshots::restores))
        .route("/c/{c}/slm/status", get(slm::get_status))
        .route("/c/{c}/slm/stats", get(slm::get_stats))
        .route("/c/{c}/slm/start", post(slm::start))
        .route("/c/{c}/slm/stop", post(slm::stop))
        .route("/c/{c}/slm/retention", post(slm::retention))
        .route("/c/{c}/slm/policies", get(slm::policies))
        .route(
            "/c/{c}/slm/policies/{name}",
            get(slm::policy)
                .put(slm::put_policy)
                .delete(slm::delete_policy)
                .layer(DefaultBodyLimit::max(slm::WRITE_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/slm/policies/{name}/execute",
            post(slm::execute).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route("/c/{c}/ilm/status", get(ilm::get_status))
        .route("/c/{c}/ilm/start", post(ilm::start))
        .route("/c/{c}/ilm/stop", post(ilm::stop))
        .route("/c/{c}/ilm/policies", get(ilm::policies))
        .route(
            "/c/{c}/ilm/policies/{name}",
            get(ilm::policy)
                .put(ilm::put_policy)
                .delete(ilm::delete_policy)
                .layer(DefaultBodyLimit::max(ilm::WRITE_BODY_LIMIT)),
        )
        .route("/c/{c}/ilm/indices", get(ilm::indices))
        .route(
            "/c/{c}/ilm/bulk/preview",
            post(ilmbulk::preview).layer(DefaultBodyLimit::max(ilmbulk::BODY_LIMIT)),
        )
        .route(
            "/c/{c}/ilm/bulk/apply",
            post(ilmbulk::apply).layer(DefaultBodyLimit::max(ilmbulk::BODY_LIMIT)),
        )
        .route(
            "/c/{c}/ilm/bulk/template-plan",
            post(ilmbulk::template_plan).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route("/c/{c}/indices/{name}/ilm", get(ilm::of_index))
        .route(
            "/c/{c}/ilm/indices/{name}/retry",
            post(ilm::retry).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/ilm/indices/{name}/move",
            post(ilm::move_step).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/ilm/indices/{name}/remove",
            post(ilm::remove).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/ilm/indices/{name}/assign",
            post(ilm::assign).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/capacity/move",
            post(capacity::move_estimate).layer(DefaultBodyLimit::max(capacity::BODY_LIMIT)),
        )
        .route(
            "/c/{c}/capacity/ilm",
            post(capacity::ilm_what_if).layer(DefaultBodyLimit::max(capacity::BODY_LIMIT)),
        )
        .route(
            "/c/{c}/capacity/switch",
            post(capacity::policy_switch).layer(DefaultBodyLimit::max(capacity::BODY_LIMIT)),
        )
        .route("/c/{c}/data-streams", get(datastreams::list))
        .route(
            "/c/{c}/data-streams/{name}",
            get(datastreams::detail).delete(datastreams::delete),
        )
        .route(
            "/c/{c}/data-streams/{name}/rollover",
            post(datastreams::rollover)
                .layer(DefaultBodyLimit::max(datastreams::ROLLOVER_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/data-streams/{name}/candidates",
            get(datastreams::candidates_of),
        )
        .route(
            "/c/{c}/data-streams/{name}/assign",
            post(datastreams::assign).layer(DefaultBodyLimit::max(datastreams::ASSIGN_BODY_LIMIT)),
        )
        .route("/c/{c}/templates/{kind}", get(templates::list))
        .route(
            "/c/{c}/templates/{kind}/{name}",
            get(templates::detail)
                .put(templates::put)
                .delete(templates::delete)
                .layer(DefaultBodyLimit::max(templates::TEMPLATE_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/templates/{kind}/{name}/simulate",
            post(templates::simulate_named),
        )
        .route(
            "/c/{c}/template-simulate",
            post(templates::simulate_body)
                .layer(DefaultBodyLimit::max(templates::TEMPLATE_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/session",
            get(cluster_session::current)
                .post(cluster_session::sign_in)
                .delete(cluster_session::sign_out)
                .layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route(
            "/c/{c}/session/inherit",
            post(cluster_session::inherit).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route_layer(from_fn_with_state(state.clone(), cluster_layer));

    Router::new()
        .route("/healthz", get(healthz))
        .route("/ui", get(ui::get))
        .route(
            "/auth/login",
            post(auth::login).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route("/auth/logout", post(auth::logout))
        .route("/auth/me", get(auth::me))
        .route("/auth/oidc/login", get(oidc::login))
        .route("/auth/oidc/callback", get(oidc::callback))
        .route("/clusters", get(clusters::list))
        .route(
            "/debug",
            get(debug::get_status)
                .put(debug::put_toggle)
                .layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route("/debug/bundle", get(debug::get_bundle))
        .route(
            "/debug/client",
            post(debug::post_client).layer(DefaultBodyLimit::max(crate::debug::CLIENT_BODY_LIMIT)),
        )
        .route(
            "/connect",
            post(clusters::connect).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route(
            "/connection-test",
            post(connection_test::connection_test).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .merge(cluster_routes)
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        // Last added runs first: debug wraps no_store wraps csrf wraps session_layer.
        .layer(from_fn_with_state(state.clone(), middleware::session_layer))
        .layer(from_fn(middleware::csrf))
        .layer(from_fn(middleware::no_store))
        .layer(from_fn_with_state(state.clone(), crate::debug::layer))
        .with_state(state)
}

/// `GET /healthz` and `GET /api/healthz`.
pub async fn healthz() -> impl IntoResponse {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

async fn not_found() -> ApiErr {
    ApiErr::not_found("no such API endpoint")
}

async fn method_not_allowed() -> ApiErr {
    ApiErr::new(
        StatusCode::METHOD_NOT_ALLOWED,
        ap_api::ErrorKind::BadRequest,
        "method not allowed",
    )
}

/// Response header with the age in whole seconds of the cached data an answer was built from
/// (0 when it was fetched for this request). The browser shows "data from N s ago".
pub const DATA_AGE_HEADER: &str = "x-aperio-data-age";

/// Sets [`DATA_AGE_HEADER`] on `response`.
pub(crate) fn set_data_age(response: &mut Response, age: std::time::Duration) {
    response.headers_mut().insert(
        axum::http::HeaderName::from_static(DATA_AGE_HEADER),
        HeaderValue::from(age.as_secs()),
    );
}

/// Response header with how current the data of an answer is: `fresh`, `refreshing` (an older
/// cached answer while the server refreshes in the background), or `unreachable` (an older cached
/// answer because the last refresh failed). The browser keeps its screen, shows the age, and asks
/// again after `refreshing` (ARCHITECTURE 3.7).
pub const DATA_STATE_HEADER: &str = "x-aperio-data-state";

/// Sets [`DATA_STATE_HEADER`] and [`DATA_AGE_HEADER`] (from `taken_at_ms`) on `response`.
pub(crate) fn set_data_state(
    response: &mut Response,
    state: ap_es::cache::DataState,
    taken_at_ms: i64,
) {
    response.headers_mut().insert(
        axum::http::HeaderName::from_static(DATA_STATE_HEADER),
        HeaderValue::from_static(state.as_str()),
    );
    set_data_age(response, snapshot_age(taken_at_ms));
}

/// Age of a cluster snapshot taken at `taken_at_ms` (unix milliseconds).
fn snapshot_age(taken_at_ms: i64) -> std::time::Duration {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    std::time::Duration::from_millis(u64::try_from(now.saturating_sub(taken_at_ms)).unwrap_or(0))
}

/// The cached snapshot of the request's cluster for the caller, refreshed when stale.
async fn load_snapshot(
    state: &AppState,
    creds: &ClusterCreds,
) -> Result<Arc<ClusterSnapshot>, ApiErr> {
    let cache = state
        .caches
        .get_or_create(&creds.cluster, &creds.cache_key, &creds.client);
    let snapshot = cache.get(&creds.auth).await?;
    ap_debug::note("snapshot_version", snapshot.version);
    Ok(snapshot)
}

/// Like [`load_snapshot`], for the list screens: a snapshot past its interval is answered at once
/// while one background task refreshes it (`cache.max_stale_secs`), with the state to report in
/// [`set_data_state`]. A read waits only when nothing servable is held (the first load, a change
/// made through Aperio, the hard limit).
async fn load_snapshot_swr(
    state: &AppState,
    creds: &ClusterCreds,
) -> Result<(Arc<ClusterSnapshot>, ap_es::cache::DataState), ApiErr> {
    let cache = state
        .caches
        .get_or_create(&creds.cluster, &creds.cache_key, &creds.client);
    let served = cache.get_swr(&creds.auth).await?;
    ap_debug::note("snapshot_version", served.snapshot.version);
    Ok((served.snapshot, served.state))
}

/// True when `If-None-Match` matches the tag of (`version`, this URL).
fn is_not_modified(headers: &HeaderMap, uri: &Uri, version: u64) -> bool {
    let tag = etag(
        version,
        &format!("{}?{}", uri.path(), uri.query().unwrap_or("")),
    );
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag))
}

/// Answers a read with `ETag` handling: 304 without a body when `If-None-Match` matches
/// (the body is not even built), else 200 with the JSON of `build()`.
fn etagged_json<T: Serialize>(
    headers: &HeaderMap,
    uri: &Uri,
    version: u64,
    build: impl FnOnce() -> Result<T, ApiErr>,
) -> Result<Response, ApiErr> {
    let tag = etag(
        version,
        &format!("{}?{}", uri.path(), uri.query().unwrap_or("")),
    );
    let mut response = if is_not_modified(headers, uri, version) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Json(build()?).into_response()
    };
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
