//! The ILM endpoints against real Elasticsearch 8 (https://localhost:9201) and 9
//! (https://localhost:9202), user `elastic` / `changeme`. Skipped when nothing listens there.
//! Creates the policy `ap-ilm-test` and the index `ap-ilm-test-idx` and removes both again, also
//! after a failed assertion. The ILM mode of the cluster is never changed (only `start`, which
//! is a no-op while running, is sent). The move to another phase runs where the cluster has
//! dedicated hot and warm nodes.

mod common;

use std::sync::Arc;
use std::time::Duration;

use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::http::StatusCode;
use common::{Harness, Resp, state_with};
use serde_json::{Value, json};

const POLICY: &str = "ap-ilm-test";
const INDEX: &str = "ap-ilm-test-idx";

async fn reachable(port: u16) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_millis(500),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await,
        Ok(Ok(_))
    )
}

fn admin(port: u16) -> (EsClient, BasicAuth) {
    (
        EsClient::new(
            &EsTarget {
                base_url: format!("https://localhost:{port}"),
                insecure: true,
                ca_pem: None,
                client_identity: None,
            },
            ClientOptions::default(),
        )
        .unwrap(),
        BasicAuth::new("elastic", "changeme"),
    )
}

fn harness(port: u16) -> Harness {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    Harness::new(state_with(config, Arc::new(DevAuthProvider)))
}

