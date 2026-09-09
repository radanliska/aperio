//! Precompressed web assets: Brotli negotiation, headers, validators, HEAD, and that the bytes
//! a client ends up with equal the files Vite wrote (`web/dist`).

mod common;

use std::io::Read;

use axum::http::{Method, StatusCode};
use common::{Harness, Resp, start_mock};

async fn harness() -> Harness {
    let url = start_mock(10, 2, None).await;
    Harness::dev(&url, "")
}

fn hdr<'a>(r: &'a Resp, name: &str) -> &'a str {
    r.header(name)
        .unwrap_or_else(|| panic!("missing header {name}"))
}

fn source(path: &str) -> Vec<u8> {
    let file = format!("{}/../../web/dist/{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&file).unwrap_or_else(|e| panic!("{file}: {e}"))
}

fn unbrotli(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    brotli_decompressor::Decompressor::new(data, 4096)
        .read_to_end(&mut out)
        .expect("valid brotli");
    out
}

async fn main_script(h: &Harness) -> String {
    let index = h.get("/").await;
    let html = String::from_utf8_lossy(&index.body).into_owned();
    let at = html.find("assets/").expect("index.html references assets/");
    let rest = &html[at..];
    rest[..rest.find('"').unwrap()].to_owned()
}

#[tokio::test]
async fn brotli_is_served_as_is_when_accepted() {
    let h = harness().await;
    let js = main_script(&h).await;
    for ae in ["br", "gzip, deflate, br, zstd", "*", "gzip, br;q=0.4", "BR"] {
        let r = h
            .get_with(&format!("/{js}"), &[("accept-encoding", ae)])
            .await;
        assert_eq!(r.status, StatusCode::OK, "{ae}");
        assert_eq!(hdr(&r, "content-encoding"), "br", "{ae}");
        assert_eq!(hdr(&r, "vary"), "Accept-Encoding", "{ae}");
        assert!(
            hdr(&r, "content-type").starts_with("text/javascript"),
            "{ae}"
        );
        assert_eq!(
            hdr(&r, "cache-control"),
            "public, max-age=31536000, immutable"
        );
        assert!(r.header("content-security-policy").is_some());
        // Served exactly as embedded, and it decompresses to the file Vite wrote.
        assert_eq!(r.body, source(&format!("{js}.br")), "{ae}");
        assert_eq!(unbrotli(&r.body), source(&js), "{ae}");
    }
    let r = h.get_with("/", &[("accept-encoding", "br")]).await;
    assert_eq!(hdr(&r, "content-encoding"), "br");
    assert!(hdr(&r, "content-type").starts_with("text/html"));
    assert_eq!(hdr(&r, "cache-control"), "no-cache");
    assert_eq!(unbrotli(&r.body), source("index.html"));
    // Client-side routes fall back to index.html the same way.
    let r = h
        .get_with("/some/route", &[("accept-encoding", "br")])
        .await;
    assert_eq!(hdr(&r, "content-encoding"), "br");
    assert_eq!(unbrotli(&r.body), source("index.html"));
}

#[tokio::test]
async fn plain_bytes_for_clients_without_brotli() {
    let h = harness().await;
    let js = main_script(&h).await;
    for ae in [
        None,
        Some("identity"),
        Some("br;q=0"),
        Some("br;q=0.0, gzip;q=0"),
        Some("*;q=0, identity"),
    ] {
        let extra: Vec<(&str, &str)> = ae.map(|v| ("accept-encoding", v)).into_iter().collect();
        // Twice: the second answer comes from the cache and must be identical.
        for _ in 0..2 {
            let r = h.get_with(&format!("/{js}"), &extra).await;
            assert_eq!(r.status, StatusCode::OK, "{ae:?}");
            assert!(r.header("content-encoding").is_none(), "{ae:?}");
            assert_eq!(hdr(&r, "vary"), "Accept-Encoding", "{ae:?}");
            assert_eq!(r.body, source(&js), "{ae:?}");
        }
    }
    let r = h.get("/").await;
    assert_eq!(r.body, source("index.html"));
    assert!(hdr(&r, "content-type").starts_with("text/html"));
    // A client that only knows gzip is served by the generic layer on top of the plain bytes.
    let r = h
        .get_with(&format!("/{js}"), &[("accept-encoding", "gzip")])
        .await;
    assert_eq!(hdr(&r, "content-encoding"), "gzip");
    assert!(r.body.len() < source(&js).len() / 2);
}

#[tokio::test]
async fn validators_and_head() {
    let h = harness().await;
    let js = main_script(&h).await;
    let path = format!("/{js}");

    let br = h.get_with(&path, &[("accept-encoding", "br")]).await;
    let plain = h.get(&path).await;
    let (etag_br, etag_plain) = (hdr(&br, "etag").to_owned(), hdr(&plain, "etag").to_owned());
    assert_ne!(etag_br, etag_plain, "representations need distinct ETags");

    let r = h
        .get_with(
            &path,
            &[("accept-encoding", "br"), ("if-none-match", &etag_br)],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
    assert!(r.body.is_empty());
    assert_eq!(hdr(&r, "etag"), etag_br);
    assert_eq!(hdr(&r, "vary"), "Accept-Encoding");
    assert!(r.header("content-security-policy").is_some());
    // The validator of the other representation does not match.
    let r = h
        .get_with(
            &path,
            &[("accept-encoding", "br"), ("if-none-match", &etag_plain)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = h
        .get_with(&path, &[("if-none-match", &format!("W/{etag_plain}"))])
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);

    let r = h
        .raw(Method::HEAD, &path, None, &[("accept-encoding", "br")])
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.is_empty());
    assert_eq!(hdr(&r, "content-encoding"), "br");
    assert_eq!(hdr(&r, "etag"), etag_br);
    assert_eq!(hdr(&r, "content-length"), br.body.len().to_string());
    let r = h.raw(Method::HEAD, &path, None, &[]).await;
    assert!(r.header("content-encoding").is_none());
    assert_eq!(hdr(&r, "etag"), etag_plain);
}

#[tokio::test]
async fn api_responses_keep_their_own_encoding() {
    let h = harness().await;
    let r = h.get_with("/healthz", &[("accept-encoding", "br")]).await;
    assert!(r.header("content-encoding").is_none());
}
