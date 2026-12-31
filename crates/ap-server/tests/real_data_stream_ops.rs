//! Manual rollover and delete of a data stream against real Elasticsearch 8
//! (https://localhost:9201) and 9 (https://localhost:9202), user `elastic` / `changeme`. Skipped
//! when nothing listens there. On a stack that refuses an action (ReadonlyREST) the refusal must
//! be a clear 403, and the test ends there.
//!
//! Creates the index template `apds-test-tpl` and the data stream `apds-test`, rolls it over
//! (dry run, unmet and met conditions, unconditional), deletes it, and removes the template
//! again, also after a failed assertion.

mod common;

use ap_es::client::WriteMethod;
use axum::http::StatusCode;
use common::real::{connect, es, es_get, guarded, harness, quiet, refused, text};
use serde_json::json;

const STREAM: &str = "apds-test";
const TEMPLATE: &str = "apds-test-tpl";

async fn run(port: u16) {
    let Some((client, auth)) = connect(port).await else {
        return;
    };
    let cleanup = || {
        let (client, auth) = (client.clone(), auth.clone());
        async move {
            quiet(
                &client,
                &auth,
                WriteMethod::Delete,
                &format!("/_data_stream/{STREAM}"),
            )
            .await;
            quiet(
                &client,
                &auth,
                WriteMethod::Delete,
                &format!("/_index_template/{TEMPLATE}"),
            )
            .await;
        }
    };
    cleanup().await;
    let setup = async {
        es(
            &client,
            &auth,
            WriteMethod::Put,
            &format!("/_index_template/{TEMPLATE}"),
            Some(&json!({
                "index_patterns": [format!("{STREAM}*")],
                "data_stream": {},
                "priority": 500,
                "template": {"settings": {"number_of_shards": 1, "number_of_replicas": 0}},
            })),
        )
        .await?;
        es(
            &client,
            &auth,
            WriteMethod::Put,
            &format!("/_data_stream/{STREAM}"),
            None,
        )
        .await?;
        es(
            &client,
            &auth,
            WriteMethod::Post,
            &format!("/{STREAM}/_doc?refresh=true"),
            Some(&json!({"@timestamp": "2026-12-30T10:00:00Z", "message": "one"})),
        )
        .await
    };
    if let Err(e) = setup.await {
        if e.refusal(100).is_some() {
            eprintln!("SKIPPED: localhost:{port} does not allow creating a data stream: {e}");
            cleanup().await;
            return;
        }
        cleanup().await;
        panic!("setup failed: {e}");
    }
    guarded(port, scenario, cleanup).await;
}

