//! The operations screens' sources: `_tasks` (list, get, cancel), `_cluster/pending_tasks`,
//! `_nodes/{node}/hot_threads`, and the per-node sections of `_nodes/stats` that only they read
//! (thread pools, indexing pressure, circuit breakers, merges, file descriptors).
//!
//! Everything is a function of the time since the mock started (and of the seed), so a screen
//! that polls sees queues grow, counters rise, and tasks age, without any background thread. One
//! data node (the first one) is the busy one: its write queue grows, its rejections rise, and
//! its indexing memory swings; every other node is idle. With [`Insight::set_broken`] the same
//! figures are worse (see `--broken`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::routing::{get, post};

use super::detail::{cores_of, select_nodes};
use super::*;
use crate::cat::uptime_ms;
use crate::filter::glob_match;
use crate::generator::{Node, iso_millis};

/// How long a cancelled task stays listed (with `cancelled: true`) before it ends.
const CANCEL_LINGER_MS: u64 = 4_000;

#[derive(Default)]
pub struct Insight {
    broken: AtomicBool,
    /// Task id (`node:number`) to the uptime at which it was cancelled.
    cancelled: Mutex<HashMap<String, u64>>,
}

impl Insight {
    /// Whether the deliberately unhealthy cluster is on.
    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    pub(super) fn set_broken(&self) {
        self.broken.store(true, Ordering::Relaxed);
    }

