use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;

use ap_mockes::generator::{Cluster, GenOptions, NO_NODE, ShardState, generate};
use ap_mockes::server::{AppState, Credentials, app};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine as _;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

fn small(seed: u64) -> Cluster {
    generate(&GenOptions {
        indices: 4000,
        nodes: 40,
        seed,
        es_version: "8.15.0".to_owned(),
        shard_factor: 1,
    })
}

fn router(cluster: Cluster, creds: Option<(&str, &str)>) -> (Router, Arc<AppState>) {
    let credentials = creds.map(|(u, p)| Credentials {
        user: u.to_owned(),
        password: p.to_owned(),
    });
    let state = AppState::new(cluster, credentials);
    (app(Arc::clone(&state)), state)
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::from(body.to_owned())).unwrap())
        .await
        .unwrap();
    let (parts, body) = resp.into_parts();
    (
        parts.status,
        parts.headers,
        body.collect().await.unwrap().to_bytes().to_vec(),
    )
}

async fn get_json(app: &Router, uri: &str) -> (StatusCode, Value) {
    let (status, _, body) = call(app, "GET", uri, &[], "").await;
    (
        status,
        serde_json::from_slice(&body).unwrap_or_else(|e| panic!("bad json from {uri}: {e}")),
    )
}

#[test]
fn elected_master_is_master_eligible_even_in_tiny_clusters() {
    for nodes in [1, 3, 7, 8, 40] {
        let c = generate(&GenOptions {
            indices: 50,
            nodes,
            seed: 1,
            es_version: "8.15.0".to_owned(),
            shard_factor: 1,
        });
        assert_eq!(c.nodes.len(), nodes);
        assert_eq!(c.nodes.iter().filter(|n| n.elected_master).count(), 1);
        assert!(c.elected_master().master_eligible());
        assert!(
            c.shards
                .iter()
                .all(|s| s.node == NO_NODE || c.nodes[s.node as usize].is_data())
        );
    }
}

#[test]
fn deterministic_for_same_seed() {
    assert!(small(7) == small(7));
    assert!(small(7) != small(8));
}

#[test]
fn invariants_hold() {
    let c = small(42);
    assert_eq!(c.indices.len(), 4000);
    assert_eq!(c.nodes.len(), 40);
    assert_eq!(c.nodes.iter().filter(|n| n.elected_master).count(), 1);
    assert_eq!(c.nodes.iter().filter(|n| n.roles == "m").count(), 3);
    assert!(c.indices.iter().any(|i| i.name.starts_with("logs-app-")));
    assert!(c.indices.iter().any(|i| i.name.starts_with("metrics-")));
    assert!(c.indices.iter().any(|i| i.name.starts_with(".ds-")));
    assert!(c.indices.iter().any(|i| i.name.starts_with(".kibana_")));
    let mut names: Vec<&str> = c.indices.iter().map(|i| i.name.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), c.indices.len(), "index names must be unique");

    // Shards are ordered by index and reference valid indices and nodes.
    assert!(c.shards.windows(2).all(|w| w[0].index <= w[1].index));
    for s in &c.shards {
        assert!((s.index as usize) < c.indices.len());
        if s.state == ShardState::Unassigned {
            assert_eq!(s.node, NO_NODE);
            assert!(s.reason.is_some());
        } else {
            assert!((s.node as usize) < c.nodes.len());
            assert!(
                c.nodes[s.node as usize].is_data(),
                "shards live on data nodes only"
            );
        }
        if s.state == ShardState::Relocating {
            assert!((s.target as usize) < c.nodes.len());
            assert_ne!(s.target, s.node);
        }
    }

    let mut closed = 0;
    for (i, idx) in c.indices.iter().enumerate() {
        let range = c.index_shards(i as u32);
        let rows = &c.shards[range];
        if idx.closed {
            closed += 1;
            assert!(rows.is_empty());
            continue;
        }
        assert_eq!(
            rows.len(),
            usize::from(idx.pri) * (1 + usize::from(idx.rep)),
            "{}",
            idx.name
        );
        let mut groups: HashMap<u16, Vec<&ap_mockes::generator::Shard>> = HashMap::new();
        for s in rows {
            groups.entry(s.shard).or_default().push(s);
        }
        assert_eq!(groups.len(), usize::from(idx.pri));
        for copies in groups.values() {
            assert_eq!(copies.iter().filter(|s| s.primary).count(), 1);
            let mut nodes: Vec<u32> = copies
                .iter()
                .filter(|s| s.node != NO_NODE)
                .map(|s| s.node)
                .collect();
            let n = nodes.len();
            nodes.sort_unstable();
            nodes.dedup();
            assert_eq!(
                nodes.len(),
                n,
                "copies of one shard share a node in {}",
                idx.name
            );
        }
        if idx.health == Some(ap_mockes::generator::Health::Green) {
            assert!(
                rows.iter().all(|s| s.state.is_live()),
                "green index {} has non-started shards",
                idx.name
            );
        }
        let docs: u64 = rows
            .iter()
            .filter(|s| s.primary && s.state.is_live())
            .map(|s| s.docs)
            .sum();
        let store: u64 = rows
            .iter()
            .filter(|s| s.state.is_live())
            .map(|s| s.store)
            .sum();
        assert_eq!((idx.docs, idx.store), (docs, store));
    }
    assert!(closed > 0, "expected some closed indices");

    let counts = c.counts();
    assert!(counts.unassigned > 0 && counts.relocating > 0 && counts.initializing > 0);
    let yellow = c
        .indices
        .iter()
        .filter(|i| i.health == Some(ap_mockes::generator::Health::Yellow))
        .count();
    let red = c
        .indices
        .iter()
        .filter(|i| i.health == Some(ap_mockes::generator::Health::Red))
        .count();
    assert!(yellow > 0 && yellow < c.indices.len() / 10);
    assert!(red < yellow);
    assert_eq!(
        counts.active + counts.initializing + counts.unassigned,
        c.shards.len() as u64
    );
}

