//! The embedded frontend.
//!
//! Only the Brotli copies (`<file>.br`, written by `web/scripts/compress-dist.mjs` as the last
//! step of `npm run build`) are embedded. A client that accepts `br` gets them byte for byte with
//! `Content-Encoding: br`; any other client gets the decompressed bytes, which are kept in a
//! small in-memory cache (the rare path). The generic compression layer leaves a response alone
//! when it already carries `Content-Encoding`.
//!
//! Debug builds: rust-embed reads the files from `web/dist` at request time instead of embedding
//! them, and it reads the same `.br` files (one code path in debug and release, so the
//! negotiation is exercised by every test run). `npm run build` therefore has to have run in
//! debug as well, exactly as it must before any compile.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Mutex, OnceLock};

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

/// The built frontend (compressed files only). Run `npm run build` in `web/` before compiling.
#[derive(RustEmbed)]
#[folder = "../../web/dist"]
#[include = "*.br"]
struct Assets;

/// Total size of the decompressed copies kept for clients without Brotli.
const PLAIN_CACHE_LIMIT: usize = 8 * 1024 * 1024;
/// A single file that decompresses to more than this is refused (a corrupt or hostile archive).
const PLAIN_FILE_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Default)]
struct PlainCache {
    files: HashMap<String, Bytes>,
    bytes: usize,
}

fn plain_cache() -> &'static Mutex<PlainCache> {
    static CACHE: OnceLock<Mutex<PlainCache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// The decompressed bytes of `path`, cached until the cache is full (then served uncached).
fn plain_bytes(path: &str, compressed: &[u8]) -> Option<Bytes> {
    if let Ok(cache) = plain_cache().lock()
        && let Some(hit) = cache.files.get(path)
    {
        return Some(hit.clone());
    }
    let mut out = Vec::new();
    brotli_decompressor::Decompressor::new(compressed, 4096)
        .take(PLAIN_FILE_LIMIT + 1)
        .read_to_end(&mut out)
        .ok()?;
    if out.len() as u64 > PLAIN_FILE_LIMIT {
        return None;
    }
    let bytes = Bytes::from(out);
    if let Ok(mut cache) = plain_cache().lock()
        && cache.bytes + bytes.len() <= PLAIN_CACHE_LIMIT
        && cache.files.insert(path.to_owned(), bytes.clone()).is_none()
    {
        cache.bytes += bytes.len();
    }
    Some(bytes)
}

/// Whether `Accept-Encoding` allows `br`: an explicit `br` entry decides (`q=0` means no),
/// otherwise a `*` entry does, otherwise it is not allowed.
fn accepts_brotli(headers: &HeaderMap) -> bool {
    let mut explicit = None;
    let mut wildcard = None;
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else { continue };
        for item in value.split(',') {
            let mut parts = item.split(';');
            let coding = parts.next().unwrap_or("").trim();
            let q = parts
                .filter_map(|p| {
                    p.trim()
                        .strip_prefix("q=")
                        .or_else(|| p.trim().strip_prefix("Q="))
                })
                .next()
                .map_or(1.0, |q| q.trim().parse::<f32>().unwrap_or(0.0));
            if coding.eq_ignore_ascii_case("br") {
                explicit = Some(q > 0.0);
            } else if coding == "*" {
                wildcard = Some(q > 0.0);
            }
        }
    }
    explicit.or(wildcard).unwrap_or(false)
}

/// Serves embedded files (GET and HEAD only). Unknown paths without a file extension fall back
/// to `index.html` (client-side routing); unknown paths with an extension are a real 404.
///
/// `prefix` is `server.base_path` without the trailing slash. The request path is matched as
/// sent (never percent-decoded) against the embedded file names, and anything that could point
/// outside them (`..`, backslashes, NUL, empty segments) is a 404 before any lookup.
pub fn static_file(prefix: &str, method: &Method, headers: &HeaderMap, uri: &Uri) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        let mut response = StatusCode::METHOD_NOT_ALLOWED.into_response();
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return response;
    }
    let Some(path) = uri.path().strip_prefix(prefix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // `/aperioX` must not count as being under `/aperio`.
    if !path.is_empty() && !path.starts_with('/') {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = path.trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if !is_safe_path(path.trim_end_matches('/')) {
        return StatusCode::NOT_FOUND.into_response();
    }

    if let Some(response) = embedded(path, headers) {
        return response;
    }
    if !path.rsplit('/').next().unwrap_or("").contains('.')
        && let Some(response) = embedded("index.html", headers)
    {
        return response;
    }
    StatusCode::NOT_FOUND.into_response()
}

/// No traversal, no hidden control characters, no empty or dot segments.
fn is_safe_path(path: &str) -> bool {
    !path.contains(['\\', '\0', '%'])
        && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
}

fn embedded(path: &str, request_headers: &HeaderMap) -> Option<Response> {
    let file = Assets::get(&format!("{path}.br"))?;
    // Files under assets/ carry a content hash in their name (Vite), so they never change.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let brotli = accepts_brotli(request_headers);
    // The two representations of a file need different validators.
    let etag = format!(
        "\"{}{}\"",
        hex(&file.metadata.sha256_hash()[..16]),
        if brotli { "" } else { "-id" }
    );
    let not_modified = request_headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| {
            v.split(',')
                .any(|t| t.trim().trim_start_matches("W/") == etag)
        });
    let mut response = if not_modified {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut response = if brotli {
            Response::new(Body::from(file.data.into_owned()))
        } else {
            Response::new(Body::from(plain_bytes(path, &file.data)?))
        };
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(mime.as_ref()).ok()?,
        );
        if brotli {
            response
                .headers_mut()
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
        }
        response
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    headers.insert(header::ETAG, HeaderValue::from_str(&etag).ok()?);
    Some(response)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ae(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append(header::ACCEPT_ENCODING, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn brotli_negotiation() {
        assert!(accepts_brotli(&ae(&["br"])));
        assert!(accepts_brotli(&ae(&["gzip, deflate, br"])));
        assert!(accepts_brotli(&ae(&["gzip, zstd , BR;q=0.5"])));
        assert!(accepts_brotli(&ae(&["gzip", "br"])));
        assert!(accepts_brotli(&ae(&["*"])));
        assert!(accepts_brotli(&ae(&["gzip, *;q=0.1"])));
        assert!(!accepts_brotli(&ae(&["br;q=0"])));
        assert!(!accepts_brotli(&ae(&["br;q=0.0, gzip"])));
        assert!(!accepts_brotli(&ae(&["*;q=0, gzip"])));
        assert!(!accepts_brotli(&ae(&["*, br;q=0"])));
        assert!(accepts_brotli(&ae(&["*;q=0, br"])));
        assert!(!accepts_brotli(&ae(&["gzip, zstd"])));
        assert!(!accepts_brotli(&ae(&["identity"])));
        assert!(!accepts_brotli(&ae(&["brx"])));
        assert!(!accepts_brotli(&HeaderMap::new()));
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        for bad in [
            "../etc/passwd",
            "assets/../../x",
            "a//b",
            "a/./b",
            "a\\b",
            "a%2e%2e/b",
            "a\0b",
            "assets//",
        ] {
            assert!(!is_safe_path(bad), "{bad:?}");
        }
        for good in ["index.html", "assets/index-abc.js", "favicon.svg", "a/b/c"] {
            assert!(is_safe_path(good), "{good:?}");
        }
    }
}