    /// Forgets every cancellation (tests).
    pub fn reset_cancelled(&self) {
        self.cancelled.lock().expect("cancelled lock").clear();
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_tasks", get(list_tasks))
        .route("/_tasks/_cancel", post(cancel_tasks))
        .route("/_tasks/{id}", get(get_task))
        .route("/_tasks/{id}/_cancel", post(cancel_one))
        .route("/_cluster/pending_tasks", get(pending_tasks))
        .route("/_nodes/hot_threads", get(hot_threads_all))
        .route("/_nodes/{node}/hot_threads", get(hot_threads))
}

/// Wall clock in epoch milliseconds (task start times, license and SLM dates).
pub(super) fn wall_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The busy data node: the first one that holds data.
pub(super) fn busy_node(c: &Cluster) -> usize {
    c.nodes.iter().position(Node::is_data).unwrap_or(0)
}

/// The nodes that run several merges: the second and third data node.
fn merge_nodes(c: &Cluster) -> [usize; 2] {
    let data: Vec<usize> = (0..c.nodes.len())
        .filter(|&i| c.nodes[i].is_data())
        .collect();
    let at = |k: usize| data.get(k).or(data.last()).copied().unwrap_or(0);
    [at(1), at(2)]
}

fn node_hash(c: &Cluster, i: usize) -> u64 {
    mix(c.seed ^ ((i as u64 + 1) * 0x51ED))
}

fn human(bytes: u64) -> String {
    let mut out = Vec::new();
    crate::cat::push_size(&mut out, bytes, crate::cat::ByteUnit::Human);
    String::from_utf8(out).unwrap_or_default()
}

// ---- _nodes/stats sections --------------------------------------------------------------

/// Thread pools as `_nodes/info` lists them: name, type, size (or core/max), queue size.
const POOLS: &[(&str, &str, i64)] = &[
    ("analyze", "fixed", 16),
    ("flush", "scaling", -1),
    ("force_merge", "fixed", -1),
    ("generic", "scaling", -1),
    ("get", "fixed", 1000),
    ("management", "scaling", -1),
    ("refresh", "scaling", -1),
    ("search", "fixed", 1000),
    ("snapshot", "scaling", -1),
    ("write", "fixed", 10_000),
];

fn pool_size(name: &str, cores: u32) -> u32 {
    match name {
        "search" => cores * 3 / 2 + 1,
        "write" | "get" => cores,
        "management" => 5,
        "generic" => 128,
        "snapshot" | "flush" | "refresh" => (cores / 2).max(1),
        _ => 1,
    }
}

/// `thread_pool` of `GET _nodes/{node}` (queue sizes and sizes).
pub(super) fn thread_pool_info(i: usize) -> Value {
    let cores = cores_of(i);
    let mut out = serde_json::Map::new();
    for (name, kind, queue_size) in POOLS {
        let size = pool_size(name, cores);
        out.insert(
            (*name).to_owned(),
            if *kind == "fixed" {
                json!({"type": kind, "size": size, "queue_size": queue_size})
            } else {
                json!({"type": kind, "core": 1, "max": size, "keep_alive": "5m",
                       "queue_size": queue_size})
            },
        );
    }
    Value::Object(out)
}

/// `thread_pool` of `GET _nodes/stats`: every node idle, the busy one with a write queue that
/// grows over time and rejections that keep rising.
pub(super) fn thread_pool_stats(c: &Cluster, i: usize, broken: bool) -> Value {
    let h = node_hash(c, i);
    let ms = uptime_ms();
    let secs = ms / 1000;
    let cores = cores_of(i);
    let busy = i == busy_node(c);
    let mut out = serde_json::Map::new();
    for (name, _, queue_size) in POOLS {
        let threads = u64::from(pool_size(name, cores));
        let rate = match *name {
            "write" => 90,
            "search" => 60,
            "get" => 20,
            "management" => 3,
            _ => 1,
        };
        let salt = name.bytes().fold(0u64, |a, b| a * 31 + u64::from(b));
        let completed = mix(h ^ salt) % 800_000_000 + (ms * rate * if busy { 8 } else { 1 }) / 1000;
        let (queue, active, rejected) = if busy && *name == "write" {
            let limit = u64::try_from(*queue_size).unwrap_or(0);
            let base = if broken { 4_200 } else { 40 };
            ((150 + secs * 35).min(limit), threads, base + secs * 3)
        } else if busy && *name == "search" {
            (0, threads.min(3 + secs % 4), 0)
        } else {
            (0, (h >> (name.len() as u64)) % 3, 0)
        };
        out.insert(
            (*name).to_owned(),
            json!({"threads": threads, "queue": queue, "active": active,
                   "rejected": rejected, "largest": threads, "completed": completed}),
        );
    }
    Value::Object(out)
}

/// `indexing_pressure` of `GET _nodes/stats`.
pub(super) fn indexing_pressure(c: &Cluster, i: usize, broken: bool) -> Value {
    let h = node_hash(c, i);
    let ms = uptime_ms();
    let secs = ms / 1000;
    let limit = c.nodes[i].heap_max / 10;
    let busy = i == busy_node(c);
    // The busy node swings between 30 % and 85 % of the limit; the others use almost nothing.
    let combined = if busy {
        limit / 100 * (30 + (secs * 3) % 55)
    } else {
        limit / 1000 * (h % 6)
    };
    let coordinating = combined / 10 * 6;
    let primary = combined - coordinating;
    let replica = if busy { combined / 5 } else { 0 };
    let total_base = h % 40_000_000_000;
    let grow = ms * if busy { 900_000 } else { 2_000 } / 1000;
    let (rej_c, rej_p, rej_r) = if busy {
        let base = if broken { 12_000 } else { 120 };
        (base + secs * 2, secs / 2, secs / 8)
    } else {
        (0, 0, 0)
    };
    json!({"memory": {
        "current": {
            "combined_coordinating_and_primary_in_bytes": combined,
            "coordinating_in_bytes": coordinating,
            "primary_in_bytes": primary,
            "replica_in_bytes": replica,
            "all_in_bytes": combined + replica,
        },
        "total": {
            "combined_coordinating_and_primary_in_bytes": total_base + grow,
            "coordinating_in_bytes": total_base / 2 + grow / 2,
            "primary_in_bytes": total_base / 2 + grow / 2,
            "replica_in_bytes": total_base + grow,
            "all_in_bytes": total_base * 2 + grow * 2,
            "coordinating_rejections": rej_c,
            "primary_rejections": rej_p,
            "replica_rejections": rej_r,
        },
        "limit_in_bytes": limit,
        "limit": human(limit),
    }})
}

/// `breakers` of `GET _nodes/stats` (the metric is called `breaker`).
pub(super) fn breakers(node: &Node, i: usize, broken: bool) -> Value {
    let heap = node.heap_max;
    let used = node.heap_used();
    let trips = |parent: u64, request: u64| {
        if broken && i < 2 {
            (parent, request)
        } else {
            (0, 0)
        }
    };
    let (parent_trips, request_trips) = trips(7, 21);
    let one = |limit: u64, estimated: u64, tripped: u64| {
        json!({
            "limit_size_in_bytes": limit,
            "limit_size": human(limit),
            "estimated_size_in_bytes": estimated,
            "estimated_size": human(estimated),
            "overhead": 1.0,
            "tripped": tripped,
        })
    };
    json!({
        "request": one(heap / 100 * 60, heap / 100 * 3, request_trips),
        "fielddata": one(heap / 100 * 40, heap / 1000 * 4, 0),
        "in_flight_requests": one(heap, heap / 1000 * 2, 0),
        "model_inference": one(heap / 100 * 50, 0, 0),
        "eql_sequence": one(heap / 100 * 50, 0, 0),
        "parent": one(heap / 100 * 95, used, parent_trips),
    })
}

/// `indices.merges` and the cache sections of `GET _nodes/stats`.
pub(super) fn index_extras(c: &Cluster, i: usize) -> Value {
    let h = node_hash(c, i);
    let secs = uptime_ms() / 1000;
    let current = if merge_nodes(c).contains(&i) {
        if i == merge_nodes(c)[0] {
            6 + secs / 15 % 3
        } else {
            4 + secs / 20 % 3
        }
    } else {
        h % 2
    };
    json!({
        "merges": {
            "current": current,
            "current_docs": current * 120_000,
            "current_size_in_bytes": current * 380_000_000,
            "total": h % 900_000 + secs * 2,
            "total_time_in_millis": h % 90_000_000,
            "total_docs": h % 9_000_000_000,
            "total_size_in_bytes": h % 90_000_000_000_000,
            "total_stopped_time_in_millis": 0,
            "total_throttled_time_in_millis": h % 1_000_000,
            "total_auto_throttle_in_bytes": 20_971_520,
        },
        "query_cache": {
            "memory_size_in_bytes": h % 90_000_000, "total_count": h % 9_000_000,
            "hit_count": h % 6_000_000, "miss_count": h % 3_000_000,
            "cache_size": h % 5000, "cache_count": h % 9000, "evictions": h % 4000,
        },
        "request_cache": {
            "memory_size_in_bytes": h % 9_000_000, "evictions": h % 100,
            "hit_count": h % 600_000, "miss_count": h % 300_000,
        },
        "fielddata": {"memory_size_in_bytes": h % 4_000_000, "evictions": 0},
    })
}

/// `process` file descriptors: far from the limit, except on the busy node when broken.
pub(super) fn file_descriptors(c: &Cluster, i: usize, broken: bool) -> (u64, u64) {
    if broken && i == busy_node(c) {
        (61_000, 65_535)
    } else {
        (1000 + node_hash(c, i) % 9000, 1_048_576)
    }
}

// ---- the force merge scenario -------------------------------------------------------------

/// The index whose force merge the task list shows (see `build_tasks`).
pub(super) fn forcemerge_target(c: &Cluster) -> Option<&str> {
    let names: Vec<&str> = c
        .indices
        .iter()
        .filter(|i| !i.closed && !i.name.starts_with('.'))
        .take(12)
        .map(|i| i.name.as_str())
        .collect();
    names.get(4 % names.len().max(1)).copied()
}

/// How the force merge of the mock looks in `_stats` of its index: the figures of one cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ForceMergeFigures {
    pub segments: u64,
    pub merges: u64,
    pub merge_docs: u64,
    pub merge_bytes: u64,
    pub store: u64,
}