#[tokio::test]
async fn mixed_nodes_differ_in_version_and_address_range() {
    let mut cluster = small(1);
    cluster.mix_nodes();
    let (app, _) = router(cluster, None);
    let (status, v) = get_json(&app, "/_cat/nodes?format=json&h=name,ip,version").await;
    assert_eq!(status, StatusCode::OK);
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 40);
    let count = |pred: &dyn Fn(&Value) -> bool| rows.iter().filter(|r| pred(r)).count();
    let version = |r: &Value, want: &str| r["version"] == want;
    assert!(count(&|r| version(r, "8.15.0")) > 20);
    assert!(count(&|r| version(r, "8.14.2")) >= 5);
    assert!(count(&|r| version(r, "8.15.1")) >= 2);
    let ip = |r: &Value, prefix: &str| r["ip"].as_str().unwrap().starts_with(prefix);
    assert!(count(&|r| ip(r, "10.0.")) >= 10);
    assert!(count(&|r| ip(r, "10.1.")) >= 10);
    assert!(count(&|r| ip(r, "172.16.")) >= 10);
    // The cluster version (the elected master) and the first row are unchanged.
    let (_, root) = get_json(&app, "/").await;
    assert_eq!(root["version"]["number"], "8.15.0");
    assert_eq!(rows[0]["ip"], "10.0.0.1");
}

#[tokio::test]
async fn root_and_authenticate() {
    let (app, _) = router(small(1), None);
    let (status, v) = get_json(&app, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["version"]["number"], "8.15.0");
    assert_eq!(v["tagline"], "You Know, for Search");
    let auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("alice:pw")
    );
    let (status, headers, body) = call(
        &app,
        "GET",
        "/_security/_authenticate",
        &[("authorization", &auth)],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-elastic-product"], "Elasticsearch");
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["username"], "alice");
    assert_eq!(v["enabled"], true);
}

