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

#[cfg(test)]
mod tests {
    use super::*;
    use ap_api::ClusterAuthMode;
    use ap_config::CredentialCheck;
    use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
    use axum::http::{HeaderValue, StatusCode};
    use axum::response::IntoResponse;

    fn cluster(base: &str, prefetch: bool, max_inflight: usize) -> ResolvedCluster {
        let client = EsClient::new(
            &EsTarget {
                base_url: base.to_owned(),
                insecure: false,
                ca_pem: None,
                client_identity: None,
            },
            ClientOptions {
                max_inflight,
                ..ClientOptions::default()
            },
        )
        .expect("client");
        ResolvedCluster {
            client,
            mode: ClusterAuthMode::Login,
            check: CredentialCheck::default(),
            prefetch,
        }
    }

    fn headers(on: bool) -> HeaderMap {
        let mut h = HeaderMap::new();
        if on {
            h.insert(PREFETCH_HEADER, HeaderValue::from_static("1"));
        }
        h
    }

    #[test]
    fn allowlisted_routes_pass_and_others_are_refused() {
        let c = cluster("http://127.0.0.1:9", true, 4);
        for path in [
            "/api/c/x/indices",
            "/api/c/x/summary",
            "/api/c/x/repositories/r1/snapshots",
            "/api/c/x/templates/index",
        ] {
            assert!(
                gate(&headers(true), &Method::GET, path, Some(&c)).is_none(),
                "{path}"
            );
        }
        for path in [
            "/api/c/x/tasks",
            "/api/c/x/hot-threads",
            "/api/c/x/rates",
            "/api/c/x/healthcheck",
            "/api/c/x/console",
            "/api/c/x/repositories/r1",
        ] {
            let err = gate(&headers(true), &Method::GET, path, Some(&c)).expect(path);
            assert_eq!(err.status(), StatusCode::FORBIDDEN, "{path}");
        }
        let err = gate(&headers(true), &Method::POST, "/api/c/x/indices", Some(&c)).expect("post");
        assert_eq!(err.status(), StatusCode::FORBIDDEN);
        // Without the header nothing is touched, even a heavy route and a busy cluster.
        assert!(gate(&headers(false), &Method::POST, "/api/c/x/tasks", Some(&c)).is_none());
    }

    #[test]
    fn disabled_cluster_is_refused() {
        let c = cluster("http://127.0.0.1:9", false, 4);
        let err = gate(&headers(true), &Method::GET, "/api/c/x/indices", Some(&c)).expect("off");
        assert_eq!(err.status(), StatusCode::FORBIDDEN);
        assert!(gate(&headers(false), &Method::GET, "/api/c/x/indices", Some(&c)).is_none());
    }

    #[tokio::test]
    async fn half_busy_cluster_gets_429_with_retry_after_and_never_waits() {
        // A server that accepts connections and never answers keeps permits in use.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let held = tokio::spawn(async move {
            let mut conns = Vec::new();
            while let Ok((s, _)) = listener.accept().await {
                conns.push(s);
            }
        });
        let c = cluster(&format!("http://{addr}"), true, 4);
        let path = "/api/c/x/indices";
        assert!(gate(&headers(true), &Method::GET, path, Some(&c)).is_none());
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let client = c.client.clone();
            tasks.push(tokio::spawn(async move {
                let _ = client
                    .get_raw(&BasicAuth::new("u", "p"), "/_cat/indices")
                    .await;
            }));
        }
        // Two of four slots in use: half, so no room.
        let mut refused = None;
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            refused = gate(&headers(true), &Method::GET, path, Some(&c));
            if refused.is_some() {
                break;
            }
        }
        let started = std::time::Instant::now();
        let err = refused.expect("429 once half the permits are in use");
        assert!(started.elapsed() < std::time::Duration::from_millis(100));
        assert_eq!(err.status(), StatusCode::TOO_MANY_REQUESTS);
        let response = err.into_response();
        assert_eq!(response.headers().get("retry-after").expect("header"), "2");
        // A request without the header is untouched even now.
        assert!(gate(&headers(false), &Method::GET, path, Some(&c)).is_none());
        for t in tasks {
            t.abort();
        }
        held.abort();
    }
}