/// Length of one cycle of the mock's force merge, and the share of it that is the first phase.
const FM_CYCLE_MS: u64 = 240_000;
const FM_PREPARE_MS: u64 = 100_000;
const FM_FINAL_MS: u64 = 120_000;
/// Elasticsearch refreshes the store size only about every ten seconds.
const FM_STORE_STEP_MS: u64 = 10_000;

/// The figures `elapsed_ms` into a cycle, for an index of `docs` documents and `store` bytes:
/// merges that combine segments (the count falls from 400 to 40), then the final merge over every
/// document (the store grows in steps and reaches about 88 % of the input at 77 % of the time,
/// then stays flat), then a short wait with one segment. Pure.
pub(super) fn forcemerge_figures(elapsed_ms: u64, docs: u64, store: u64) -> ForceMergeFigures {
    let t = elapsed_ms % FM_CYCLE_MS;
    if t < FM_PREPARE_MS {
        let segments = 400 - 360 * t / FM_PREPARE_MS;
        let grown = t / FM_STORE_STEP_MS;
        return ForceMergeFigures {
            segments,
            merges: 2,
            merge_docs: docs / 7,
            merge_bytes: store / 7,
            store: store + store / 50 * grown,
        };
    }
    let u = t - FM_PREPARE_MS;
    if u < FM_FINAL_MS {
        let stepped = u / FM_STORE_STEP_MS * FM_STORE_STEP_MS;
        let reached = (stepped * 100 / (FM_FINAL_MS * 77 / 100)).min(100);
        return ForceMergeFigures {
            segments: 40,
            merges: 1,
            merge_docs: docs,
            merge_bytes: store,
            store: store + store * 88 / 100 * reached / 100,
        };
    }
    ForceMergeFigures {
        segments: 1,
        merges: 0,
        merge_docs: 0,
        merge_bytes: 0,
        store,
    }
}

/// Puts the cycle figures into one `primaries` or `total` object of an index's `_stats`
/// (only the metrics that were asked for).
pub(super) fn apply_forcemerge(group: &mut Value, docs: u64, store: u64) {
    let f = forcemerge_figures(95_000 + uptime_ms(), docs, store);
    if let Some(m) = group.get_mut("merges") {
        m["current"] = json!(f.merges);
        m["current_docs"] = json!(f.merge_docs);
        m["current_size_in_bytes"] = json!(f.merge_bytes);
    }
    if let Some(s) = group.get_mut("segments") {
        s["count"] = json!(f.segments);
    }
    if let Some(s) = group.get_mut("store") {
        s["size_in_bytes"] = json!(f.store);
    }
}

// ---- tasks --------------------------------------------------------------------------------

struct Task {
    node: usize,
    id: u64,
    action: &'static str,
    description: String,
    running_ms: u64,
    cancellable: bool,
    parent: Option<(usize, u64)>,
    opaque: Option<&'static str>,
}

fn task_id(c: &Cluster, node: usize, id: u64) -> String {
    format!("{}:{id}", c.nodes[node].id)
}