async fn scenario(port: u16) {
    let mut h = harness(port);
    h.login("elastic", "changeme").await;
    let (client, auth) = common::real::admin(port);
    let one = format!("/api/c/es/data-streams/{STREAM}");

    // The stream is listed and has one backing index, the write index.
    let r = h.get(&format!("/api/c/es/data-streams?q={STREAM}")).await;
    if refused("data stream list", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let w = r.value();
    assert_eq!(w["matched"], 1, "{w}");
    assert_eq!(w["rows"][0]["name"], STREAM);
    assert_eq!(w["rows"][0]["indices"], 1);
    assert_eq!(w["rows"][0]["generation"], 1);
    assert_eq!(w["rows"][0]["template"], TEMPLATE);
    let d = h.get(&one).await.value();
    let first = d["backing"][0]["name"].as_str().unwrap().to_owned();
    assert!(first.starts_with(&format!(".ds-{STREAM}-")), "{first}");
    assert_eq!(d["backing"][0]["write_index"], true);

    // Names that are not one literal stream never reach Elasticsearch.
    let r = h
        .post("/api/c/es/data-streams/apds-test*/rollover", &json!({}))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    let r = h
        .post(
            &format!("{one}/rollover"),
            &json!({"conditions": {"max_age": "7x"}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));
    let r = h.delete("/api/c/es/data-streams/apds-test*").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", text(&r));

    // A dry run answers what would happen and changes nothing.
    let r = h
        .post(
            &format!("{one}/rollover"),
            &json!({"dry_run": true, "conditions": {"max_docs": 1_000_000, "max_age": "7d"}}),
        )
        .await;
    if refused("data stream rollover (dry run)", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    assert_eq!(v["stream"], STREAM);
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["rolled_over"], false);
    assert_eq!(v["old_index"], first.as_str(), "{v}");
    let conditions = v["conditions"].as_array().unwrap();
    assert_eq!(conditions.len(), 2, "{v}");
    assert!(
        conditions
            .iter()
            .any(|c| c["condition"] == "max_docs: 1000000" && c["met"] == false),
        "{v}"
    );
    assert!(
        conditions
            .iter()
            .any(|c| c["condition"] == "max_age: 7d" && c["met"] == false),
        "{v}"
    );
    assert_eq!(
        h.get(&one).await.value()["backing"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Conditions that are not met: nothing rolls over.
    let r = h
        .post(
            &format!("{one}/rollover"),
            &json!({"conditions": {"max_docs": 1_000_000}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["rolled_over"], false, "{}", text(&r));
    assert_eq!(
        h.get(&one).await.value()["backing"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A condition that is met (one document): a new backing index, the old one stays.
    let r = h
        .post(
            &format!("{one}/rollover"),
            &json!({"conditions": {"max_docs": 1}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    assert_eq!(v["rolled_over"], true, "{v}");
    assert_eq!(v["acknowledged"], true);
    assert_eq!(v["old_index"], first.as_str());
    let second = v["new_index"].as_str().unwrap().to_owned();
    assert!(second.ends_with("-000002"), "{second}");
    let d = h.get(&one).await.value();
    assert_eq!(d["generation"], 2);
    let names: Vec<&str> = d["backing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, [first.as_str(), second.as_str()], "{d}");
    assert_eq!(d["backing"][1]["write_index"], true);
    assert_eq!(d["backing"][0]["write_index"], false);
    // The list sees the new generation at once (the write dropped the cached table).
    let w = h
        .get(&format!("/api/c/es/data-streams?q={STREAM}"))
        .await
        .value();
    assert_eq!(w["rows"][0]["indices"], 2, "{w}");

    // The new index is empty, so the same condition is not met again.
    let r = h
        .post(
            &format!("{one}/rollover"),
            &json!({"conditions": {"max_docs": 1}}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    assert_eq!(r.value()["rolled_over"], false, "{}", text(&r));

    // Without conditions it always rolls over.
    let r = h.post(&format!("{one}/rollover"), &json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    assert_eq!(v["rolled_over"], true, "{v}");
    assert_eq!(v["old_index"], second.as_str());
    assert!(v["new_index"].as_str().unwrap().ends_with("-000003"), "{v}");
    assert!(v["conditions"].as_array().unwrap().is_empty());
    assert_eq!(
        h.get(&one).await.value()["backing"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // A stream that does not exist: Elasticsearch 8.19 and 9 answer 404, 8.15 answers 400
    // (illegal_argument_exception "rollover target [...] does not exist"). Aperio relays the status.
    let r = h
        .post("/api/c/es/data-streams/apds-missing/rollover", &json!({}))
        .await;
    assert!(
        r.status == StatusCode::NOT_FOUND || r.status == StatusCode::BAD_REQUEST,
        "{}",
        text(&r)
    );

    // Delete: the stream and all three backing indices are gone.
    let r = h.delete(&one).await;
    if refused("data stream delete", &r) {
        return;
    }
    assert_eq!(r.status, StatusCode::OK, "{}", text(&r));
    let v = r.value();
    assert_eq!(v["stream"], STREAM);
    assert_eq!(v["acknowledged"], true);
    let streams = es_get(&client, &auth, &format!("/_data_stream/{STREAM}")).await;
    assert!(streams.is_err(), "the stream still exists: {streams:?}");
    let left = es_get(
        &client,
        &auth,
        &format!("/_cat/indices/.ds-{STREAM}-*?format=json&expand_wildcards=all"),
    )
    .await
    .unwrap();
    assert!(left.as_array().unwrap().is_empty(), "{left}");
    let r = h.get(&one).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));
    let w = h
        .get(&format!("/api/c/es/data-streams?q={STREAM}"))
        .await
        .value();
    assert_eq!(w["matched"], 0, "{w}");
    let r = h.delete(&one).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", text(&r));
}

#[tokio::test]
async fn data_stream_rollover_and_delete_on_elasticsearch_9() {
    run(9202).await;
}

#[tokio::test]
async fn data_stream_rollover_and_delete_on_elasticsearch_8() {
    run(9201).await;
}
