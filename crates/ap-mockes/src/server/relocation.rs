//! The mock's side of the Relocating tab: realistic active recoveries (`_cat/recovery` with
//! `active_only`), the internal `GET _internal/desired_balance`, and
//! `POST _cluster/allocation/explain`, all derived from the same [`Cluster`] as `_cat/shards`, so
//! the relocating shards of the snapshot are the recoveries listed here.
//!
//! Progress moves with the clock: every active recovery has a fixed phase and advances while the
//! mock runs, so a UI sees bars filling and moves ending up at 100% (the shard stays RELOCATING
//! until a test calls `finish_relocations`; the mock never completes a relocation by itself).
//!
//! Planned moves are test data: [`Plan::set_planned`] says "this copy of this shard will move
//! from node A to node B"; the desired balance lists B instead of A for it, which is all the real
//! API's `current` versus `desired` comparison needs.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use super::cat_more::{CellFn, Spec};
use super::*;
use crate::generator::{ShardState, mix};

/// How `GET _internal/desired_balance` answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesiredBalance {
    /// The real shape.
    Available,
    /// 404, like an Elasticsearch without the API.
    NotFound,
    /// 403, like an account without the privilege.
    Forbidden,
    /// 200 with a body this version of aperio must not understand.
    BadShape,
}

/// A copy of `index`/`shard` that the master plans to move from `from` to `to` (node names).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedShard {
    pub index: String,
    pub shard: u16,
    pub from: String,
    pub to: String,
}

/// Mutable state of this module, owned by `AppState`.
pub struct Plan {
    started: Instant,
    availability: Mutex<DesiredBalance>,
    planned: Mutex<Vec<PlannedShard>>,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            availability: Mutex::new(DesiredBalance::Available),
            planned: Mutex::new(Vec::new()),
        }
    }
}

impl Plan {
    /// Replaces the planned moves reported by the desired balance.
    pub fn set_planned(&self, moves: Vec<PlannedShard>) {
        *self.planned.lock().expect("plan lock poisoned") = moves;
    }

    /// Chooses how the internal desired-balance API answers.
    pub fn set_desired_balance(&self, how: DesiredBalance) {
        *self.availability.lock().expect("plan lock poisoned") = how;
    }

    fn availability(&self) -> DesiredBalance {
        *self.availability.lock().expect("plan lock poisoned")
    }

    fn planned(&self) -> Vec<PlannedShard> {
        self.planned.lock().expect("plan lock poisoned").clone()
    }

    pub(super) fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

// ---- seeding (the binary's `--relocating` and `--planned`) ------------------------------

/// A data node that could take the copy at `pos`: it serves a tier of the current node and holds
/// no copy of the same index.
fn pick_target(c: &Cluster, pos: usize) -> Option<u32> {
    let s = &c.shards[pos];
    let from = &c.nodes[s.node as usize];
    let range = c.index_shards(s.index);
    let n = c.nodes.len();
    (1..n)
        .map(|k| (s.node as usize + k * 7 + 1) % n)
        .find(|&cand| {
            let node = &c.nodes[cand];
            cand as u32 != s.node
                && node.is_data()
                && node.serves & from.serves != 0
                && range
                    .clone()
                    .all(|p| c.shards[p].node != cand as u32 && c.shards[p].target != cand as u32)
        })
        .map(|cand| cand as u32)
}

/// Candidate copies for moves: started shards of open indices, spread over the cluster with a
/// stride, each with a target node.
fn candidates(c: &Cluster, wanted: usize, skip: usize) -> Vec<(usize, u32)> {
    let started: Vec<usize> = (0..c.shards.len())
        .filter(|&p| {
            let s = &c.shards[p];
            s.state == ShardState::Started
                && s.node != NO_NODE
                && !c.indices[s.index as usize].closed
        })
        .collect();
    if started.is_empty() || wanted == 0 {
        return Vec::new();
    }
    let stride = (started.len() / (wanted + skip).max(1)).max(1);
    let mut out = Vec::new();
    let mut used = std::collections::HashSet::new();
    // Several passes over the list (offset by one each time) when the first one does not find
    // enough shards that can move.
    'passes: for phase in 0..stride.min(64) {
        for (k, &p) in started.iter().enumerate().skip(skip * stride) {
            if k % stride != phase {
                continue;
            }
            // One move per shard group keeps the moves independent of each other.
            if !used.insert((c.shards[p].index, c.shards[p].shard)) {
                continue;
            }
            if let Some(to) = pick_target(c, p) {
                out.push((p, to));
                if out.len() == wanted {
                    break 'passes;
                }
            }
        }
    }
    out
}

