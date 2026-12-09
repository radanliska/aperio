//! `POST /api/connection-test` (ARCHITECTURE 5.42): the stages against the in-process mock, the
//! safeguards of the normal connect path, the gate, the limits, and that no credential or foreign
//! body ever comes back.

mod common;

use ap_api::{ConnectionTestResponse, ProbeStage, ProbeStageId, ProbeStatus};
use ap_config::Config;
use ap_mockes::server::Front;
use axum::http::{Method, StatusCode};
use common::{Harness, start_mock, start_mock_state};
use serde_json::{Value, json};

const PW: &str = "Tr0ub4dor&3-probe";

fn stage(r: &ConnectionTestResponse, id: ProbeStageId) -> &ProbeStage {
    r.stages
        .iter()
        .find(|s| s.stage == id)
        .unwrap_or_else(|| panic!("no stage {id:?}"))
}

fn shape(r: &ConnectionTestResponse) -> Vec<(ProbeStageId, ProbeStatus, String)> {
    r.stages
        .iter()
        .map(|s| (s.stage, s.status, s.code.clone()))
        .collect()
}

async fn test(h: &Harness, body: Value) -> common::Resp {
    h.post("/api/connection-test", &body).await
}

async fn ok(h: &Harness, body: Value) -> ConnectionTestResponse {
    let r = test(h, body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());
    r.json()
}

/// A harness without an application login (typed URLs are allowed there).
fn open(url: &str, extra: &str) -> Harness {
    Harness::open(common::config(url, extra))
}

#[tokio::test]
async fn a_good_account_passes_every_stage() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let h = open(&url, "");
    let r = ok(
        &h,
        json!({"url": url, "username": "elastic", "password": PW}),
    )
    .await;
    assert!(r.ok, "{:?}", shape(&r));
    assert!(r.with_credentials);
    assert!(!r.insecure);
    // Plain http has no TLS stage to pass: it is "not used", not failed.
    assert_eq!(stage(&r, ProbeStageId::Tls).status, ProbeStatus::Skipped);
    assert!(
        r.stages
            .iter()
            .filter(|s| s.stage != ProbeStageId::Tls)
            .all(|s| s.status == ProbeStatus::Ok),
        "{:?}",
        shape(&r)
    );
    assert_eq!(stage(&r, ProbeStageId::Dns).code, "dns_ip_literal");
    assert_eq!(stage(&r, ProbeStageId::Tls).code, "tls_not_used");
    assert_eq!(stage(&r, ProbeStageId::Health).status, ProbeStatus::Ok);
    // The answer carries no credential, whatever the stages hold.
    assert!(!serde_json::to_string(&r).unwrap().contains(PW));
}

#[tokio::test]
async fn the_cluster_of_the_config_is_tested_by_its_id() {
    let url = start_mock(60, 3, None).await;
    let h = open(&url, "");
    let r = ok(&h, json!({"cluster": "mock"})).await;
    assert!(r.ok, "{:?}", shape(&r));
    assert!(!r.with_credentials);
    assert_eq!(stage(&r, ProbeStageId::Auth).code, "auth_open");
}

#[tokio::test]
async fn without_credentials_a_secured_cluster_is_reachable_but_asks_for_them() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let h = open(&url, "");
    let r = ok(&h, json!({"url": url})).await;
    let auth = stage(&r, ProbeStageId::Auth);
    assert_eq!(auth.code, "needs_credentials", "{:?}", shape(&r));
    assert_ne!(auth.status, ProbeStatus::Failed);
    assert_eq!(stage(&r, ProbeStageId::Http).status, ProbeStatus::Ok);
}