/// Searches the way Kibana, dashboards, and scripts send them: the `source[...]` part is the
/// request body as ES prints it into the task description.
const SEARCHES: &[&str] = &[
    r#"{"query":{"match":{"title":"error"}},"size":10}"#,
    r#"{"query":{"script_score":{"query":{"match_all":{}},"script":{"source":"doc['views'].value * 2"}}},"size":20}"#,
    r#"{"query":{"wildcard":{"message":{"value":"*timeout"}}},"size":50}"#,
    r#"{"size":0,"aggs":{"by_host":{"terms":{"field":"host.name","size":100},"aggs":{"p95":{"percentiles":{"field":"took_ms","percents":[95]}}}}}}"#,
    r#"{"query":{"bool":{"filter":[{"range":{"@timestamp":{"gte":"now-15m"}}}],"must":[{"match":{"message":"login failed"}}]}},"sort":[{"@timestamp":"desc"}],"size":100}"#,
];

fn build_tasks(c: &Cluster, ms: u64) -> Vec<Task> {
    let n = c.nodes.len();
    let data: Vec<usize> = (0..n).filter(|&i| c.nodes[i].is_data()).collect();
    let pick = |k: usize| {
        if data.is_empty() {
            k % n
        } else {
            data[k % data.len()]
        }
    };
    let names: Vec<&str> = c
        .indices
        .iter()
        .filter(|i| !i.closed && !i.name.starts_with('.'))
        .take(12)
        .map(|i| i.name.as_str())
        .collect();
    let name = |k: usize| {
        names
            .get(k % names.len().max(1))
            .copied()
            .unwrap_or("logs-app-sample")
    };
    let mut out = Vec::new();

    // Coordinating bulks: five short ones, three that have run for minutes and keep running.
    let long_base = [75_000u64, 130_000, 340_000];
    for k in 0..8usize {
        let running = if k < 5 {
            (ms * 7 + k as u64 * 911) % 2_800 + 40
        } else {
            long_base[k - 5] + ms
        };
        let node = pick(k);
        let id = 1000 + k as u64;
        out.push(Task {
            node,
            id,
            action: "indices:data/write/bulk",
            description: format!("requests[{}], indices[{}]", 200 + k * 350, name(k)),
            running_ms: running,
            cancellable: false,
            parent: None,
            opaque: (k % 3 == 0).then_some("ingest-pipeline"),
        });
        if k < 4 {
            let shard_node = pick(k + 3);
            out.push(Task {
                node: shard_node,
                id: 2000 + k as u64 * 10,
                action: "indices:data/write/bulk[s]",
                description: format!("requests[{}], index[{}][0]", 100 + k * 90, name(k)),
                running_ms: running.saturating_sub(12),
                cancellable: false,
                parent: Some((node, id)),
                opaque: None,
            });
            out.push(Task {
                node: shard_node,
                id: 2001 + k as u64 * 10,
                action: "indices:data/write/bulk[s][p]",
                description: format!("requests[{}], index[{}][0]", 100 + k * 90, name(k)),
                running_ms: running.saturating_sub(20),
                cancellable: false,
                parent: Some((shard_node, 2000 + k as u64 * 10)),
                opaque: None,
            });
        }
    }

    // Coordinating searches with the shard-level query tasks under them.
    let opaque = [
        Some("kibana-dashboard-17"),
        None,
        Some("grafana-panel-3"),
        None,
        Some("report-nightly"),
    ];
    for (k, source) in SEARCHES.iter().enumerate() {
        let running = match k {
            3 => 45_000 + ms,
            4 => 38_000 + ms,
            _ => (ms * 3 + k as u64 * 1337) % 9_000 + 20,
        };
        let node = pick(k + 1);
        let id = 3000 + k as u64;
        let (a, b) = (name(k), name(k + 1));
        out.push(Task {
            node,
            id,
            action: "indices:data/read/search",
            description: format!(
                "indices[{a},{b}], search_type[QUERY_THEN_FETCH], source[{source}]"
            ),
            running_ms: running,
            cancellable: true,
            parent: None,
            opaque: opaque[k],
        });
        for j in 0..2usize {
            out.push(Task {
                node: pick(k * 2 + j + 2),
                id: 3100 + k as u64 * 10 + j as u64,
                action: "indices:data/read/search[phase/query]",
                description: format!("shardId[[{}][{j}]]", if j == 0 { a } else { b }),
                running_ms: running.saturating_sub(5 + j as u64 * 3),
                cancellable: true,
                parent: Some((node, id)),
                opaque: opaque[k],
            });
        }
    }

    // Long running administration.
    out.push(Task {
        node: pick(2),
        id: 4000,
        action: "indices:data/write/reindex",
        description: format!(
            "reindex from [{}] to [{}-reindexed][_doc]",
            name(2),
            name(2)
        ),
        running_ms: 420_000 + ms,
        cancellable: true,
        parent: None,
        opaque: Some("reindex-job-9"),
    });
    out.push(Task {
        node: pick(1),
        id: 5000,
        action: "indices:admin/forcemerge",
        description: format!(
            "Force-merge indices [{}], maxSegments[1], onlyExpungeDeletes[false], flush[true]",
            name(4)
        ),
        running_ms: 95_000 + ms,
        cancellable: false,
        parent: None,
        opaque: None,
    });
    out.push(Task {
        node: 0,
        id: 6000,
        action: "cluster:admin/snapshot/create",
        description: "snapshot [ap-fs:nightly-2026.10.29]".to_owned(),
        running_ms: 200_000 + ms,
        cancellable: false,
        parent: None,
        opaque: None,
    });
    out.push(Task {
        node: pick(3),
        id: 6100,
        action: "internal:index/shard/recovery/start_recovery",
        description: format!("recovery [{}][0]", name(5)),
        running_ms: ms % 20_000 + 500,
        cancellable: false,
        parent: None,
        opaque: None,
    });
    // The request that lists the tasks is itself a task, as in ES.
    out.push(Task {
        node: 0,
        id: 7000,
        action: "cluster:monitor/tasks/lists",
        description: String::new(),
        running_ms: ms * 13 % 20 + 3,
        cancellable: false,
        parent: None,
        opaque: None,
    });
    out
}