#[tokio::test]
async fn basic_auth_is_enforced() {
    let (app, _) = router(small(1), Some(("elastic", "secret")));
    let (status, headers, body) = call(&app, "GET", "/_cluster/health", &[], "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key("www-authenticate"));
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["status"], 401);
    assert_eq!(v["error"]["type"], "security_exception");

    let bad = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("elastic:nope")
    );
    let (status, ..) = call(&app, "GET", "/", &[("authorization", &bad)], "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let good = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("elastic:secret")
    );
    let (status, ..) = call(&app, "GET", "/", &[("authorization", &good)], "").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn authenticate_validates_credentials_when_the_mock_requires_them() {
    let (app, _) = router(small(1), Some(("elastic", "secret")));
    let basic = |user_pass: &str| {
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(user_pass)
        )
    };
    let (status, ..) = call(&app, "GET", "/_security/_authenticate", &[], "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let bad = basic("elastic:nope");
    let (status, ..) = call(
        &app,
        "GET",
        "/_security/_authenticate",
        &[("authorization", &bad)],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let good = basic("elastic:secret");
    let (status, _, body) = call(
        &app,
        "GET",
        "/_security/_authenticate",
        &[("authorization", &good)],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["username"], "elastic");
    assert!(v["roles"].is_array());
}

#[tokio::test]
async fn without_credentials_configured_requests_need_none() {
    let (app, _) = router(small(1), None);
    for path in ["/", "/_cluster/health", "/_security/_authenticate"] {
        let (status, ..) = call(&app, "GET", path, &[], "").await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn security_disabled_fault_answers_like_an_open_cluster() {
    let (app, state) = router(small(1), None);
    state.faults().set_security_disabled(true);
    let (status, headers, body) = call(&app, "GET", "/_security/_authenticate", &[], "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers["allow"], "POST");
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert!(v["error"].as_str().unwrap().contains("allowed: [POST]"));
    // The rest of the API is unaffected.
    let (status, ..) = call(&app, "GET", "/_cluster/health", &[], "").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn reject_auth_fault_answers_401_to_everything() {
    let (app, state) = router(small(1), None);
    state.faults().set_reject_auth(true);
    let (status, ..) = call(&app, "GET", "/_cluster/health", &[], "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    state.faults().set_reject_auth(false);
    let (status, ..) = call(&app, "GET", "/_cluster/health", &[], "").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn requests_are_counted_and_can_be_recorded() {
    let (app, state) = router(small(1), Some(("elastic", "secret")));
    assert_eq!(state.faults().request_count(), 0);
    call(&app, "GET", "/", &[], "").await;
    state.faults().record_requests(true);
    call(&app, "GET", "/_security/_authenticate", &[], "").await;
    call(&app, "GET", "/_cluster/health", &[], "").await;
    // Counted even when authentication fails.
    assert_eq!(state.faults().request_count(), 3);
    assert_eq!(
        state.faults().requests_seen(),
        ["GET /_security/_authenticate", "GET /_cluster/health"]
    );
}

#[tokio::test]
async fn health_matches_data() {
    let c = small(3);
    let counts = c.counts();
    let (app, _) = router(c, None);
    let (_, v) = get_json(&app, "/_cluster/health").await;
    assert_eq!(v["number_of_nodes"], 40);
    assert_eq!(v["unassigned_shards"], counts.unassigned);
    assert_eq!(v["active_shards"], counts.active);
    assert_eq!(v["active_primary_shards"], counts.active_primary);
    assert_eq!(v["status"], "red");
}

#[tokio::test]
async fn cat_column_selection_aliases_and_strings() {
    let (app, _) = router(small(5), None);
    let (status, v) = get_json(
        &app,
        "/_cat/indices?format=json&h=index,i,docs.count,dc,pri.store.size,creation.date",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 4000);
    let first = rows[0].as_object().unwrap();
    let mut keys: Vec<&str> = first.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "creation.date",
            "dc",
            "docs.count",
            "i",
            "index",
            "pri.store.size"
        ]
    );
    assert!(
        first.values().all(|v| v.is_string() || v.is_null()),
        "cat values must be strings"
    );

    let (_, v) = get_json(
        &app,
        "/_cat/shards?format=json&h=index,shard,prirep,state,node,unassigned.reason",
    )
    .await;
    let rows = v.as_array().unwrap();
    assert!(rows.iter().any(|r| r["state"] == "UNASSIGNED"
        && r["node"].is_null()
        && r["unassigned.reason"].is_string()));
    assert!(
        rows.iter()
            .any(|r| r["state"] == "STARTED" && r["unassigned.reason"].is_null())
    );

    let (_, v) = get_json(
        &app,
        "/_cat/nodes?format=json&h=name,node.role,master,heap.percent,disk.used_percent",
    )
    .await;
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 40);
    assert_eq!(rows.iter().filter(|r| r["master"] == "*").count(), 1);
    assert!(rows.iter().any(|r| r["node.role"] == "hs"));

    let (status, ..) = call(&app, "GET", "/_cat/indices?format=yaml", &[], "").await;
    assert_eq!(status, StatusCode::NOT_ACCEPTABLE);
}

#[tokio::test]
async fn cat_nodes_report_uptime_for_every_node() {
    let (app, _) = router(small(5), None);
    let (_, v) = get_json(&app, "/_cat/nodes?format=json&h=name,uptime&time=ms").await;
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 40);
    assert!(rows.iter().all(|r| {
        r["uptime"]
            .as_str()
            .is_some_and(|u| u.parse::<u64>().is_ok_and(|ms| ms >= 86_400_000))
    }));
    let (_, v) = get_json(&app, "/_cat/nodes?format=json&h=name,uptime").await;
    assert!(v.as_array().unwrap().iter().all(|r| {
        r["uptime"]
            .as_str()
            .is_some_and(|u| u.ends_with('d') || u.ends_with('h'))
    }));
}

#[tokio::test]
async fn cat_text_format_has_header_with_v() {
    let (app, _) = router(small(5), None);
    let (_, _, body) = call(&app, "GET", "/_cat/nodes?v&h=name,cpu", &[], "").await;
    let text = String::from_utf8(body).unwrap();
    let mut lines = text.lines();
    assert!(lines.next().unwrap().starts_with("name"));
    assert_eq!(lines.count(), 40);
}

#[tokio::test]
async fn bytes_unit_switches_to_numbers() {
    let (app, _) = router(small(5), None);
    let (_, human) = get_json(&app, "/_cat/shards?format=json&h=store,docs").await;
    let (_, raw) = get_json(&app, "/_cat/shards?format=json&bytes=b&h=store,docs").await;
    let sample = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .find_map(|r| r["store"].as_str().map(str::to_owned))
            .unwrap()
    };
    let h = sample(&human);
    assert!(h.ends_with("b"), "human size has a unit suffix: {h}");
    assert!(
        raw.as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["store"].as_str())
            .all(|s| s.parse::<u64>().is_ok())
    );
    let (_, kb) = get_json(&app, "/_cat/indices?format=json&bytes=kb&h=store.size").await;
    assert!(
        kb.as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["store.size"].as_str())
            .all(|s| s.parse::<u64>().is_ok())
    );
}

