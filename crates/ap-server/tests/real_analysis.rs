//! The Analysis endpoints against real Elasticsearch 8 (https://localhost:9201) and 9
//! (https://localhost:9202), user `elastic` / `changeme`. Skipped when nothing listens there.
//! Creates the throwaway index `ap-analysis-test` and removes it again, also after a failed
//! assertion.

mod common;

use std::sync::Arc;
use std::time::Duration;

use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::http::StatusCode;
use bytes::Bytes;
use common::{Harness, state_with};
use serde_json::{Value, json};

const INDEX: &str = "ap-analysis-test";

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
    let _ = client
        .send_write(
            &auth,
            WriteMethod::Delete,
            &format!("/{INDEX}"),
            None,
            Duration::from_secs(60),
        )
        .await;
    let create = json!({
        "settings": {"number_of_shards": 1, "number_of_replicas": 0, "analysis": {
            "analyzer": {"ap_custom": {"type": "custom", "tokenizer": "standard",
                                        "filter": ["lowercase", "asciifolding"]}},
            "normalizer": {"ap_norm": {"type": "custom", "filter": ["lowercase"]}},
            "filter": {"ap_stop": {"type": "stop", "stopwords": ["the"]}},
            "char_filter": {"ap_html": {"type": "html_strip"}}}},
        "mappings": {"properties": {
            "title": {"type": "text", "analyzer": "ap_custom",
                      "fields": {"raw": {"type": "keyword", "normalizer": "ap_norm"}}},
            "views": {"type": "long"}}}
    });
    let created = client
        .send_write(
            &auth,
            WriteMethod::Put,
            &format!("/{INDEX}"),
            Some(Bytes::from(create.to_string())),
            Duration::from_secs(60),
        )
        .await;
    let result = match created {
        Ok(_) => {
            let url = format!("https://localhost:{port}");
            tokio::spawn(async move { scenario(&url).await }).await
        }
        Err(e) => panic!("cannot create the test index: {e}"),
    };
    let _ = client
        .send_write(
            &auth,
            WriteMethod::Delete,
            &format!("/{INDEX}"),
            None,
            Duration::from_secs(60),
        )
        .await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn scenario(url: &str) {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"{url}\"\ninsecure = true\n"
    ))
    .unwrap();
    let mut h = Harness::new(state_with(config, Arc::new(DevAuthProvider)));
    h.login("elastic", "changeme").await;

    // The standard analyzer on a sentence.
    let r = h
        .post(
            "/api/c/es/analyze",
            &json!({"analyzer": "standard", "text": "The Quick Brown Fox's 2 tails"}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    let v = r.value();
    let words: Vec<&str> = v["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["token"].as_str().unwrap())
        .collect();
    assert_eq!(words, ["the", "quick", "brown", "fox's", "2", "tails"]);
    assert_eq!(v["tokens"][1]["start_offset"], 4);
    assert_eq!(v["tokens"][1]["end_offset"], 9);
    assert_eq!(v["tokens"][4]["type"], "<NUM>");
    assert_eq!(v["truncated"], false);

    // Explain on a custom chain.
    let r = h
        .post(
            "/api/c/es/analyze",
            &json!({"tokenizer": "standard", "char_filter": ["html_strip"],
                    "filter": ["lowercase", {"type": "stop", "stopwords": ["the"]}],
                    "text": "<b>The Caf\u{e9}</b>", "explain": true}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    let d = &r.value()["detail"];
    assert_eq!(d["custom_analyzer"], true);
    assert_eq!(d["char_filters"][0]["name"], "html_strip");
    assert_eq!(d["char_filters"][0]["filtered_text"][0], "The Caf\u{e9}");
    assert_eq!(d["tokenizer"]["name"], "standard");
    assert_eq!(d["token_filters"].as_array().unwrap().len(), 2);
    let last = d["token_filters"][1]["tokens"].as_array().unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0]["token"], "caf\u{e9}");

    // A named analyzer of the index, the field of the mapping, and the normalizer.
    let r = h
        .post(
            "/api/c/es/analyze",
            &json!({"index": INDEX, "analyzer": "ap_custom", "text": "Caf\u{e9} Cr\u{e8}me"}),
        )
        .await;
    assert_eq!(r.value()["tokens"][1]["token"], "creme", "{}", r.value());
    let r = h
        .post(
            "/api/c/es/analyze",
            &json!({"index": INDEX, "field": "title", "text": "Caf\u{e9}"}),
        )
        .await;
    assert_eq!(r.value()["tokens"][0]["token"], "cafe");
    let r = h
        .post(
            "/api/c/es/analyze",
            &json!({"index": INDEX, "normalizer": "ap_norm", "text": "Hello World"}),
        )
        .await;
    assert_eq!(r.value()["tokens"][0]["token"], "hello world");

    // What the index defines.
    let r = h.get(&format!("/api/c/es/analysis/{INDEX}")).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    let v = r.value();
    assert_eq!(v["analyzers"], json!(["ap_custom"]));
    assert_eq!(v["normalizers"], json!(["ap_norm"]));
    assert_eq!(v["filters"], json!(["ap_stop"]));
    assert_eq!(v["char_filters"], json!(["ap_html"]));
    let fields = v["fields"].as_array().unwrap();
    let paths: Vec<&str> = fields.iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["title", "title.raw"]);
    assert_eq!(fields[0]["analyzer"], "ap_custom");
    assert_eq!(fields[1]["normalizer"], "ap_norm");

    // Errors: Elasticsearch's own message and status survive.
    let r = h
        .post(
            "/api/c/es/analyze",
            &json!({"analyzer": "no_such_analyzer", "text": "x"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let v: Value = r.value();
    assert_eq!(v["error"]["kind"], "es_error");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no_such_analyzer")
    );
    let r = h.get("/api/c/es/analysis/ap-analysis-missing").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn es8_analysis() {
    run(9201).await;
}

#[tokio::test]
async fn es9_analysis() {
    run(9202).await;
}
