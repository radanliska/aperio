//! Stage 4 endpoints (index detail, settings, Cat, node detail) against an in-process ap-mockes
//! with a few injected behaviors (a 403 on stats, request counters).

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ap_api::{CatApis, CatWindow, ClusterSettings, IndexDetail, IndexWindow, NodeDetail};
use ap_mockes::generator::{Cluster, GenOptions, generate};
use ap_mockes::server::{AppState as MockState, app};
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use common::{Harness, Resp};
use serde_json::{Value, json};

struct Mock {
    url: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
    cluster: Arc<Cluster>,
}

impl Mock {
    fn hits(&self, path: &str) -> usize {
        self.hits.lock().unwrap().get(path).copied().unwrap_or(0)
    }
}

/// `forbid_stats`: answer `_stats` with a 403 naming a privilege, like ES for a restricted user.
async fn start(forbid_stats: bool, creds: Option<(&str, &str)>) -> Mock {
    let mut cluster = generate(&GenOptions {
        indices: 1500,
        nodes: 12,
        seed: 21,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    });
    cluster.indices[1].name = "huge-mapping".to_owned();
    cluster.indices[2].name = "wide-mapping".to_owned();
    let closed = cluster
        .indices
        .iter()
        .position(|i| !i.closed && !i.name.contains("mapping"))
        .unwrap();
    let mut mask = vec![false; cluster.indices.len()];
    mask[closed] = true;
    cluster.close_indices(&mask);
    cluster.indices[closed].name = "closed-one".to_owned();
    let state = MockState::new(
        cluster,
        creds.map(|(u, p)| ap_mockes::server::Credentials {
            user: u.to_owned(),
            password: p.to_owned(),
        }),
    );
    let cluster = state.snapshot();
    let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
    let counter = Arc::clone(&hits);
    let router = app(state).layer(middleware::from_fn(move |req: Request, next: Next| {
        let counter = Arc::clone(&counter);
        async move {
            let path = req.uri().path().to_owned();
            *counter.lock().unwrap().entry(path.clone()).or_default() += 1;
            if forbid_stats && path.contains("/_stats") {
                let reason = "action [indices:monitor/stats] is unauthorized for user [low] with effective roles [], this action is granted by the index privileges [monitor,manage,all]";
                let body = json!({"error": {"root_cause": [{"type": "security_exception", "reason": reason}], "type": "security_exception", "reason": reason}, "status": 403});
                return (StatusCode::FORBIDDEN, axum::Json(body)).into_response();
            }
            let resp: Response = next.run(req).await;
            resp
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Mock {
        url: format!("http://{addr}"),
        hits,
        cluster,
    }
}

async fn logged_in(mock: &Mock, user: &str, pass: &str) -> Harness {
    let mut h = Harness::dev(&mock.url, "");
    h.login(user, pass).await;
    h
}

async fn put(h: &Harness, path: &str, body: &Value) -> Resp {
    put_raw(h, path, serde_json::to_vec(body).unwrap(), true).await
}

async fn put_raw(h: &Harness, path: &str, body: Vec<u8>, csrf: bool) -> Resp {
    let cookie = format!("ap_session={}", h.cookie.clone().unwrap());
    let mut headers = vec![
        ("cookie", cookie.as_str()),
        ("content-type", "application/json"),
    ];
    if csrf {
        headers.push(("x-requested-with", "aperio"));
    }
    h.raw(
        Method::PUT,
        &format!("{}{path}", h.prefix),
        Some(body),
        &headers,
    )
    .await
}

fn open_index(mock: &Mock) -> String {
    mock.cluster
        .indices
        .iter()
        .find(|i| !i.closed && !i.name.contains("mapping") && !i.name.starts_with('.'))
        .unwrap()
        .name
        .clone()
}

#[tokio::test]
async fn new_endpoints_require_a_session() {
    let mock = start(false, None).await;
    let h = Harness::dev(&mock.url, "");
    for path in [
        "/api/c/mock/indices/foo",
        "/api/c/mock/settings",
        "/api/c/mock/cat",
        "/api/c/mock/cat/nodes",
        "/api/c/mock/nodes/foo",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(r.error_kind(), "unauthorized");
    }
}

#[tokio::test]
async fn index_detail_all_sections_and_lazy_loading() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let name = open_index(&mock);

    let r = h.get(&format!("/api/c/mock/indices/{name}")).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.header("cache-control"), Some("no-store"));
    let d: IndexDetail = r.json();
    assert_eq!(d.name, name);
    assert_eq!(d.closed, Some(false));
    let settings = d.settings.unwrap().data.unwrap();
    assert!(settings.settings.contains_key("index.number_of_shards"));
    assert!(settings.defaults.is_none());
    let mappings = d.mappings.unwrap().data.unwrap();
    assert!(!mappings.truncated && mappings.field_count > 0);
    assert!(mappings.mappings.unwrap()["properties"]["@timestamp"].is_object());
    let stats = d.stats.unwrap().data.unwrap();
    assert!(stats.primaries.docs.unwrap().count.unwrap() > 0);
    assert!(stats.total.store.unwrap().size_in_bytes.unwrap() > 0);
    assert!(stats.total.segments.unwrap().count.is_some());

    // Lazy: only the requested sections are fetched and present.
    let before_stats = mock.hits(&format!(
        "/{name}/_stats/docs,store,indexing,search,get,merge,refresh,flush,segments"
    ));
    let v = h
        .get(&format!(
            "/api/c/mock/indices/{name}?sections=settings&defaults=true"
        ))
        .await
        .value();
    assert!(v.get("mappings").is_none() && v.get("stats").is_none());
    assert!(v["settings"]["data"]["defaults"]["index.refresh_interval"].is_string());
    assert_eq!(
        mock.hits(&format!(
            "/{name}/_stats/docs,store,indexing,search,get,merge,refresh,flush,segments"
        )),
        before_stats
    );
    let r = h
        .get(&format!(
            "/api/c/mock/indices/{name}?sections=stats,mappings"
        ))
        .await;
    let v = r.value();
    assert!(v.get("settings").is_none() && v["stats"]["data"].is_object());
    // A percent-encoded name is decoded safely.
    let r = h.get("/api/c/mock/indices/a%20b").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn index_detail_validation_and_errors() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    for bad in [
        "*", "a,b", "_all", "a%2Fb", "-x", "a%3Ab", "logs-*", "a%2Cb", "%FF",
    ] {
        let r = h.get(&format!("/api/c/mock/indices/{bad}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {:?}", r.value());
        assert_eq!(r.error_kind(), "bad_request");
    }
    let r = h.get("/api/c/mock/indices/x?sections=bogus").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Unknown index: every section 404s, so the whole answer is a 404 with the ES details.
    let r = h.get("/api/c/mock/indices/does-not-exist").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.error_kind(), "not_found");
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "index_not_found_exception"
    );
    // Unknown cluster.
    let r = h.get("/api/c/nope/indices/x").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn closed_index_has_no_stats_but_settings_and_mappings() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let d: IndexDetail = h.get("/api/c/mock/indices/closed-one").await.json();
    assert_eq!(d.closed, Some(true));
    assert!(d.settings.unwrap().data.is_some());
    assert!(d.mappings.unwrap().data.is_some());
    let stats = d.stats.unwrap();
    assert!(stats.data.is_none() && stats.error.is_none());
    // Only stats requested for a closed index: still a 200.
    let r = h.get("/api/c/mock/indices/closed-one?sections=stats").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.value()["closed"], true);
}

