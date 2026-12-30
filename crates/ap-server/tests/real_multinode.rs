//! Multi-node, multi-zone clusters against the real application code: the ReadonlyREST stacks
//! `ror8m` and `ror9m` (`scripts/stack.sh`, `docker/ror/compose-multi.yaml`) mirror a typical
//! production layout: dedicated masters (one voting-only), an even number of nodes per data tier,
//! and the node attribute `zone` (`dc1` / `dc2`) with forced shard allocation awareness.
//!
//! Every test decides by what the cluster itself reports (data tiers, voting-only master, the
//! attribute `zone` on the data nodes with two or more values) and prints `SKIPPED: ...` when the
//! cluster on 9201 / 9202 does not have that shape. The stack name is never consulted.
//!
//! Writes: the tests that move shards or change settings run only with `APERIO_REAL_WRITE=1`
//! (`scripts/real-matrix.sh` sets it). The one that stops a whole zone is destructive and brings
//! the zone back in every case, including after a failed assertion.

mod common;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use ap_api::{NodeWindow, PlannedResponse, RelocationsResponse, ShardsResponse, Summary};
use ap_config::Config;
use ap_es::client::WriteMethod;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use ap_server::devauth::DevAuthProvider;
use axum::body::Bytes;
use common::{Harness, state_with};
use serde_json::{Value, json};

/// (index, shard) -> [(node, primary, state)] of one `_cat/shards` listing.
type Copies = HashMap<(String, u32), Vec<(String, bool, String)>>;
/// The zones the copies of one shard leave and the zones they arrive in.
type ZonesLeftAndArriving<'a> = (Vec<&'a str>, Vec<&'a str>);

const TIER_KEY: &str = "index.routing.allocation.include._tier_preference";

struct Admin {
    client: EsClient,
    auth: BasicAuth,
}

