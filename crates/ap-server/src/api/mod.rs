//! The JSON API under `{base_path}/api` (ARCHITECTURE chapter 5).

use std::sync::Arc;

use ap_es::{ClusterSnapshot, etag, etag_matches};
use axum::Json;
use axum::Router;
use axum::extract::DefaultBodyLimit;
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

pub mod auth;
pub mod capabilities;
pub mod cat;
pub mod cluster_session;
pub mod clusters;
pub mod detail;
pub mod events;
pub mod grid;
pub mod node_detail;
pub mod ops;
pub mod settings;
pub mod summary;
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
    // Every route of a cluster goes through `cluster_layer`: it reads the cluster's credentials
    // cookie and answers Elasticsearch's own 401 as `cluster_unauthenticated` where that applies.
    let cluster_routes = Router::new()
        .route("/c/{c}/summary", get(summary::summary))
        .route("/c/{c}/capabilities", get(capabilities::cluster))
        .route("/c/{c}/capabilities/indices", get(capabilities::indices))
        .route("/c/{c}/indices", get(windows::indices))
        .route("/c/{c}/nodes", get(windows::nodes))
        .route("/c/{c}/grid", get(grid::grid))
        .route("/c/{c}/overview", get(grid::overview))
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
        .route("/c/{c}/nodes/{name}", get(node_detail::node_detail))
        .route(
            "/c/{c}/indices/{name}/settings",
            put(detail::put_settings).layer(DefaultBodyLimit::max(SETTINGS_BODY_LIMIT)),
        )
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
            "/c/{c}/session",
            get(cluster_session::current)
                .post(cluster_session::sign_in)
                .delete(cluster_session::sign_out)
                .layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route_layer(from_fn_with_state(state.clone(), cluster_layer));

    Router::new()
        .route("/healthz", get(healthz))
        .route(
            "/auth/login",
            post(auth::login).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        )
        .route("/auth/logout", post(auth::logout))
        .route("/auth/me", get(auth::me))
        .route("/clusters", get(clusters::list))
        .route(
            "/connect",
            post(clusters::connect).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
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
    let not_modified = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| etag_matches(v, &tag));
    let mut response = if not_modified {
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
