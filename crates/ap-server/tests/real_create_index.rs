//! The Create index endpoints against real Elasticsearch 9 (https://localhost:9202) and 8
//! (https://localhost:9201), user `elastic` / `changeme`. Skipped when nothing listens there.
//! Creates the throwaway index `ap-create-test` (and the template `ap-create-test-template` for
//! the preview) and removes them again, also after a failed assertion.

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

const INDEX: &str = "ap-create-test";
const ALIAS: &str = "ap-create-test-alias";
const TEMPLATE: &str = "ap-create-test-template";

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
            for path in [format!("/{INDEX}"), format!("/_index_template/{TEMPLATE}")] {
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
    let result = tokio::spawn(async move { scenario(port).await }).await;
    cleanup().await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn scenario(port: u16) {
    let (client, auth) = admin(port);
    let mut h = harness(port);
    h.login("elastic", "changeme").await;
    let path = format!("/api/c/es/indices/{INDEX}");

    // Create with settings, mappings, and an alias.
    let body = json!({
        "settings": {"index.number_of_shards": "1", "index.number_of_replicas": "0",
                     "index.refresh_interval": "30s"},
        "mappings": {"dynamic": "strict", "properties": {
            "title": {"type": "text", "fields": {"raw": {"type": "keyword"}}},
            "when": {"type": "date"}}},
        "aliases": {ALIAS: {"routing": "r1"}},
    });
    let r = h.put(&path, &body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let ack = r.value();
    assert_eq!(ack["acknowledged"], true, "{ack}");
    assert_eq!(ack["index"], INDEX);

    // The definition reads back, without the read-only keys.
    let r = h.get(&format!("{path}/definition")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let def = r.value();
    assert_eq!(def["settings"]["index.refresh_interval"], "30s", "{def}");
    assert_eq!(def["settings"]["index.number_of_replicas"], "0");
    assert_eq!(def["mappings"]["dynamic"], "strict");
    assert_eq!(def["mappings"]["properties"]["when"]["type"], "date");
    for key in [
        "index.uuid",
        "index.creation_date",
        "index.provided_name",
        "index.version.created",
    ] {
        assert!(def["settings"].get(key).is_none(), "{key} must be removed");
    }
    let removed = def["removed_keys"].as_array().unwrap();
    assert!(removed.iter().any(|k| k == "index.uuid"), "{removed:?}");

    // The alias exists and the index list shows the index at once.
    let a = h.get(&format!("{path}/aliases")).await.value();
    assert_eq!(a["aliases"][0]["alias"], ALIAS, "{a}");
    let list = h
        .get(&format!("/api/c/es/indices?q={INDEX}&limit=10"))
        .await
        .value();
    assert_eq!(list["matched"], 1, "{list}");

    // Creating it again is Elasticsearch's own 400.
    let r = h.put(&path, &body).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "resource_already_exists_exception",
        "{}",
        text(&r)
    );

    // A body Elasticsearch refuses comes back verbatim.
    let r = h
        .put(
            "/api/c/es/indices/ap-create-test-bad",
            &json!({"mappings": {"properties": {"x": {"type": "no_such_type"}}}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    assert!(r.value()["error"]["es"]["reason"].is_string());
    let r = h
        .get("/api/c/es/indices/ap-create-test-bad/definition")
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "nothing may be created");

    // The template preview: a template with a pattern for the name.
    let template = json!({
        "index_patterns": ["ap-create-test*"], "priority": 4242,
        "template": {"settings": {"number_of_shards": 3, "refresh_interval": "7s"},
                     "mappings": {"properties": {"tpl_field": {"type": "keyword"}}},
                     "aliases": {"ap-create-test-tpl-alias": {}}},
    });
    client
        .put_json(
            &auth,
            &format!("/_index_template/{TEMPLATE}"),
            bytes::Bytes::from(serde_json::to_vec(&template).unwrap()),
        )
        .await
        .expect("create the template");
    let r = h
        .get("/api/c/es/index-template-preview?name=ap-create-test-next")
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let p: Value = r.value();
    assert_eq!(p["matched"], true, "{p}");
    assert_eq!(p["template"]["name"], TEMPLATE, "{p}");
    assert_eq!(p["template"]["priority"], 4242);
    assert_eq!(p["settings"]["index.number_of_shards"], "3", "{p}");
    assert_eq!(p["settings"]["index.refresh_interval"], "7s");
    assert_eq!(p["mappings"]["properties"]["tpl_field"]["type"], "keyword");
    assert!(p["aliases"].get("ap-create-test-tpl-alias").is_some());
    let r = h
        .get("/api/c/es/index-template-preview?name=zz-no-template-for-this")
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));

    // Delete (the cleanup does it again, harmlessly).
    client
        .send_write(
            &auth,
            WriteMethod::Delete,
            &format!("/{INDEX}"),
            None,
            Duration::from_secs(60),
        )
        .await
        .expect("delete the test index");
    let r = h.get(&format!("{path}/definition")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));
}

#[tokio::test]
async fn create_index_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn create_index_on_elasticsearch_8() {
    run(9201).await;
}