impl Admin {
    fn new(port: u16, user: &str, pass: &str) -> Self {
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
            auth: BasicAuth::new(user, pass),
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
                Duration::from_secs(120),
            )
            .await
    }

    async fn get(&self, path: &str) -> Value {
        self.client
            .get_json(&self.auth, path)
            .await
            .unwrap_or_else(|e| panic!("GET {path}: {e}"))
    }

    /// Waits until the cluster is green with nothing moving; false after `secs`.
    async fn calm(&self, secs: u64) -> bool {
        for _ in 0..secs * 2 {
            if let Ok(h) = self
                .client
                .get_json::<Value>(
                    &self.auth,
                    "/_cluster/health?filter_path=status,relocating_shards,initializing_shards,unassigned_shards",
                )
                .await
                && h["status"] == "green"
                && h["relocating_shards"] == 0
                && h["initializing_shards"] == 0
                && h["unassigned_shards"] == 0
            {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        false
    }
}

/// What the cluster reports about its nodes.
struct Topology {
    /// node name -> zone attribute
    zone: HashMap<String, String>,
    /// node name -> roles (`master`, `data_hot`, `voting_only`, ...)
    roles: HashMap<String, Vec<String>>,
}

impl Topology {
    async fn read(admin: &Admin) -> Topology {
        let v = admin
            .get("/_nodes/_all/info?filter_path=nodes.*.name,nodes.*.roles,nodes.*.attributes")
            .await;
        let (mut zone, mut roles) = (HashMap::new(), HashMap::new());
        for n in v["nodes"].as_object().expect("nodes").values() {
            let name = n["name"].as_str().expect("name").to_owned();
            if let Some(z) = n["attributes"]["zone"].as_str() {
                zone.insert(name.clone(), z.to_owned());
            }
            roles.insert(
                name,
                n["roles"]
                    .as_array()
                    .expect("roles")
                    .iter()
                    .filter_map(|r| r.as_str().map(str::to_owned))
                    .collect(),
            );
        }
        Topology { zone, roles }
    }

    fn has(&self, name: &str, role: &str) -> bool {
        self.roles
            .get(name)
            .is_some_and(|r| r.iter().any(|x| x == role))
    }

    fn is_data(&self, name: &str) -> bool {
        self.roles
            .get(name)
            .is_some_and(|r| r.iter().any(|x| x.starts_with("data")))
    }

    fn with_role(&self, role: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .roles
            .keys()
            .filter(|n| self.has(n, role))
            .cloned()
            .collect();
        v.sort();
        v
    }

    fn zone_of(&self, node: &str) -> &str {
        self.zone
            .get(node)
            .unwrap_or_else(|| panic!("node {node} has no zone attribute"))
    }

    /// Data nodes of one zone.
    fn data_nodes_in(&self, zone: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .zone
            .iter()
            .filter(|(n, z)| z.as_str() == zone && self.is_data(n))
            .map(|(n, _)| n.clone())
            .collect();
        v.sort();
        v
    }

    /// The cluster has every data tier on dedicated nodes, a voting-only master, and the attribute
    /// `zone` with two values on every data node.
    fn multizone(&self) -> Result<(), String> {
        for tier in ["data_hot", "data_warm", "data_cold"] {
            if self.with_role(tier).len() < 2 {
                return Err(format!("fewer than two {tier} nodes"));
            }
        }
        if self.with_role("voting_only").is_empty() {
            return Err("no voting-only master".into());
        }
        let data: Vec<&String> = self.roles.keys().filter(|n| self.is_data(n)).collect();
        let zones: HashSet<&String> = data.iter().filter_map(|n| self.zone.get(*n)).collect();
        if zones.len() < 2 || data.iter().any(|n| !self.zone.contains_key(*n)) {
            return Err("the data nodes do not all have the attribute zone with two values".into());
        }
        Ok(())
    }
}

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

struct Cluster {
    port: u16,
    admin: Admin,
    topo: Topology,
}

/// The first cluster on 9201 / 9202 that has the multi-zone shape, or None after printing why not.
async fn multizone() -> Option<Cluster> {
    let mut why = Vec::new();
    for port in [9201u16, 9202] {
        if !reachable(port).await {
            why.push(format!("nothing on localhost:{port}"));
            continue;
        }
        let admin = Admin::new(port, "elastic", "changeme");
        if admin.client.info(&admin.auth).await.is_err() {
            why.push(format!("localhost:{port} rejects elastic/changeme"));
            continue;
        }
        let topo = Topology::read(&admin).await;
        match topo.multizone() {
            Ok(()) => {
                return Some(Cluster { port, admin, topo });
            }
            Err(e) => why.push(format!("localhost:{port}: {e}")),
        }
    }
    eprintln!(
        "SKIPPED: no multi-zone cluster with hot, warm and cold tiers and a voting-only master ({})",
        why.join("; ")
    );
    None
}

fn write_enabled() -> bool {
    if std::env::var("APERIO_REAL_WRITE").as_deref() == Ok("1") {
        return true;
    }
    eprintln!(
        "SKIPPED: set APERIO_REAL_WRITE=1 (this test moves shards or changes cluster settings and resets them)"
    );
    false
}

async fn harness(port: u16, user: &str, pass: &str) -> Harness {
    let config = Config::from_toml(&format!(
        "[[clusters]]\nid = \"es\"\nname = \"ES\"\nurl = \"https://localhost:{port}\"\ninsecure = true\n"
    ))
    .unwrap();
    let mut h = Harness::new(state_with(config, Arc::new(DevAuthProvider)));
    h.login(user, pass).await;
    h
}

fn text(r: &common::Resp) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

/// (index, shard) -> [(node, primary, state)] of one `_cat/shards` listing.
async fn copies(admin: &Admin, pattern: &str) -> Copies {
    let v = admin
        .get(&format!(
            "/_cat/shards/{pattern}?format=json&h=index,shard,prirep,state,node"
        ))
        .await;
    let mut out: Copies = HashMap::new();
    for s in v.as_array().expect("array") {
        let node = s["node"].as_str().unwrap_or("").to_owned();
        out.entry((
            s["index"].as_str().unwrap().to_owned(),
            s["shard"].as_str().unwrap().parse().unwrap(),
        ))
        .or_default()
        .push((
            node,
            s["prirep"] == "p",
            s["state"].as_str().unwrap().to_owned(),
        ));
    }
    out
}

/// Asserts that every shard with two started copies has them in different zones.
fn assert_zone_pairs(topo: &Topology, c: &Copies) -> usize {
    let mut checked = 0;
    for ((index, shard), cs) in c {
        let started: Vec<&str> = cs
            .iter()
            .filter(|(_, _, st)| st == "STARTED")
            .map(|(n, _, _)| n.as_str())
            .collect();
        if started.len() == 2 {
            assert_ne!(
                topo.zone_of(started[0]),
                topo.zone_of(started[1]),
                "{index}[{shard}] has both copies in zone {}: {started:?}",
                topo.zone_of(started[0])
            );
            checked += 1;
        }
    }
    checked
}

// ---------------------------------------------------------------- (a) primaries and replicas in different zones

#[tokio::test]
async fn copies_of_every_shard_are_in_different_zones() {
    let Some(c) = multizone().await else { return };
    let all = copies(&c.admin, "demo-*").await;
    let checked = assert_zone_pairs(&c.topo, &all);
    eprintln!("demo-* shards with two started copies in different zones: {checked}");
    assert!(
        checked >= 500,
        "only {checked} shard pairs found; seed the stack"
    );
    // The same through the application: the shard list of an index names the nodes.
    let h = harness(c.port, "elastic", "changeme").await;
    let mut names: Vec<&String> = all.keys().map(|(i, _)| i).collect();
    names.sort();
    names.dedup();
    for index in names.iter().step_by((names.len() / 25).max(1)) {
        let r = h.get(&format!("/api/c/es/shards?index={index}")).await;
        assert_eq!(r.status, 200, "{}", text(&r));
        let s: ShardsResponse = r.json();
        let nodes: Vec<&str> = s
            .shards
            .iter()
            .filter(|x| x.state == "STARTED")
            .filter_map(|x| x.node.as_deref())
            .collect();
        if nodes.len() == 2 {
            assert_ne!(
                c.topo.zone_of(nodes[0]),
                c.topo.zone_of(nodes[1]),
                "{index}: {nodes:?}"
            );
        }
    }
}

// ---------------------------------------------------------------- (c) voting-only master and the role filters

#[tokio::test]
async fn voting_only_master_and_role_filters() {
    let Some(c) = multizone().await else { return };
    let h = harness(c.port, "elastic", "changeme").await;
    let w: NodeWindow = h.get("/api/c/es/nodes?limit=200").await.json();
    assert_eq!(w.total as usize, c.topo.roles.len());
    let voting = c.topo.with_role("voting_only");
    let row = |name: &str| {
        w.rows
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("{name} in the Nodes list"))
    };
    for v in &voting {
        let r = row(v);
        assert!(
            r.roles.contains('m') && r.roles.contains('v'),
            "{} has roles {:?}",
            v,
            r.roles
        );
        assert!(!r.master, "a voting-only node is never the elected master");
        // The node detail opens by name.
        let d = h.get(&format!("/api/c/es/nodes/{v}")).await;
        assert_eq!(d.status, 200, "{}", text(&d));
    }
    assert_eq!(
        w.rows.iter().filter(|r| r.master).count(),
        1,
        "one elected master"
    );
    // The role filter `master` matches every master-eligible node, voting-only included; the
    // dedicated tiers match their own nodes; `coordinating` matches the nodes without roles.
    let ask = |role: &'static str, mode: &'static str| {
        let h = &h;
        async move {
            let w: NodeWindow = h
                .get(&format!(
                    "/api/c/es/nodes?limit=200&role={role}&role_mode={mode}"
                ))
                .await
                .json();
            let mut names: Vec<String> = w.rows.into_iter().map(|r| r.name).collect();
            names.sort();
            names
        }
    };
    assert_eq!(ask("master", "or").await, c.topo.with_role("master"));
    assert!(ask("master", "or").await.len() >= 3);
    assert_eq!(ask("hot", "or").await, c.topo.with_role("data_hot"));
    assert_eq!(ask("warm", "or").await, c.topo.with_role("data_warm"));
    assert_eq!(ask("cold", "or").await, c.topo.with_role("data_cold"));
    let mut hot_warm = c.topo.with_role("data_hot");
    hot_warm.extend(c.topo.with_role("data_warm"));
    hot_warm.sort();
    assert_eq!(ask("hot,warm", "or").await, hot_warm);
    assert!(ask("hot,warm", "and").await.is_empty());
    let none: Vec<String> = {
        let mut v: Vec<String> = c
            .topo
            .roles
            .iter()
            .filter(|(_, r)| r.is_empty())
            .map(|(n, _)| n.clone())
            .collect();
        v.sort();
        v
    };
    assert_eq!(ask("coordinating", "or").await, none);
    // Every tier is even and split over the zones.
    for tier in ["data_hot", "data_warm", "data_cold"] {
        let nodes = c.topo.with_role(tier);
        assert_eq!(nodes.len() % 2, 0, "{tier}: {nodes:?}");
        let zones: HashSet<&str> = nodes.iter().map(|n| c.topo.zone_of(n)).collect();
        assert_eq!(zones.len(), 2, "{tier} in two zones");
    }
    // The density map narrowed to a tier has one column per node of the tier and the unassigned one.
    let g = h.get("/api/c/es/grid?role=warm&limit=5").await.value();
    let names: Vec<Option<&str>> = g["cols"]["names"]
        .as_array()
        .expect("cols")
        .iter()
        .map(Value::as_str)
        .collect();
    let mut warm: Vec<&str> = names.iter().flatten().copied().collect();
    warm.sort();
    assert_eq!(warm, c.topo.with_role("data_warm"), "{names:?}");
}

