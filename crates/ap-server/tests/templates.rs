//! The Templates endpoints (ARCHITECTURE 5.20) against the mock ES: the three lists (paging,
//! sort, search, ETag, used-by), one template with its body, writes (create refuses an existing
//! name, composition, validation), deletes (a component template in use is refused with
//! Elasticsearch's reason), legacy templates as read-only, and the simulation.

mod common;

use axum::http::StatusCode;
use common::{Harness, Resp, start_mock};
use serde_json::{Value, json};

async fn setup() -> Harness {
    let url = start_mock(50, 4, None).await;
    let mut h = Harness::dev(&url, "");
    h.login("alice", "pw").await;
    h
}

async fn list(h: &Harness, kind: &str, query: &str) -> Value {
    let r = h
        .get(&format!("/api/c/mock/templates/{kind}?{query}"))
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    r.value()
}

fn names(w: &Value) -> Vec<String> {
    w["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_owned())
        .collect()
}

fn es_reason(r: &Resp) -> String {
    r.value()["error"]["es"]["reason"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn url(kind: &str, name: &str) -> String {
    format!("/api/c/mock/templates/{kind}/{name}")
}

#[tokio::test]
async fn the_composable_list_has_the_summary_fields() {
    let h = setup().await;
    let w = list(&h, "composable", "").await;
    assert_eq!(w["total"], 5);
    assert_eq!(
        names(&w),
        [
            "mock-app",
            "mock-catchall-low",
            "mock-ds",
            "mock-logs",
            "mock-metrics"
        ]
    );
    let app = &w["rows"][0];
    assert_eq!(app["priority"], 150);
    assert_eq!(
        app["composed_of"],
        json!(["mock-base-settings", "mock-app-mappings"])
    );
    assert_eq!(app["version"], 4);
    assert_eq!(app["has_meta"], true);
    assert_eq!(app["data_stream"], false);
    let ds = &w["rows"][2];
    assert_eq!(ds["data_stream"], true);
    assert_eq!(ds["allow_auto_create"], true);
    // The list never carries settings or mappings.
    assert!(app.get("template").is_none() && app.get("settings").is_none());
    // `mock-metrics` and the low catch-all share `metrics-*`.
    assert_eq!(w["rows"][4]["overlaps"], json!(["mock-catchall-low"]));
}

#[tokio::test]
async fn paging_sort_and_search() {
    let h = setup().await;
    let page = list(&h, "composable", "limit=2&offset=1").await;
    assert_eq!(names(&page), ["mock-catchall-low", "mock-ds"]);
    assert_eq!(page["matched"], 5);
    let by_priority = list(&h, "composable", "sort=priority&dir=desc").await;
    assert_eq!(names(&by_priority)[0], "mock-logs");
    let found = list(&h, "composable", "q=app").await;
    assert_eq!(names(&found), ["mock-app"]);
    // Components are searched too.
    let by_component = list(&h, "composable", "q=mock-app-mappings").await;
    assert_eq!(names(&by_component), ["mock-app"]);
    // A pattern matches one whole value of any column: the name of `mock-metrics`, and the
    // overlaps column of the low catch-all, which lists it.
    let glob = list(&h, "composable", "q=mock-met*").await;
    assert_eq!(names(&glob), ["mock-catchall-low", "mock-metrics"]);
    let r = h.get("/api/c/mock/templates/composable?sort=nope").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h.get("/api/c/mock/templates/strange").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn etag_answers_304_while_the_list_is_unchanged() {
    let h = setup().await;
    let r = h.get("/api/c/mock/templates/composable").await;
    let tag = r.header("etag").expect("etag").to_owned();
    let again = h
        .get_with(
            "/api/c/mock/templates/composable",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn component_templates_know_who_uses_them() {
    let h = setup().await;
    let w = list(&h, "component", "").await;
    assert_eq!(
        names(&w),
        ["mock-app-mappings", "mock-base-settings", "mock-unused"]
    );
    let base = &w["rows"][1];
    assert_eq!(base["used_by"], json!(["mock-app", "mock-ds"]));
    assert_eq!(base["used_by_count"], 2);
    assert_eq!(base["has_meta"], true);
    assert_eq!(base["version"], 2);
    assert_eq!(w["rows"][2]["used_by_count"], 0);
    let d = h.get(&url("component", "mock-base-settings")).await.value();
    assert_eq!(d["kind"], "component");
    assert_eq!(d["used_by"], json!(["mock-app", "mock-ds"]));
    assert_eq!(
        d["body"]["template"]["settings"]["index"]["number_of_shards"],
        "1"
    );
}

#[tokio::test]
async fn detail_returns_the_full_body() {
    let h = setup().await;
    let d = h.get(&url("composable", "mock-logs")).await.value();
    assert_eq!(d["name"], "mock-logs");
    assert_eq!(d["body"]["index_patterns"], json!(["logs-*"]));
    assert_eq!(
        d["body"]["template"]["mappings"]["properties"]["message"]["type"],
        "text"
    );
    let r = h.get(&url("composable", "nothing")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = h.get(&url("composable", "_bad")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn legacy_templates_are_listed_and_read_only() {
    let h = setup().await;
    let w = list(&h, "legacy", "").await;
    assert_eq!(names(&w), ["legacy-logs", "legacy-old"]);
    assert_eq!(w["rows"][1]["order"], 5);
    assert_eq!(w["rows"][1]["index_patterns"], json!(["old-*", "older-*"]));
    let d = h.get(&url("legacy", "legacy-logs")).await.value();
    assert_eq!(d["body"]["settings"]["index"]["number_of_shards"], "1");
    let r = h
        .put(&url("legacy", "x"), &json!({"index_patterns": ["x-*"]}))
        .await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert!(
        r.value()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("read-only")
    );
    let r = h.delete(&url("legacy", "legacy-logs")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(list(&h, "legacy", "").await["total"], 2);
}

/// Elasticsearch 9.4 and later report `created_date_millis` and `modified_date_millis` for a stored
/// template and refuse them in a request: the body the editor starts from must not carry them,
/// so saving and simulating what was loaded works (the mock refuses them like Elasticsearch does).
#[tokio::test]
async fn the_body_to_edit_has_no_system_managed_dates_and_can_be_saved_and_simulated() {
    let h = setup().await;
    for (kind, name) in [
        ("composable", "mock-logs"),
        ("component", "mock-base-settings"),
    ] {
        let d = h.get(&url(kind, name)).await.value();
        let body = d["body"].clone();
        for key in [
            "created_date",
            "created_date_millis",
            "modified_date",
            "modified_date_millis",
        ] {
            assert!(body.get(key).is_none(), "{kind}: {key} in {body}");
        }
        let r = h.put(&url(kind, name), &body).await;
        assert_eq!(
            r.status,
            StatusCode::OK,
            "{kind}: {}",
            String::from_utf8_lossy(&r.body)
        );
    }
    let d = h.get(&url("composable", "mock-logs")).await.value();
    let r = h
        .post("/api/c/mock/template-simulate?name=mock-logs", &d["body"])
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    // Through the generic REST path the refusal of Elasticsearch is not hidden.
    let mut with_dates = d["body"].clone();
    with_dates["created_date_millis"] = json!(1);
    let r = h.put(&url("composable", "mock-logs"), &with_dates).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        es_reason(&r).contains("managed by the system"),
        "{}",
        es_reason(&r)
    );
}

#[tokio::test]
async fn create_update_and_delete_a_composable_template() {
    let h = setup().await;
    let body = json!({"index_patterns": ["fresh-*"], "priority": 10,
        "composed_of": ["mock-unused"], "template": {"settings": {"index": {"number_of_shards": "3"}}}});
    let r = h
        .put(
            &format!("{}?create=true", url("composable", "fresh")),
            &body,
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.value()["acknowledged"], true);
    // The list shows it at once (the write invalidated the cache).
    let w = list(&h, "composable", "q=fresh").await;
    assert_eq!(names(&w), ["fresh"]);
    assert_eq!(
        list(&h, "component", "").await["rows"][2]["used_by"],
        json!(["fresh"])
    );
    // create=true must not overwrite.
    let r = h
        .put(
            &format!("{}?create=true", url("composable", "fresh")),
            &body,
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        es_reason(&r).contains("already exists"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    // Without it the template is replaced.
    let mut changed = body.clone();
    changed["priority"] = json!(11);
    let r = h.put(&url("composable", "fresh"), &changed).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        h.get(&url("composable", "fresh")).await.value()["body"]["priority"],
        11
    );
    let r = h.delete(&url("composable", "fresh")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(list(&h, "composable", "q=fresh").await["matched"], 0);
    let r = h.delete(&url("composable", "fresh")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn elasticsearch_refusals_come_back_verbatim() {
    let h = setup().await;
    // A missing component template.
    let r = h
        .put(
            &url("composable", "broken"),
            &json!({"index_patterns": ["b-*"], "composed_of": ["no-such-component"]}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        es_reason(&r).contains("no-such-component"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    // The same priority and overlapping patterns.
    let r = h
        .put(
            &url("composable", "clash"),
            &json!({"index_patterns": ["logs-*"], "priority": 200}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        es_reason(&r).contains("same priority"),
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    // Missing patterns.
    let r = h.put(&url("composable", "empty"), &json!({})).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "invalid_index_template_exception"
    );
}

#[tokio::test]
async fn validation_happens_before_anything_is_sent() {
    let h = setup().await;
    for name in ["_x", "-x", "a%20b", "a%2Fb", "a%2Cb", "a%23b", "a%2Ab"] {
        let r = h
            .put(
                &url("composable", name),
                &json!({"index_patterns": ["x-*"]}),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{name}");
        assert_eq!(r.error_kind(), "bad_request", "{name}");
    }
    let r = h.put(&url("composable", "ok"), &json!([1, 2])).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = h
        .post("/api/c/mock/template-simulate", &json!("text"))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(list(&h, "composable", "").await["total"], 5);
}

#[tokio::test]
async fn a_component_template_in_use_cannot_be_deleted_and_the_reason_is_verbatim() {
    let h = setup().await;
    let r = h.delete(&url("component", "mock-base-settings")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let reason = es_reason(&r);
    assert!(reason.contains("still in use"), "{reason}");
    assert!(
        reason.contains("mock-app") && reason.contains("mock-ds"),
        "{reason}"
    );
    // An unused one goes.
    let r = h.delete(&url("component", "mock-unused")).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(list(&h, "component", "").await["total"], 2);
    let r = h.delete(&url("component", "mock-unused")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn create_a_component_template_with_the_create_option() {
    let h = setup().await;
    let body = json!({"template": {"mappings": {"properties": {"host": {"type": "keyword"}}}},
        "version": 1, "_meta": {"note": "x"}});
    let path = format!("{}?create=true", url("component", "mock-new"));
    assert_eq!(h.put(&path, &body).await.status, StatusCode::OK);
    let r = h.put(&path, &body).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(es_reason(&r).contains("already exists"));
    let w = list(&h, "component", "q=new").await;
    assert_eq!(w["rows"][0]["has_meta"], true);
    assert_eq!(w["rows"][0]["version"], 1);
}

#[tokio::test]
async fn simulation_of_a_body_and_of_a_stored_template() {
    let h = setup().await;
    let r = h
        .post(
            "/api/c/mock/template-simulate",
            &json!({"index_patterns": ["sim-*"], "priority": 300,
                "composed_of": ["mock-base-settings", "mock-app-mappings"],
                "template": {"settings": {"index": {"refresh_interval": "9s"}},
                              "aliases": {"sim-all": {}}}}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let v = r.value();
    assert_eq!(v["settings"]["index.number_of_shards"], "1", "{v}");
    assert_eq!(v["settings"]["index.refresh_interval"], "9s");
    assert_eq!(v["mappings"]["properties"]["level"]["type"], "keyword");
    assert!(v["aliases"]["sim-all"].is_object());
    // Only what overlaps and loses is reported.
    assert_eq!(v["overlapping"], json!([]));
    let r = h
        .post(
            &format!("{}/simulate", url("composable", "mock-app")),
            &json!({}),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let v = r.value();
    assert_eq!(v["settings"]["index.number_of_replicas"], "1");
    assert!(v["aliases"]["app-all"].is_object());
    // An edited stored template does not clash with itself when its name is given.
    let edited = json!({"index_patterns": ["app-*"], "priority": 150,
        "template": {"settings": {"index": {"refresh_interval": "1s"}}}});
    let r = h
        .post("/api/c/mock/template-simulate?name=mock-app", &edited)
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    assert_eq!(r.value()["settings"]["index.refresh_interval"], "1s");
    // A body with a missing component is Elasticsearch's own refusal.
    let r = h
        .post(
            "/api/c/mock/template-simulate",
            &json!({"index_patterns": ["x-*"], "composed_of": ["gone"]}),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(es_reason(&r).contains("gone"));
    let r = h
        .post(
            &format!("{}/simulate", url("composable", "missing")),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_generic_preview_sees_templates_written_here() {
    let h = setup().await;
    let body = json!({"index_patterns": ["zz-*"], "priority": 900,
        "template": {"settings": {"index": {"number_of_shards": "7"}}}});
    assert_eq!(
        h.put(&url("composable", "zz"), &body).await.status,
        StatusCode::OK
    );
    let p = h
        .get("/api/c/mock/index-template-preview?name=zz-1")
        .await
        .value();
    assert_eq!(p["template"]["name"], "zz", "{p}");
    assert_eq!(p["settings"]["index.number_of_shards"], "7");
}
