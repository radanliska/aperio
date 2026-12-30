//! `GET /api/c/{c}/mapping-fields` (the field names of the REST console autocomplete) against
//! real Elasticsearch 8 (https://localhost:9201) and 9 (https://localhost:9202), user `elastic` /
//! `changeme`. Skipped when nothing listens there. On a stack that refuses an action
//! (ReadonlyREST) the refusal must be a clear 403, and the test ends there.
//!
//! Creates the indices `apmf-test-1` (object, nested, multi-fields, a date) and `apmf-test-2`
//! (the same name with another type) and removes them again, also after a failed assertion.

mod common;

use ap_es::client::WriteMethod;
use axum::http::StatusCode;
use common::real::{connect, es, guarded, harness, quiet, refused, text};
use serde_json::{Value, json};

const FIRST: &str = "apmf-test-1";
const SECOND: &str = "apmf-test-2";

async fn run(port: u16) {
    let Some((client, auth)) = connect(port).await else {
        return;
    };
    let cleanup = || {
        let (client, auth) = (client.clone(), auth.clone());
        async move {
            for index in [FIRST, SECOND] {
                quiet(&client, &auth, WriteMethod::Delete, &format!("/{index}")).await;
            }
        }
    };
    cleanup().await;
    let setup = async {
        let settings = json!({"number_of_shards": 1, "number_of_replicas": 0});
        es(
            &client,
            &auth,
            WriteMethod::Put,
            &format!("/{FIRST}"),
            Some(&json!({"settings": settings, "mappings": {"properties": {
                "title": {"type": "text", "fields": {"keyword": {"type": "keyword", "ignore_above": 256}}},
                "created": {"type": "date"},
                "user": {"properties": {
                    "name": {"type": "keyword"},
                    "age": {"type": "long"},
                    "address": {"properties": {"city": {"type": "keyword"}}},
                }},
                "comments": {"type": "nested", "properties": {
                    "author": {"type": "keyword"},
                    "stars": {"type": "integer"},
                }},
            }}})),
        )
        .await?;
        es(
            &client,
            &auth,
            WriteMethod::Put,
            &format!("/{SECOND}"),
            Some(&json!({"settings": settings, "mappings": {"properties": {
                "title": {"type": "keyword"},
                "extra": {"type": "boolean"},
            }}})),
        )
        .await
    };
    if let Err(e) = setup.await {
        cleanup().await;
        if e.refusal(100).is_some() {
            eprintln!("SKIPPED: localhost:{port} does not allow creating indices: {e}");
            return;
        }
        panic!("setup failed: {e}");
    }
    guarded(port, scenario, cleanup).await;
}

fn kinds(v: &Value) -> Vec<(String, String)> {
    v["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["name"].as_str().unwrap().to_owned(),
                f["kind"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn pair(name: &str, kind: &str) -> (String, String) {
    (name.to_owned(), kind.to_owned())
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;

    // One index: objects, nested, and multi-fields come out as dotted names, sorted.
    let r = h
        .get(&format!("/api/c/es/mapping-fields?index={FIRST}"))
        .await;
    if refused("the mapping fields", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    assert_eq!(v["target"], FIRST);
    assert_eq!(v["indices_total"], 1, "{v}");
    assert!(v["max_indices"].as_u64().unwrap() >= 1);
    assert!(v["max_fields"].as_u64().unwrap() >= 100);
    assert_eq!(v["truncated"], false);
    assert!(v["refused"].is_null(), "{v}");
    assert_eq!(
        kinds(&v),
        [
            pair("comments", "nested"),
            pair("comments.author", "keyword"),
            pair("comments.stars", "integer"),
            pair("created", "date"),
            pair("title", "text"),
            pair("title.keyword", "keyword"),
            pair("user", "object"),
            pair("user.address", "object"),
            pair("user.address.city", "keyword"),
            pair("user.age", "long"),
            pair("user.name", "keyword"),
        ],
        "{v}"
    );

    // A pattern over both indices: the field the indices disagree on is `mixed`, and a field of
    // only one index is listed.
    let r = h.get("/api/c/es/mapping-fields?index=apmf-test-*").await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    assert_eq!(v["indices_total"], 2, "{v}");
    let all = kinds(&v);
    assert!(all.contains(&pair("title", "mixed")), "{v}");
    assert!(all.contains(&pair("extra", "boolean")), "{v}");
    assert!(all.contains(&pair("user.name", "keyword")), "{v}");
    // A comma list works like the pattern.
    let r = h
        .get(&format!("/api/c/es/mapping-fields?index={FIRST},{SECOND}"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(kinds(&r.value()), all);

    // Everything (`*`): either the fields, or the clear refusal of a wide target with the count.
    let r = h.get("/api/c/es/mapping-fields?index=*").await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    if v["refused"].is_null() {
        assert!(v["indices_total"].as_u64().unwrap() <= v["max_indices"].as_u64().unwrap());
        // Other indices of the cluster may map the same name differently (then it is `mixed`).
        assert!(kinds(&v).iter().any(|(n, _)| n == "user.age"), "{v}");
    } else {
        assert_eq!(v["refused"], "too_many_indices", "{v}");
        assert!(v["indices_total"].as_u64().unwrap() > v["max_indices"].as_u64().unwrap());
        assert!(v["fields"].as_array().unwrap().is_empty());
    }

    // No index is required; a target with a slash is a 400 before Elasticsearch is asked.
    let r = h.get("/api/c/es/mapping-fields").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    let r = h.get("/api/c/es/mapping-fields?index=a%2Fb").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));

    // A pattern that matches nothing is an empty list; a concrete missing name is not a crash.
    let r = h.get("/api/c/es/mapping-fields?index=apmf-nothing-*").await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert!(r.value()["fields"].as_array().unwrap().is_empty());
    let r = h.get("/api/c/es/mapping-fields?index=apmf-missing").await;
    assert!(
        r.status == StatusCode::OK || r.status == StatusCode::NOT_FOUND,
        "{}",
        text(&r)
    );
    if r.status == StatusCode::OK {
        assert!(r.value()["fields"].as_array().unwrap().is_empty());
    }
}

#[tokio::test]
async fn mapping_fields_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn mapping_fields_on_elasticsearch_8() {
    run(9201).await;
}
