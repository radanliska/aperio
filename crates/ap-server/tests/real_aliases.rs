//! The Aliases endpoints against real Elasticsearch 8 (https://localhost:9201) and 9
//! (https://localhost:9202), user `elastic` / `changeme`. Skipped when nothing listens there.
//! Creates the throwaway indices `ap-alias-test-a` and `ap-alias-test-b` with aliases named
//! `ap-alias-test*` and removes them again, also after a failed assertion.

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

const A: &str = "ap-alias-test-a";
const B: &str = "ap-alias-test-b";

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

async fn write(h: &Harness, actions: Value) -> Resp {
    h.post("/api/c/es/aliases", &json!({ "actions": actions }))
        .await
}

async fn rows(h: &Harness, q: &str) -> Vec<Value> {
    let r = h.get(&format!("/api/c/es/aliases?q={q}&limit=100")).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    r.value()["rows"].as_array().unwrap().clone()
}

fn pairs(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .map(|r| {
            format!(
                "{}@{}",
                r["alias"].as_str().unwrap(),
                r["index"].as_str().unwrap()
            )
        })
        .collect()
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
            for index in [A, B] {
                let _ = client
                    .send_write(
                        &auth,
                        WriteMethod::Delete,
                        &format!("/{index}"),
                        None,
                        Duration::from_secs(60),
                    )
                    .await;
            }
        }
    };
    cleanup().await;
    for index in [A, B] {
        let body = br#"{"settings":{"number_of_shards":1,"number_of_replicas":0}}"#;
        client
            .put_json(&auth, &format!("/{index}"), bytes::Bytes::from_static(body))
            .await
            .expect("create the test index");
    }
    let result = tokio::spawn(async move { scenario(port).await }).await;
    cleanup().await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;

    // Add with a filter, routing, and the write flag.
    let r = write(
        &h,
        json!([{"add": {"index": A, "alias": "ap-alias-test", "is_write_index": true,
                        "filter": {"term": {"tenant": "t1"}}, "routing": "r1"}}]),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.value()["acknowledged"], true);
    let listed = rows(&h, "ap-alias-test").await;
    assert_eq!(pairs(&listed), [format!("ap-alias-test@{A}")], "{listed:?}");
    let row = &listed[0];
    assert_eq!(row["filter"], true);
    assert_eq!(row["is_write_index"], true);
    assert_eq!(row["index_routing"], "r1");
    assert_eq!(row["search_routing"], "r1");
    assert_eq!(row["is_hidden"], false);

    // The filter on demand, and the aliases of one index.
    let v = h
        .get(&format!(
            "/api/c/es/indices/{A}/aliases?alias=ap-alias-test"
        ))
        .await
        .value();
    assert_eq!(v["aliases"][0]["filter"]["term"]["tenant"], "t1", "{v}");
    let v = h
        .get(&format!("/api/c/es/indices/{B}/aliases"))
        .await
        .value();
    assert_eq!(v["aliases"].as_array().unwrap().len(), 0, "{v}");
    let r = h
        .get(&format!(
            "/api/c/es/indices/{B}/aliases?alias=ap-alias-test"
        ))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // A second write index is refused by Elasticsearch, verbatim, and nothing of the request
    // is applied.
    let r = write(
        &h,
        json!([
            {"add": {"index": B, "alias": "ap-alias-test-other"}},
            {"add": {"index": B, "alias": "ap-alias-test", "is_write_index": true}},
        ]),
    )
    .await;
    // Elasticsearch answers this validation failure with a 500, passed through as it is.
    assert_eq!(
        r.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("write index"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(
        pairs(&rows(&h, "ap-alias-test").await),
        [format!("ap-alias-test@{A}")]
    );

    // The atomic swap: one request moves the alias and the write flag.
    let r = write(
        &h,
        json!([
            {"remove": {"index": A, "alias": "ap-alias-test"}},
            {"add": {"index": B, "alias": "ap-alias-test", "is_write_index": true}},
        ]),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(
        pairs(&rows(&h, "ap-alias-test").await),
        [format!("ap-alias-test@{B}")]
    );

    // A hidden alias is flagged in the list.
    let r = write(
        &h,
        json!([{"add": {"index": A, "alias": "ap-alias-test-hidden", "is_hidden": true}}]),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let listed = rows(&h, "ap-alias-test-hidden").await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["is_hidden"], true, "{listed:?}");

    // remove_index never reaches Elasticsearch: the index survives.
    let r = write(&h, json!([{"remove_index": {"index": A}}])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h.get(&format!("/api/c/es/indices/{A}")).await;
    assert_eq!(r.status, StatusCode::OK, "the index must still exist");

    // A missing alias is Elasticsearch's own 404.
    let r = write(
        &h,
        json!([{"remove": {"index": A, "alias": "ap-alias-test-nothing"}}]),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::NOT_FOUND,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(r.value()["error"]["es"]["reason"].is_string());

    // Remove them all.
    let r = write(
        &h,
        json!([
            {"remove": {"index": B, "alias": "ap-alias-test"}},
            {"remove": {"index": A, "alias": "ap-alias-test-hidden"}},
        ]),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(rows(&h, "ap-alias-test").await.is_empty());
}

#[tokio::test]
async fn aliases_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn aliases_on_elasticsearch_8() {
    run(9201).await;
}
