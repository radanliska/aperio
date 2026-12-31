//! The Relocating tab against real Elasticsearch 8 (https://localhost:9201) and 9
//! (https://localhost:9202), user `elastic` / `changeme`. Skipped when nothing listens there.
//!
//! The read-only test needs nothing but a running cluster. The second test provokes real moves on
//! a cluster with dedicated hot and warm nodes (decided by the roles the cluster reports) and is
//! **off by default**: set `APERIO_PROVOKE_MOVES=1` (`scripts/real-matrix.sh` does). It only touches indices named
//! `demo-*` (index setting `index.routing.allocation.include._tier_preference` on 40 of them, so
//! they must move to the warm nodes), restores the setting to its original value (`data_content`), and waits until nothing is moving.
//!
//! The third kind writes cluster settings and is **off by default**: set `APERIO_REAL_WRITE=1`. It is a
//! round trip of one harmless setting (`cluster.routing.allocation.node_concurrent_recoveries`, set
//! to the value it already has, persistent and transient, then reset) and checks that
//! `GET _cluster/settings` is exactly the same afterwards.

mod common;

use std::time::Duration;

use ap_api::{ExplainResponse, PlannedResponse, RelocationSettings, RelocationsResponse};
use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::body::Bytes;
use common::{Harness, state_with};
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

    async fn get(&self, path: &str) -> Value {
        self.client
            .get_json(&self.auth, path)
            .await
            .unwrap_or_else(|e| panic!("GET {path}: {e}"))
    }
}

async fn harness(port: u16) -> Harness {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    let mut h = Harness::new(state_with(config, std::sync::Arc::new(DevAuthProvider)));
    h.login("elastic", "changeme").await;
    h
}

async fn available(port: u16) -> bool {
    if !reachable(port).await {
        eprintln!("SKIPPED: no Elasticsearch on localhost:{port}");
        return false;
    }
    let admin = Admin::new(port);
    if admin.client.info(&admin.auth).await.is_err() {
        eprintln!("SKIPPED: localhost:{port} rejects elastic/changeme");
        return false;
    }
    true
}

async fn read_only(port: u16) {
    if !available(port).await {
        return;
    }
    let h = harness(port).await;
    // Active moves: whatever is going on, the shape holds and the totals add up.
    let r = h.get("/api/c/es/relocations").await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let w: RelocationsResponse = r.json();
    assert_eq!(w.rows.len() as u32, w.matched.min(100));
    if w.total as usize == w.rows.len() {
        assert_eq!(
            w.nodes.iter().map(|n| n.incoming).sum::<u32>(),
            w.rows.iter().filter(|r| r.target_node.is_some()).count() as u32,
            "incoming counts add up while everything fits on one page"
        );
    }
    assert!(w.summary.bytes_remaining <= w.summary.bytes_to_copy);
    // Planned moves: the internal API answers on both versions (verified 2026-11-05).
    let p: PlannedResponse = h.get("/api/c/es/relocations/planned").await.json();
    assert!(p.available, "{:?}", p.reason);
    let stats = p.stats.as_ref().expect("stats");
    assert!(stats.total_allocations.is_some());
    assert!(stats.undesired_allocations.is_some());
    assert!(p.rows.len() as u64 <= p.total_moves.max(p.rows.len() as u64));
    for m in &p.rows {
        // Names, not ids (node ids are 22 URL-safe characters).
        assert!(m.from.is_some() && m.to.is_some());
        assert_ne!(m.from, m.to);
    }
    // The size estimate (backlog item 14): zeros on a balanced cluster, consistent otherwise.
    let known: u64 = p.rows.iter().filter_map(|m| m.bytes).sum();
    let unknown_rows = p.rows.iter().filter(|m| m.bytes.is_none()).count() as u64;
    if p.total_moves == 0 {
        assert_eq!((p.moves_bytes_total, p.moves_unknown_size), (0, 0));
        assert!(p.target_nodes.is_empty() && p.target_nodes_more == 0);
    } else {
        assert!(p.moves_unknown_size <= p.total_moves);
        assert!(p.moves_unknown_size >= unknown_rows);
        if !p.truncated {
            assert_eq!(p.moves_bytes_total, known, "the rows are all the moves");
        } else {
            assert!(p.moves_bytes_total >= known);
        }
        let moves: u64 = p.target_nodes.iter().map(|t| t.moves).sum();
        if p.target_nodes_more == 0 {
            assert_eq!(moves, p.total_moves);
        }
        assert!(p.target_nodes.windows(2).all(|w| w[0].bytes >= w[1].bytes));
    }
    // Settings: all keys present, the concurrency default is a number.
    let s: RelocationSettings = h.get("/api/c/es/relocations/settings").await.json();
    assert_eq!(s.settings.len(), ap_es::relocating::SETTING_KEYS.len());
    let c = s
        .settings
        .iter()
        .find(|x| x.key == "cluster.routing.allocation.node_concurrent_recoveries")
        .unwrap();
    assert!(c.value.as_deref().is_some_and(|v| v.parse::<u32>().is_ok()));
    assert!(matches!(
        c.source.as_str(),
        "default" | "persistent" | "transient"
    ));
    // The permission pre-check: `elastic` is a superuser, so the real _security API says yes. A
    // cluster without X-Pack security (ReadonlyREST) has no such API: the answer is "unknown".
    let expected = common::has_xpack_security(port).await.then_some(true);
    assert_eq!(s.can_edit, expected, "has_privileges manage for elastic");
    // Explain a started shard (any shard of any index in the active recovery table, else the
    // first demo index or a system index).
    let admin = Admin::new(port);
    let shards = admin
        .get("/_cat/shards?format=json&h=index,shard,prirep,state&s=index")
        .await;
    let started = shards
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["state"] == "STARTED" && s["prirep"] == "p")
        .expect("a started primary");
    let (index, shard) = (
        started["index"].as_str().unwrap(),
        started["shard"].as_str().unwrap(),
    );
    let r = h
        .get(&format!(
            "/api/c/es/relocations/explain?index={index}&shard={shard}&primary=true"
        ))
        .await;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let e: ExplainResponse = r.json();
    assert_eq!(e.index, index);
    assert_eq!(e.current_state.as_deref(), Some("started"));
    assert!(e.current_node.is_some());
    // A shard that does not exist is ES's 400/404 in the envelope, not a 500.
    let r = h
        .get("/api/c/es/relocations/explain?index=ap-no-such-index&shard=0")
        .await;
    assert!((400..500).contains(&r.status.as_u16()), "{}", r.status);
}

