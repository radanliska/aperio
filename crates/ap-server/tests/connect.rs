//! Manual connections, safeguards, and error pass-through from Elasticsearch.

mod common;

use ap_api::{ConnectResponse, Summary};
use axum::http::StatusCode;
use common::{Harness, start_mock};
use serde_json::json;

async fn connect(h: &Harness, body: serde_json::Value) -> common::Resp {
    h.post("/api/connect", &body).await
}

#[tokio::test]
async fn manual_connect_then_summary() {
    let url = start_mock(300, 5, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;

    let r = connect(&h, json!({"url": url, "insecure": false})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let cluster = r.json::<ConnectResponse>().cluster;
    assert!(cluster.starts_with("m."));
    // The token holds the URL and flags and no credentials.
    assert!(!cluster.contains("changeme") && !cluster.contains("elastic"));

    let s = h.get(&format!("/api/c/{cluster}/summary")).await;
    assert_eq!(s.status, StatusCode::OK, "{:?}", s.value());
    assert_eq!(s.json::<Summary>().counts.indices, 300);
    let w = h.get(&format!("/api/c/{cluster}/indices?limit=3")).await;
    assert_eq!(w.status, StatusCode::OK);
    assert_eq!(h.state.manual_client_count(), 1);

    // The same target again yields the same token and reuses the client.
    let again = connect(&h, json!({"url": format!("{url}/"), "insecure": false})).await;
    assert_eq!(again.json::<ConnectResponse>().cluster, cluster);
    h.get(&format!("/api/c/{cluster}/nodes")).await;
    assert_eq!(h.state.manual_client_count(), 1);

    // ETag works through manual clusters too.
    let etag = s.header("etag").unwrap().to_owned();
    let r = h
        .get_with(
            &format!("/api/c/{cluster}/summary"),
            &[("if-none-match", &etag)],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn tampered_tokens_are_rejected() {
    let url = start_mock(50, 3, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;
    let cluster = connect(&h, json!({"url": url}))
        .await
        .json::<ConnectResponse>()
        .cluster;

    let mut flipped = cluster.clone().into_bytes();
    let last = flipped.len() - 2;
    flipped[last] = if flipped[last] == b'A' { b'B' } else { b'A' };
    let flipped = String::from_utf8(flipped).unwrap();
    for bad in [
        flipped.as_str(),
        "m.",
        "m.AAAA",
        "m.not*base64",
        &cluster[..cluster.len() - 5],
    ] {
        let r = h.get(&format!("/api/c/{bad}/summary")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(r.error_kind(), "bad_request");
    }
}

#[tokio::test]
async fn token_from_another_server_secret_is_rejected() {
    let url = start_mock(50, 3, None).await;
    let mut a = Harness::dev(&url, "");
    a.login("elastic", "changeme").await;
    let cluster = connect(&a, json!({"url": url}))
        .await
        .json::<ConnectResponse>()
        .cluster;

    // A second server with a different secret, same user cookie format but its own key.
    let state = ap_server::AppState::new(
        common::config(&url, ""),
        Some(std::sync::Arc::new(ap_server::devauth::DevAuthProvider)),
        ap_server::StateOptions {
            master_key: ap_server::secret::MasterKey::from_bytes([77; 32]),
            secure_cookies: true,
        },
    )
    .unwrap();
    let mut b = Harness::new(std::sync::Arc::new(state));
    b.login("elastic", "changeme").await;
    let r = b.get(&format!("/api/c/{cluster}/summary")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn connect_validates_the_url() {
    let url = start_mock(50, 3, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("elastic", "changeme").await;
    for bad in [
        "",
        "not a url",
        "ftp://es.example.com",
        "https://user:pw@es.example.com:9200",
        "https://es.example.com:9200/?x=1",
        "https://es.example.com:9200/#frag",
        "file:///etc/passwd",
    ] {
        let r = connect(&h, json!({"url": bad})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad:?}");
        assert_eq!(r.error_kind(), "bad_request");
        assert!(!String::from_utf8_lossy(&r.body).contains("pw@"), "{bad:?}");
    }
    // Plain http is allowed.
    assert_eq!(
        connect(&h, json!({"url": "http://es.example.com:9200"}))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn safeguards() {
    let url = start_mock(50, 3, None).await;

    // allow_custom_urls = false
    let mut h = Harness::dev(&url, "[safeguards]\nallow_custom_urls = false");
    h.login("a", "b").await;
    let r = connect(&h, json!({"url": "https://es.example.com:9200"})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.error_kind(), "forbidden");

    // allow_insecure = false
    let mut h = Harness::dev(&url, "[safeguards]\nallow_insecure = false");
    h.login("a", "b").await;
    let r = connect(
        &h,
        json!({"url": "https://es.example.com:9200", "insecure": true}),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = connect(
        &h,
        json!({"url": "https://es.example.com:9200", "insecure": false}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);

    // allowlist: glob for names, CIDR for IP literals
    let mut h = Harness::dev(
        &url,
        "[safeguards]\ncustom_url_allowlist = [\"*.corp.example\", \"10.0.0.0/8\"]",
    );
    h.login("a", "b").await;
    for ok in ["https://es1.corp.example:9200", "https://10.1.2.3:9200"] {
        assert_eq!(
            connect(&h, json!({"url": ok})).await.status,
            StatusCode::OK,
            "{ok}"
        );
    }
    for denied in [
        "https://es.example.com:9200",
        "https://corp.example:9200",
        "https://11.1.2.3:9200",
        "http://127.0.0.1:9200",
        "http://localhost:9200",
    ] {
        let r = connect(&h, json!({"url": denied})).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{denied}");
        assert_eq!(r.error_kind(), "forbidden");
    }

    // unknown ca_bundle
    let mut h = Harness::dev(&url, "");
    h.login("a", "b").await;
    let r = connect(
        &h,
        json!({"url": "https://es.example.com:9200", "ca_bundle": "nope"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "bad_request");
}

#[tokio::test]
async fn tokens_are_rechecked_against_the_current_safeguards() {
    let url = start_mock(50, 3, None).await;
    let loose = Harness::dev(&url, "");
    let mut loose = loose;
    loose.login("a", "b").await;
    let cluster = connect(&loose, json!({"url": url}))
        .await
        .json::<ConnectResponse>()
        .cluster;

    // Same secret, but the operator has since restricted custom URLs.
    let state = ap_server::AppState::new(
        common::config(
            &url,
            "[safeguards]\ncustom_url_allowlist = [\"*.corp.example\"]",
        ),
        Some(std::sync::Arc::new(ap_server::devauth::DevAuthProvider)),
        ap_server::StateOptions {
            master_key: ap_server::secret::MasterKey::from_bytes(common::MASTER),
            secure_cookies: true,
        },
    )
    .unwrap();
    let mut strict = Harness::new(std::sync::Arc::new(state));
    strict.login("a", "b").await;
    let r = strict.get(&format!("/api/c/{cluster}/summary")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn es_errors_pass_through_with_their_status() {
    let url = start_mock(100, 4, Some(("elastic", "changeme"))).await;
    let mut h = Harness::dev(&url, "");

    // Wrong ES password: dev auth lets the login through, ES then says 401.
    h.login("elastic", "wrong").await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "unauthorized");
    assert_eq!(r.value()["error"]["es"]["status"], 401);
    assert!(!String::from_utf8_lossy(&r.body).contains("wrong"));
    assert_eq!(r.header("cache-control"), Some("no-store"));
    assert!(r.header("etag").is_none());
    assert_eq!(
        h.get("/api/c/mock/indices").await.status,
        StatusCode::UNAUTHORIZED
    );

    // The right password works.
    h.login("elastic", "changeme").await;
    assert_eq!(h.get("/api/c/mock/summary").await.status, StatusCode::OK);

    // A later session of the same user with a wrong password must not be served the snapshot
    // cached for the correct one.
    h.login("elastic", "wrong").await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Manual clusters pass errors through as well.
    let cluster = connect(&h, json!({"url": url}))
        .await
        .json::<ConnectResponse>()
        .cluster;
    assert_eq!(
        h.get(&format!("/api/c/{cluster}/summary")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn unreachable_es_is_503() {
    // Nothing listens on port 1.
    let mut h = Harness::dev("http://127.0.0.1:1", "");
    h.login("a", "b").await;
    let r = h.get("/api/c/mock/summary").await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r.error_kind(), "unavailable");
}
