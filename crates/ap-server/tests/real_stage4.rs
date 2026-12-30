//! Stage 4 against real Elasticsearch 8 (https://localhost:9201) and 9 (https://localhost:9202),
//! user `elastic` / `changeme`. Skipped when nothing listens there. Uses throwaway indices,
//! users and roles with unique names and restores the cluster settings it touches.

mod common;

use std::time::Duration;

use ap_api::{CatWindow, ClusterSettings, IndexDetail, IndexWindow, NodeDetail, NodeWindow};
use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::body::Bytes;
use axum::http::{Method, StatusCode};
use common::{Harness, Resp, state_with};
use serde_json::{Value, json};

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

struct Admin {
    client: EsClient,
    auth: BasicAuth,
}

impl Admin {
    fn new(port: u16) -> Self {
        Self {
            client: EsClient::new(
                &EsTarget {
                    base_url: format!("https://localhost:{port}"),
                    insecure: true,
                    ca_pem: None,
                    client_identity: None,
                },
                ClientOptions::default(),
            )
            .unwrap(),
            auth: BasicAuth::new("elastic", "changeme"),
        }
    }

    async fn send(
        &self,
        method: WriteMethod,
        path: &str,
        body: Option<Value>,
    ) -> Result<Bytes, ap_es::EsError> {
        self.client
            .send_write(
                &self.auth,
                method,
                path,
                body.map(|b| Bytes::from(serde_json::to_vec(&b).unwrap())),
                Duration::from_secs(60),
            )
            .await
    }
}

fn harness(port: u16) -> Harness {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    Harness::new(state_with(config, std::sync::Arc::new(DevAuthProvider)))
}

async fn put(h: &Harness, path: &str, body: &Value) -> Resp {
    let cookie = format!("ap_session={}", h.cookie.clone().unwrap());
    h.raw(
        Method::PUT,
        &format!("{}{path}", h.prefix),
        Some(serde_json::to_vec(body).unwrap()),
        &[
            ("cookie", cookie.as_str()),
            ("content-type", "application/json"),
            ("x-requested-with", "aperio"),
        ],
    )
    .await
}

fn unique(prefix: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{prefix}-{}-{}", std::process::id(), nanos % 1_000_000_000)
}

async fn run(port: u16, major: &str) {
    if !reachable(port).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return;
    }
    let admin = Admin::new(port);
    if admin.client.info(&admin.auth).await.is_err() {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return;
    }
    let open = unique("apt.open");
    let closed = unique("apt.closed");
    let user = unique("apt-user");
    let role = unique("apt-role");
    let names = (open.clone(), closed.clone(), user.clone(), role.clone());
    let major = major.to_owned();
    let result = tokio::spawn(async move {
        scenario(port, &major, &open, &closed, &user, &role).await;
    })
    .await;
    // Always clean up, also after a failed assertion.
    let (open, closed, user, role) = names;
    for idx in [&open, &closed] {
        let _ = admin
            .send(WriteMethod::Delete, &format!("/{idx}"), None)
            .await;
    }
    let _ = admin
        .send(
            WriteMethod::Delete,
            &format!("/_security/user/{user}"),
            None,
        )
        .await;
    let _ = admin
        .send(
            WriteMethod::Delete,
            &format!("/_security/role/{role}"),
            None,
        )
        .await;
    if let Err(e) = result {
        std::panic::resume_unwind(e.into_panic());
    }
}