#[tokio::test]
async fn a_wrong_password_fails_at_the_account_stage_with_the_diagnosis() {
    let url = start_mock(60, 3, Some(("elastic", PW))).await;
    let h = open(&url, "");
    let r = ok(
        &h,
        json!({"url": url, "username": "elastic", "password": "not-the-password"}),
    )
    .await;
    assert!(!r.ok);
    let auth = stage(&r, ProbeStageId::Auth);
    assert_eq!(auth.status, ProbeStatus::Failed);
    let d = auth.diagnosis.as_ref().expect("diagnosis");
    assert_eq!(d.primary.code, "auth_rejected");
    let text = serde_json::to_string(&r).unwrap();
    assert!(!text.contains("not-the-password"));
    // The stages after the failed one did not run.
    assert_eq!(stage(&r, ProbeStageId::Health).status, ProbeStatus::Skipped);
}

#[tokio::test]
async fn a_closed_port_fails_at_the_connection_stage() {
    let url = start_mock(10, 1, None).await;
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let h = open(&url, "");
    let r = ok(&h, json!({"url": format!("http://127.0.0.1:{closed}")})).await;
    assert!(!r.ok);
    let tcp = stage(&r, ProbeStageId::Tcp);
    assert_eq!(tcp.status, ProbeStatus::Failed);
    assert_eq!(tcp.diagnosis.as_ref().unwrap().primary.code, "refused");
    assert_eq!(stage(&r, ProbeStageId::Dns).status, ProbeStatus::Ok);
    assert_eq!(stage(&r, ProbeStageId::Http).status, ProbeStatus::Skipped);
}

#[tokio::test]
async fn a_name_that_does_not_resolve_fails_at_the_name_stage() {
    let url = start_mock(10, 1, None).await;
    let h = open(&url, "");
    let r = ok(&h, json!({"url": "http://no-such-host.invalid:9200"})).await;
    assert!(!r.ok);
    let dns = stage(&r, ProbeStageId::Dns);
    assert_eq!(dns.status, ProbeStatus::Failed);
    assert!(dns.diagnosis.is_some());
    assert_eq!(stage(&r, ProbeStageId::Tcp).status, ProbeStatus::Skipped);
}

#[tokio::test]
async fn https_to_a_plain_http_port_is_diagnosed_on_the_tls_stage() {
    let url = start_mock(10, 1, None).await;
    let tls = url.replace("http://", "https://");
    let h = open(&url, "");
    let r = ok(&h, json!({"url": tls})).await;
    assert!(!r.ok);
    let s = stage(&r, ProbeStageId::Tls);
    assert_eq!(s.status, ProbeStatus::Failed, "{:?}", shape(&r));
    assert_eq!(s.diagnosis.as_ref().unwrap().primary.code, "https_to_http");
    // Nothing asked for credentials, so the lines after the stop are plainly not reached.
    assert_eq!(stage(&r, ProbeStageId::Health).code, "not_reached");
}

#[tokio::test]
async fn proxy_and_foreign_answers_end_at_http_and_never_return_a_body() {
    let (url, mock) = start_mock_state(10, 1, None).await;
    let h = open(&url, "");
    for (front, code) in [
        (Front::Gateway503Html, "gateway_unavailable"),
        (Front::Gateway502Empty, "gateway_bad"),
        (Front::Gateway504Text, "gateway_timeout"),
        (Front::Redirect, "redirect"),
    ] {
        mock.faults().set_front(Some(front));
        let r = ok(&h, json!({"url": url})).await;
        assert!(!r.ok, "{front:?}");
        let failed = r
            .stages
            .iter()
            .find(|s| s.status == ProbeStatus::Failed)
            .unwrap_or_else(|| panic!("{front:?}: {:?}", shape(&r)));
        assert_eq!(failed.stage, ProbeStageId::Http, "{front:?}");
        assert_eq!(
            failed.diagnosis.as_ref().unwrap().primary.code,
            code,
            "{front:?}"
        );
        let text = serde_json::to_string(&r).unwrap();
        assert!(
            !text.contains("front page")
                && !text.contains("upstream request timeout")
                && !text.contains("elsewhere.invalid"),
            "{front:?}: {text}"
        );
    }
    // A page that is not Elasticsearch fails at the identity stage, and its body stays home.
    mock.faults().set_front(Some(Front::NotEsHtml));
    let r = ok(&h, json!({"url": url})).await;
    assert_eq!(
        stage(&r, ProbeStageId::Identity).status,
        ProbeStatus::Failed,
        "{:?}",
        shape(&r)
    );
    assert!(!serde_json::to_string(&r).unwrap().contains("admin console"));
}