/// The tasks visible now with their cancelled flag: a cancelled task (and its children) shows
/// `cancelled: true` for a few seconds and then ends.
fn visible_tasks(st: &AppState, c: &Cluster) -> Vec<(Task, bool)> {
    let ms = uptime_ms();
    let cancelled = st.insight.cancelled.lock().expect("cancelled lock").clone();
    let state_of = |t: &Task| -> Option<u64> {
        cancelled
            .get(&task_id(c, t.node, t.id))
            .copied()
            .or_else(|| {
                t.parent
                    .and_then(|(n, id)| cancelled.get(&task_id(c, n, id)).copied())
            })
    };
    let all = build_tasks(c, ms);
    let parents_cancelled: Vec<(usize, u64, u64)> = all
        .iter()
        .filter_map(|t| state_of(t).map(|at| (t.node, t.id, at)))
        .collect();
    all.into_iter()
        .filter_map(|t| {
            // Grandchildren follow their cancelled ancestors too.
            let at = state_of(&t).or_else(|| {
                t.parent.and_then(|(n, id)| {
                    parents_cancelled
                        .iter()
                        .find(|(pn, pid, _)| *pn == n && *pid == id)
                        .map(|p| p.2)
                })
            });
            match at {
                Some(at) if ms.saturating_sub(at) > CANCEL_LINGER_MS => None,
                Some(_) => Some((t, true)),
                None => Some((t, false)),
            }
        })
        .collect()
}

fn task_json(c: &Cluster, t: &Task, cancelled: bool, detailed: bool, now: i64) -> Value {
    let mut v = json!({
        "node": c.nodes[t.node].id,
        "id": t.id,
        "type": if t.node == 0 && t.id == 7000 { "direct" } else { "transport" },
        "action": t.action,
        "start_time_in_millis": now - i64::try_from(t.running_ms).unwrap_or(0),
        "running_time_in_nanos": t.running_ms * 1_000_000,
        "cancellable": t.cancellable,
        "headers": t.opaque.map_or_else(|| json!({}), |o| json!({"X-Opaque-Id": o})),
    });
    if detailed {
        v["description"] = json!(t.description);
    }
    if t.cancellable {
        v["cancelled"] = json!(cancelled);
    }
    if let Some((n, id)) = t.parent {
        v["parent_task_id"] = json!(task_id(c, n, id));
    }
    v
}

fn node_header(c: &Cluster, i: usize) -> Value {
    let n = &c.nodes[i];
    json!({
        "name": n.name,
        "transport_address": format!("{}:9300", n.ip),
        "host": n.ip,
        "ip": format!("{}:9300", n.ip),
        "roles": n.role_names(),
        "attributes": {"ml.machine_memory": n.ram_total.to_string(), "xpack.installed": "true"},
    })
}