#[tokio::test]
async fn nodes_list_shows_the_zone_and_filters_by_it() {
    let Some(c) = multizone().await else { return };
    let h = harness(c.port, "elastic", "changeme").await;
    let w: NodeWindow = h.get("/api/c/es/nodes?limit=200").await.json();
    for r in &w.rows {
        assert_eq!(
            r.zone.as_deref(),
            c.topo.zone.get(&r.name).map(String::as_str),
            "zone of {}",
            r.name
        );
        if let Some(z) = &r.zone {
            assert!(
                r.attrs.iter().any(|a| a.name == "zone" && &a.value == z),
                "{} lists its zone among the attributes",
                r.name
            );
        }
    }
    let zones: HashSet<&str> = c.topo.zone.values().map(String::as_str).collect();
    assert!(zones.len() >= 2, "{zones:?}");
    let mut union = 0;
    for z in &zones {
        let f: NodeWindow = h
            .get(&format!("/api/c/es/nodes?limit=200&attr=zone:{z}"))
            .await
            .json();
        let mut want: Vec<&String> = c
            .topo
            .zone
            .iter()
            .filter(|(_, v)| v.as_str() == *z)
            .map(|(n, _)| n)
            .collect();
        want.sort();
        let mut got: Vec<&String> = f.rows.iter().map(|r| &r.name).collect();
        got.sort();
        assert_eq!(got, want, "attr=zone:{z}");
        union += want.len();
    }
    let all: Vec<String> = zones.iter().map(|z| format!("zone:{z}")).collect();
    let f: NodeWindow = h
        .get(&format!("/api/c/es/nodes?limit=200&attr={}", all.join(",")))
        .await
        .json();
    assert_eq!(f.rows.len(), union, "OR over every zone");
    // A node without the attribute (the coordinating node) never matches.
    assert!(f.rows.len() < w.rows.len() || c.topo.zone.len() == w.rows.len());
}