#[tokio::test]
async fn index_patterns_and_errors() {
    let (app, _) = router(small(5), None);
    let (_, v) = get_json(&app, "/_cat/indices/.kibana*?format=json&h=index").await;
    let rows = v.as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(
        rows.iter()
            .all(|r| r["index"].as_str().unwrap().starts_with(".kibana"))
    );
    let (_, v) = get_json(
        &app,
        "/_cat/shards/.kibana_8.15.0_001?format=json&h=index,prirep",
    )
    .await;
    assert!(
        v.as_array()
            .unwrap()
            .iter()
            .all(|r| r["index"] == ".kibana_8.15.0_001")
    );
    let (status, v) = get_json(&app, "/_cat/shards/does-not-exist?format=json").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(v["error"]["type"], "index_not_found_exception");
    assert_eq!(v["status"], 404);
}

#[tokio::test]
async fn close_open_delete_are_visible_in_cat() {
    let (app, _) = router(small(9), None);
    let name = ".kibana_task_manager_8.15.0_001";
    let q = format!("/_cat/indices/{name}?format=json&h=index,status,health,docs.count");
    let (_, v) = get_json(&app, &q).await;
    assert_eq!(v[0]["status"], "open");
    let (_, shards_before) = get_json(&app, &format!("/_cat/shards/{name}?format=json")).await;

    let (status, _, body) = call(&app, "POST", &format!("/{name}/_close"), &[], "").await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["acknowledged"], true);
    assert_eq!(v["indices"][name]["closed"], true);
    let (_, v) = get_json(&app, &q).await;
    assert_eq!(v[0]["status"], "close");
    assert!(v[0]["health"].is_null() && v[0]["docs.count"].is_null());
    let (_, shards) = get_json(&app, &format!("/_cat/shards/{name}?format=json")).await;
    assert!(shards.as_array().unwrap().is_empty());

    let (status, ..) = call(&app, "POST", &format!("/{name}/_open"), &[], "").await;
    assert_eq!(status, StatusCode::OK);
    let (_, v) = get_json(&app, &q).await;
    assert_eq!(v[0]["status"], "open");
    assert!(v[0]["docs.count"].is_string());
    let (_, shards_after) = get_json(&app, &format!("/_cat/shards/{name}?format=json")).await;
    assert_eq!(
        shards_after.as_array().unwrap().len(),
        shards_before.as_array().unwrap().len()
    );

    let (status, _, body) = call(&app, "POST", &format!("/{name}/_refresh"), &[], "").await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        v["_shards"]["total"],
        shards_after.as_array().unwrap().len()
    );

    let (status, _, body) = call(&app, "DELETE", &format!("/{name}"), &[], "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["acknowledged"],
        true
    );
    let (status, ..) = call(&app, "GET", &q, &[], "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, all) = get_json(&app, "/_cat/indices?format=json&h=index").await;
    assert_eq!(all.as_array().unwrap().len(), 3999);
    let (status, ..) = call(&app, "DELETE", &format!("/{name}"), &[], "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, health) = get_json(&app, "/_cluster/health").await;
    let (_, rows) = get_json(&app, "/_cat/shards?format=json&h=index").await;
    assert_eq!(
        health["active_shards"].as_u64().unwrap()
            + health["initializing_shards"].as_u64().unwrap()
            + health["unassigned_shards"].as_u64().unwrap(),
        rows.as_array().unwrap().len() as u64
    );
}

#[tokio::test]
async fn reroute_move_updates_placement() {
    let c = small(11);
    let (i, s) = c
        .shards
        .iter()
        .enumerate()
        .find(|(_, s)| s.state == ShardState::Started && s.primary)
        .map(|(_, s)| (s.index, *s))
        .unwrap();
    let index = c.indices[i as usize].name.clone();
    let from = c.nodes[s.node as usize].name.clone();
    let copies: Vec<u32> = c.shards[c.index_shards(i)]
        .iter()
        .filter(|o| o.shard == s.shard)
        .map(|o| o.node)
        .collect();
    let to = c
        .nodes
        .iter()
        .enumerate()
        .find(|(n, node)| node.is_data() && !copies.contains(&(*n as u32)))
        .unwrap()
        .1
        .name
        .clone();
    let (app, _) = router(c, None);

    let body = format!(
        r#"{{"commands":[{{"move":{{"index":"{index}","shard":{},"from_node":"{from}","to_node":"{to}"}}}}]}}"#,
        s.shard
    );
    let (status, _, resp) = call(
        &app,
        "POST",
        "/_cluster/reroute",
        &[("content-type", "application/json")],
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&resp));
    let (_, rows) = get_json(
        &app,
        &format!("/_cat/shards/{index}?format=json&h=shard,prirep,node"),
    )
    .await;
    let shard_no = s.shard.to_string();
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .any(|r| r["shard"].as_str() == Some(shard_no.as_str())
                && r["prirep"] == "p"
                && r["node"] == to.as_str())
    );

    // Moving again from the old node fails and changes nothing.
    let (status, _, resp) = call(&app, "POST", "/_cluster/reroute", &[], &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_slice::<Value>(&resp).unwrap()["error"]["type"],
        "illegal_argument_exception"
    );
}

