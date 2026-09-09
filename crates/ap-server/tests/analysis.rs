//! The Analysis endpoints (ARCHITECTURE 5.19) against the mock ES: analysis, explain, the
//! validation rules, the token cap, and the lookup of what an index defines.

mod common;

use axum::http::StatusCode;
use common::{Harness, Resp, start_mock};
use serde_json::{Value, json};

async fn harness() -> (Harness, String) {
    let url = start_mock(300, 4, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    let rows = h.get("/api/c/mock/indices?limit=100&q=logs-").await.value()["rows"].clone();
    let name = rows
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["name"].as_str())
        .find(|n| n.starts_with("logs-"))
        .expect("a logs- index")
        .to_owned();
    (h, name)
}

async fn analyze(h: &Harness, body: Value) -> Resp {
    h.post("/api/c/mock/analyze", &body).await
}

#[tokio::test]
async fn a_named_analyzer_returns_typed_tokens() {
    let (h, _) = harness().await;
    let r = analyze(
        &h,
        json!({"analyzer": "standard", "text": "The Quick fox, 42"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.value();
    let tokens = v["tokens"].as_array().unwrap();
    let words: Vec<&str> = tokens
        .iter()
        .map(|t| t["token"].as_str().unwrap())
        .collect();
    assert_eq!(words, ["the", "quick", "fox", "42"]);
    assert_eq!(tokens[0]["start_offset"], 0);
    assert_eq!(tokens[1]["end_offset"], 9);
    assert_eq!(tokens[3]["type"], "<NUM>");
    assert!(tokens[0].get("position_length").is_none());
    assert!(v.get("detail").is_none());
    assert_eq!(v["truncated"], false);
    assert!(v["took_ms"].is_number());
}

#[tokio::test]
async fn explain_returns_every_stage_of_a_custom_chain() {
    let (h, _) = harness().await;
    let r = analyze(
        &h,
        json!({"tokenizer": "standard", "char_filter": ["html_strip"],
               "filter": ["lowercase", {"type": "stop", "stopwords": ["the"]}],
               "text": "<p>The Fox</p>", "explain": true}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let d = &r.value()["detail"];
    assert_eq!(d["custom_analyzer"], true);
    assert_eq!(d["char_filters"][0]["name"], "html_strip");
    assert_eq!(d["char_filters"][0]["filtered_text"][0], "The Fox");
    assert_eq!(d["tokenizer"]["name"], "standard");
    assert_eq!(d["tokenizer"]["tokens"].as_array().unwrap().len(), 2);
    assert_eq!(d["token_filters"][0]["tokens"][0]["token"], "the");
    // The stop filter removed "the"; "fox" keeps its position.
    let after = d["token_filters"][1]["tokens"].as_array().unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["token"], "fox");
    assert_eq!(after[0]["position"], 1);
    assert_eq!(after[0]["position_length"], 1);
    assert!(after[0]["attributes"]["bytes"].is_string());
    assert!(r.value().get("tokens").is_none());
}

#[tokio::test]
async fn a_built_in_analyzer_explain_has_a_single_stage() {
    let (h, _) = harness().await;
    let r = analyze(
        &h,
        json!({"analyzer": "whitespace", "text": "A b", "explain": true}),
    )
    .await;
    let d = &r.value()["detail"];
    assert_eq!(d["custom_analyzer"], false);
    assert_eq!(d["analyzer"]["name"], "whitespace");
    assert_eq!(d["analyzer"]["tokens"][0]["token"], "A");
}

#[tokio::test]
async fn index_components_and_fields_are_usable() {
    let (h, index) = harness().await;
    let r = analyze(
        &h,
        json!({"index": index, "analyzer": "ap_text", "text": "<b>Caf\u{e9}</b> and the cat"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let words: Vec<String> = r.value()["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["token"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(words, ["cafe", "and", "cat"]);
    let r = analyze(
        &h,
        json!({"index": index, "field": "message", "text": "Hi There"}),
    )
    .await;
    assert_eq!(r.value()["tokens"][1]["token"], "there");
    let r = analyze(
        &h,
        json!({"index": index, "normalizer": "ap_lower", "text": "Hi There"}),
    )
    .await;
    assert_eq!(r.value()["tokens"][0]["token"], "hi there");
}

#[tokio::test]
async fn the_index_lookup_lists_names_and_text_fields() {
    let (h, index) = harness().await;
    let r = h.get(&format!("/api/c/mock/analysis/{index}")).await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.value();
    assert_eq!(v["analyzers"], json!(["ap_text", "ap_ws_lower"]));
    assert_eq!(v["normalizers"], json!(["ap_lower"]));
    assert_eq!(v["tokenizers"], json!(["ap_whitespace"]));
    assert_eq!(v["filters"], json!(["ap_stop"]));
    assert_eq!(v["char_filters"], json!(["ap_html"]));
    let fields = v["fields"].as_array().unwrap();
    let message = fields.iter().find(|f| f["path"] == "message").unwrap();
    assert_eq!(message["type"], "text");
    assert_eq!(message["analyzer"], "ap_text");
    assert!(
        fields
            .iter()
            .any(|f| f["path"] == "message.keyword" && f["type"] == "keyword")
    );
    assert!(fields.iter().any(|f| f["path"] == "host.name"));
    assert!(fields.iter().all(|f| f["path"] != "@timestamp"));
    assert_eq!(v["fields_truncated"], false);
    // An index without analysis settings still lists its fields.
    let other = h
        .get("/api/c/mock/indices?limit=1&q=metrics-")
        .await
        .value()["rows"][0]["name"]
        .as_str()
        .map(str::to_owned);
    if let Some(other) = other {
        let v = h
            .get(&format!("/api/c/mock/analysis/{other}"))
            .await
            .value();
        assert_eq!(v["analyzers"], json!([]));
        assert!(!v["fields"].as_array().unwrap().is_empty());
    }
}

#[tokio::test]
async fn bad_requests_are_400_before_anything_is_sent() {
    let (h, _) = harness().await;
    let cases = [
        json!({"analyzer": "standard", "tokenizer": "whitespace", "text": "x"}),
        json!({"analyzer": "standard", "normalizer": "n", "index": "i", "text": "x"}),
        json!({"field": "f", "text": "x"}),
        json!({"index": "a/b", "analyzer": "standard", "text": "x"}),
        json!({"index": "logs-*", "analyzer": "standard", "text": "x"}),
        json!({"text": ""}),
        json!({"text": ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"]}),
        json!({"text": "x".repeat(64 * 1024 + 1)}),
        json!({"text": "x", "attributes": ["keyword"]}),
        json!({"text": "x", "filter": [5]}),
        json!({"text": "x", "surprise": true}),
    ];
    for body in cases {
        let r = analyze(&h, body.clone()).await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "{}",
            body.to_string().chars().take(80).collect::<String>()
        );
        assert_eq!(r.error_kind(), "bad_request");
    }
}

#[tokio::test]
async fn elasticsearch_errors_come_through_in_the_standard_format() {
    let (h, _) = harness().await;
    let r = analyze(&h, json!({"analyzer": "nope", "text": "x"})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let v = r.value();
    assert_eq!(v["error"]["kind"], "es_error");
    assert!(v["error"]["message"].as_str().unwrap().contains("nope"));
    assert_eq!(v["error"]["es"]["status"], 400);
    let r = analyze(
        &h,
        json!({"index": "no-such-index", "analyzer": "standard", "text": "x"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h.get("/api/c/mock/analysis/no-such-index").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h.get("/api/c/mock/analysis/a%2Fb").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn long_token_lists_are_cut_at_the_cap() {
    let (h, _) = harness().await;
    let text = "a ".repeat(12_000);
    let r = analyze(&h, json!({"analyzer": "whitespace", "text": text})).await;
    assert_eq!(r.status, StatusCode::OK);
    let v = r.value();
    assert_eq!(v["tokens"].as_array().unwrap().len(), 10_000);
    assert_eq!(v["truncated"], true);
}

#[tokio::test]
async fn a_post_without_the_csrf_header_is_refused() {
    let (h, _) = harness().await;
    let base = [("content-type", "application/json")];
    let r = h
        .raw(
            axum::http::Method::POST,
            "/api/c/mock/analyze",
            Some(serde_json::to_vec(&json!({"analyzer": "standard", "text": "x"})).unwrap()),
            &base,
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}