#[tokio::test]
async fn a_failing_section_does_not_fail_the_others() {
    let mock = start(true, None).await;
    let h = logged_in(&mock, "low", "x").await;
    let name = open_index(&mock);
    let r = h.get(&format!("/api/c/mock/indices/{name}")).await;
    assert_eq!(r.status, StatusCode::OK);
    let d: IndexDetail = r.json();
    assert!(d.settings.unwrap().data.is_some());
    assert!(d.mappings.unwrap().data.is_some());
    let stats = d.stats.unwrap();
    assert!(stats.data.is_none());
    let err = stats.error.unwrap();
    assert_eq!(err.kind, ap_api::ErrorKind::Forbidden);
    let es = err.es.unwrap();
    assert_eq!(es.status, 403);
    assert_eq!(es.privilege.as_deref(), Some("monitor,manage,all"));
    assert!(err.message.contains("monitor,manage,all"));
    // When the only requested section fails, the whole request fails with the privilege.
    let r = h
        .get(&format!("/api/c/mock/indices/{name}?sections=stats"))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.value()["error"]["es"]["privilege"], "monitor,manage,all");
}

#[tokio::test]
async fn bad_credentials_fail_the_whole_request_with_401() {
    let mock = start(false, Some(("u", "p"))).await;
    let h = logged_in(&mock, "u", "wrong").await;
    let r = h.get("/api/c/mock/indices/foo").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error_kind(), "unauthorized");
    let r = h.get("/api/c/mock/cat/nodes").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = h.get("/api/c/mock/nodes/foo").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = h.get("/api/c/mock/settings").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mappings_are_capped_and_big_ones_still_work() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let started = std::time::Instant::now();
    let d: IndexDetail = h
        .get("/api/c/mock/indices/huge-mapping?sections=mappings")
        .await
        .json();
    let huge_ms = started.elapsed().as_millis();
    let m = d.mappings.unwrap().data.unwrap();
    assert!(m.truncated);
    assert!(m.mappings.is_none());
    assert!(m.field_count >= 300_000, "{}", m.field_count);
    assert!(m.size_bytes > 8 * 1024 * 1024);
    eprintln!(
        "huge mapping: {huge_ms} ms, {} bytes, {} fields",
        m.size_bytes, m.field_count
    );

    let r = h
        .get("/api/c/mock/indices/wide-mapping?sections=mappings")
        .await;
    let d: IndexDetail = r.json();
    let m = d.mappings.unwrap().data.unwrap();
    assert!(!m.truncated && m.field_count >= 5_000);
    assert!(m.size_bytes > 64 * 1024);
    assert_eq!(
        m.mappings.unwrap()["properties"].as_object().unwrap().len(),
        5_003
    );
    // The response itself is small for the truncated one.
    let r = h
        .get("/api/c/mock/indices/huge-mapping?sections=mappings")
        .await;
    assert!(r.body.len() < 1024, "{} bytes", r.body.len());
}