#[tokio::test]
async fn cluster_settings_roundtrip() {
    let (app, _) = router(small(1), None);
    let (_, v) = get_json(&app, "/_cluster/settings").await;
    assert_eq!(v["persistent"], serde_json::json!({}));
    let body = r#"{"persistent":{"cluster":{"routing":{"allocation":{"enable":"primaries"}}}},"transient":{"cluster.max_shards_per_node":2000}}"#;
    let (status, _, resp) = call(&app, "PUT", "/_cluster/settings", &[], body).await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_slice(&resp).unwrap();
    assert_eq!(v["acknowledged"], true);
    assert_eq!(
        v["persistent"]["cluster"]["routing"]["allocation"]["enable"],
        "primaries"
    );
    assert_eq!(v["transient"]["cluster"]["max_shards_per_node"], "2000");
    let (_, v) = get_json(
        &app,
        "/_cluster/settings?flat_settings=true&include_defaults=true",
    )
    .await;
    assert_eq!(
        v["persistent"]["cluster.routing.allocation.enable"],
        "primaries"
    );
    assert!(v["defaults"]["cluster.routing.rebalance.enable"].is_string());
    assert!(
        v["defaults"]
            .get("cluster.routing.allocation.enable")
            .is_none()
    );
    let (_, _, _) = call(
        &app,
        "PUT",
        "/_cluster/settings",
        &[],
        r#"{"persistent":{"cluster.routing.allocation.enable":null}}"#,
    )
    .await;
    let (_, v) = get_json(&app, "/_cluster/settings").await;
    assert_eq!(v["persistent"], serde_json::json!({}));
}