async fn scenario(port: u16, major: &str, open: &str, closed: &str, user: &str, role: &str) {
    let admin = Admin::new(port);
    // Throwaway indices: one open with a mapping and a document, one closed.
    admin
        .send(
            WriteMethod::Put,
            &format!("/{open}"),
            Some(json!({
                "settings": {"number_of_replicas": 0},
                "mappings": {"properties": {
                    "a": {"type": "keyword", "fields": {"t": {"type": "text"}}},
                    "o": {"properties": {"x": {"type": "long"}}}
                }}
            })),
        )
        .await
        .unwrap();
    admin
        .send(
            WriteMethod::Put,
            &format!("/{open}/_doc/1?refresh=true"),
            Some(json!({"a": "x", "o": {"x": 1}})),
        )
        .await
        .unwrap();
    admin
        .send(
            WriteMethod::Put,
            &format!("/{closed}"),
            Some(json!({"settings": {"number_of_replicas": 0}})),
        )
        .await
        .unwrap();
    admin
        .send(WriteMethod::Post, &format!("/{closed}/_close"), None)
        .await
        .unwrap();

    let mut h = harness(port);
    h.login("elastic", "changeme").await;

    // ---- index detail ----
    let r = h
        .get(&format!("/api/c/es/indices/{open}?defaults=true"))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let d: IndexDetail = r.json();
    assert_eq!(d.closed, Some(false));
    let settings = d.settings.unwrap().data.unwrap();
    assert_eq!(settings.settings["index.number_of_replicas"], "0");
    assert!(settings.settings.contains_key("index.uuid"));
    assert!(settings.defaults.unwrap().len() > 50);
    let mappings = d.mappings.unwrap().data.unwrap();
    assert_eq!(mappings.field_count, 4);
    assert!(!mappings.truncated);
    assert_eq!(
        mappings.mappings.unwrap()["properties"]["a"]["fields"]["t"]["type"],
        "text"
    );
    let stats = d.stats.unwrap().data.unwrap();
    assert_eq!(stats.primaries.docs.as_ref().unwrap().count, Some(1));
    assert_eq!(stats.total.docs.unwrap().count, Some(1));
    assert!(stats.total.store.unwrap().size_in_bytes.unwrap() > 0);
    assert!(stats.primaries.indexing.unwrap().index_total.unwrap() >= 1);
    assert!(stats.primaries.segments.unwrap().count.is_some());
    assert!(stats.primaries.search.is_some() && stats.primaries.merges.is_some());
    assert!(
        stats.primaries.refresh.is_some()
            && stats.primaries.flush.is_some()
            && stats.primaries.get.is_some()
    );

    // Closed: settings and mappings work, stats are reported as not available.
    let d: IndexDetail = h.get(&format!("/api/c/es/indices/{closed}")).await.json();
    assert_eq!(d.closed, Some(true));
    assert!(d.settings.unwrap().data.is_some() && d.mappings.unwrap().data.is_some());
    let s = d.stats.unwrap();
    assert!(s.data.is_none() && s.error.is_none());
    // Unknown index.
    let r = h.get("/api/c/es/indices/apt-does-not-exist").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(
        r.value()["error"]["es"]["type"],
        "index_not_found_exception"
    );

    // ---- index settings: change, reset, ES errors, snapshot refresh ----
    let path = format!("/api/c/es/indices/{open}/settings");
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.refresh_interval": "5s"}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let d = h
        .get(&format!("/api/c/es/indices/{open}?sections=settings"))
        .await
        .value();
    assert_eq!(
        d["settings"]["data"]["settings"]["index.refresh_interval"],
        "5s"
    );
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.refresh_interval": null}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let d = h
        .get(&format!("/api/c/es/indices/{open}?sections=settings"))
        .await
        .value();
    assert!(
        d["settings"]["data"]["settings"]
            .get("index.refresh_interval")
            .is_none()
    );
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.number_of_shards": 3}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "es_error");
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("number_of_shards")
    );
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.no_such_setting": 3}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Replicas change the list at once (the snapshot is invalidated).
    let rep_of = |w: &IndexWindow| w.rows.iter().find(|r| r.name == open).map(|r| r.rep);
    let w: IndexWindow = h.get(&format!("/api/c/es/indices?q={open}")).await.json();
    assert_eq!(rep_of(&w), Some(0));
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.number_of_replicas": 2}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let w: IndexWindow = h.get(&format!("/api/c/es/indices?q={open}")).await.json();
    assert_eq!(rep_of(&w), Some(2));
    let r = put(
        &h,
        &path,
        &json!({"settings": {"index.number_of_replicas": 0}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);

    // ---- cluster settings: change, reset, restore ----
    let key = "cluster.max_shards_per_node";
    let before: ClusterSettings = h.get("/api/c/es/settings").await.json();
    let previous = before.persistent.get(key).cloned();
    assert!(before.defaults.is_none());
    let r = put(
        &h,
        "/api/c/es/settings",
        &json!({"persistent": {key: 1234}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["persistent"][key], "1234");
    let now: ClusterSettings = h.get("/api/c/es/settings?defaults=true").await.json();
    assert_eq!(now.persistent[key], "1234");
    assert!(now.defaults.unwrap().len() > 100);
    let r = put(
        &h,
        "/api/c/es/settings",
        &json!({"persistent": {key: null}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let now: ClusterSettings = h.get("/api/c/es/settings").await.json();
    assert!(!now.persistent.contains_key(key));
    if let Some(prev) = previous {
        put(
            &h,
            "/api/c/es/settings",
            &json!({"persistent": {key: prev}}),
        )
        .await;
    }
    let r = put(
        &h,
        "/api/c/es/settings",
        &json!({"persistent": {"no.such.setting": 1}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "es_error");

    // ---- cluster settings: persistent and transient targets (backlog item 5) ----
    // A harmless dynamic setting; the initial state is compared at the end.
    let key = "cluster.routing.allocation.node_concurrent_recoveries";
    let initial: ClusterSettings = h.get("/api/c/es/settings").await.json();
    let r = put(&h, "/api/c/es/settings", &json!({"persistent": {key: 3}})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["persistent"][key], "3");
    let r = put(&h, "/api/c/es/settings", &json!({"transient": {key: 5}})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["transient"][key], "5");
    let now: ClusterSettings = h.get("/api/c/es/settings?defaults=true").await.json();
    assert_eq!(now.persistent[key], "3", "{major}");
    assert_eq!(
        now.transient[key], "5",
        "{major}: the transient value is stored apart"
    );
    assert!(
        !now.defaults.unwrap().contains_key(key),
        "{major}: an explicit key is not listed as a default"
    );
    // Both targets in one request (another harmless key), then reset all with null.
    let other = "cluster.routing.allocation.cluster_concurrent_rebalance";
    let r = put(
        &h,
        "/api/c/es/settings",
        &json!({"persistent": {other: 4}, "transient": {other: 6}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    assert_eq!(r.value()["persistent"][other], "4");
    assert_eq!(r.value()["transient"][other], "6");
    let r = put(
        &h,
        "/api/c/es/settings",
        &json!({"persistent": {key: null, other: null}, "transient": {key: null, other: null}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let after: ClusterSettings = h.get("/api/c/es/settings").await.json();
    assert_eq!(
        after.persistent, initial.persistent,
        "{major}: persistent restored"
    );
    assert_eq!(
        after.transient, initial.transient,
        "{major}: transient restored"
    );
    // Empty bodies and nested objects never reach ES.
    for body in [
        json!({"transient": {}}),
        json!({"transient": {"a": {"b": 1}}}),
    ] {
        assert_eq!(
            put(&h, "/api/c/es/settings", &body).await.status,
            StatusCode::BAD_REQUEST
        );
    }
    // A refused transient write names the setting (ES text verbatim).
    let r = put(
        &h,
        "/api/c/es/settings",
        &json!({"transient": {"no.such.setting": 1}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(r.error_kind(), "es_error");
    assert!(
        r.value()["error"]["es"]["reason"]
            .as_str()
            .unwrap()
            .contains("no.such.setting")
    );
    // The catalog is served for the cluster's major version.
    let catalog: ap_api::SettingsCatalog = h
        .get(&format!(
            "/api/c/es/settings/catalog?major={}",
            major.trim_end_matches('.')
        ))
        .await
        .json();
    assert_eq!(format!("{}.", catalog.major), major);

    // ---- every allowlisted cat API ----
    let apis: ap_api::CatApis = h.get("/api/c/es/cat").await.json();
    assert!(apis.apis.len() >= 15);
    for api in &apis.apis {
        let r = h.get(&format!("/api/c/es/cat/{api}?limit=500")).await;
        assert_eq!(r.status, StatusCode::OK, "{api}: {:?}", r.value());
        let w: CatWindow = r.json();
        assert!(!w.truncated, "{api}");
        for row in &w.rows {
            assert_eq!(row.len(), w.columns.len(), "{api}");
        }
        if w.total > 0 {
            assert!(!w.columns.is_empty(), "{api}");
            // Sorting by the first column works on every table.
            let first = &w.columns[0].name;
            let r = h
                .get(&format!(
                    "/api/c/es/cat/{api}?sort={first}&dir=desc&limit=5"
                ))
                .await;
            assert_eq!(r.status, StatusCode::OK, "{api} sort {first}");
        }
    }
    // `active_only` reaches ES (8 and 9 accept it): no finished recoveries, and an idle cluster
    // gives an empty table without columns.
    let r = h.get("/api/c/es/cat/recovery?active_only=true").await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let active: CatWindow = r.json();
    assert_eq!(active.rows.is_empty(), active.columns.is_empty());
    if let Some(stage) = active.columns.iter().position(|c| c.name == "stage") {
        assert!(active.rows.iter().all(|row| row[stage] != "done"));
    }
    assert_eq!(
        h.get("/api/c/es/cat/shards?active_only=true").await.status,
        StatusCode::BAD_REQUEST
    );
    let w: CatWindow = h
        .get(&format!("/api/c/es/cat/indices?q={open}"))
        .await
        .json();
    assert_eq!(w.matched, 1, "cat indices lists the throwaway index");
    let docs = w
        .columns
        .iter()
        .position(|c| c.name == "docs.count")
        .unwrap();
    assert!(w.columns[docs].numeric);
    let w: CatWindow = h.get("/api/c/es/cat/shards?limit=500").await.json();
    for numeric in ["shard", "docs", "store"] {
        let c = w
            .columns
            .iter()
            .find(|c| c.name == numeric)
            .unwrap_or_else(|| panic!("{numeric}"));
        assert!(c.numeric, "{numeric}");
    }
    let w: CatWindow = h
        .get("/api/c/es/cat/nodes?sort=heap.percent&dir=desc")
        .await
        .json();
    assert!(
        w.columns
            .iter()
            .find(|c| c.name == "heap.percent")
            .unwrap()
            .numeric
    );

    // ---- node detail ----
    let nodes: NodeWindow = h.get("/api/c/es/nodes").await.json();
    let node = &nodes.rows[0].name;
    let r = h.get(&format!("/api/c/es/nodes/{node}")).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let d: NodeDetail = r.json();
    let info = d.info.data.unwrap();
    assert_eq!(&info.name, node);
    assert!(info.version.starts_with(major), "{}", info.version);
    assert!(!info.roles.is_empty() && !info.id.is_empty());
    assert!(info.os.unwrap().available_processors.unwrap() > 0);
    assert!(info.jvm.unwrap().vm_name.is_some());
    let stats = d.stats.data.unwrap();
    let mem = stats.jvm.as_ref().unwrap().mem.as_ref().unwrap();
    assert!(mem.heap_max_in_bytes.unwrap() > 0 && mem.heap_used_percent.is_some());
    assert!(!stats.jvm.unwrap().gc.unwrap().collectors.is_empty());
    assert!(
        stats
            .os
            .as_ref()
            .unwrap()
            .mem
            .as_ref()
            .unwrap()
            .total_in_bytes
            .unwrap()
            > 0
    );
    assert!(stats.os.unwrap().cpu.unwrap().percent.is_some());
    assert!(stats.fs.unwrap().total.unwrap().total_in_bytes.unwrap() > 0);
    assert!(stats.process.unwrap().open_file_descriptors.is_some());
    assert!(!stats.thread_pool.is_empty() && !stats.breakers.is_empty());
    assert!(stats.http.unwrap().total_opened.is_some());
    assert!(stats.indices.unwrap().docs.is_some());
    let r = h.get(&format!("/api/c/es/nodes/{}", info.id)).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = h.get("/api/c/es/nodes/apt-no-such-node").await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.error_kind(), "not_found");

    // ---- 403: the privilege name reaches the client ----
    // Needs users and roles of X-Pack security; the ReadonlyREST stacks refuse differently (401),
    // which the real-screens e2e spec covers.
    if common::skip_without_xpack_security(port, "the 403 section").await {
        eprintln!(
            "stage 4 scenario passed on localhost:{port} (ES {major}), without the 403 section"
        );
        return;
    }
    admin
        .send(
            WriteMethod::Put,
            &format!("/_security/role/{role}"),
            Some(json!({
                "cluster": ["monitor"],
                "indices": [{"names": [open], "privileges": ["view_index_metadata"]}]
            })),
        )
        .await
        .unwrap();
    admin
        .send(
            WriteMethod::Put,
            &format!("/_security/user/{user}"),
            Some(json!({"password": "aptest-pass-12345", "roles": [role]})),
        )
        .await
        .unwrap();
    let mut low = harness(port);
    low.login(user, "aptest-pass-12345").await;
    // Metadata is allowed, stats are not: the failure stays inside its section.
    let r = low.get(&format!("/api/c/es/indices/{open}")).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.value());
    let d: IndexDetail = r.json();
    assert!(d.settings.unwrap().data.is_some() && d.mappings.unwrap().data.is_some());
    let err = d.stats.unwrap().error.expect("stats must fail");
    assert_eq!(err.kind, ap_api::ErrorKind::Forbidden);
    let privilege = err.es.unwrap().privilege.expect("privilege name");
    assert!(privilege.contains("monitor"), "{privilege}");
    // Only stats requested: the whole request is the 403.
    let r = low
        .get(&format!("/api/c/es/indices/{open}?sections=stats"))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(
        r.value()["error"]["es"]["privilege"]
            .as_str()
            .unwrap()
            .contains("monitor")
    );
    // Another index: everything is forbidden.
    let r = low.get(&format!("/api/c/es/indices/{closed}")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(
        r.value()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("privilege")
    );
    // Cluster settings: reading needs monitor (allowed), writing needs manage.
    assert_eq!(low.get("/api/c/es/settings").await.status, StatusCode::OK);
    let r = put(
        &low,
        "/api/c/es/settings",
        &json!({"persistent": {key: 1500}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(
        r.value()["error"]["es"]["privilege"]
            .as_str()
            .unwrap()
            .contains("manage")
    );
    // Index settings write needs manage on the index.
    let r = put(
        &low,
        &path,
        &json!({"settings": {"index.refresh_interval": "9s"}}),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.value()["error"]["es"]["privilege"].is_string());
    eprintln!("stage 4 scenario passed on localhost:{port} (ES {major})");
}

#[tokio::test]
async fn es8_stage4() {
    run(9201, "8.").await;
}

#[tokio::test]
async fn es9_stage4() {
    run(9202, "9.").await;
}