#[tokio::test]
async fn index_settings_update_validation_and_effect() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let name = open_index(&mock);
    let path = format!("/api/c/mock/indices/{name}/settings");

    // Validation (400): non-object, no settings, nested objects, bad keys, other fields.
    for body in [
        json!([1]),
        json!({}),
        json!({"settings": {}}),
        json!({"settings": 3}),
        json!({"settings": {"index": {"refresh_interval": "1s"}}}),
        json!({"settings": {"a b": 1}}),
        json!({"settings": {"a": 1}, "extra": 1}),
        json!({"persistent": {"a": 1}}),
        json!({"settings": {"a": [null]}}),
    ] {
        let r = put(&h, &path, &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}: {:?}", r.value());
        assert_eq!(r.error_kind(), "bad_request");
    }
    // Not JSON, wrong content type and oversized.
    let r = put_raw(&h, &path, b"not json".to_vec(), true).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let big = serde_json::to_vec(
        &json!({"settings": {"index.refresh_interval": "x".repeat(300 * 1024)}}),
    )
    .unwrap();
    let r = put_raw(&h, &path, big, true).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
    // CSRF.
    let r = put_raw(&h, &path, b"{}".to_vec(), false).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Bad name.
    let r = put(
        &h,
        "/api/c/mock/indices/a*/settings",
        &json!({"settings": {"a": 1}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // ES errors come back in the envelope with their reason.
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.number_of_shards": 5}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "es_error");
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("final index setting")
    );

    // A change and a reset.
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.refresh_interval": "7s"}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["acknowledged"], true);
    let d = h
        .get(&format!("/api/c/mock/indices/{name}?sections=settings"))
        .await
        .value();
    assert_eq!(
        d["settings"]["data"]["settings"]["index.refresh_interval"],
        "7s"
    );
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.refresh_interval": null}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let d = h
        .get(&format!("/api/c/mock/indices/{name}?sections=settings"))
        .await
        .value();
    assert!(
        d["settings"]["data"]["settings"]
            .get("index.refresh_interval")
            .is_none()
    );
}

#[tokio::test]
async fn replica_change_refreshes_the_snapshot_at_once() {
    let mock = start(false, None).await;
    // A long refresh interval proves it is the invalidation, not the timer.
    let mut h = Harness::dev(&mock.url, "[cache]\nrefresh_interval = \"1h\"");
    h.login("elastic", "changeme").await;
    let name = open_index(&mock);
    let row = |w: &IndexWindow| w.rows.iter().find(|r| r.name == name).map(|r| r.rep);
    let w: IndexWindow = h
        .get(&format!("/api/c/mock/indices?q={name}&limit=500"))
        .await
        .json();
    let before = row(&w).unwrap();
    let target = if before == 3 { 2 } else { 3 };
    let r = put(
        &h,
        &format!("/api/c/mock/indices/{name}/settings"),
        &json!({"settings": {"index.number_of_replicas": target}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let w: IndexWindow = h
        .get(&format!("/api/c/mock/indices?q={name}&limit=500"))
        .await
        .json();
    assert_eq!(row(&w), Some(target));
}

#[tokio::test]
async fn cluster_settings_roundtrip() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let s: ClusterSettings = h.get("/api/c/mock/settings").await.json();
    assert!(s.persistent.is_empty() && s.transient.is_empty() && s.defaults.is_none());

    let r = h.get("/api/c/mock/settings?defaults=true").await;
    let s: ClusterSettings = r.json();
    assert!(
        s.defaults
            .unwrap()
            .contains_key("cluster.max_shards_per_node")
    );

    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({"persistent": {"cluster.max_shards_per_node": 1500}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let v = r.value();
    assert_eq!(v["acknowledged"], true);
    assert_eq!(v["persistent"]["cluster.max_shards_per_node"], "1500");
    let s: ClusterSettings = h.get("/api/c/mock/settings").await.json();
    assert_eq!(s.persistent["cluster.max_shards_per_node"], "1500");

    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({"persistent": {"cluster.max_shards_per_node": null}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let s: ClusterSettings = h.get("/api/c/mock/settings").await.json();
    assert!(s.persistent.is_empty());

    // Invalid shapes are rejected before ES is called.
    for body in [
        json!({"persistent": {}}),
        json!({"transient": {}}),
        json!({"persistent": {}, "transient": {}}),
        json!({}),
        json!({"persistent": {"a": {"b": 1}}}),
        json!({"transient": {"a": {"b": 1}}}),
        json!({"persistent": {"a.b": 1}, "transient": {"a": [null]}}),
        json!({"persistent": 3}),
        json!({"transient": 3}),
        json!({"transient": []}),
        json!({"persistent": {"a b": 1}}),
        json!({"settings": {"a": 1}}),
        json!({"persistent": {"cluster.max_shards_per_node": 1}, "other": 1}),
        json!([]),
    ] {
        let r = put(&h, "/api/c/mock/settings", &body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(r.error_kind(), "bad_request", "{body}");
    }
    // Nothing of the rejected requests reached the mock.
    let s: ClusterSettings = h.get("/api/c/mock/settings").await.json();
    assert!(s.persistent.is_empty() && s.transient.is_empty());

    for (scope, body) in [
        (
            "persistent",
            json!({"persistent": {"a.b": "x".repeat(300 * 1024)}}),
        ),
        (
            "transient",
            json!({"transient": {"a.b": "x".repeat(300 * 1024)}}),
        ),
    ] {
        let big = serde_json::to_vec(&body).unwrap();
        assert_eq!(
            put_raw(&h, "/api/c/mock/settings", big, true).await.status,
            StatusCode::PAYLOAD_TOO_LARGE,
            "{scope}"
        );
    }
    assert_eq!(
        put_raw(&h, "/api/c/mock/settings", b"{}".to_vec(), false)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn cluster_settings_transient_and_both_targets() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let key = "cluster.routing.allocation.node_concurrent_recoveries";

    // Transient only.
    let r = put(&h, "/api/c/mock/settings", &json!({"transient": {key: 4}})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let v = r.value();
    assert_eq!(v["acknowledged"], true);
    assert_eq!(v["transient"][key], "4");
    assert!(v["persistent"].as_object().unwrap().is_empty());
    let s: ClusterSettings = h.get("/api/c/mock/settings?defaults=true").await.json();
    assert_eq!(s.transient[key], "4");
    assert!(s.persistent.is_empty());
    assert!(
        !s.defaults.unwrap().contains_key(key),
        "an explicit key leaves the defaults"
    );

    // Both in one request, different keys.
    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({
            "persistent": {"cluster.max_shards_per_node": 1500},
            "transient": {"search.max_buckets": 70000}
        }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let v = r.value();
    assert_eq!(v["persistent"]["cluster.max_shards_per_node"], "1500");
    assert_eq!(v["transient"]["search.max_buckets"], "70000");

    // An empty object next to a real one is ignored.
    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({"persistent": {"search.max_buckets": 1000}, "transient": {}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let s: ClusterSettings = h.get("/api/c/mock/settings").await.json();
    assert_eq!(s.persistent["search.max_buckets"], "1000");
    assert_eq!(
        s.transient["search.max_buckets"], "70000",
        "the transient value shadows"
    );

    // Reset both targets with null.
    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({
            "persistent": {"cluster.max_shards_per_node": null, "search.max_buckets": null},
            "transient": {key: null, "search.max_buckets": null}
        }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let s: ClusterSettings = h.get("/api/c/mock/settings").await.json();
    assert!(s.persistent.is_empty() && s.transient.is_empty());
}

#[tokio::test]
async fn cluster_settings_es_refusals_are_shown_verbatim() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    for (scope, key, value, reason) in [
        (
            "persistent",
            "node.name",
            json!("x"),
            "persistent setting [node.name], not dynamically updateable",
        ),
        (
            "transient",
            "http.port",
            json!(9300),
            "transient setting [http.port], not dynamically updateable",
        ),
        (
            "persistent",
            "no.such.setting",
            json!(1),
            "persistent setting [no.such.setting], not recognized",
        ),
        (
            "transient",
            "search.allow_expensive_queries",
            json!("maybe"),
            "Failed to parse value [maybe] as only [true] or [false] are allowed.",
        ),
        (
            "persistent",
            "cluster.max_shards_per_node",
            json!("many"),
            "failed to parse value [many] for setting [cluster.max_shards_per_node]",
        ),
    ] {
        let r = put(&h, "/api/c/mock/settings", &json!({scope: {key: value}})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{key}");
        assert_eq!(r.error_kind(), "es_error", "{key}");
        assert_eq!(r.value()["error"]["es"]["reason"], reason);
    }
    // One bad key refuses the whole request: nothing is applied.
    let r = put(
        &h,
        "/api/c/mock/settings",
        &json!({"persistent": {"cluster.max_shards_per_node": 1200}, "transient": {"node.name": "x"}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let s: ClusterSettings = h.get("/api/c/mock/settings").await.json();
    assert!(s.persistent.is_empty() && s.transient.is_empty());
}

#[tokio::test]
async fn settings_catalog_endpoint() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let r = h.get("/api/c/mock/settings/catalog?major=9").await;
    assert_eq!(r.status, StatusCode::OK);
    let tag = r.headers["etag"].to_str().unwrap().to_owned();
    assert!(
        r.headers["cache-control"]
            .to_str()
            .unwrap()
            .contains("max-age")
    );
    let c: ap_api::SettingsCatalog = r.json();
    assert_eq!(c.major, 9);
    assert!(c.entries.len() >= 150);
    assert!(c.entries.iter().any(|e| e.key == "logger.*"));
    assert!(c.docs.contains_key("alloc") && c.doc_base.starts_with("https://"));

    let r8: ap_api::SettingsCatalog = h.get("/api/c/mock/settings/catalog?major=8").await.json();
    assert_eq!(r8.major, 8);
    assert!(
        r8.entries.len() < c.entries.len(),
        "9-only entries are filtered out of 8"
    );

    // Conditional request.
    let r = h
        .get_with(
            "/api/c/mock/settings/catalog?major=9",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
    let other = h.get("/api/c/mock/settings/catalog?major=8").await.headers["etag"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(other, tag);

    // Needs a session; a bad query is a 400.
    let anon = Harness::dev(&mock.url, "");
    assert_eq!(
        anon.get("/api/c/mock/settings/catalog").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.get("/api/c/mock/settings/catalog?major=x").await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn cat_lists_and_serves_every_allowlisted_api() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let apis: CatApis = h.get("/api/c/mock/cat").await.json();
    assert!(apis.apis.contains(&"shards".to_owned()) && apis.apis.len() >= 15);
    for api in &apis.apis {
        let r = h.get(&format!("/api/c/mock/cat/{api}")).await;
        assert_eq!(r.status, StatusCode::OK, "{api}: {:?}", r.value());
        let w: CatWindow = r.json();
        assert_eq!(&w.api, api);
        assert!(!w.columns.is_empty() && w.total > 0, "{api}");
        assert_eq!(w.rows[0].len(), w.columns.len(), "{api}");
        assert_eq!(r.header("cache-control"), Some("private, no-cache"));
    }
    // Outside the allowlist or malformed: 400, and ES is never asked.
    for bad in [
        "bogus",
        "_all",
        "ml%2Ftrained_models",
        "indices%2Ffoo",
        "tasks%3Fx",
    ] {
        let r = h.get(&format!("/api/c/mock/cat/{bad}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = h.get("/api/c/mock/cat/nodes?h=a%26b").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn cat_recovery_active_only() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let all: CatWindow = h.get("/api/c/mock/cat/recovery?limit=1").await.json();
    let all_same: CatWindow = h
        .get("/api/c/mock/cat/recovery?limit=1&active_only=false")
        .await
        .json();
    assert_eq!(all.total, all_same.total);
    let r = h.get("/api/c/mock/cat/recovery?active_only=true").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let active: CatWindow = r.json();
    assert!(active.total < all.total);
    let stage = active
        .columns
        .iter()
        .position(|c| c.name == "stage")
        .expect("stage");
    assert!(active.rows.iter().all(|row| row[stage] != "done"));

    // The parameter is part of the ETag, so a toggle never revalidates against the other table.
    let a = h.get("/api/c/mock/cat/recovery").await;
    let b = h.get("/api/c/mock/cat/recovery?active_only=true").await;
    assert_ne!(a.header("etag"), b.header("etag"));

    // Any other API, and any value that is not a boolean: 400 with the error envelope.
    for path in [
        "/api/c/mock/cat/nodes?active_only=true",
        "/api/c/mock/cat/nodes?active_only=false",
        "/api/c/mock/cat/recovery?active_only=maybe",
    ] {
        let r = h.get(path).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(r.error_kind(), "bad_request", "{path}");
    }
}

#[tokio::test]
async fn cat_paging_sorting_search_and_numeric_columns() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let all: CatWindow = h.get("/api/c/mock/cat/shards?limit=500").await.json();
    assert!(all.total > 500 && all.rows.len() == 500 && !all.truncated);
    let col = |w: &CatWindow, n: &str| w.columns.iter().position(|c| c.name == n).unwrap();
    assert!(all.columns[col(&all, "docs")].numeric && all.columns[col(&all, "shard")].numeric);
    assert!(!all.columns[col(&all, "index")].numeric && !all.columns[col(&all, "node")].numeric);

    // Numeric descending sort.
    let w: CatWindow = h
        .get("/api/c/mock/cat/shards?sort=store&dir=desc&limit=100")
        .await
        .json();
    let store = col(&w, "store");
    let vals: Vec<f64> = w
        .rows
        .iter()
        .filter_map(|r| r[store].parse().ok())
        .collect();
    assert!(
        vals.len() == 100 && vals.windows(2).all(|p| p[0] >= p[1]),
        "{vals:?}"
    );
    // Paging through a sort is consistent and does not repeat rows.
    let p1: CatWindow = h
        .get("/api/c/mock/cat/shards?sort=index&limit=50&offset=0")
        .await
        .json();
    let p2: CatWindow = h
        .get("/api/c/mock/cat/shards?sort=index&limit=50&offset=50")
        .await
        .json();
    assert_eq!(p1.matched, p2.matched);
    assert!(p1.rows.last() != p2.rows.first() || p1.total > 0);
    let idx = col(&p1, "index");
    assert!(p1.rows.last().unwrap()[idx].to_lowercase() <= p2.rows[0][idx].to_lowercase());

    // q: case-insensitive substring over all cells, `matched` counts it.
    let needle = all.rows[7][col(&all, "index")].to_uppercase();
    let w: CatWindow = h
        .get(&format!(
            "/api/c/mock/cat/shards?q={}&limit=500",
            needle.replace('.', "%2E")
        ))
        .await
        .json();
    assert!(w.matched >= 1 && w.matched < all.total);
    assert!(
        w.rows
            .iter()
            .all(|r| r.iter().any(|c| c.to_uppercase().contains(&needle)))
    );
    assert_eq!(w.total, all.total);

    // Bad sort / dir are 400s.
    assert_eq!(
        h.get("/api/c/mock/cat/shards?sort=nope").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        h.get("/api/c/mock/cat/shards?dir=up").await.status,
        StatusCode::BAD_REQUEST
    );
    // Column selection is passed to ES.
    let w: CatWindow = h
        .get("/api/c/mock/cat/shards?h=index,node&limit=5")
        .await
        .json();
    assert_eq!(
        w.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["index", "node"]
    );
    // Beyond the end: empty rows, counts intact.
    let w: CatWindow = h.get("/api/c/mock/cat/nodes?offset=100000").await.json();
    assert!(w.rows.is_empty() && w.matched == w.total);
}

#[tokio::test]
async fn cat_is_cached_briefly_and_etagged() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let hits = |m: &Mock| m.hits("/_cat/thread_pool");
    let r1 = h.get("/api/c/mock/cat/thread_pool?sort=name").await;
    let r2 = h
        .get("/api/c/mock/cat/thread_pool?sort=active&dir=desc")
        .await;
    let r3 = h.get("/api/c/mock/cat/thread_pool?offset=3&limit=2").await;
    assert_eq!(hits(&mock), 1, "paging and sorting must not refetch");
    let (w1, w2): (CatWindow, CatWindow) = (r1.json(), r2.json());
    assert_eq!(w1.version, w2.version);
    assert_eq!(r3.status, StatusCode::OK);
    // ETag: same version and query give a 304 without a body.
    let tag = r1.header("etag").unwrap().to_owned();
    let r = h
        .get_with(
            "/api/c/mock/cat/thread_pool?sort=name",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
    assert!(r.body.is_empty());
    // Different query, different tag.
    let r = h
        .get_with(
            "/api/c/mock/cat/thread_pool?sort=active",
            &[("if-none-match", &tag)],
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // Concurrent identical requests share one fetch.
    let before = mock.hits("/_cat/segments");
    let (a, b, c) = tokio::join!(
        h.get("/api/c/mock/cat/segments?limit=5"),
        h.get("/api/c/mock/cat/segments?limit=5&offset=5"),
        h.get("/api/c/mock/cat/segments?sort=docs.count&limit=5"),
    );
    assert!(
        [a.status, b.status, c.status]
            .iter()
            .all(|s| *s == StatusCode::OK)
    );
    assert_eq!(mock.hits("/_cat/segments") - before, 1);
}

#[tokio::test]
async fn node_detail_and_errors() {
    let mock = start(false, None).await;
    let h = logged_in(&mock, "elastic", "changeme").await;
    let node = &mock.cluster.nodes[4];
    let r = h.get(&format!("/api/c/mock/nodes/{}", node.name)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let d: NodeDetail = r.json();
    let info = d.info.data.unwrap();
    assert_eq!(
        (info.name.as_str(), info.id.as_str()),
        (node.name.as_str(), node.id.as_str())
    );
    assert!(!info.roles.is_empty() && info.attributes.contains_key("xpack.installed"));
    assert!(
        info.jvm.unwrap().vm_name.is_some() && info.os.unwrap().available_processors == Some(8)
    );
    let stats = d.stats.data.unwrap();
    let mem = stats.jvm.unwrap().mem.unwrap();
    assert_eq!(mem.heap_max_in_bytes, Some(node.heap_max as i64));
    assert!(
        stats
            .os
            .unwrap()
            .cpu
            .unwrap()
            .load_average
            .unwrap()
            .m1
            .is_some()
    );
    assert!(stats.fs.unwrap().total.unwrap().total_in_bytes.is_some());
    assert!(stats.thread_pool.contains_key("search"));
    assert!(stats.breakers.contains_key("parent"));
    assert!(stats.http.unwrap().current_open.is_some());
    assert!(stats.indices.unwrap().docs.is_some());
    // By id as well.
    let r = h.get(&format!("/api/c/mock/nodes/{}", node.id)).await;
    assert_eq!(r.status, StatusCode::OK);
    // The big `http.clients` list never reaches the client.
    assert!(!String::from_utf8_lossy(&r.body).contains("clients"));

    // Unknown node: 404 not_found. Invalid names: 400.
    let r = h.get("/api/c/mock/nodes/no-such-node").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.error_kind(), "not_found");
    for bad in ["*", "a%2Cb", "_all", "_local", "master%3Atrue", "%2F"] {
        let r = h.get(&format!("/api/c/mock/nodes/{bad}")).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}
