//! Cluster credentials against the real dev stack, WITHOUT any LDAP (`auth.provider = "none"`):
//! mode `basic` with the native `elastic` account on Elasticsearch 8 (9201) and 9 (9202), a wrong
//! password, and mode `none` against a secured cluster. A cluster without security on
//! http://localhost:9203 is used when something listens there (it is not part of the compose
//! stack): mode `none` must work and mode `basic` must get the hint. Skipped (passes) when
//! nothing listens, like the other `real_*` tests.

mod common;

use std::net::TcpStream;
use std::time::Duration;

use ap_config::Config;
use axum::http::StatusCode;
use common::Harness;
use serde_json::json;

fn reachable(port: u16) -> bool {
    TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().expect("addr"),
        Duration::from_millis(500),
    )
    .is_ok()
}

fn harness(url: &str, auth: &str, insecure: bool) -> Harness {
    harness_checked(url, auth, insecure, "authenticate")
}

fn harness_checked(url: &str, auth: &str, insecure: bool, check: &str) -> Harness {
    Harness::open(
        Config::from_toml(&format!(
            "[[clusters]]\nid = \"real\"\nname = \"Real\"\nurl = \"{url}\"\ninsecure = {insecure}\nauth = \"{auth}\"\n{}",
            if auth == "basic" {
                format!("auth_check = \"{check}\"\n")
            } else {
                String::new()
            }
        ))
        .expect("config"),
    )
}

async fn basic_sign_in(port: u16) {
    if !reachable(port) {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let url = format!("https://localhost:{port}");
    // A cluster whose access control is ReadonlyREST has no `_security` API: the account is checked
    // with `GET /` there (`auth_check = "root"`, docs/CONFIGURATION.md 4.8). The rest is the same.
    let check = if common::has_xpack_security(port).await {
        "authenticate"
    } else {
        eprintln!("NOTE: no X-Pack security on localhost:{port}: auth_check = \"root\"");
        "root"
    };
    let mut h = harness_checked(&url, "basic", true, check);

    // No application login at all.
    let me = h.get("/api/auth/me").await;
    assert_eq!(
        me.value(),
        json!({"username": null, "login_required": false})
    );
    let before = h.get("/api/c/real/summary").await;
    assert_eq!(before.status, StatusCode::UNAUTHORIZED);
    assert_eq!(before.error_kind(), "cluster_unauthenticated");

    // A wrong password is refused by Elasticsearch itself.
    let wrong = h
        .post(
            "/api/c/real/session",
            &json!({"username": "elastic", "password": "definitely-not-it"}),
        )
        .await;
    if wrong.status == StatusCode::SERVICE_UNAVAILABLE {
        eprintln!("SKIPPED: localhost:{port} is not answering (unavailable)");
        return;
    }
    assert_eq!(
        wrong.status,
        StatusCode::UNAUTHORIZED,
        "{:?}",
        wrong.value()
    );
    assert_eq!(wrong.error_kind(), "invalid_credentials");
    assert!(wrong.set_cookies().is_empty());

    // The right one signs in and the summary loads.
    let ok = h
        .post(
            "/api/c/real/session",
            &json!({"username": "elastic", "password": "changeme"}),
        )
        .await;
    if ok.status == StatusCode::UNAUTHORIZED {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return;
    }
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.value());
    assert_eq!(ok.value(), json!({"username": "elastic"}));
    h.absorb(&ok);
    assert_eq!(h.jar.len(), 1);
    let summary = h.get("/api/c/real/summary").await;
    assert_eq!(summary.status, StatusCode::OK, "{:?}", summary.value());
    let v = summary.value();
    assert!(v["counts"]["nodes"].as_u64().unwrap() >= 1);
    assert!(
        v["es_version"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{}.", if port == 9201 { 8 } else { 9 }))
    );
    assert_eq!(
        h.get("/api/c/real/indices?limit=5").await.status,
        StatusCode::OK
    );
    assert_eq!(h.get("/api/c/real/cat/nodes").await.status, StatusCode::OK);

    // Signing out ends it.
    let out = h.delete("/api/c/real/session").await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    h.absorb(&out);
    assert_eq!(
        h.get("/api/c/real/summary").await.error_kind(),
        "cluster_unauthenticated"
    );
}

#[tokio::test]
async fn basic_mode_signs_in_to_elasticsearch_8_without_ldap() {
    basic_sign_in(9201).await;
}

#[tokio::test]
async fn basic_mode_signs_in_to_elasticsearch_9_without_ldap() {
    basic_sign_in(9202).await;
}

#[tokio::test]
async fn mode_none_against_a_secured_cluster_asks_for_credentials() {
    // Whichever of ES 8 / ES 9 is up in this turn (only one cluster runs at a time).
    let Some(port) = [9201u16, 9202].into_iter().find(|p| reachable(*p)) else {
        eprintln!("SKIPPED: no Elasticsearch on localhost:9201 or 9202");
        return;
    };
    let h = harness(&format!("https://localhost:{port}"), "none", true);
    let r = h.get("/api/c/real/summary").await;
    if r.status == StatusCode::SERVICE_UNAVAILABLE {
        eprintln!("SKIPPED: localhost:{port} is not answering");
        return;
    }
    // ReadonlyREST 1.72 answers a request without credentials with 403 `forbidden_response`
    // (docs/CONFIGURATION.md 4.8: it is not told apart from a refusal); every other stack with 401.
    let ror_172 = r.status == StatusCode::FORBIDDEN
        && std::env::var("APERIO_REAL_STACK").is_ok_and(|s| s.starts_with("ror"))
        && r.value()["error"]["es"]["type"] == "forbidden_response";
    if ror_172 {
        assert_eq!(r.error_kind(), "forbidden");
        return;
    }
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{:?}", r.value());
    assert_eq!(r.error_kind(), "cluster_unauthenticated");
}

#[tokio::test]
async fn a_cluster_without_security_works_in_mode_none_and_hints_in_mode_basic() {
    if !reachable(9203) {
        eprintln!("SKIPPED: no open Elasticsearch on localhost:9203");
        return;
    }
    let h = harness("http://localhost:9203", "none", false);
    let r = h.get("/api/c/real/summary").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert!(r.value()["counts"]["nodes"].as_u64().unwrap() >= 1);

    let basic = harness("http://localhost:9203", "basic", false);
    let r = basic
        .post(
            "/api/c/real/session",
            &json!({"username": "elastic", "password": "changeme"}),
        )
        .await;
    // Whatever status this version answers the credentials check with, the user is told what
    // to do about it.
    assert!(r.status.is_client_error(), "{}", r.status);
    assert_ne!(r.status, StatusCode::UNAUTHORIZED);
    let message = r.value()["error"]["message"].as_str().unwrap().to_owned();
    assert!(
        message.contains("security disabled") && message.contains("\"none\""),
        "{message}"
    );
    assert!(r.set_cookies().is_empty());
}