/// The filters `actions`, `nodes`, `parent_task_id` of the list and cancel requests.
fn matching<'a>(
    c: &Cluster,
    tasks: &'a [(Task, bool)],
    q: &HashMap<String, String>,
) -> Vec<&'a (Task, bool)> {
    let actions: Vec<&str> = q
        .get("actions")
        .map(|a| {
            a.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let nodes = q.get("nodes").map(|s| select_nodes(c, s));
    let parent = q.get("parent_task_id").filter(|p| !p.is_empty());
    tasks
        .iter()
        .filter(|(t, _)| {
            (actions.is_empty() || actions.iter().any(|a| glob_match(a, t.action)))
                && nodes.as_ref().is_none_or(|n| n.contains(&t.node))
                && parent.is_none_or(|p| {
                    t.parent.map(|(n, id)| task_id(c, n, id)).as_deref() == Some(p.as_str())
                })
        })
        .collect()
}

async fn list_tasks(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    let group = q.get("group_by").map_or("nodes", String::as_str).to_owned();
    if !matches!(group.as_str(), "nodes" | "parents" | "none") {
        return Err(ApiError::bad_request(format!(
            "Unknown value [{group}] for group_by. Allowed values: nodes, parents, none"
        )));
    }
    let detailed = flag(&q, "detailed");
    let c = st.snapshot_full();
    let params = q.0.clone();
    let value = blocking(move || {
        let tasks = visible_tasks(&st, &c);
        let found = matching(&c, &tasks, &params);
        let now = wall_ms();
        let json_of = |t: &(Task, bool)| task_json(&c, &t.0, t.1, detailed, now);
        match group.as_str() {
            "none" => json!({"tasks": found.iter().map(|t| json_of(t)).collect::<Vec<_>>()}),
            "parents" => {
                let mut roots = serde_json::Map::new();
                for t in found.iter().filter(|t| t.0.parent.is_none()) {
                    let mut v = json_of(t);
                    let children: Vec<Value> = found
                        .iter()
                        .filter(|k| k.0.parent == Some((t.0.node, t.0.id)))
                        .map(|k| json_of(k))
                        .collect();
                    if !children.is_empty() {
                        v["children"] = Value::Array(children);
                    }
                    roots.insert(task_id(&c, t.0.node, t.0.id), v);
                }
                json!({"tasks": roots})
            }
            _ => {
                let mut nodes = serde_json::Map::new();
                for t in &found {
                    let entry = nodes
                        .entry(c.nodes[t.0.node].id.clone())
                        .or_insert_with(|| {
                            let mut h = node_header(&c, t.0.node);
                            h["tasks"] = json!({});
                            h
                        });
                    entry["tasks"][task_id(&c, t.0.node, t.0.id)] = json_of(t);
                }
                json!({"nodes": nodes})
            }
        }
    })
    .await?;
    Ok(ok_json(value, &q))
}

/// Splits `node:number` and finds the task; `Err` for a malformed id.
fn parse_task_id(c: &Cluster, id: &str) -> Result<Option<(usize, u64)>, ApiError> {
    let (node, number) = id
        .split_once(':')
        .ok_or_else(|| ApiError::bad_request(format!("malformed task id {id}")))?;
    let number: u64 = number
        .parse()
        .map_err(|_| ApiError::bad_request(format!("malformed task id {id}")))?;
    Ok(c.nodes
        .iter()
        .position(|n| n.id == node)
        .map(|i| (i, number)))
}

fn not_found(reason: String) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "resource_not_found_exception",
        reason,
    )
}

async fn get_task(
    State(st): Shared,
    Path(id): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let c = st.snapshot_full();
    let key = parse_task_id(&c, &id)?;
    let tasks = visible_tasks(&st, &c);
    let found = key.and_then(|(n, num)| tasks.iter().find(|t| t.0.node == n && t.0.id == num));
    let Some((t, cancelled)) = found else {
        return Err(not_found(format!(
            "task [{id}] isn't running and hasn't stored its results"
        )));
    };
    Ok(ok_json(
        json!({"completed": false, "task": task_json(&c, t, *cancelled, true, wall_ms())}),
        &q,
    ))
}

/// Marks the cancellable tasks in `which` as cancelled and answers like ES does.
fn cancel_answer(st: &AppState, c: &Cluster, which: &[&(Task, bool)]) -> Value {
    let ms = uptime_ms();
    let now = wall_ms();
    let cancellable: Vec<&Task> = which
        .iter()
        .map(|t| &t.0)
        .filter(|t| t.cancellable)
        .collect();
    {
        let mut guard = st.insight.cancelled.lock().expect("cancelled lock");
        for t in &cancellable {
            guard.entry(task_id(c, t.node, t.id)).or_insert(ms);
        }
    }
    let mut nodes = serde_json::Map::new();
    for t in cancellable {
        let entry = nodes.entry(c.nodes[t.node].id.clone()).or_insert_with(|| {
            let mut h = node_header(c, t.node);
            h["tasks"] = json!({});
            h
        });
        entry["tasks"][task_id(c, t.node, t.id)] = task_json(c, t, true, true, now);
    }
    json!({"node_failures": [], "nodes": nodes})
}

async fn cancel_one(
    State(st): Shared,
    Path(id): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let c = st.snapshot_full();
    let key = parse_task_id(&c, &id)?;
    let tasks = visible_tasks(&st, &c);
    let found = key.and_then(|(n, num)| tasks.iter().find(|t| t.0.node == n && t.0.id == num));
    let Some(task) = found else {
        return Err(not_found(format!("task [{id}] is not found")));
    };
    if !task.0.cancellable {
        return Err(ApiError::bad_request(format!(
            "task [{id}] doesn't support cancellation"
        )));
    }
    Ok(ok_json(cancel_answer(&st, &c, &[task]), &q))
}