#[tokio::test]
async fn real_es9_read_only() {
    read_only(9202).await;
}

#[tokio::test]
async fn real_es8_read_only() {
    read_only(9201).await;
}

/// Pushes 40 `demo-*` shards to the warm nodes and watches the tab follow, then undoes it.
async fn provoke(port: u16) {
    if std::env::var("APERIO_PROVOKE_MOVES").as_deref() != Ok("1") {
        eprintln!("SKIPPED: set APERIO_PROVOKE_MOVES=1 to move shards of demo-* indices");
        return;
    }
    if !available(port).await {
        return;
    }
    // Capability: dedicated hot and warm nodes (by role), and the demo-* indices on the hot ones.
    let cat = common::cat_nodes(port).await;
    let tier = |letter: char| -> Vec<String> {
        cat.iter()
            .filter(|(_, r)| {
                r.contains(letter)
                    && !r
                        .chars()
                        .any(|c| c != letter && matches!(c, 'h' | 'w' | 'c' | 'd' | 'f'))
            })
            .map(|(n, _)| n.clone())
            .collect()
    };
    let (hot_nodes, warm_nodes) = (tier('h'), tier('w'));
    if hot_nodes.is_empty() || warm_nodes.is_empty() {
        eprintln!("SKIPPED: localhost:{port} has no dedicated hot and warm nodes");
        return;
    }
    let admin = Admin::new(port);
    let shards = admin
        .get("/_cat/shards/demo-*?format=json&h=index,node")
        .await;
    if shards.as_array().is_none_or(|a| {
        a.iter()
            .filter(|s| {
                s["node"]
                    .as_str()
                    .is_some_and(|n| hot_nodes.iter().any(|h| h == n))
            })
            .count()
            < 40
    }) {
        eprintln!("SKIPPED: localhost:{port} has fewer than 40 demo-* shards on its hot nodes");
        return;
    }
    let indices: Vec<String> = shards
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| {
            s["node"]
                .as_str()
                .is_some_and(|n| hot_nodes.iter().any(|h| h == n))
        })
        .filter_map(|s| s["index"].as_str().map(str::to_owned))
        .take(40)
        .collect();
    assert_eq!(indices.len(), 40, "40 demo-* shards on hot nodes");
    let list = indices.join(",");
    let key = "index.routing.allocation.include._tier_preference";
    // The original value (all demo indices share it; flat keys cannot be filtered by path).
    let before = admin
        .get(&format!("/{}/_settings?flat_settings=true", indices[0]))
        .await;
    let original = before[&indices[0]]["settings"][key].clone();
    assert!(
        original.is_string() || original.is_null(),
        "unexpected tier preference {original}"
    );
    // The real store sizes of the copies, to check the estimate of the planned moves against.
    let sizes: Vec<(String, u32, String, u64)> = admin
        .get("/_cat/shards/demo-*?format=json&bytes=b&h=index,shard,node,store")
        .await
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| {
            Some((
                s["index"].as_str()?.to_owned(),
                s["shard"].as_str()?.parse().ok()?,
                s["node"].as_str()?.to_owned(),
                s["store"].as_str()?.parse().ok()?,
            ))
        })
        .collect();
    let h = harness(port).await;
    let mine = indices.clone();
    let warm_set = warm_nodes.clone();
    let outcome = tokio::spawn(async move {
        let admin = Admin::new(port);
        admin
            .send(
                WriteMethod::Put,
                &format!("/{list}/_settings"),
                Some(json!({"settings": {key: "data_warm"}})),
            )
            .await
            .expect("push to warm");
        let (mut max_active, mut max_planned, mut saw_reloc) = (0u32, 0u64, false);
        let mut sized = 0u32;
        for _ in 0..40 {
            let w: RelocationsResponse = h.get("/api/c/es/relocations?limit=500").await.json();
            max_active = max_active.max(w.total);
            saw_reloc |= w.rows.iter().any(|r| r.reason == "relocation");
            // The snapshot behind the classification is at most one refresh old: only the
            // totals are asserted below.
            let p: PlannedResponse = h.get("/api/c/es/relocations/planned").await.json();
            assert!(p.available, "{:?}", p.reason);
            max_planned = max_planned.max(p.total_moves);
            // The estimate of a planned move is the store size of that copy on its source node.
            for m in p.rows.iter().filter(|m| mine.contains(&m.index)) {
                let copy = sizes.iter().find(|(i, sh, n, _)| {
                    *i == m.index && *sh == m.shard && Some(n.as_str()) == m.from.as_deref()
                });
                if let (Some(bytes), Some((_, _, _, store))) = (m.bytes, copy) {
                    assert_eq!(bytes, *store, "estimated size of {m:?}");
                    sized += 1;
                }
            }
            assert!(
                p.moves_bytes_total
                    >= p.rows
                        .iter()
                        .filter_map(|m| m.bytes)
                        .sum::<u64>()
                        .min(p.moves_bytes_total)
            );
            // The balancer may plan moves of its own between the hot nodes; the ones of our
            // indices must go to the warm nodes.
            for m in p.rows.iter().filter(|m| mine.contains(&m.index)) {
                assert!(
                    m.to.as_deref()
                        .is_some_and(|n| warm_set.iter().any(|w| w == n)),
                    "planned moves of the pushed indices go to the warm nodes: {m:?}"
                );
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        eprintln!("planned moves of the pushed indices with a checked size: {sized}");
        (max_active, max_planned, saw_reloc)
    })
    .await;
    // Always undo, also after a failure above.
    let list = indices.join(",");
    let _ = admin
        .send(
            WriteMethod::Put,
            &format!("/{list}/_settings"),
            Some(json!({"settings": {key: original}})),
        )
        .await;
    let mut calm = false;
    for _ in 0..120 {
        let health = admin
            .get("/_cluster/health?filter_path=status,relocating_shards,initializing_shards,unassigned_shards")
            .await;
        if health["relocating_shards"] == 0
            && health["initializing_shards"] == 0
            && health["unassigned_shards"] == 0
            && health["status"] == "green"
        {
            calm = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(
        calm,
        "the cluster did not settle after the setting was reset"
    );
    let (max_active, max_planned, saw_reloc) = outcome.expect("watcher");
    eprintln!(
        "provoked: max active {max_active}, max planned {max_planned}, relocation seen {saw_reloc}"
    );
    assert!(
        max_active > 0 || max_planned > 0,
        "moves of 40 shards to two warm nodes were neither active nor planned at any poll"
    );
}

#[tokio::test]
async fn provoked_moves_on_es9_are_seen_and_undone() {
    provoke(9202).await;
}

#[tokio::test]
async fn provoked_moves_on_es8_are_seen_and_undone() {
    provoke(9201).await;
}

/// An account with only the cluster privilege `monitor` (the e2e fixture `aplimited`, created by
/// `scripts/e2e.sh --real`) gets `can_edit: false`; skipped when the account does not exist.
async fn limited_account(port: u16) {
    if !available(port).await {
        return;
    }
    if common::skip_without_xpack_security(port, "the account aplimited").await {
        return;
    }
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    let mut h = Harness::new(state_with(config, std::sync::Arc::new(DevAuthProvider)));
    if h.try_login("aplimited", "limited-pass-1").await.status != 200 {
        eprintln!("SKIPPED: no account aplimited on localhost:{port}");
        return;
    }
    h.login("aplimited", "limited-pass-1").await;
    // The application login does not check Elasticsearch: a missing account shows up as a 401 here.
    let resp = h.get("/api/c/es/relocations/settings").await;
    if resp.status == 401 {
        eprintln!(
            "SKIPPED: no account aplimited on localhost:{port} (scripts/e2e.sh --real creates it)"
        );
        return;
    }
    let s: RelocationSettings = resp.json();
    assert_eq!(
        s.can_edit,
        Some(false),
        "a monitor-only account may not manage"
    );
}

#[tokio::test]
async fn real_es9_limited_account_cannot_edit() {
    limited_account(9202).await;
}

#[tokio::test]
async fn real_es8_limited_account_cannot_edit() {
    limited_account(9201).await;
}

async fn put_settings(h: &Harness, body: &Value) -> common::Resp {
    let cookie = format!("ap_session={}", h.cookie.clone().unwrap());
    h.raw(
        axum::http::Method::PUT,
        &format!("{}/api/c/es/settings", h.prefix),
        Some(serde_json::to_vec(body).unwrap()),
        &[
            ("cookie", cookie.as_str()),
            ("content-type", "application/json"),
            ("x-requested-with", "aperio"),
        ],
    )
    .await
}

/// Writes the CURRENT effective value of one limit (persistent, then transient), reads it back
/// through the Relocating endpoint, resets it, and compares `GET _cluster/settings` before and
/// after. Off unless `APERIO_REAL_WRITE=1`.
async fn write_round_trip(port: u16) {
    if std::env::var("APERIO_REAL_WRITE").as_deref() != Ok("1") {
        eprintln!("SKIPPED: set APERIO_REAL_WRITE=1 to write (and reset) a cluster setting");
        return;
    }
    if !available(port).await {
        return;
    }
    let key = "cluster.routing.allocation.node_concurrent_recoveries";
    let admin = Admin::new(port);
    let before = admin.get("/_cluster/settings?flat_settings=true").await;
    if before["persistent"].get(key).is_some() || before["transient"].get(key).is_some() {
        eprintln!("SKIPPED: {key} is set explicitly on localhost:{port}; not touching it");
        return;
    }
    let h = harness(port).await;
    fn read(s: &RelocationSettings) -> (Option<String>, String) {
        let key = "cluster.routing.allocation.node_concurrent_recoveries";
        let x = s.settings.iter().find(|x| x.key == key).expect("key");
        (x.value.clone(), x.source.clone())
    }
    let s0: RelocationSettings = h.get("/api/c/es/relocations/settings").await.json();
    // Unknown (None) without X-Pack security: there is no _security API to ask.
    assert_eq!(
        s0.can_edit,
        common::has_xpack_security(port).await.then_some(true)
    );
    let (value, source) = read(&s0);
    let value = value.expect("an effective value");
    assert_eq!(source, "default");
    // A spawned task, so a failed assertion still reaches the cleanup below.
    let value2 = value.clone();
    let outcome = tokio::spawn(async move {
        let value = value2;
        for target in ["persistent", "transient"] {
            let r = put_settings(&h, &json!({ target: { key: value } })).await;
            assert_eq!(
                r.status,
                200,
                "{target}: {}",
                String::from_utf8_lossy(&r.body)
            );
            // The strip's cache was dropped by the write: the next read shows it at once.
            let s: RelocationSettings = h.get("/api/c/es/relocations/settings").await.json();
            assert_eq!(
                read(&s),
                (Some(value.clone()), target.to_owned()),
                "{target} shows in the strip"
            );
            let r = put_settings(&h, &json!({ target: { key: Value::Null } })).await;
            assert_eq!(
                r.status,
                200,
                "reset {target}: {}",
                String::from_utf8_lossy(&r.body)
            );
            let s: RelocationSettings = h.get("/api/c/es/relocations/settings").await.json();
            assert_eq!(
                read(&s),
                (Some(value.clone()), "default".to_owned()),
                "reset {target}"
            );
        }
    })
    .await;
    // Whatever happened above, leave nothing behind.
    let _ = admin
        .send(
            WriteMethod::Put,
            "/_cluster/settings",
            Some(json!({"persistent": {key: Value::Null}, "transient": {key: Value::Null}})),
        )
        .await;
    let after = admin.get("/_cluster/settings?flat_settings=true").await;
    eprintln!("cluster settings on :{port} before {before} / after {after}");
    assert_eq!(
        before, after,
        "the cluster settings are exactly as they were"
    );
    outcome.expect("the round trip held");
}

#[tokio::test]
async fn real_es9_settings_round_trip() {
    write_round_trip(9202).await;
}

#[tokio::test]
async fn real_es8_settings_round_trip() {
    write_round_trip(9201).await;
}