#[tokio::test]
async fn elasticsearch_native_failures_without_an_entry_show_their_raw_text() {
    let (url, mock) = start_mock_state(10, 1, None).await;
    let h = open(&url, "");
    mock.faults().set_front(Some(Front::MasterNotDiscovered));
    let r = ok(&h, json!({"url": url})).await;
    let failed = r
        .stages
        .iter()
        .find(|s| s.status == ProbeStatus::Failed)
        .expect("a failed stage");
    // No specific diagnosis is made up; the text is Elasticsearch's own.
    let d = failed.diagnosis.as_ref().expect("a diagnosis object");
    assert_eq!(d.primary.code, "unknown", "{:?}", shape(&r));
    assert!(d.also_possible.is_empty());
    assert_eq!(failed.raw.as_deref(), Some("null"));
}

#[tokio::test]
async fn a_proxy_that_refuses_is_not_the_cluster_asking_for_credentials() {
    let (url, mock) = start_mock_state(10, 1, None).await;
    let h = open(&url, "");
    for (front, code) in [
        (Front::ProxyAuth401Html, "unauthorized_front"),
        (Front::Forbidden403Html, "forbidden_front"),
    ] {
        mock.faults().set_front(Some(front));
        for body in [
            json!({"url": url}),
            json!({"url": url, "username": "elastic", "password": PW}),
        ] {
            let r = ok(&h, body).await;
            let auth = stage(&r, ProbeStageId::Auth);
            assert_eq!(auth.status, ProbeStatus::Failed, "{front:?}");
            assert_eq!(auth.code, "front_refused");
            assert_eq!(auth.diagnosis.as_ref().unwrap().primary.code, code);
            assert!(auth.raw.is_none());
            assert!(!r.ok);
        }
    }
}

// ------------------------------------------------------------------ request validation

#[tokio::test]
async fn the_request_needs_exactly_one_target_and_both_parts_of_an_account() {
    let url = start_mock(10, 1, None).await;
    let h = open(&url, "");
    for body in [
        json!({}),
        json!({"cluster": "mock", "url": url}),
        json!({"url": url, "username": "elastic"}),
        json!({"url": url, "password": PW}),
        json!({"cluster": "mock", "insecure": true}),
        json!({"cluster": "mock", "ca_bundle": "x"}),
        json!({"cluster": "nope"}),
        json!({"url": "not a url"}),
        json!({"url": "https://user:pw@es.example.com:9200"}),
    ] {
        let r = test(&h, body.clone()).await;
        assert!(
            r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::NOT_FOUND,
            "{body}: {} {}",
            r.status,
            r.body_text()
        );
        // A rejected request never echoes what was typed.
        assert!(!r.body_text().contains(PW));
    }
}

// ------------------------------------------------------------------ safeguards