async fn cancel_tasks(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    let c = st.snapshot_full();
    let tasks = visible_tasks(&st, &c);
    let found = matching(&c, &tasks, &q);
    Ok(ok_json(cancel_answer(&st, &c, &found), &q))
}

// ---- pending tasks ------------------------------------------------------------------------

/// The master's queue: (priority, source, time in queue). A handful that comes and goes; with
/// the broken cluster a long queue.
fn pending_list(c: &Cluster, broken: bool) -> Vec<(&'static str, String, u64)> {
    let ms = uptime_ms();
    let name = |k: usize| {
        c.indices
            .get(k * 37 % c.indices.len().max(1))
            .map_or("logs-app-sample", |i| i.name.as_str())
    };
    let count = if broken {
        140
    } else {
        5 + (ms / 7_000) as usize % 4
    };
    (0..count)
        .map(|k| {
            let (priority, source) = match k % 7 {
                0 => ("URGENT", format!("shard-started {}[0]", name(k))),
                1 => ("URGENT", format!("shard-failed {}[1]", name(k))),
                2 => ("HIGH", format!("put-mapping [{}/{}]", name(k), "uuid")),
                3 => ("HIGH", "cluster_reroute(api)".to_owned()),
                4 => (
                    "NORMAL",
                    format!("create-index [{}], cause [auto(bulk api)]", name(k)),
                ),
                5 => ("NORMAL", format!("update-settings [[{}]]", name(k))),
                _ => ("NORMAL", format!("delete-index [[{}]]", name(k))),
            };
            let waiting = 12 + k as u64 * if broken { 900 } else { 40 } + ms % 37;
            (priority, source, waiting)
        })
        .collect()
}

/// Number of pending tasks and the longest wait, for `_cluster/health`.
pub(super) fn pending_summary(c: &Cluster, broken: bool) -> (usize, u64) {
    let list = pending_list(c, broken);
    let longest = list.iter().map(|t| t.2).max().unwrap_or(0);
    (list.len(), longest)
}

async fn pending_tasks(State(st): Shared, q: Params) -> Response {
    let c = st.snapshot_full();
    let list = pending_list(&c, st.insight.broken());
    let base = 41_000 + uptime_ms() / 2_000;
    let tasks: Vec<Value> = list
        .iter()
        .enumerate()
        .map(|(k, (priority, source, waiting))| {
            json!({
                "insert_order": base + (list.len() - k) as u64,
                "priority": priority,
                "source": source,
                "executing": k == 0,
                "time_in_queue_millis": waiting,
                "time_in_queue": format!("{waiting}ms"),
            })
        })
        .collect();
    ok_json(json!({"tasks": tasks}), &q)
}

// ---- hot threads --------------------------------------------------------------------------

const WRITE_STACK: &[&str] = &[
    "app//org.apache.lucene.index.DefaultIndexingChain.processField(DefaultIndexingChain.java:622)",
    "app//org.apache.lucene.index.DefaultIndexingChain.processDocument(DefaultIndexingChain.java:518)",
    "app//org.apache.lucene.index.DocumentsWriterPerThread.updateDocuments(DocumentsWriterPerThread.java:277)",
    "app//org.apache.lucene.index.IndexWriter.updateDocuments(IndexWriter.java:1596)",
    "app//org.elasticsearch.index.engine.InternalEngine.indexIntoLucene(InternalEngine.java:1255)",
    "app//org.elasticsearch.index.engine.InternalEngine.index(InternalEngine.java:1011)",
    "app//org.elasticsearch.index.shard.IndexShard.index(IndexShard.java:1076)",
    "app//org.elasticsearch.action.bulk.TransportShardBulkAction.performOpOnReplica(TransportShardBulkAction.java:520)",
    "app//org.elasticsearch.common.util.concurrent.ThreadContext$ContextPreservingRunnable.run(ThreadContext.java:983)",
    "java.base@22.0.1/java.util.concurrent.ThreadPoolExecutor.runWorker(ThreadPoolExecutor.java:1144)",
    "java.base@22.0.1/java.lang.Thread.run(Thread.java:1570)",
];

const SEARCH_STACK: &[&str] = &[
    "app//org.apache.lucene.search.BooleanScorer.score(BooleanScorer.java:299)",
    "app//org.apache.lucene.search.IndexSearcher.search(IndexSearcher.java:696)",
    "app//org.elasticsearch.search.internal.ContextIndexSearcher.search(ContextIndexSearcher.java:220)",
    "app//org.elasticsearch.search.query.QueryPhase.execute(QueryPhase.java:100)",
    "app//org.elasticsearch.search.SearchService.executeQueryPhase(SearchService.java:538)",
    "app//org.elasticsearch.common.util.concurrent.TimedRunnable.doRun(TimedRunnable.java:33)",
    "java.base@22.0.1/java.util.concurrent.ThreadPoolExecutor.runWorker(ThreadPoolExecutor.java:1144)",
    "java.base@22.0.1/java.lang.Thread.run(Thread.java:1570)",
];