/// Completes every relocation and every initializing copy: nothing is being recovered any more.
pub fn settle(c: &mut Cluster) {
    c.finish_relocations();
    for s in &mut c.shards {
        if s.state == ShardState::Initializing && s.node != NO_NODE {
            s.state = ShardState::Started;
            s.reason = None;
        }
    }
    c.refresh_all();
}

/// Starts `n` relocations (they stay RELOCATING); returns how many were started.
pub fn seed_relocations(c: &mut Cluster, n: usize) -> usize {
    let picks = candidates(c, n, 0);
    for &(p, to) in &picks {
        c.shards[p].state = ShardState::Relocating;
        c.shards[p].target = to;
    }
    picks.len()
}

/// `n` planned moves on shards that are not relocating, to put in [`Plan::set_planned`].
pub fn seed_planned(c: &Cluster, n: usize) -> Vec<PlannedShard> {
    // Skip the head of the list so planned moves rarely meet the relocating ones.
    candidates(c, n, 1)
        .into_iter()
        .map(|(p, to)| {
            let s = &c.shards[p];
            PlannedShard {
                index: c.indices[s.index as usize].name.clone(),
                shard: s.shard,
                from: c.nodes[s.node as usize].name.clone(),
                to: c.nodes[to as usize].name.clone(),
            }
        })
        .collect()
}

// ---- _cat/recovery?active_only=true -----------------------------------------------------

const RECOVERY_COLUMNS: &[&str] = &[
    "index",
    "shard",
    "time",
    "type",
    "stage",
    "source_host",
    "source_node",
    "target_host",
    "target_node",
    "repository",
    "snapshot",
    "files",
    "files_recovered",
    "files_percent",
    "files_total",
    "bytes",
    "bytes_recovered",
    "bytes_percent",
    "bytes_total",
    "translog_ops",
    "translog_ops_recovered",
    "translog_ops_percent",
];

/// The recoveries in progress: relocations (peer, from the source to the target) and
/// initializing copies (a replica copies from its primary, a primary reads its store).
pub(super) fn active_recovery_spec(c: &Arc<Cluster>, plain_ms: bool, elapsed_ms: u64) -> Spec {
    let rows: Vec<usize> = (0..c.shards.len())
        .filter(|&p| {
            let s = &c.shards[p];
            s.node != NO_NODE
                && match s.state {
                    ShardState::Relocating => s.target != NO_NODE,
                    ShardState::Initializing => true,
                    _ => false,
                }
        })
        .collect();
    let c = Arc::clone(c);
    let n = rows.len();
    let cell: CellFn = Box::new(move |r, col, out| {
        use std::fmt::Write as _;
        let pos = rows[r];
        let s = &c.shards[pos];
        let relocating = s.state == ShardState::Relocating;
        let (source, target) = if relocating {
            (Some(s.node), s.target)
        } else if s.primary {
            (None, s.node)
        } else {
            // The primary's node, when it is up.
            let from = c
                .index_shards(s.index)
                .map(|p| &c.shards[p])
                .find(|o| o.shard == s.shard && o.primary && o.node != NO_NODE)
                .map(|o| o.node);
            (from, s.node)
        };
        let kind = if source.is_some() {
            "peer"
        } else {
            "existing_store"
        };
        // Fixed phase per recovery, advancing with the clock: a bar fills in about a minute.
        let h = mix(c.seed ^ (pos as u64).wrapping_mul(0x9E37_79B9));
        let pct = ((h % 1000) as f64 / 10.0 + elapsed_ms as f64 / 600.0) % 100.0;
        let size = if s.store > 0 {
            s.store
        } else {
            20_000_000 + h % 80_000_000
        };
        let recovered = (size as f64 * pct / 100.0) as u64;
        let files = 3 + h % 17;
        let files_done = (files as f64 * pct / 100.0) as u64;
        let ms = (pct * 400.0) as u64 + h % 700;
        let stage = match pct {
            p if p < 2.0 => "init",
            p if p < 85.0 => "index",
            p if p < 90.0 => "verify_index",
            p if p < 97.0 => "translog",
            _ => "finalize",
        };
        let translog = if pct >= 90.0 {
            (pct - 90.0) * 10.0
        } else {
            0.0
        };
        let node = |id: Option<u32>| id.map(|i| &c.nodes[i as usize]);
        match col {
            0 => out.push_str(&c.indices[s.index as usize].name),
            1 => {
                let _ = write!(out, "{}", s.shard);
            }
            2 => {
                if plain_ms {
                    let _ = write!(out, "{ms}");
                } else {
                    let _ = write!(out, "{:.1}s", ms as f64 / 1000.0);
                }
            }
            3 => out.push_str(kind),
            4 => out.push_str(stage),
            5 => out.push_str(node(source).map_or("n/a", |n| n.ip.as_str())),
            6 => out.push_str(node(source).map_or("n/a", |n| n.name.as_str())),
            7 => out.push_str(&c.nodes[target as usize].ip),
            8 => out.push_str(&c.nodes[target as usize].name),
            9 | 10 => out.push_str("n/a"),
            11 | 14 => {
                let _ = write!(out, "{files}");
            }
            12 => {
                let _ = write!(out, "{files_done}");
            }
            13 => {
                let _ = write!(out, "{:.1}%", files_done as f64 * 100.0 / files as f64);
            }
            15 | 18 => {
                let _ = write!(out, "{size}");
            }
            16 => {
                let _ = write!(out, "{recovered}");
            }
            17 => {
                let _ = write!(out, "{pct:.1}%");
            }
            19 => out.push('0'),
            20 => out.push('0'),
            _ => {
                let _ = write!(out, "{translog:.1}%");
            }
        }
    });
    Spec {
        cols: RECOVERY_COLUMNS,
        rows: n,
        cell,
    }
}