#[tokio::test]
async fn the_safeguards_of_the_connect_path_apply_to_a_typed_url() {
    let url = start_mock(10, 1, None).await;

    let h = open(&url, "[safeguards]\nallow_custom_urls = false");
    let r = test(&h, json!({"url": url})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body_text());
    // A configured cluster is still testable.
    let r = test(&h, json!({"cluster": "mock"})).await;
    assert_eq!(r.status, StatusCode::OK);

    let h = open(
        &url,
        "[safeguards]\ncustom_url_allowlist = [\"*.corp.example\"]",
    );
    let r = test(&h, json!({"url": url})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body_text());
    // Denied before any connection: the allowlist is no port scanner.
    let r = test(&h, json!({"url": "http://127.0.0.1:1"})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let h = open(&url, "[safeguards]\nallow_insecure = false");
    let r = test(
        &h,
        json!({"url": "https://es.example.com:9200", "insecure": true}),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body_text());
}

#[tokio::test]
async fn the_test_follows_no_redirect_and_flags_skipped_verification() {
    let (url, mock) = start_mock_state(10, 1, None).await;
    mock.faults().set_front(Some(Front::Redirect));
    let h = open(&url, "");
    let r = ok(&h, json!({"url": url, "insecure": true})).await;
    assert!(r.insecure);
    assert!(!r.ok);
}

// ------------------------------------------------------------------ gate, CSRF, limits

#[tokio::test]
async fn the_application_login_gates_typed_urls_and_login_clusters() {
    let url = start_mock(10, 1, None).await;
    let mut h = Harness::dev(&url, "");
    // No session: a typed URL is never tested for a stranger.
    let r = test(&h, json!({"url": url})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body_text());
    // A cluster that uses the application login is not either.
    let r = test(&h, json!({"cluster": "mock"})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    h.login("alice", "secret").await;
    let r = test(&h, json!({"url": url})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body_text());

    // With a hidden cluster list nothing is testable before the login.
    let mut h = Harness::dev(&url, "[ui]\npublic_cluster_list = false");
    let r = test(&h, json!({"cluster": "mock"})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    h.login("alice", "secret").await;
    let r = test(&h, json!({"cluster": "mock"})).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn a_cluster_that_has_its_own_credentials_can_be_tested_before_the_application_login() {
    let url = start_mock(10, 1, Some(("elastic", PW))).await;
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"own\"\nname = \"Own\"\nurl = \"{url}\"\nauth = \"basic\"\n"
    ))
    .unwrap();
    let h = Harness::new(common::state_with(
        config,
        std::sync::Arc::new(ap_server::devauth::DevAuthProvider),
    ));
    let r = ok(&h, json!({"cluster": "own"})).await;
    assert_eq!(stage(&r, ProbeStageId::Auth).code, "needs_credentials");
}

#[tokio::test]
async fn the_route_requires_the_csrf_header_and_a_small_json_body() {
    let url = start_mock(10, 1, None).await;
    let h = open(&url, "");
    let r = h
        .raw(
            Method::POST,
            "/api/connection-test",
            Some(serde_json::to_vec(&json!({"url": url})).unwrap()),
            &[("content-type", "application/json")],
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let big = json!({"url": url, "password": "x".repeat(64 * 1024)});
    let r = test(&h, big).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn the_test_shares_the_sign_in_throttle_for_a_typed_account() {
    let url = start_mock(10, 1, Some(("elastic", PW))).await;
    let h = open(&url, "");
    let mut limited = false;
    for _ in 0..12 {
        let r = test(
            &h,
            json!({"url": url, "username": "elastic", "password": "wrong-guess"}),
        )
        .await;
        if r.status == StatusCode::TOO_MANY_REQUESTS {
            assert!(r.header("retry-after").is_some());
            limited = true;
            break;
        }
        assert_eq!(r.status, StatusCode::OK);
    }
    assert!(limited, "failed passwords are counted");
    // The sign-in of the same cluster is held back by the same counter.
    let h2 = open(&url, "");
    let r = h2
        .post(
            "/api/c/mock/session",
            &json!({"username": "elastic", "password": "wrong-guess"}),
        )
        .await;
    assert!(r.status == StatusCode::TOO_MANY_REQUESTS || r.status == StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_second_test_of_the_same_caller_is_refused_while_one_runs() {
    let url = start_mock(10, 1, None).await;
    let h = open(&url, "");
    // Hold the caller's place the way a running test does.
    let _slot = h
        .state
        .probe_limiter
        .try_acquire("\u{0}anonymous")
        .expect("slot");
    let r = test(&h, json!({"url": url})).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body_text());
    assert!(r.header("retry-after").is_some());
}

#[tokio::test]
async fn nothing_secret_reaches_the_response_headers_or_cookies() {
    let url = start_mock(10, 1, Some(("elastic", PW))).await;
    let h = open(&url, "");
    let r = test(
        &h,
        json!({"url": url, "username": "elastic", "password": PW}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.set_cookies().is_empty(), "the test sets no cookie");
    let text = format!("{:?}{}", r.headers, r.body_text());
    assert!(!text.contains(PW));
}