/// One node's block of the hot threads report.
fn hot_threads_block(
    c: &Cluster,
    i: usize,
    threads: usize,
    ignore_idle: bool,
    kind: &str,
) -> String {
    use std::fmt::Write as _;
    let n = &c.nodes[i];
    let secs = uptime_ms() / 1000;
    let busy = i == busy_node(c);
    let h = node_hash(c, i);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "::: {{{}}}{{{}}}{{{:x}}}{{{}}}{{{}}}{{{}:9300}}{{{}}}{{{}}}{{ml.machine_memory={}, xpack.installed=true}}",
        n.name, n.id, h, n.ip, n.ip, n.ip, n.roles, n.version, n.ram_total
    );
    let _ = writeln!(
        out,
        "   Hot threads at {}Z, interval=500ms, busiestThreads={threads}, ignoreIdleThreads={ignore_idle}:",
        iso_millis(wall_ms()).trim_end_matches('Z')
    );
    out.push_str("   \n");
    out.pop();
    out.pop();
    out.push('\n');
    // Percentages of the busiest threads; the busy node's write threads sit near 100 %.
    for t in 0..threads.max(1) {
        let (pool, stack) = if busy && t < 2 || (busy && t == 2 && secs.is_multiple_of(2)) {
            ("write", WRITE_STACK)
        } else if t % 2 == 0 {
            ("search", SEARCH_STACK)
        } else {
            ("write", WRITE_STACK)
        };
        let pct = if busy {
            (100.0 - (t as f64) * 17.3 - (secs % 5) as f64).max(8.0)
        } else {
            (22.0 - (t as f64) * 7.1 + ((h >> t) % 6) as f64).max(0.4)
        };
        if ignore_idle && pct < 1.0 {
            continue;
        }
        let ms = (pct * 5.0).round();
        let shown = (pct * 10.0).round() / 10.0;
        let _ = writeln!(
            out,
            "   {shown:.1}% ({ms:.0}ms out of 500ms) {kind} usage by thread 'elasticsearch[{}][{pool}][T#{}]'",
            n.name,
            t + 1
        );
        let _ = writeln!(
            out,
            "     10/10 snapshots sharing following {} elements",
            stack.len()
        );
        for line in stack.iter() {
            let _ = writeln!(out, "       {line}");
        }
    }
    out.push('\n');
    out
}

fn hot_threads_text(c: &Cluster, selector: &str, q: &HashMap<String, String>) -> Response {
    let threads: usize = q
        .get("threads")
        .and_then(|t| t.parse().ok())
        .unwrap_or(3)
        .clamp(1, 20);
    let ignore_idle = q.get("ignore_idle_threads").is_none_or(|v| v != "false");
    let kind = match q.get("type").map(String::as_str) {
        Some("wait") => "wait",
        Some("block") => "block",
        _ => "cpu",
    };
    let body: String = select_nodes(c, selector)
        .into_iter()
        .map(|i| hot_threads_block(c, i, threads, ignore_idle, kind))
        .collect();
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    resp
}

async fn hot_threads(State(st): Shared, Path(node): Path<String>, q: Params) -> Response {
    hot_threads_text(&st.snapshot_full(), &node, &q)
}

async fn hot_threads_all(State(st): Shared, q: Params) -> Response {
    hot_threads_text(&st.snapshot_full(), "_all", &q)
}

#[cfg(test)]
mod forcemerge_tests {
    use super::*;

    #[test]
    fn the_cycle_goes_from_many_segments_to_the_final_merge_to_one_segment() {
        let (docs, store) = (1_000_000, 2_000_000_000);
        let first = forcemerge_figures(0, docs, store);
        assert_eq!((first.segments, first.merges), (400, 2));
        assert!(first.merge_docs < docs / 2);
        let late = forcemerge_figures(FM_PREPARE_MS - 1, docs, store);
        assert!(late.segments < 50 && late.segments >= 40);
        let start = forcemerge_figures(FM_PREPARE_MS, docs, store);
        assert_eq!(
            (start.merges, start.merge_docs, start.merge_bytes),
            (1, docs, store)
        );
        assert_eq!(start.store, store);
        // The store grows in steps and stops at 88 % of the input, a little after 77 % of the time.
        let step = forcemerge_figures(FM_PREPARE_MS + 90_000, docs, store);
        let at100 = forcemerge_figures(FM_PREPARE_MS + 100_000, docs, store);
        assert!((step.store - store) * 100 / store >= 85);
        assert_eq!((at100.store - store) * 100 / store, 88);
        let end = forcemerge_figures(FM_PREPARE_MS + FM_FINAL_MS - 1, docs, store);
        assert_eq!(end.store, at100.store);
        let done = forcemerge_figures(FM_PREPARE_MS + FM_FINAL_MS + 1, docs, store);
        assert_eq!((done.segments, done.merges, done.store), (1, 0, store));
        // And it starts again.
        assert_eq!(forcemerge_figures(FM_CYCLE_MS, docs, store).segments, 400);
    }
}