// ---- GET _internal/desired_balance ------------------------------------------------------

fn json_str(out: &mut String, s: &str) {
    out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned()));
}

/// The answer body: with `reduced` (a `filter_path` that names the routing table was sent) only
/// the fields aperio asks for, else the full per-copy detail of Elasticsearch 9.
fn build_body(c: &Cluster, planned: &[PlannedShard], reduced: bool) -> Vec<u8> {
    use std::fmt::Write as _;
    let mut moves: HashMap<(&str, u16), Vec<&PlannedShard>> = HashMap::new();
    for m in planned {
        moves
            .entry((m.index.as_str(), m.shard))
            .or_default()
            .push(m);
    }
    let (mut assigned, mut unassigned) = (0u64, 0u64);
    for s in &c.shards {
        if s.node == NO_NODE {
            unassigned += 1;
        } else {
            assigned += 1;
        }
    }
    let mut out = String::with_capacity(c.shards.len() * if reduced { 150 } else { 420 } + 4096);
    let _ = write!(
        out,
        r#"{{"stats":{{"computation_converged_index":1,"computation_active":false,"computation_submitted":1,"computation_executed":1,"computation_converged":1,"computation_iterations":1,"computed_shard_movements":{},"computation_time_in_millis":3,"reconciliation_time_in_millis":1,"unassigned_shards":{unassigned},"total_allocations":{assigned},"undesired_allocations":{},"undesired_allocations_ratio":{:.4}}}"#,
        planned.len(),
        planned.len(),
        planned.len() as f64 / assigned.max(1) as f64
    );
    if !reduced {
        let _ = write!(
            out,
            r#","cluster_balance_stats":{{"shard_count":{},"undesired_shard_allocation_count":{},"tiers":{{}},"nodes":{{}}}}"#,
            c.shards.len(),
            planned.len()
        );
    }
    out.push_str(r#","routing_table":{"#);
    let mut first_index = true;
    let mut rows: Vec<usize> = Vec::new();
    for (idx, index) in c.indices.iter().enumerate() {
        let range = c.index_shards(idx as u32);
        if range.is_empty() {
            continue;
        }
        rows.clear();
        rows.extend(range);
        rows.sort_by_key(|&p| (c.shards[p].shard, !c.shards[p].primary));
        if !first_index {
            out.push(',');
        }
        first_index = false;
        json_str(&mut out, &index.name);
        out.push_str(":{");
        let mut at = 0;
        let mut first_shard = true;
        while at < rows.len() {
            let shard_no = c.shards[rows[at]].shard;
            let end = at
                + rows[at..]
                    .iter()
                    .take_while(|&&p| c.shards[p].shard == shard_no)
                    .count();
            let group = &rows[at..end];
            at = end;
            let plan = moves.get(&(index.name.as_str(), shard_no));
            // The desired nodes: where each copy is going to be.
            let mut desired: Vec<&str> = Vec::new();
            let mut unassigned_copies = 0;
            for &p in group {
                let s = &c.shards[p];
                let id = match s.state {
                    ShardState::Unassigned => {
                        unassigned_copies += 1;
                        continue;
                    }
                    ShardState::Relocating if s.target != NO_NODE => &c.nodes[s.target as usize],
                    _ => &c.nodes[s.node as usize],
                };
                let mut node = id;
                if s.state == ShardState::Started
                    && let Some(m) = plan.and_then(|v| v.iter().find(|m| m.from == id.name))
                    && let Some(to) = c.find_node(&m.to)
                {
                    node = &c.nodes[to as usize];
                }
                if !desired.contains(&node.id.as_str()) {
                    desired.push(&node.id);
                }
            }
            if !first_shard {
                out.push(',');
            }
            first_shard = false;
            let _ = write!(out, "\"{shard_no}\":{{\"current\":[");
            for (k, &p) in group.iter().enumerate() {
                let s = &c.shards[p];
                if k > 0 {
                    out.push(',');
                }
                let node = (s.node != NO_NODE).then(|| &c.nodes[s.node as usize]);
                let target = (s.state == ShardState::Relocating && s.target != NO_NODE)
                    .then(|| &c.nodes[s.target as usize]);
                let _ = write!(
                    out,
                    r#"{{"state":"{}","primary":{}"#,
                    s.state.as_str(),
                    s.primary
                );
                out.push_str(r#","node":"#);
                match node {
                    Some(n) => json_str(&mut out, &n.id),
                    None => out.push_str("null"),
                }
                out.push_str(r#","relocating_node":"#);
                match target {
                    Some(n) => json_str(&mut out, &n.id),
                    None => out.push_str("null"),
                }
                if !reduced {
                    let is_desired = node.is_some_and(|n| desired.contains(&n.id.as_str()));
                    let _ = write!(out, r#","index":"#);
                    json_str(&mut out, &index.name);
                    let _ = write!(
                        out,
                        r#","shard_id":{shard_no},"node_is_desired":{is_desired},"relocating_node_is_desired":{},"forecast_write_load":null,"forecast_shard_size_in_bytes":null,"tier_preference":["data_content"]"#,
                        if target.is_some() { "true" } else { "null" }
                    );
                }
                out.push('}');
            }
            out.push_str(r#"],"desired":{"node_ids":["#);
            for (k, id) in desired.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                json_str(&mut out, id);
            }
            out.push(']');
            if !reduced {
                let _ = write!(
                    out,
                    r#","total":{},"unassigned":{unassigned_copies},"ignored":0"#,
                    desired.len() + unassigned_copies
                );
            }
            out.push_str("}}");
        }
        out.push('}');
    }
    out.push_str(r#"},"cluster_info":{"nodes":{"#);
    for (k, n) in c.nodes.iter().enumerate() {
        if k > 0 {
            out.push(',');
        }
        json_str(&mut out, &n.id);
        out.push_str(r#":{"node_name":"#);
        json_str(&mut out, &n.name);
        out.push('}');
    }
    out.push_str("}}}");
    out.into_bytes()
}

pub(super) async fn desired_balance(
    State(st): Shared,
    q: Params,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    match st.relocation.availability() {
        DesiredBalance::NotFound => {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "resource_not_found_exception",
                "no handler found for uri [/_internal/desired_balance] and method [GET]",
            ));
        }
        DesiredBalance::Forbidden => {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "security_exception",
                "action [cluster:monitor/desired_balance/get] is unauthorized for user [low] with effective roles [], this action is granted by the cluster privileges [monitor,manage,all]",
            ));
        }
        DesiredBalance::BadShape => {
            return Ok(ok_json(
                json!({"balance": ["not", "what", "was", "expected"]}),
                &q,
            ));
        }
        DesiredBalance::Available => {}
    }
    let reduced = q
        .get("filter_path")
        .is_some_and(|f| f.contains("routing_table"));
    let gzip = accepts_gzip(&headers);
    let planned = st.relocation.planned();
    let (body, gzipped) = blocking(move || {
        let c = st.snapshot_full();
        maybe_gzip(build_body(&c, &planned, reduced), gzip)
    })
    .await?;
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if gzipped {
        resp.headers_mut()
            .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        resp.headers_mut()
            .insert(VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    Ok(resp)
}

// ---- POST _cluster/allocation/explain ----------------------------------------------------

pub(super) async fn allocation_explain(
    State(st): Shared,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let parsed: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "x_content_parse_exception",
                format!("[1:1] failed to parse: {e}"),
            )
        })?
    };
    let c = st.snapshot_full();
    let pos = match parsed.get("index").and_then(Value::as_str) {
        Some(name) => {
            let id = c.find_index(name).ok_or_else(|| ApiError::index_not_found(name))?;
            let shard = parsed.get("shard").and_then(Value::as_u64).unwrap_or(0);
            let primary = parsed.get("primary").and_then(Value::as_bool).unwrap_or(true);
            let mut copies = c.index_shards(id).filter(|&p| {
                c.shards[p].shard as u64 == shard && c.shards[p].primary == primary
            });
            let first = copies.next();
            // With several replicas the mock explains an unassigned one when there is one.
            first
                .and_then(|f| {
                    std::iter::once(f)
                        .chain(copies)
                        .find(|&p| c.shards[p].state == ShardState::Unassigned)
                        .or(Some(f))
                })
                .ok_or_else(|| {
                    ApiError::bad_request(format!(
                        "unable to find the shard [{name}][{shard}] primary [{primary}] to explain"
                    ))
                })?
        }
        None => c
            .shards
            .iter()
            .position(|s| s.state == ShardState::Unassigned)
            .ok_or_else(|| {
                ApiError::bad_request(
                    "unable to find any unassigned shards to explain [ClusterAllocationExplainRequest[useAnyUnassignedShard=true,includeYesDecisions?=false]",
                )
            })?,
    };
    let s = c.shards[pos];
    let index = &c.indices[s.index as usize].name;
    let node_json = |i: u32, rank: usize| {
        let n = &c.nodes[i as usize];
        json!({"id": n.id, "name": n.name, "transport_address": format!("{}:9300", n.ip),
               "attributes": {}, "weight_ranking": rank})
    };
    let same_shard = |holder: &str| {
        json!({"decider": "same_shard", "decision": "NO",
               "explanation": format!("a copy of this shard is already allocated to this node [{holder}]")})
    };
    let mut value = json!({"index": index, "shard": s.shard, "primary": s.primary});
    // Like Elasticsearch, every data node is judged (it lists them all, with attributes and
    // roles), so the size of the answer grows with the cluster: about 500 bytes per node.
    let candidates: Vec<u32> = (0..c.nodes.len() as u32)
        .filter(|&n| c.nodes[n as usize].is_data())
        .collect();
    let node_entry = |k: usize, n: u32, decision: &str, deciders: Vec<Value>| {
        let node = &c.nodes[n as usize];
        let mut v = json!({"node_id": node.id, "node_name": node.name,
                           "transport_address": format!("{}:9300", node.ip),
                           "node_attributes": {"ml.config_version": "12.0.0", "xpack.installed": "true",
                                               "transform.config_version": "10.0.0"},
                           "roles": ["data", "data_content", "data_hot", "ingest", "remote_cluster_client"],
                           "node_decision": decision,
                           "weight_ranking": k + 1});
        if !deciders.is_empty() {
            v["deciders"] = Value::Array(deciders);
        }
        v
    };
    match s.state {
        ShardState::Unassigned => {
            value["current_state"] = json!("unassigned");
            value["unassigned_info"] = json!({
                "reason": s.reason.map_or("INDEX_CREATED", |r| r.as_str()),
                "at": "2026-10-29T12:00:00.000Z",
                "last_allocation_status": "no_attempt"
            });
            value["can_allocate"] = json!("no");
            value["allocate_explanation"] = json!(
                "Elasticsearch isn't allowed to allocate this shard to any of the nodes in the cluster. Choose a node to which you expect this shard to be allocated, find this node in the node-by-node explanation, and address the reasons which prevent Elasticsearch from allocating this shard there."
            );
            // Four scenarios, picked from the shard so a cluster shows a mix of causes.
            let scenario = (u64::from(s.index) + u64::from(s.shard)) % 4;
            let holder = c
                .index_shards(s.index)
                .find(|&p| {
                    c.shards[p].shard == s.shard
                        && c.shards[p].primary
                        && c.shards[p].node != NO_NODE
                })
                .map(|p| c.shards[p].node);
            let decisions: Vec<Value> = candidates
                .iter()
                .enumerate()
                .map(|(k, &n)| {
                    let name = &c.nodes[n as usize].name;
                    let mut deciders = match scenario {
                        // An index filter that no node satisfies.
                        0 => vec![json!({"decider": "filter", "decision": "NO",
                            "explanation": "node does not match index setting [index.routing.allocation.require] filters [_name:\"no-such-node\"]"})],
                        // Every disk is past the low watermark.
                        1 => vec![json!({"decider": "disk_threshold", "decision": "NO",
                            "explanation": "the node is above the low watermark cluster setting [cluster.routing.allocation.disk.watermark.low=85%], having less than the minimum required [150gb] free space, actual free: [120gb], actual used: [88%]"})],
                        // Awareness: nothing carries the attribute.
                        2 => vec![json!({"decider": "awareness", "decision": "NO",
                            "explanation": "node does not contain the awareness attribute [zone]; required attributes cluster setting [cluster.routing.allocation.awareness.attributes=zone]"})],
                        // A per-node shard limit, and a node that holds the primary already.
                        _ => vec![json!({"decider": "shards_limit", "decision": "NO",
                            "explanation": format!("too many shards [1] allocated to this node for index [{index}], index setting [index.routing.allocation.total_shards_per_node=1]")})],
                    };
                    if !s.primary && holder == Some(n) {
                        deciders.push(same_shard(name));
                    }
                    node_entry(k, n, "no", deciders)
                })
                .collect();
            value["node_allocation_decisions"] = Value::Array(decisions);
        }
        state => {
            value["current_state"] = json!(state.as_str().to_ascii_lowercase());
            if s.node != NO_NODE {
                value["current_node"] = node_json(s.node, 1);
            }
            value["can_remain_on_current_node"] = json!("yes");
            value["can_rebalance_cluster"] = json!("yes");
            value["can_rebalance_to_other_node"] = json!("no");
            value["rebalance_explanation"] = json!(
                "Elasticsearch cannot rebalance this shard to another node because there is no node to which rebalancing would improve the cluster balance, or the cluster is already balanced."
            );
            // A planned move gets a mix of reasons, picked from the shard like the unassigned
            // scenarios: nothing to blame (waiting its turn), the rebalance limit, and
            // `rebalance.enable=none`.
            let planned = st.relocation().planned();
            if planned
                .iter()
                .any(|m| m.index == *index && u32::from(m.shard) == u32::from(s.shard))
            {
                match (u64::from(s.index) + u64::from(s.shard)) % 3 {
                    1 => {
                        value["can_rebalance_cluster"] = json!("throttled");
                        value["can_rebalance_cluster_decisions"] = json!([{
                            "decider": "concurrent_rebalance", "decision": "THROTTLE",
                            "explanation": "reached the limit of concurrently rebalancing shards [2], cluster setting [cluster.routing.allocation.cluster_concurrent_rebalance=2]"}]);
                        value["can_rebalance_to_other_node"] = json!("throttled");
                    }
                    2 => {
                        value["can_rebalance_cluster"] = json!("no");
                        value["can_rebalance_cluster_decisions"] = json!([{
                            "decider": "enable", "decision": "NO",
                            "explanation": "no rebalancing is allowed due to cluster setting [cluster.routing.rebalance.enable=none]"}]);
                    }
                    _ => {}
                }
            }
            value["node_allocation_decisions"] = Value::Array(
                candidates
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| **n != s.node)
                    .map(|(k, &n)| node_entry(k, n, "worse_balance", Vec::new()))
                    .collect(),
            );
        }
    }
    Ok(ok_json(value, &q))
}
