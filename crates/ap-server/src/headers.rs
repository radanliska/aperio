//! Security headers added to every response (ARCHITECTURE 8).
//!
//! The SPA talks only to itself: scripts and styles are external files of the embedded build,
//! the API is same-origin, and there are no frames, workers, or third-party resources, so the
//! policy can be strict (no `'unsafe-inline'`, no `'unsafe-eval'`).

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;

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

/// One year; no `includeSubDomains` or `preload` (the operator may host other things on the
/// parent domain).
pub const HSTS_VALUE: &str = "max-age=31536000";

const STATIC_HEADERS: [(&str, &str); 7] = [
    ("content-security-policy", CONTENT_SECURITY_POLICY),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("x-frame-options", "DENY"),
    ("permissions-policy", PERMISSIONS_POLICY),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
];

/// Behind a TLS-terminating proxy the request arrives as plain http with
/// `X-Forwarded-Proto: https`. Only the first (client-facing) value counts.
pub fn forwarded_https(headers: &HeaderMap) -> bool {
    headers
        .get(HeaderName::from_static("x-forwarded-proto"))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
}

/// Adds the headers above to the response. `Strict-Transport-Security` is added only when
/// `server.hsts` is on and the request came in over https (`X-Forwarded-Proto: https`).
pub async fn security_headers(State(hsts): State<Arc<bool>>, req: Request, next: Next) -> Response {
    let https = *hsts && forwarded_https(req.headers());
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    for (name, value) in STATIC_HEADERS {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    if https {
        headers.insert(
            HeaderName::from_static("strict-transport-security"),
            HeaderValue::from_static(HSTS_VALUE),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_proto_parsing() {
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert("x-forwarded-proto", HeaderValue::from_str(v).unwrap());
            m
        };
        assert!(forwarded_https(&h("https")));
        assert!(forwarded_https(&h("HTTPS")));
        assert!(forwarded_https(&h(" https , http")));
        assert!(!forwarded_https(&h("http")));
        assert!(!forwarded_https(&h("http, https")));
        assert!(!forwarded_https(&h("httpss")));
        assert!(!forwarded_https(&HeaderMap::new()));
    }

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