#[tokio::test]
async fn nodes_stats_filter_path() {
    let (app, _) = router(small(1), None);
    let (status, v) = get_json(
        &app,
        "/_nodes/stats?filter_path=nodes.*.name,nodes.*.jvm.mem.heap_used_percent",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let nodes = v["nodes"].as_object().unwrap();
    assert_eq!(nodes.len(), 40);
    for n in nodes.values() {
        let keys: Vec<&String> = n.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 2, "{keys:?}");
        assert!(n["name"].is_string());
        assert!(n["jvm"]["mem"]["heap_used_percent"].is_number());
        assert!(n["jvm"]["mem"].as_object().unwrap().len() == 1);
    }
    assert!(v.get("cluster_name").is_none());
    let (_, v) = get_json(&app, "/_nodes/stats/jvm").await;
    let n = v["nodes"].as_object().unwrap().values().next().unwrap();
    assert!(n.get("jvm").is_some() && n.get("os").is_none());
}

#[tokio::test]
async fn gzip_is_applied_and_decodes() {
    let (app, _) = router(small(5), None);
    let (_, plain_headers, plain) = call(&app, "GET", "/_cat/shards?format=json", &[], "").await;
    assert!(!plain_headers.contains_key("content-encoding"));
    let (status, headers, gz) = call(
        &app,
        "GET",
        "/_cat/shards?format=json",
        &[("accept-encoding", "gzip")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-encoding"], "gzip");
    assert!(gz.len() < plain.len() / 3);
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(&gz[..])
        .read_to_end(&mut decoded)
        .unwrap();
    assert_eq!(decoded, plain);
    // Small JSON goes through the generic compression layer.
    let (_, headers, _) = call(
        &app,
        "GET",
        "/_cluster/health?pretty",
        &[("accept-encoding", "gzip")],
        "",
    )
    .await;
    assert!(headers.get("content-encoding").is_some_and(|v| v == "gzip"));
}

#[tokio::test]
async fn stats_count_the_requests_and_the_writes_that_arrived() {
    let (app, _) = router(small(6), None);
    call(&app, "GET", "/_cluster/health", &[], "").await;
    call(&app, "POST", "/_flush", &[], "").await;
    let (status, _, body) = call(&app, "GET", "/_ap_mock/stats", &[], "").await;
    assert_eq!(status, StatusCode::OK);
    let stats: Value = serde_json::from_slice(&body).unwrap();
    // The stats request counts itself.
    assert_eq!(stats["requests"], 3);
    assert_eq!(stats["writes"], 1);
    // The requests ran one after the other, and the stats request is not counted.
    assert_eq!(stats["max_in_flight"], 1);
    call(&app, "GET", "/_ap_mock/stats?reset=true", &[], "").await;
    let (_, _, body) = call(&app, "GET", "/_ap_mock/stats", &[], "").await;
    let stats: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(stats["max_in_flight"], 0);
}