fn text(r: &Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

async fn ok(h: &Harness, path: &str) -> Value {
    let r = h.get(path).await;
    assert_eq!(r.status, StatusCode::OK, "{path}: {}", text(&r));
    r.value()
}

async fn summary(h: &Harness) -> Value {
    ok(h, &format!("/api/c/es/indices/{INDEX}/ilm")).await["summary"].clone()
}

/// The summary once the index has a phase (the cluster state of a freshly assigned policy is
/// written a moment after the settings update is acknowledged).
async fn summary_with_phase(h: &Harness) -> Value {
    for _ in 0..50 {
        let s = summary(h).await;
        if s["phase"].is_string() {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    panic!("the index never got a phase");
}

async fn run(port: u16) {
    if !reachable(port).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let (client, auth) = admin(port);
    if client.info(&auth).await.is_err() {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return;
    }
    let cleanup = || {
        let (client, auth) = (client.clone(), auth.clone());
        async move {
            for path in [format!("/{INDEX}"), format!("/_ilm/policy/{POLICY}")] {
                let _ = client
                    .send_write(
                        &auth,
                        WriteMethod::Delete,
                        &path,
                        None,
                        Duration::from_secs(60),
                    )
                    .await;
            }
        }
    };
    cleanup().await;
    let body = br#"{"settings":{"number_of_shards":1,"number_of_replicas":0}}"#;
    client
        .put_json(&auth, &format!("/{INDEX}"), bytes::Bytes::from_static(body))
        .await
        .expect("create the test index");
    let result = tokio::spawn(async move { scenario(port).await }).await;
    cleanup().await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;

    // The status, and start (nothing changes while ILM runs).
    let mode = ok(&h, "/api/c/es/ilm/status").await["operation_mode"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        ["RUNNING", "STOPPING", "STOPPED"].contains(&mode.as_str()),
        "{mode}"
    );
    if mode == "RUNNING" {
        let r = h.post("/api/c/es/ilm/start", &json!({})).await;
        assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
        assert_eq!(r.value()["acknowledged"], true);
    }

    // Create the policy, find it in the list with its summary, read it.
    let policy = json!({"policy": {"phases": {
        "hot": {"actions": {"set_priority": {"priority": 100}}},
        "warm": {"min_age": "7d", "actions": {"set_priority": {"priority": 50}}},
        "delete": {"min_age": "30d", "actions": {"delete": {}}},
    }}});
    let r = h
        .put(&format!("/api/c/es/ilm/policies/{POLICY}"), &policy)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let list = ok(&h, &format!("/api/c/es/ilm/policies?q={POLICY}")).await;
    assert_eq!(list["matched"], 1, "{list}");
    let row = &list["rows"][0];
    assert_eq!(row["name"], POLICY);
    assert_eq!(row["version"], 1);
    assert!(
        row["modified_ms"].as_i64().unwrap() > 1_700_000_000_000,
        "{row}"
    );
    let phases: Vec<&str> = row["phases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(phases, ["hot", "warm", "delete"]);
    assert_eq!(row["phases"][1]["min_age"], "7d");
    assert_eq!(row["in_use_indices"], 0);
    let detail = ok(&h, &format!("/api/c/es/ilm/policies/{POLICY}")).await;
    assert_eq!(detail["policy"]["phases"]["warm"]["min_age"], "7d");

    // Elasticsearch's refusal of a bad policy comes back verbatim.
    let r = h
        .put(
            "/api/c/es/ilm/policies/ap-ilm-test-bad",
            &json!({"policy": {"phases": {"hot": {"actions": {"bogus": {}}}}}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.value()["error"]["es"]["reason"].is_string(),
        "{}",
        text(&r)
    );

    // Not managed yet: absent from the managed table, present with only_managed=false.
    let s = summary(&h).await;
    assert_eq!(s["managed"], false);
    let t = ok(
        &h,
        &format!("/api/c/es/ilm/indices?q={INDEX}&only_managed=false"),
    )
    .await;
    assert_eq!(t["matched"], 1, "{t}");
    let t = ok(&h, &format!("/api/c/es/ilm/indices?q={INDEX}")).await;
    assert_eq!(t["matched"], 0, "{t}");

    // Assign the policy.
    let r = h
        .post(
            &format!("/api/c/es/ilm/indices/{INDEX}/assign"),
            &json!({"policy": POLICY}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let s = summary_with_phase(&h).await;
    assert_eq!(s["managed"], true, "{s}");
    assert_eq!(s["policy"], POLICY);
    assert!(s["phase"].is_string() && s["action"].is_string() && s["step"].is_string());
    assert_eq!(s["failed"], false);
    // The cached table was dropped by the write; the text filter finds the index in the new table.
    let t = ok(&h, &format!("/api/c/es/ilm/indices?q={INDEX}")).await;
    assert_eq!(t["matched"], 1, "{t}");
    assert_eq!(t["rows"][0]["index"], INDEX);
    assert_eq!(t["rows"][0]["policy"], POLICY);
    // The index may move to its next phase between the two calls (the ILM poll runs on its own
    // clock), so the phase is read again until a table filtered by it finds the index.
    let mut t = json!(null);
    for _ in 0..10 {
        let now = summary_with_phase(&h).await;
        t = ok(
            &h,
            &format!(
                "/api/c/es/ilm/indices?q=ap-ilm-test-*&policy={POLICY}&phase={}",
                now["phase"].as_str().unwrap()
            ),
        )
        .await;
        if t["matched"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    assert_eq!(t["matched"], 1, "{t}");
    let list = ok(&h, &format!("/api/c/es/ilm/policies?q={POLICY}")).await;
    assert_eq!(list["rows"][0]["in_use_indices"], 1, "{list}");
    let detail = ok(&h, &format!("/api/c/es/ilm/policies/{POLICY}")).await;
    assert_eq!(detail["in_use_by"]["indices"], json!([INDEX]));
    // The whole explain object of the index.
    let d = ok(&h, &format!("/api/c/es/indices/{INDEX}/ilm")).await;
    assert_eq!(d["explain"]["policy"], POLICY);
    assert!(d["explain"]["index_creation_date_millis"].is_number());

    // A policy that is in use cannot be deleted: Elasticsearch's reason, word for word.
    let r = h.delete(&format!("/api/c/es/ilm/policies/{POLICY}")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    let reason = r.value()["error"]["es"]["reason"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        reason.starts_with(&format!(
            "Cannot delete policy [{POLICY}]. It is in use by one or more indices: ["
        )),
        "{reason}"
    );
    // Retry on an index that did not fail.
    let r = h
        .post(&format!("/api/c/es/ilm/indices/{INDEX}/retry"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let reason = r.value()["error"]["es"]["reason"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(reason.contains("has not encountered an error"), "{reason}");
    // A move from a step the index is not on is refused with Elasticsearch's text.
    let r = h
        .post(
            &format!("/api/c/es/ilm/indices/{INDEX}/move"),
            &json!({"current_step": {"phase": "cold", "action": "freeze", "name": "freeze"},
                    "next_step": {"phase": "warm"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("is not on current step")
    );

    // Tier moves: where the cluster has dedicated hot and warm nodes.
    let cat = common::cat_nodes(port).await;
    if common::dedicated_tier_nodes(&cat, 'w') > 0 && common::dedicated_tier_nodes(&cat, 'h') > 0 {
        let s = summary(&h).await;
        let current = json!({"phase": s["phase"], "action": s["action"], "name": s["step"]});
        let r = h
            .post(
                &format!("/api/c/es/ilm/indices/{INDEX}/move"),
                &json!({"current_step": current, "next_step": {"phase": "warm"}}),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
        assert_eq!(r.value()["acknowledged"], true);
        let after = summary(&h).await;
        assert_eq!(after["phase"], "warm", "{after}");
    } else {
        eprintln!(
            "NOTE: the move to another phase is skipped: no dedicated hot and warm nodes in this cluster"
        );
    }

    // Remove the policy; the index is unmanaged and the policy can go.
    let r = h
        .post(&format!("/api/c/es/ilm/indices/{INDEX}/remove"), &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["has_failures"], false);
    assert_eq!(summary(&h).await["managed"], false);
    let t = ok(&h, &format!("/api/c/es/ilm/indices?q={INDEX}")).await;
    assert_eq!(t["matched"], 0);
    let r = h.delete(&format!("/api/c/es/ilm/policies/{POLICY}")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let r = h.get(&format!("/api/c/es/ilm/policies/{POLICY}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn ilm_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn ilm_on_elasticsearch_8() {
    run(9201).await;
}