// ---------------------------------------------------------------- (b) a provoked move keeps the awareness rule

#[tokio::test]
async fn provoked_move_respects_zone_awareness() {
    let Some(c) = multizone().await else { return };
    if !write_enabled() {
        return;
    }
    let index = "apmulti-aw";
    let h = harness(c.port, "elastic", "changeme").await;
    let _ = c
        .admin
        .send(WriteMethod::Delete, &format!("/{index}"), None)
        .await;
    // Created with the default tier preference, then freed from it (null): every data node may hold
    // a copy, so only the zone rule limits a move.
    c.admin
        .send(
            WriteMethod::Put,
            &format!("/{index}"),
            Some(json!({"settings": {"number_of_shards": 1, "number_of_replicas": 1}})),
        )
        .await
        .expect("create the test index");
    c.admin
        .send(
            WriteMethod::Put,
            &format!("/{index}/_settings"),
            Some(json!({"settings": {TIER_KEY: Value::Null}})),
        )
        .await
        .expect("free the index from its tier preference");
    let outcome = tokio::spawn(async move {
        assert!(c.admin.calm(120).await, "the new index did not settle");
        let cs = copies(&c.admin, index).await;
        let nodes = &cs[&(index.to_owned(), 0)];
        assert_eq!(nodes.len(), 2, "{nodes:?}");
        let (primary, replica) = if nodes[0].1 { (&nodes[0].0, &nodes[1].0) } else { (&nodes[1].0, &nodes[0].0) };
        assert_ne!(c.topo.zone_of(primary), c.topo.zone_of(replica), "primary {primary}, replica {replica}");
        let (pz, rz) = (c.topo.zone_of(primary).to_owned(), c.topo.zone_of(replica).to_owned());
        // A move of the replica into the zone of the primary is refused (forced awareness).
        let into_primary_zone = c
            .topo
            .data_nodes_in(&pz)
            .into_iter()
            .find(|n| n != primary)
            .expect("another data node in the primary's zone");
        let r = h
            .post(
                "/api/c/es/shards/relocate",
                &json!({"index": index, "shard": 0, "from_node": replica, "to_node": into_primary_zone}),
            )
            .await;
        assert!((400..500).contains(&r.status.as_u16()), "move into the zone of the other copy: {} {}", r.status, text(&r));
        assert!(
            text(&r).contains("attribute [zone]"),
            "the refusal names the awareness rule: {}",
            text(&r)
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
        let after = copies(&c.admin, index).await;
        assert_eq!(after[&(index.to_owned(), 0)].len(), 2);
        assert!(after[&(index.to_owned(), 0)].iter().any(|(n, _, st)| n == replica && st == "STARTED"), "the replica stayed on {replica}");
        // A move within its own zone is accepted, and the copies stay in different zones.
        let same_zone = c
            .topo
            .data_nodes_in(&rz)
            .into_iter()
            .find(|n| n != replica)
            .expect("another data node in the replica's zone");
        let r = h
            .post(
                "/api/c/es/shards/relocate",
                &json!({"index": index, "shard": 0, "from_node": replica, "to_node": same_zone}),
            )
            .await;
        assert_eq!(r.status, 200, "{}", text(&r));
        assert!(c.admin.calm(120).await, "the move did not finish");
        let cs = copies(&c.admin, index).await;
        assert_eq!(assert_zone_pairs(&c.topo, &cs), 1);
        c
    })
    .await;
    // Cleanup, whatever happened.
    let admin = Admin::new(9201, "elastic", "changeme");
    let admin = if reachable(9201).await
        && admin.client.info(&admin.auth).await.is_ok()
        && Topology::read(&admin).await.multizone().is_ok()
    {
        admin
    } else {
        Admin::new(9202, "elastic", "changeme")
    };
    let _ = admin
        .send(WriteMethod::Delete, &format!("/{index}"), None)
        .await;
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

// ---------------------------------------------------------------- (b), (e) planned and active moves, relocation views

/// Slows recoveries down (so moves are visible for a while), pushes 30 demo-* indices from hot to
/// warm, and follows the Relocating tab (Active and Planned) through the application. Every active
/// move and every planned move stays inside the zone of the copy (the copies are in different
/// zones, so a move into the other zone would put both copies together).
#[tokio::test]
async fn relocation_views_and_planned_moves_keep_the_zones() {
    let Some(c) = multizone().await else { return };
    if !write_enabled() {
        return;
    }
    let hot: HashSet<String> = c.topo.with_role("data_hot").into_iter().collect();
    let warm: HashSet<String> = c.topo.with_role("data_warm").into_iter().collect();
    let before = copies(&c.admin, "demo-0*").await;
    let mut indices: Vec<String> = before
        .iter()
        .filter(|(_, cs)| {
            cs.iter()
                .all(|(n, _, st)| hot.contains(n) && st == "STARTED")
        })
        .map(|((i, _), _)| i.clone())
        .collect();
    indices.sort();
    indices.truncate(30);
    assert_eq!(indices.len(), 30, "30 demo-* indices on the hot nodes");
    let list = indices.join(",");
    let h = harness(c.port, "elastic", "changeme").await;
    let admin = Admin::new(c.port, "elastic", "changeme");
    let topo = Arc::new(c.topo);
    let (topo2, indices2, warm2, hot2) = (topo.clone(), indices.clone(), warm.clone(), hot.clone());
    let throttle = |bytes: Value, concurrent: Value| {
        json!({"transient": {
            "indices.recovery.max_bytes_per_sec": bytes,
            "cluster.routing.allocation.node_concurrent_recoveries": concurrent,
        }})
    };
    let _ = admin
        .send(
            WriteMethod::Put,
            "/_cluster/settings",
            Some(throttle(json!("2kb"), json!(1))),
        )
        .await
        .expect("slow the recoveries down");
    let a2 = Admin::new(c.port, "elastic", "changeme");
    let outcome = tokio::spawn(async move {
        let (topo, indices, warm, hot) = (topo2, indices2, warm2, hot2);
        let admin = a2;
        admin
            .send(
                WriteMethod::Put,
                &format!("/{}/_settings", indices.join(",")),
                Some(json!({"settings": {TIER_KEY: "data_warm"}})),
            )
            .await
            .expect("push to warm");
        let (mut active_seen, mut planned_seen, mut checked_active, mut checked_planned) = (0u32, 0u64, 0, 0);
        let mut incoming_to_warm_seen = false;
        for _ in 0..40 {
            let r = h.get("/api/c/es/relocations?limit=500").await;
            assert_eq!(r.status, 200, "{}", text(&r));
            let w: RelocationsResponse = r.json();
            active_seen = active_seen.max(w.total);
            // Per-node numbers: the rows and the node table add up while everything fits one page.
            if w.total as usize == w.rows.len() {
                let incoming: u32 = w.nodes.iter().map(|n| n.incoming).sum();
                let outgoing: u32 = w.nodes.iter().map(|n| n.outgoing).sum();
                let moving: Vec<_> = w.rows.iter().filter(|r| r.target_node.is_some() && r.source_node.is_some()).collect();
                assert_eq!(incoming as usize, moving.len(), "incoming adds up: {w:?}");
                assert_eq!(outgoing as usize, moving.len(), "outgoing adds up");
            }
            for n in &w.nodes {
                assert!(topo.roles.contains_key(&n.name), "unknown node {} in the node table", n.name);
                if n.incoming > 0 {
                    // only warm nodes receive shards of the pushed indices (and the balancer's own moves stay hot to hot)
                    incoming_to_warm_seen |= warm.contains(&n.name);
                }
            }
            assert!(w.summary.bytes_remaining <= w.summary.bytes_to_copy);
            for row in &w.rows {
                if let (Some(s), Some(t)) = (&row.source_node, &row.target_node)
                    && row.reason == "relocation"
                {
                    // Only indices with a replica are bound by the awareness rule; a lone copy
                    // (the fixture indices of the e2e runs have no replicas) may move anywhere.
                    if row.index.starts_with("demo-") {
                        assert_eq!(topo.zone_of(s), topo.zone_of(t), "active move leaves the zone: {row:?}");
                    }
                    if indices.contains(&row.index) {
                        assert!(hot.contains(s) && warm.contains(t), "{row:?}");
                    }
                    checked_active += 1;
                }
            }
            let p: PlannedResponse = h.get("/api/c/es/relocations/planned?limit=500").await.json();
            assert!(p.available, "{:?}", p.reason);
            planned_seen = planned_seen.max(p.total_moves);
            // The desired balance lists the nodes a shard should be on, not which copy goes where:
            // when both copies of a shard move, the application pairs them in listing order, so the
            // pairs may be crossed. What must hold is that the zones the copies leave are the zones
            // they arrive in (never both copies in one zone); a lone move keeps its zone.
            let mut per_shard: HashMap<(&str, u32), ZonesLeftAndArriving> = HashMap::new();
            for m in p.rows.iter().filter(|m| m.index.starts_with("demo-")) {
                let (Some(from), Some(to)) = (&m.from, &m.to) else { continue };
                let e = per_shard.entry((m.index.as_str(), m.shard)).or_default();
                e.0.push(topo.zone_of(from));
                e.1.push(topo.zone_of(to));
            }
            // The node attributes pair the copies by zone: every planned move stays in its zone,
            // also when both copies of the shard move.
            for m in p.rows.iter().filter(|m| m.index.starts_with("demo-")) {
                if let (Some(from), Some(to)) = (&m.from, &m.to) {
                    assert_eq!(
                        topo.zone_of(from),
                        topo.zone_of(to),
                        "planned move leaves the zone: {m:?}"
                    );
                }
            }
            for ((index, shard), (mut left, mut arrive)) in per_shard {
                left.sort_unstable();
                arrive.sort_unstable();
                assert_eq!(left, arrive, "planned moves of {index}[{shard}] change the zones of its copies");
                checked_planned += 1;
            }
            for t in &p.target_nodes {
                assert!(warm.contains(&t.name) || hot.contains(&t.name), "{t:?}");
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        eprintln!(
            "active moves seen {active_seen} (rows checked {checked_active}), planned moves seen {planned_seen} (rows checked {checked_planned}), warm node received {incoming_to_warm_seen}"
        );
        assert!(active_seen > 0 || planned_seen > 0, "no move was ever seen");
        assert!(checked_active + checked_planned > 0, "no row was checked");
        // The active view showed a provoked relocation with per-node numbers.
        assert!(incoming_to_warm_seen || checked_planned > 0);
    })
    .await;
    // Always undo: speed the recoveries up, give the indices their tier back, wait for green.
    let _ = admin
        .send(
            WriteMethod::Put,
            "/_cluster/settings",
            Some(throttle(Value::Null, Value::Null)),
        )
        .await;
    let _ = admin
        .send(
            WriteMethod::Put,
            &format!("/{list}/_settings"),
            Some(json!({"settings": {TIER_KEY: "data_content"}})),
        )
        .await;
    let calm = admin.calm(300).await;
    // Zones still hold after the round trip.
    let after = copies(&admin, "demo-0*").await;
    let checked = assert_zone_pairs(&topo, &after);
    eprintln!("after the round trip: {checked} shard pairs in different zones");
    assert!(
        calm,
        "the cluster did not settle after the tier preference was reset"
    );
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

// ---------------------------------------------------------------- (d) an ILM move from hot to warm

async fn ilm_cleanup(admin: &Admin, policy: &str, index: &str) {
    for path in [format!("/{index}"), format!("/_ilm/policy/{policy}")] {
        let _ = admin.send(WriteMethod::Delete, &path, None).await;
    }
}

#[tokio::test]
async fn ilm_move_hot_to_warm_keeps_the_zones() {
    let Some(c) = multizone().await else { return };
    if !write_enabled() {
        return;
    }
    let (policy, index) = ("apmulti-ilm", "apmulti-ilm-idx");
    let h = harness(c.port, "elastic", "changeme").await;
    ilm_cleanup(&c.admin, policy, index).await;
    let r = h
        .put(
            &format!("/api/c/es/ilm/policies/{policy}"),
            &json!({"policy": {"phases": {
                "hot": {"actions": {"set_priority": {"priority": 100}}},
                "warm": {"min_age": "7d", "actions": {"set_priority": {"priority": 50}}},
            }}}),
        )
        .await;
    assert_eq!(r.status, 200, "{}", text(&r));
    c.admin
        .send(
            WriteMethod::Put,
            &format!("/{index}"),
            Some(json!({"settings": {"number_of_shards": 1, "number_of_replicas": 1}})),
        )
        .await
        .expect("create the test index");
    let topo = Arc::new(Topology::read(&c.admin).await);
    let topo2 = topo.clone();
    let port = c.port;
    let outcome = tokio::spawn(async move {
        let c = Admin::new(port, "elastic", "changeme");
        let topo = topo2;
        assert!(c.calm(120).await);
        let hot: HashSet<String> = topo.with_role("data_hot").into_iter().collect();
        let warm: HashSet<String> = topo.with_role("data_warm").into_iter().collect();
        let on = copies(&c, index).await;
        assert!(
            on[&(index.to_owned(), 0)]
                .iter()
                .all(|(n, _, _)| hot.contains(n)),
            "starts on hot: {on:?}"
        );
        let r = h
            .post(
                &format!("/api/c/es/ilm/indices/{index}/assign"),
                &json!({"policy": policy}),
            )
            .await;
        assert_eq!(r.status, 200, "{}", text(&r));
        let mut s;
        for _ in 0..50 {
            let r = h.get(&format!("/api/c/es/indices/{index}/ilm")).await;
            assert_eq!(r.status, 200, "{}", text(&r));
            s = r.value()["summary"].clone();
            if s["phase"] == "hot" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // The step moves on by itself; retry the move when it changed under us.
        let mut moved = None;
        for _ in 0..10 {
            let r = h.get(&format!("/api/c/es/indices/{index}/ilm")).await;
            s = r.value()["summary"].clone();
            let current = json!({"phase": s["phase"], "action": s["action"], "name": s["step"]});
            let r = h
                .post(
                    &format!("/api/c/es/ilm/indices/{index}/move"),
                    &json!({"current_step": current, "next_step": {"phase": "warm"}}),
                )
                .await;
            if r.status == 200 {
                moved = Some(r);
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        assert!(moved.is_some(), "the move to the warm phase was refused");
        // ILM adds the migrate action: both copies end up on warm nodes, one per zone.
        let mut ok = false;
        for _ in 0..180 {
            let on = copies(&c, index).await;
            let cs = &on[&(index.to_owned(), 0)];
            if cs.len() == 2
                && cs
                    .iter()
                    .all(|(n, _, st)| warm.contains(n) && st == "STARTED")
            {
                assert_eq!(assert_zone_pairs(&topo, &on), 1);
                ok = true;
                break;
            }
            // While moving, a started pair is never in one zone.
            assert_zone_pairs(&topo, &on);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        assert!(ok, "the index did not reach the warm tier");
        let r = h.get(&format!("/api/c/es/indices/{index}/ilm")).await;
        assert_eq!(r.value()["summary"]["phase"], "warm");
    })
    .await;
    ilm_cleanup(&c.admin, policy, index).await;
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

// ---------------------------------------------------------------- (f) a whole zone is stopped

/// Ids of the running containers of the compose services with these names (a cluster that does not
/// run in Docker has none; stopped containers of another stack are not counted).
fn containers(service_names: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for name in service_names {
        let o = std::process::Command::new("docker")
            .args([
                "ps",
                "--filter",
                &format!("label=com.docker.compose.service={name}"),
                "--filter",
                "name=aperio-ror",
                "--format",
                "{{.ID}}",
            ])
            .output();
        if let Ok(o) = o {
            let id = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            if !id.is_empty() && !id.contains('\n') {
                out.push((name.clone(), id));
            }
        }
    }
    out
}

fn docker(args: &[&str], ids: &[(String, String)]) {
    let mut cmd = std::process::Command::new("docker");
    cmd.args(args);
    for (_, id) in ids {
        cmd.arg(id);
    }
    let out = cmd.output().expect("docker");
    assert!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

async fn summary(h: &Harness) -> Summary {
    let r = h.get("/api/c/es/summary").await;
    assert_eq!(r.status, 200, "{}", text(&r));
    r.json()
}

/// Destructive: stops the data nodes of one zone, checks the states the application shows, and
/// starts them again (also after a failed assertion).
#[tokio::test]
async fn stopping_a_zone_shows_unassigned_shards_and_the_cluster_recovers() {
    let Some(c) = multizone().await else { return };
    if !write_enabled() {
        return;
    }
    let zone = "dc2";
    let victims = c.topo.data_nodes_in(zone);
    assert!(victims.len() >= 3, "{victims:?}");
    let ids = containers(&victims);
    if ids.len() != victims.len() {
        eprintln!(
            "SKIPPED: the data nodes of {zone} ({victims:?}) are not all Docker containers of a aperio-ror stack on this machine"
        );
        return;
    }
    assert!(
        c.admin.calm(300).await,
        "the cluster is not green to begin with"
    );
    let h = harness(c.port, "elastic", "changeme").await;
    let s0 = summary(&h).await;
    let (nodes0, data0) = (s0.health.number_of_nodes, s0.health.number_of_data_nodes);
    let port = c.port;
    let topo = Arc::new(c.topo);
    // Indices without a replica (fixtures of other tests) lose their primary with the zone: then
    // the right answer is red, otherwise yellow (the other zone has every copy).
    let no_replica: HashSet<String> = c
        .admin
        .get("/_cat/indices?format=json&h=index,rep&expand_wildcards=all")
        .await
        .as_array()
        .expect("indices")
        .iter()
        .filter(|i| i["rep"] == "0")
        .filter_map(|i| i["index"].as_str().map(str::to_owned))
        .collect();
    let lost_primaries = copies(&c.admin, "*")
        .await
        .into_iter()
        .filter(|((index, _), _)| no_replica.contains(index))
        .flat_map(|(_, cs)| cs)
        .filter(|(n, _, st)| st == "STARTED" && victims.contains(n))
        .count();
    let expected = if lost_primaries > 0 { "red" } else { "yellow" };
    eprintln!(
        "stopping {victims:?}: {lost_primaries} primaries without a replica go with them, expecting {expected}"
    );
    // Longer delayed allocation would hide the unassigned shards for a minute: they are
    // "delayed unassigned", still unassigned in the shard list.
    docker(&["stop"], &ids);
    let ids2 = ids.clone();
    let outcome = tokio::spawn(async move {
        let admin = Admin::new(port, "elastic", "changeme");
        let mut seen = None;
        for _ in 0..120 {
            let s = summary(&h).await;
            if s.health.number_of_data_nodes == data0 - victims.len() as u32
                && s.counts.unassigned > 0
                && s.health.status == expected
            {
                seen = Some(s);
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let s = match seen {
            Some(s) => s,
            None => {
                let last = summary(&h).await;
                panic!(
                    "the application never showed the expected status with unassigned shards and the data nodes gone: status {}, nodes {}, data nodes {} (expected {}), unassigned {} / {}, counts {:?}",
                    last.health.status,
                    last.health.number_of_nodes,
                    last.health.number_of_data_nodes,
                    data0 - victims.len() as u32,
                    last.health.unassigned_shards,
                    last.counts.unassigned,
                    last.counts
                );
            }
        };
        assert_eq!(s.health.number_of_nodes, nodes0 - victims.len() as u32);
        assert_eq!(s.counts.nodes, s.health.number_of_nodes);
        assert!(s.health.unassigned_shards > 0 && s.counts.unassigned > 0);
        // Every primary with a replica is alive (the copies of the other zone took over).
        assert_eq!(s.health.status, expected);
        // The same in the shard filter, the node list and the density map.
        let o = h
            .get("/api/c/es/overview?shard_state=unassigned&limit=1")
            .await
            .value();
        assert!(o["matched"].as_u64().unwrap() > 0, "{o}");
        let w: NodeWindow = h.get("/api/c/es/nodes?limit=200").await.json();
        assert_eq!(w.total, s.counts.nodes);
        assert!(
            w.rows.iter().all(|r| !victims.contains(&r.name)),
            "stopped nodes are gone from the list"
        );
        let g = h
            .get("/api/c/es/grid?show_empty_rows=false&limit=5")
            .await
            .value();
        let cols = g["cols"]["names"].as_array().expect("cols");
        assert!(
            cols.iter().any(Value::is_null),
            "an unassigned column is shown: {cols:?}"
        );
        // What Elasticsearch itself says matches what the application counts (±moves in flight).
        let es = admin
            .get("/_cluster/health?filter_path=status,unassigned_shards")
            .await;
        assert_eq!(es["status"], expected);
        // The remaining zone holds every started copy; no copy is left in the stopped zone.
        let on = copies(&admin, "demo-0*").await;
        for cs in on.values() {
            for (n, _, st) in cs {
                if st == "STARTED" {
                    assert!(!victims.contains(n));
                }
            }
        }
    })
    .await;
    // Always bring the zone back.
    docker(&["start"], &ids2);
    let admin = Admin::new(port, "elastic", "changeme");
    let calm = admin.calm(900).await;
    let after = copies(&admin, "demo-*").await;
    let checked = assert_zone_pairs(&topo, &after);
    eprintln!("zone {zone} back: green {calm}, {checked} shard pairs in different zones");
    let h = harness(port, "elastic", "changeme").await;
    let s = summary(&h).await;
    assert_eq!(s.health.number_of_nodes, nodes0, "all nodes are back");
    assert!(
        calm,
        "the cluster did not recover to green after the zone came back"
    );
    assert_eq!(s.health.status, "green");
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}

// ---------------------------------------------------------------- (g) restricted accounts on many nodes

#[tokio::test]
async fn restricted_accounts_get_a_partial_view_on_many_nodes() {
    let Some(c) = multizone().await else { return };
    // The ReadonlyREST accounts reader and limited exist only on those stacks.
    if common::has_xpack_security(c.port).await {
        eprintln!(
            "SKIPPED: localhost:{} has X-Pack security, the accounts reader / limited are those of ReadonlyREST",
            c.port
        );
        return;
    }
    let port = c.port;
    let nodes = c.topo.roles.len() as u32;
    let _ = c
        .admin
        .send(WriteMethod::Delete, "/aplimited-mn", None)
        .await;
    c.admin
        .send(
            WriteMethod::Put,
            "/aplimited-mn",
            Some(json!({"settings": {"number_of_shards": 1, "number_of_replicas": 1}})),
        )
        .await
        .expect("create aplimited-mn");
    let outcome = tokio::spawn(async move {
        // reader: cluster:monitor/* and index reads, so the whole cluster is visible; writes are refused.
        let h = harness(port, "reader", "secret").await;
        let s = summary(&h).await;
        assert_eq!(s.health.number_of_nodes, nodes);
        assert_eq!(s.counts.nodes, nodes);
        let w: NodeWindow = h.get("/api/c/es/nodes?limit=200").await.json();
        assert_eq!(w.total, nodes);
        let g = h.get("/api/c/es/grid?limit=5").await;
        assert_eq!(g.status, 200, "{}", text(&g));
        let r = h.get("/api/c/es/relocations/planned").await;
        assert!(r.status.as_u16() < 500, "{}", text(&r));
        let r = h
            .post("/api/c/es/shards/relocate", &json!({"index": "demo-0001", "shard": 0, "from_node": "hot-1", "to_node": "hot-2"}))
            .await;
        assert!(matches!(r.status.as_u16(), 401 | 403), "the reader may not move shards: {} {}", r.status, text(&r));
        // limited: three indices only and no cluster data: a partial view with named limits.
        let h = harness(port, "limited", "secret").await;
        let r = h.get("/api/c/es/summary").await;
        assert_eq!(r.status, 200, "{}", text(&r));
        let s: Summary = r.json();
        let limits = s.limits.expect("limits are named for the limited account");
        assert!(!limits.unavailable.is_empty(), "{limits:?}");
        assert!(limits.unavailable.iter().all(|u| matches!(u.status, 401 | 403)), "{limits:?}");
        let w: ap_api::IndexWindow = h.get("/api/c/es/indices?limit=500").await.json();
        assert!(w.rows.iter().all(|r| r.name.starts_with("aplimited-")), "only the visible indices: {:?}", w.rows.iter().map(|r| &r.name).collect::<Vec<_>>());
        for path in [
            "/api/c/es/nodes?limit=50",
            "/api/c/es/grid?limit=5",
            "/api/c/es/overview?limit=5",
            "/api/c/es/relocations",
            "/api/c/es/relocations/planned",
            "/api/c/es/relocations/settings",
            "/api/c/es/ilm/policies",
            "/api/c/es/capabilities",
            "/api/c/es/indices/aplimited-mn",
        ] {
            let r = h.get(path).await;
            assert!(r.status.as_u16() < 500, "{path}: {} {}", r.status, text(&r));
        }
    })
    .await;
    let _ = c
        .admin
        .send(WriteMethod::Delete, "/aplimited-mn", None)
        .await;
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
}
