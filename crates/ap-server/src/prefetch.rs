//! Low-priority prefetch requests (`X-Aperio-Prefetch: 1`). The browser loads the screens a user
//! has not opened yet, so that the server cache is warm when they click. The server keeps such a
//! request out of the way of real work:
//!
//! - only the cheap list endpoints of `ALLOWED` are prefetchable, and only with `GET`; everything
//!   else (tasks, hot threads, segments, rates, hot spots, search analysis, force merge advice,
//!   the health check, mappings, the console, ...) is refused with `403`;
//! - a cluster (or the whole server) can turn prefetch off: `403`;
//! - the request is let in only when fewer than half of the cluster's in-flight slots are in use,
//!   else `429` with `Retry-After: 2` and the client backs off. A prefetch request never waits
//!   for a slot, so it cannot delay a user.

use axum::http::{HeaderMap, Method};

use crate::error::ApiErr;
use crate::state::ResolvedCluster;

/// Request header that marks a prefetch request (value `1`).
pub const PREFETCH_HEADER: &str = "x-aperio-prefetch";

/// Seconds the client is told to wait after a `429`.
pub const RETRY_AFTER_SECS: u64 = 2;

/// Prefetchable routes, relative to `/c/{c}`; `*` matches exactly one segment.
const ALLOWED: &[&str] = &[
    "/summary",
    "/indices",
    "/nodes",
    "/aliases",
    "/repositories",
    "/repositories/*/snapshots",
    "/ilm/policies",
    "/data-streams",
    "/templates/*",
    "/cat",
    "/settings/catalog",
];

/// True when the request carries `X-Aperio-Prefetch: 1`.
pub fn is_prefetch(headers: &HeaderMap) -> bool {
    headers
        .get(PREFETCH_HEADER)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "1")
}

/// The part of an API path after `/c/{c}`, without a trailing slash (`/indices`); `None` when
/// the path has no cluster segment.
fn route_of(path: &str) -> Option<String> {
    let after = path.split_once("/c/")?.1;
    let rest = after.split_once('/').map_or("", |(_, rest)| rest);
    Some(format!("/{}", rest.trim_end_matches('/')))
}

fn matches(pattern: &str, route: &str) -> bool {
    let mut p = pattern.split('/');
    let mut r = route.split('/');
    loop {
        match (p.next(), r.next()) {
            (None, None) => return true,
            (Some("*"), Some(seg)) if !seg.is_empty() => {}
            (Some(a), Some(b)) if a == b => {}
            _ => return false,
        }
    }
}

/// True when `path` (the request path) is a prefetchable route.
pub fn is_prefetchable(path: &str) -> bool {
    route_of(path).is_some_and(|route| ALLOWED.iter().any(|p| matches(p, &route)))
}

/// `Some(refusal)` when this prefetch request must not run: not an allowed route or method, prefetch
/// turned off for the cluster, or the cluster busy. `None` for a request without the header
/// and for a prefetch request that may go ahead.
pub fn gate(
    headers: &HeaderMap,
    method: &Method,
    path: &str,
    target: Option<&ResolvedCluster>,
) -> Option<ApiErr> {
    if !is_prefetch(headers) {
        return None;
    }
    if method != Method::GET || !is_prefetchable(path) {
        return Some(ApiErr::forbidden(
            "this endpoint is not prefetched: it is heavy or on demand only, so the request \
             was refused (X-Aperio-Prefetch is for the cheap list endpoints)",
        ));
    }
    let target = target?;
    if !target.prefetch {
        return Some(ApiErr::forbidden(
            "prefetch is turned off for this cluster (ui.prefetch or clusters[].prefetch)",
        ));
    }
    if !target.client.has_room_for_prefetch() {
        return Some(ApiErr::too_many_requests(
            "the cluster is busy; retry the prefetch later",
            RETRY_AFTER_SECS,
        ));
    }
    None
}
