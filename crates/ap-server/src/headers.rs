//! Security headers added to every response (ARCHITECTURE 8).
//!
//! The SPA talks only to itself: scripts and styles are external files of the embedded build,
//! the API is same-origin, and there are no frames, workers, or third-party resources, so the
//! policy can be strict (no `'unsafe-inline'`, no `'unsafe-eval'`).

use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;

use crate::edge::{Edge, PeerAddr};

/// The Content-Security-Policy of every response.
///
/// - `script-src 'self'`: only the bundled module script. The Vite build has no inline script.
/// - `style-src 'self'`: only the bundled stylesheet. Svelte sets the few dynamic styles through
///   the CSSOM (`element.style`), which CSP does not restrict, so no `'unsafe-inline'`.
/// - `img-src 'self' data:`: the favicon and small inline SVG/PNG data URIs.
/// - `connect-src 'self'`: `fetch` and `EventSource` to the API only.
/// - `frame-ancestors 'none'`, `base-uri`, `form-action`, `object-src`: no framing, no `<base>`
///   hijack, no form posts elsewhere, no plugins.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; \
style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; \
worker-src 'self'; manifest-src 'self'; object-src 'none'; frame-ancestors 'none'; \
base-uri 'self'; form-action 'self'";

/// Denies powerful browser features the app never uses.
pub const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), payment=(), \
usb=(), serial=(), bluetooth=(), display-capture=(), accelerometer=(), gyroscope=(), \
magnetometer=()";

/// One year, the default `server.hsts_max_age_secs`; no `includeSubDomains` or `preload` (the
/// operator may host other things on the parent domain).
pub const HSTS_VALUE: &str = "max-age=31536000";

const STATIC_HEADERS: [(&str, &str); 7] = [
    ("content-security-policy", CONTENT_SECURITY_POLICY),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "same-origin"),
    ("x-frame-options", "DENY"),
    ("permissions-policy", PERMISSIONS_POLICY),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
];

/// The first thing every request meets: reads who is connecting ([`crate::edge`]), takes the login
/// headers off requests whose peer may not assert an identity, and puts the [`ClientInfo`] into
/// the request extensions. On the way out it adds the headers above; `Strict-Transport-Security`
/// only when the request reached the browser over https (own TLS, or a trusted proxy that says so)
/// and `server.hsts` is not `false`; and the `Secure` flag to every cookie of such a request.
pub async fn security_headers(
    State(edge): State<Arc<Edge>>,
    mut req: Request,
    next: Next,
) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<PeerAddr>>()
        .map(|ConnectInfo(PeerAddr(addr))| *addr);
    let info = edge.inspect(peer, req.headers());
    edge.strip_untrusted_login_headers(req.headers_mut(), &info);
    let https = info.https;
    req.extensions_mut().insert(info);
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    for (name, value) in STATIC_HEADERS {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    if https {
        if let Some(max_age) = edge.hsts_max_age
            && let Ok(value) = HeaderValue::from_str(&format!("max-age={max_age}"))
        {
            headers.insert(HeaderName::from_static("strict-transport-security"), value);
        }
        crate::edge::secure_cookies(headers);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_is_strict() {
        for bad in ["unsafe-inline", "unsafe-eval", "*", "http:"] {
            assert!(!CONTENT_SECURITY_POLICY.contains(bad), "{bad}");
        }
        for needed in [
            "default-src 'self'",
            "script-src 'self'",
            "connect-src 'self'",
            "frame-ancestors 'none'",
            "base-uri 'self'",
            "form-action 'self'",
        ] {
            assert!(CONTENT_SECURITY_POLICY.contains(needed), "{needed}");
        }
    }
}
