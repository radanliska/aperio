//! aperio server: wires the libraries (`ap-config`, `ap-auth`, `ap-es`) into an axum app.
//!
//! `main.rs` only parses the command line and starts the server; the router, the state, and
//! all handlers live here so integration tests can drive them without a socket.

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderMap, Method, Uri};
use axum::middleware::from_fn_with_state;
use axum::response::Redirect;
use axum::routing::get;
use tower_http::compression::predicate::{NotForContentType, Predicate};
use tower_http::compression::{CompressionLayer, DefaultPredicate};
use tower_http::trace::TraceLayer;

pub mod allowlist;
pub mod api;
pub mod cluster_auth;
pub mod debug;
pub mod devauth;
pub mod edge;
pub mod error;
pub mod extract;
pub mod headers;
pub mod middleware;
pub mod prefetch;
pub mod probelimit;
pub mod secret;
pub mod serve;
pub mod state;
pub mod static_files;
pub mod throttle;
pub mod tls;
pub mod token;

pub use state::{AppState, StartupError, StateOptions};

/// The whole app under `server.base_path` (e.g. `/` or `/aperio/`): probes, the API, and
/// the embedded frontend.
pub fn router(state: Arc<AppState>) -> Router {
    let prefix = state
        .config
        .server
        .base_path
        .trim_end_matches('/')
        .to_owned();
    let edge = Arc::new(state.edge.clone());
    let api = api::router(state);
    let mut app = Router::new()
        .route(&format!("{prefix}/healthz"), get(api::healthz))
        .nest(&format!("{prefix}/api"), api);
    if !prefix.is_empty() {
        let target = format!("{prefix}/");
        app = app.route(
            &prefix,
            get(move || {
                let target = target.clone();
                async move { Redirect::permanent(&target) }
            }),
        );
    }
    // Tracing logs method, path, and status only: never headers or bodies (credentials travel
    // in both) and never the query string.
    app.fallback(move |method: Method, headers: HeaderMap, uri: Uri| {
        let prefix = prefix.clone();
        async move { static_files::static_file(&prefix, &method, &headers, &uri) }
    })
    // SSE is excluded by the default predicate; NDJSON progress lines must not be held back by
    // the compressor's buffer either.
    .layer(CompressionLayer::new().compress_when(
        DefaultPredicate::new().and(NotForContentType::const_new("application/x-ndjson")),
    ))
    // The span names the method and the path with connection tokens masked, never the query
    // string (search text, names) or any header. It keeps tower-http's target, so the default
    // filter (`tower_http=warn`) hides it exactly as before.
    .layer(
        TraceLayer::new_for_http().make_span_with(|req: &axum::http::Request<_>| {
            tracing::debug_span!(
                target: "tower_http::trace::make_span",
                "request",
                method = %req.method(),
                path = %ap_debug::redact::text(req.uri().path(), 200)
            )
        }),
    )
    // Oversized request targets and header blocks never reach routing.
    .layer(axum::middleware::from_fn(middleware::request_limits))
    // Outermost: security headers on every response, including errors and 404s.
    .layer(from_fn_with_state(edge, headers::security_headers))
}
