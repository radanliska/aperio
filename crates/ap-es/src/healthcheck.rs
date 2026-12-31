//! The cluster health check: `GET /c/{c}/healthcheck`. A read-only list of automatic checks
//! (cluster status, unassigned shards, disk watermarks, shard counts and sizes, heap, master
//! nodes, versions, settings, ILM, SLM, license, ...), each with a status, one summary line, and
//! a bounded table of offenders.
//!
//! Checks that can be answered from the in-memory snapshot (the nodes, indices, and shards tables)
//! run on the blocking pool in one pass; the others each make one cheap call (or reuse the caches
//! of [`crate::opsinsight`] and [`crate::relocating`]). All of them run concurrently, and each is
//! isolated: a refused (403) or failing call turns only its own check into `not_checked`, never
//! into a false OK. A whole run is cached for [`TTL`] per (cluster, user) with single-flight.
//!
//! Thresholds come from the `[health_check]` section of the config ([`HealthCheckConfig`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ap_api::{
    HealthCheckCounts, HealthCheckDetail, HealthCheckItem, HealthCheckLink, HealthCheckNeed,
    HealthCheckResponse, HealthCheckStatus as St, NodeRow, Watermarks,
};
use ap_config::HealthCheckConfig;
use serde_json::Value;

use crate::client::{BasicAuth, EsClient};
use crate::datastreams::{DataStreamTable, StreamFacts, fetch_table as fetch_streams};
use crate::datedstreams::{self, Forecast, Group, Member, Retention, Source};
use crate::error::EsError;
use crate::ilm::{IlmCaches, fetch_policies};
use crate::opsinsight::{OpsInsightCache, run_build};
use crate::relocating::RelocationCache;
use crate::snapshot::{ClusterSnapshot, now_ms};
use crate::tables::{HEALTH_NONE, Health, NONE_ID, NULL_U64, ShardState, role};
use crate::ttlcache::TtlCache;
use crate::watermarks::marks_for;
use crate::workprogress::Progress;

/// How long a finished run is reused.
pub const TTL: Duration = Duration::from_secs(15);
/// Rows of the offenders table of one check.
const DETAIL_ROWS: usize = 10;
const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;
/// Longest text of an Elasticsearch explanation that is kept.
const MAX_TEXT: usize = 300;

const DATA_ROLES: u16 =
    role::COLD | role::DATA | role::FROZEN | role::HOT | role::CONTENT | role::WARM;
const NON_FROZEN_DATA_ROLES: u16 = role::COLD | role::DATA | role::HOT | role::CONTENT | role::WARM;

const NODE_STATS_PATH: &str = "/_nodes/stats/process,breaker?filter_path=nodes.*.name,nodes.*.process.open_file_descriptors,nodes.*.process.max_file_descriptors,nodes.*.breakers.*.tripped";
const READ_ONLY_PATH: &str = "/_all/_settings/index.blocks.read_only_allow_delete,index.blocks.read_only?expand_wildcards=all&filter_path=*.settings.index.blocks.read_only_allow_delete,*.settings.index.blocks.read_only";
const CLUSTER_SETTINGS_PATH: &str = "/_cluster/settings?filter_path=persistent.cluster.routing.*,transient.cluster.routing.*,persistent.cluster.blocks.*,transient.cluster.blocks.*";
const EXPLAIN_PATH: &str = "/_cluster/allocation/explain?filter_path=index,shard,primary,current_state,unassigned_info.reason,allocate_explanation,can_allocate,node_allocation_decisions.node_name,node_allocation_decisions.deciders";
const ILM_EXPLAIN_PATH: &str = "/*/_ilm/explain?only_errors=true&expand_wildcards=open,hidden&filter_path=indices.*.index,indices.*.policy,indices.*.step,indices.*.failed_step";
const DATA_STREAMS_PATH: &str = "/_data_stream?expand_wildcards=all&filter_path=data_streams.indices.index_name,data_streams.indices.managed_by";
const MAPPING_FILTER: &str = "filter_path=*.mappings.properties,*.mappings.runtime&ignore_unavailable=true&expand_wildcards=all";
const LIMIT_FILTER: &str = "filter_path=*.settings.index.mapping.total_fields.limit&ignore_unavailable=true&expand_wildcards=all";
const DEPRECATIONS_PATH: &str = "/_migration/deprecations?filter_path=cluster_settings.level,cluster_settings.message,node_settings.level,node_settings.message,index_settings.*.level,index_settings.*.message";
/// Index names per `_mapping` / `_settings` call of the field limit check.
const FIELDS_CHUNK: usize = 20;
/// `index.mapping.total_fields.limit` when an index does not set it.
const DEFAULT_FIELDS_LIMIT: u64 = 1000;
const LICENSE_PATH: &str =
    "/_license?filter_path=license.status,license.type,license.expiry_date_in_millis";

/// The finished runs, one per (cluster, user).
pub struct HealthCheckCache {
    runs: TtlCache<HealthCheckResponse>,
}

impl Default for HealthCheckCache {
    fn default() -> Self {
        Self {
            runs: TtlCache::new(TTL),
        }
    }
}

/// Everything a run needs.
pub struct Inputs<'a> {
    pub client: &'a EsClient,
    pub auth: &'a BasicAuth,
    pub cluster: &'a str,
    pub user_key: &'a str,
    pub snapshot: Arc<ClusterSnapshot>,
    pub ops: &'a OpsInsightCache,
    pub relocation: &'a RelocationCache,
    pub ilm: &'a IlmCaches,
    pub streams: &'a TtlCache<DataStreamTable>,
    pub config: &'a HealthCheckConfig,
    /// Where a run reports its progress (does nothing unless the caller asked for it).
    pub progress: Progress,
}

impl HealthCheckCache {
    pub fn sweep(&self) -> usize {
        self.runs.sweep()
    }

    /// The result of a run no older than [`TTL`]; callers that arrive during a run share it.
    pub async fn run(&self, inputs: Inputs<'_>) -> Result<Arc<HealthCheckResponse>, EsError> {
        self.runs
            .get(inputs.cluster, inputs.user_key, || async {
                Ok(execute(&inputs).await)
            })
            .await
    }
}

// ---------------------------------------------------------------- helpers

fn mk(id: &str, title: &str, status: St, summary: impl Into<String>) -> HealthCheckItem {
    HealthCheckItem {
        id: id.to_owned(),
        title: title.to_owned(),
        status,
        summary: summary.into(),
        note: None,
        detail: None,
        link: None,
        needs: None,
    }
}

fn link(tab: &str, arg: Option<&str>) -> Option<HealthCheckLink> {
    Some(HealthCheckLink {
        tab: tab.to_owned(),
        arg: arg.map(str::to_owned),
    })
}

fn detail(columns: &[&str], rows: Vec<Vec<String>>, total: usize) -> Option<HealthCheckDetail> {
    (!rows.is_empty()).then(|| HealthCheckDetail {
        columns: columns.iter().map(|c| (*c).to_owned()).collect(),
        rows,
        tips: None,
        total: u32::try_from(total).unwrap_or(u32::MAX),
    })
}

fn level(value: f64, warning: f64, critical: f64) -> St {
    if value >= critical {
        St::Critical
    } else if value >= warning {
        St::Warning
    } else {
        St::Ok
    }
}

// ---------------------------------------------------------------- what each check needs

/// One Elasticsearch call of a check: its label, what grants it with Elasticsearch security, and
/// the action (pattern) a ReadonlyREST ACL block has to allow. The names were read from the
/// refusals of Elasticsearch 9 (`action [...] is unauthorized ... granted by the ... privileges
/// [...]`) for a user without privileges; `_cat` calls make several transport calls, so they name
/// the verified ones or the family (`cluster:monitor/*`). The same table feeds the guidance of the
/// other screens (ARCHITECTURE 5.25).
struct Call {
    call: &'static str,
    privilege: &'static str,
    action: &'static str,
}

const HEALTH: Call = Call {
    call: "GET _cluster/health",
    privilege: "the cluster privilege \"monitor\"",
    action: "cluster:monitor/health",
};
const CAT_NODES: Call = Call {
    call: "GET _cat/nodes",
    privilege: "the cluster privilege \"monitor\"",
    action: "cluster:monitor/*",
};
const CAT_SHARDS: Call = Call {
    call: "GET _cat/shards",
    privilege: "the cluster privilege \"monitor\" and the index privilege \"monitor\"",
    action: "cluster:monitor/state and indices:monitor/stats",
};
const CAT_INDICES: Call = Call {
    call: "GET _cat/indices",
    privilege: "the cluster privilege \"monitor\" and the index privilege \"monitor\"",
    action: "cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats",
};
const ALLOC_EXPLAIN: Call = Call {
    call: "GET _cluster/allocation/explain",
    privilege: "the cluster privilege \"monitor\"",
    action: "cluster:monitor/allocation/explain",
};
const CLUSTER_SETTINGS: Call = Call {
    call: "GET _cluster/settings",
    privilege: "the cluster privilege \"monitor\"",
    action: "cluster:monitor/settings",
};
const PENDING: Call = Call {
    call: "GET _cluster/pending_tasks",
    privilege: "the cluster privilege \"monitor\"",
    action: "cluster:monitor/task",
};
const NODES_STATS: Call = Call {
    call: "GET _nodes/stats",
    privilege: "the cluster privilege \"monitor\"",
    action: "cluster:monitor/nodes/stats",
};
const NODES_INFO: Call = Call {
    call: "GET _nodes (thread pool sizes)",
    privilege: "the cluster privilege \"monitor\"",
    action: "cluster:monitor/nodes/info",
};
const ALL_SETTINGS: Call = Call {
    call: "GET _all/_settings",
    privilege: "the index privilege \"monitor\" or \"view_index_metadata\"",
    action: "indices:monitor/settings/get",
};
const MAPPINGS: Call = Call {
    call: "GET {index}/_mapping",
    privilege: "the index privilege \"view_index_metadata\"",
    action: "indices:admin/mappings/get",
};
const ILM_STATUS: Call = Call {
    call: "GET _ilm/status",
    privilege: "the cluster privilege \"read_ilm\"",
    action: "cluster:admin/ilm/operation_mode/get",
};
const ILM_EXPLAIN: Call = Call {
    call: "GET {index}/_ilm/explain",
    privilege: "the index privilege \"view_index_metadata\" or \"manage_ilm\"",
    action: "indices:admin/ilm/explain",
};
const ILM_POLICIES: Call = Call {
    call: "GET _ilm/policy",
    privilege: "the cluster privilege \"read_ilm\"",
    action: "cluster:admin/ilm/get",
};
const DATA_STREAMS: Call = Call {
    call: "GET _data_stream",
    privilege: "the index privilege \"view_index_metadata\"",
    action: "indices:admin/data_stream/get",
};
const DATA_STREAM_STATS: Call = Call {
    call: "GET _data_stream/_stats",
    privilege: "the index privilege \"monitor\"",
    action: "indices:monitor/data_stream/stats",
};
const SNAPSHOT_REPOS: Call = Call {
    call: "GET _snapshot",
    privilege: "the cluster privilege \"monitor_snapshot\"",
    action: "cluster:admin/repository/get",
};
const SLM_POLICIES: Call = Call {
    call: "GET _slm/policy",
    privilege: "the cluster privilege \"read_slm\"",
    action: "cluster:admin/slm/get",
};
const SLM_STATUS: Call = Call {
    call: "GET _slm/status",
    privilege: "the cluster privilege \"read_slm\"",
    action: "cluster:admin/slm/status",
};
const LICENSE: Call = Call {
    call: "GET _license",
    privilege: "the cluster privilege \"monitor\"",
    action: "cluster:monitor/xpack/license/get",
};
const DEPRECATIONS: Call = Call {
    call: "GET _migration/deprecations",
    privilege: "the cluster privilege \"manage\"",
    action: "cluster:admin/xpack/deprecation/info",
};

/// Check id -> the calls it makes. Every id of [`ap_config::HEALTH_CHECK_IDS`] has a row (a test
/// keeps it so), and a check that is refused shows exactly these calls.
const CHECK_CALLS: &[(&str, &[&Call])] = &[
    ("cluster_status", &[&HEALTH, &CAT_INDICES]),
    ("unassigned_shards", &[&CAT_SHARDS, &ALLOC_EXPLAIN]),
    ("disk_watermarks", &[&CAT_NODES, &CLUSTER_SETTINGS]),
    ("shards_per_node", &[&CAT_NODES, &CAT_SHARDS]),
    ("shards_per_heap", &[&CAT_NODES, &CAT_SHARDS]),
    ("tiny_shards", &[&CAT_SHARDS]),
    ("huge_shards", &[&CAT_SHARDS]),
    ("zero_replicas", &[&CAT_NODES, &CAT_INDICES]),
    ("heap", &[&CAT_NODES]),
    ("cpu", &[&CAT_NODES]),
    ("master_nodes", &[&CAT_NODES]),
    ("versions", &[&CAT_NODES]),
    ("pending_tasks", &[&PENDING]),
    ("thread_pool_rejections", &[&NODES_STATS, &NODES_INFO]),
    ("indexing_pressure", &[&NODES_STATS]),
    ("file_descriptors", &[&NODES_STATS]),
    ("circuit_breakers", &[&NODES_STATS]),
    ("read_only_blocks", &[&ALL_SETTINGS]),
    ("allocation_settings", &[&CLUSTER_SETTINGS]),
    ("ilm", &[&ILM_STATUS, &ILM_EXPLAIN]),
    (
        "ilm_unmanaged",
        &[&CAT_INDICES, &ILM_POLICIES, &DATA_STREAMS],
    ),
    ("slm", &[&SNAPSHOT_REPOS, &SLM_POLICIES, &SLM_STATUS]),
    ("license", &[&LICENSE]),
    (
        "total_fields_limit",
        &[&CAT_INDICES, &MAPPINGS, &ALL_SETTINGS],
    ),
    ("upgrade_deprecations", &[&DEPRECATIONS]),
    (
        "datastream_dated_names",
        &[
            &CAT_INDICES,
            &DATA_STREAMS,
            &DATA_STREAM_STATS,
            &ILM_POLICIES,
        ],
    ),
];

/// The calls of check `id` as the API's `needs`.
fn needs_of(id: &str) -> Vec<HealthCheckNeed> {
    CHECK_CALLS
        .iter()
        .find(|(check, _)| *check == id)
        .map(|(_, calls)| {
            calls
                .iter()
                .map(|c| HealthCheckNeed {
                    call: c.call.to_owned(),
                    privilege: c.privilege.to_owned(),
                    action: c.action.to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The plain sentence for `needs`, for clients that do not draw the list themselves.
fn needs_sentence(needs: &[HealthCheckNeed]) -> String {
    let parts: Vec<String> = needs
        .iter()
        .map(|n| {
            format!(
                "{}: Elastic with security: {}. ReadonlyREST: allow the action {}.",
                n.call, n.privilege, n.action
            )
        })
        .collect();
    format!("Needs: {}", parts.join(" "))
}

/// Marks `item` as refused: the calls of its check, with the privilege and the ReadonlyREST
/// action of each, in `needs` and as a sentence in `note`.
fn with_needs(mut item: HealthCheckItem) -> HealthCheckItem {
    let needs = needs_of(&item.id);
    if !needs.is_empty() {
        item.note = Some(needs_sentence(&needs));
        item.needs = Some(needs);
    }
    item
}

/// The check could not run: refused, or failed.
fn not_checked(id: &str, title: &str, what: &str, error: &EsError) -> HealthCheckItem {
    let (summary, note) = match error {
        EsError::Forbidden(_) | EsError::Unauthorized(_) => {
            return with_needs(mk(
                id,
                title,
                St::NotChecked,
                format!("No privilege to read {what}."),
            ));
        }
        EsError::NotFound(_) => (format!("{what} is not available on this cluster."), None),
        other => (
            format!("{what} could not be read."),
            Some(truncate(&other.to_string(), 200)),
        ),
    };
    let mut it = mk(id, title, St::NotChecked, summary);
    it.note = note;
    it
}

fn refused(id: &str, title: &str, what: &str) -> HealthCheckItem {
    with_needs(mk(
        id,
        title,
        St::NotChecked,
        format!("No privilege to read {what}."),
    ))
}

fn truncate(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        None => s.to_owned(),
        Some((at, _)) => format!("{}...", &s[..at]),
    }
}

fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    let digits = if v >= 100.0 {
        0
    } else if v >= 10.0 {
        1
    } else {
        2
    };
    format!("{v:.digits$} {}", UNITS[u])
}

fn fmt_ms(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0 => format!("{ms} ms"),
        1..=59 => format!("{s} s"),
        60..=3599 => format!("{} min", s / 60),
        3600..=86_399 => format!("{} h {} min", s / 3600, (s % 3600) / 60),
        _ => format!("{} d {} h", s / 86_400, (s % 86_400) / 3600),
    }
}

fn fmt_ago(at_ms: i64, now: i64) -> String {
    if at_ms <= 0 {
        return "never".to_owned();
    }
    let ago = u64::try_from(now.saturating_sub(at_ms)).unwrap_or(0);
    format!("{} ago", fmt_ms(ago))
}

fn fmt_pct(p: f64) -> String {
    format!("{p:.0}%")
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn nodes_refused(snap: &ClusterSnapshot) -> bool {
    snap.limits.unavailable.iter().any(|u| u.source == "nodes")
}

fn shards_refused(snap: &ClusterSnapshot) -> bool {
    snap.limits.unavailable.iter().any(|u| u.source == "shards")
}

fn indices_refused(snap: &ClusterSnapshot) -> bool {
    snap.limits
        .unavailable
        .iter()
        .any(|u| u.source == "indices")
}

/// An index worth counting for replicas: not a system index (a leading dot, except backing
/// indices of data streams) and not a mounted searchable snapshot.
fn replica_relevant(name: &str) -> bool {
    if name.starts_with("partial-") || name.starts_with("restored-") {
        return false;
    }
    !name.starts_with('.') || name.starts_with(".ds-")
}

// ---------------------------------------------------------------- run

/// Runs `check` unless its id is switched off in the configuration (then no call is made).
/// Runs a check unless it is turned off; a finished check counts as one unit of progress.
async fn unless_off<F>(progress: &Progress, off: bool, check: F) -> Option<HealthCheckItem>
where
    F: std::future::Future<Output = HealthCheckItem>,
{
    if off {
        return None;
    }
    let item = check.await;
    progress.tick(1);
    Some(item)
}

async fn execute(inp: &Inputs<'_>) -> HealthCheckResponse {
    let off = |id: &str| inp.config.disabled.iter().any(|d| d == id);
    let unassigned = inp.snapshot.shards.counts.unassigned;
    // One unit per check that is on: every finished check counts, so the bar grows as they land.
    let enabled = ap_config::HEALTH_CHECK_IDS
        .iter()
        .filter(|id| !off(id))
        .count() as u64;
    let progress = &inp.progress;
    progress.phase("Running the checks", enabled, enabled, "checks");
    let (snapshot_items, explain, pending, rejections, pressure, node_stats) = tokio::join!(
        snapshot_checks(inp, !off("disk_watermarks")),
        async {
            if unassigned > 0 && !off("unassigned_shards") {
                Some(fetch_explain(inp.client, inp.auth).await)
            } else {
                None
            }
        },
        unless_off(progress, off("pending_tasks"), check_pending(inp)),
        unless_off(
            progress,
            off("thread_pool_rejections"),
            check_rejections(inp)
        ),
        unless_off(progress, off("indexing_pressure"), check_pressure(inp)),
        async {
            if off("file_descriptors") && off("circuit_breakers") {
                Vec::new()
            } else {
                let items = check_node_stats(inp).await;
                for _ in &items {
                    progress.tick(1);
                }
                items
            }
        },
    );
    let (read_only, settings, ilm, ilm_unmanaged, slm, license) = tokio::join!(
        unless_off(progress, off("read_only_blocks"), check_read_only(inp)),
        unless_off(progress, off("allocation_settings"), check_settings(inp)),
        unless_off(progress, off("ilm"), check_ilm(inp)),
        unless_off(progress, off("ilm_unmanaged"), check_ilm_unmanaged(inp)),
        unless_off(progress, off("slm"), check_slm(inp)),
        unless_off(progress, off("license"), check_license(inp)),
    );
    let (fields, deprecations, dated) = tokio::join!(
        unless_off(progress, off("total_fields_limit"), check_total_fields(inp)),
        unless_off(
            progress,
            off("upgrade_deprecations"),
            check_deprecations(inp)
        ),
        unless_off(
            progress,
            off("datastream_dated_names"),
            check_dated_names(inp)
        ),
    );

    let mut checks = snapshot_items;
    if let Some(explain) = explain
        && let Some(item) = checks.iter_mut().find(|c| c.id == "unassigned_shards")
    {
        match explain {
            Ok(Some(text)) => item.note = Some(text),
            Ok(None) => {}
            Err(e) => {
                item.note = Some(match e {
                    EsError::Forbidden(_) | EsError::Unauthorized(_) => {
                        let needs = vec![HealthCheckNeed {
                            call: ALLOC_EXPLAIN.call.to_owned(),
                            privilege: ALLOC_EXPLAIN.privilege.to_owned(),
                            action: ALLOC_EXPLAIN.action.to_owned(),
                        }];
                        let text = format!(
                            "The allocation explanation was refused. {}",
                            needs_sentence(&needs)
                        );
                        item.needs = Some(needs);
                        text
                    }
                    _ => "The allocation explanation could not be read.".to_owned(),
                });
            }
        }
    }
    checks.extend(pending);
    checks.extend(rejections);
    checks.extend(pressure);
    checks.extend(node_stats);
    checks.extend(read_only);
    checks.extend(settings);
    checks.extend(ilm);
    checks.extend(ilm_unmanaged);
    checks.extend(slm);
    checks.extend(license);
    checks.extend(fields);
    checks.extend(deprecations);
    checks.extend(dated);
    checks.retain(|c| !off(&c.id));

    let mut counts = HealthCheckCounts::default();
    for c in &checks {
        match c.status {
            St::Ok => counts.ok += 1,
            St::Warning => counts.warning += 1,
            St::Critical => counts.critical += 1,
            St::NotChecked => counts.not_checked += 1,
            St::NotUsed => counts.not_used += 1,
        }
    }
    progress.finish();
    HealthCheckResponse {
        taken_at: now_ms(),
        counts,
        checks,
        disabled: disabled_ids(&inp.config.disabled),
    }
}

/// The disabled ids in the order of the known list, each once.
fn disabled_ids(configured: &[String]) -> Vec<String> {
    ap_config::HEALTH_CHECK_IDS
        .iter()
        .filter(|id| configured.iter().any(|d| d == *id))
        .map(|id| (*id).to_owned())
        .collect()
}

/// The checks that read only the snapshot (and the watermarks, one cached call).
async fn snapshot_checks(inp: &Inputs<'_>, with_disk: bool) -> Vec<HealthCheckItem> {
    let marks = if with_disk {
        Some(
            inp.relocation
                .watermarks(inp.client, inp.auth, inp.cluster, inp.user_key)
                .await,
        )
    } else {
        None
    };
    let snap = Arc::clone(&inp.snapshot);
    let cfg = inp.config.clone();
    let progress = inp.progress.clone();
    run_build(move || snapshot_items(&snap, &cfg, marks.as_deref(), &progress))
        .await
        .unwrap_or_else(|_| {
            vec![mk(
                "cluster_status",
                "Cluster status",
                St::NotChecked,
                "The checks on the cluster snapshot could not run.",
            )]
        })
}

// ---------------------------------------------------------------- snapshot checks

fn snapshot_items(
    snap: &ClusterSnapshot,
    cfg: &HealthCheckConfig,
    marks: Option<&Watermarks>,
    progress: &Progress,
) -> Vec<HealthCheckItem> {
    let mut out = Vec::new();
    let mut add = |item: HealthCheckItem| {
        out.push(item);
        progress.tick(1);
    };
    add(check_cluster_status(snap));
    add(check_unassigned(snap));
    if let Some(marks) = marks {
        add(check_disk(snap, marks));
    }
    add(check_shards_per_node(snap, cfg));
    add(check_shards_per_heap(snap, cfg));
    add(check_tiny_shards(snap, cfg));
    add(check_huge_shards(snap, cfg));
    add(check_zero_replicas(snap));
    add(check_heap(snap, cfg));
    add(check_cpu(snap, cfg));
    add(check_masters(snap));
    add(check_versions(snap));
    out
}

fn check_cluster_status(snap: &ClusterSnapshot) -> HealthCheckItem {
    const ID: &str = "cluster_status";
    const TITLE: &str = "Cluster status";
    let h = &snap.health;
    let status = match h.status.as_str() {
        "red" => St::Critical,
        "yellow" => St::Warning,
        _ => St::Ok,
    };
    let t = &snap.indices;
    let (mut red, mut yellow) = (Vec::new(), Vec::new());
    let (mut red_total, mut yellow_total) = (0usize, 0usize);
    if !indices_refused(snap) {
        for i in 0..t.len() {
            if t.closed.get(i).copied().unwrap_or(false)
                || t.health.get(i).copied() == Some(HEALTH_NONE)
            {
                continue;
            }
            match t.health_of(i) {
                Some(Health::Red) => {
                    red_total += 1;
                    if red.len() < DETAIL_ROWS {
                        red.push(i);
                    }
                }
                Some(Health::Yellow) => {
                    yellow_total += 1;
                    if yellow.len() < DETAIL_ROWS {
                        yellow.push(i);
                    }
                }
                _ => {}
            }
        }
    }
    let mut summary = format!(
        "The cluster is {}: {} unassigned, {} initializing, {} relocating shards",
        h.status, h.unassigned_shards, h.initializing_shards, h.relocating_shards
    );
    if red_total + yellow_total > 0 {
        summary.push_str(&format!(
            "; {} red and {} yellow indices",
            red_total, yellow_total
        ));
    }
    summary.push('.');
    let rows: Vec<Vec<String>> = red
        .iter()
        .map(|&i| (i, "red"))
        .chain(yellow.iter().map(|&i| (i, "yellow")))
        .take(DETAIL_ROWS)
        .map(|(i, health)| {
            vec![
                t.name(i).to_owned(),
                health.to_owned(),
                t.unassigned_count.get(i).copied().unwrap_or(0).to_string(),
            ]
        })
        .collect();
    let mut it = mk(ID, TITLE, status, summary);
    it.detail = detail(
        &["Index", "Health", "Unassigned shards"],
        rows,
        red_total + yellow_total,
    );
    it.link = link("indices", None);
    it
}

fn check_unassigned(snap: &ClusterSnapshot) -> HealthCheckItem {
    const ID: &str = "unassigned_shards";
    const TITLE: &str = "Unassigned shards";
    if shards_refused(snap) {
        return refused(ID, TITLE, "the shard list (_cat/shards)");
    }
    let s = &snap.shards;
    let mut reasons: HashMap<String, u32> = HashMap::new();
    let mut primaries = 0u32;
    let mut total = 0u32;
    for i in 0..s.len() {
        if s.state(i) != ShardState::Unassigned {
            continue;
        }
        total += 1;
        if s.is_primary(i) {
            primaries += 1;
        }
        *reasons
            .entry(s.reason_of(i).unwrap_or("UNKNOWN").to_owned())
            .or_default() += 1;
    }
    if total == 0 {
        return mk(ID, TITLE, St::Ok, "All shards are assigned.");
    }
    let status = if primaries > 0 {
        St::Critical
    } else {
        St::Warning
    };
    let mut list: Vec<(String, u32)> = reasons.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let n = list.len();
    let rows = list
        .into_iter()
        .take(DETAIL_ROWS)
        .map(|(r, c)| vec![r, c.to_string()])
        .collect();
    let mut it = mk(
        ID,
        TITLE,
        status,
        format!(
            "{} unassigned, {} of them primary.",
            plural(total as usize, "shard is", "shards are"),
            primaries
        ),
    );
    it.detail = detail(&["Reason", "Shards"], rows, n);
    it.link = link("indices", None);
    it
}

fn check_disk(snap: &ClusterSnapshot, marks: &Watermarks) -> HealthCheckItem {
    const ID: &str = "disk_watermarks";
    const TITLE: &str = "Disk watermarks";
    if nodes_refused(snap) {
        return refused(ID, TITLE, "the node list (_cat/nodes)");
    }
    if !marks.enabled {
        let mut it = mk(
            ID,
            TITLE,
            St::Warning,
            "Disk-based shard allocation is switched off, so full disks are not protected by the watermarks.",
        );
        it.link = link("settings", None);
        return it;
    }
    // (level 0 none, 1 low, 2 high, 3 flood, used percent, row)
    let mut seen = 0usize;
    let mut hits: Vec<(u8, f64, Vec<String>)> = Vec::new();
    let mut counts = [0usize; 4];
    for i in 0..snap.nodes.len() {
        let n = snap.nodes.row(i);
        let (Some(total), Some(used)) = (n.disk_total_bytes, n.disk_used_bytes) else {
            continue;
        };
        if total == 0 {
            continue;
        }
        seen += 1;
        let Some(m) = marks_for(marks, total) else {
            continue;
        };
        let lvl = if used >= m.flood {
            3
        } else if used >= m.high {
            2
        } else if used >= m.low {
            1
        } else {
            0
        };
        counts[lvl] += 1;
        if lvl > 0 {
            let pct = used as f64 * 100.0 / total as f64;
            let name = ["", "low", "high", "flood stage"][lvl];
            hits.push((
                lvl as u8,
                pct,
                vec![
                    n.name,
                    fmt_pct(pct),
                    name.to_owned(),
                    fmt_bytes(total.saturating_sub(used)),
                ],
            ));
        }
    }
    if seen == 0 {
        return mk(
            ID,
            TITLE,
            St::NotChecked,
            "The nodes report no disk figures (no data nodes, or the stats are hidden from this account).",
        );
    }
    let status = if counts[3] + counts[2] > 0 {
        St::Critical
    } else if counts[1] > 0 {
        St::Warning
    } else {
        St::Ok
    };
    let summary = if hits.is_empty() {
        format!("No node reaches the low watermark ({} checked).", seen)
    } else {
        format!(
            "{} over flood stage, {} over the high and {} over the low watermark.",
            counts[3], counts[2], counts[1]
        )
    };
    let total = hits.len();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
    let mut it = mk(ID, TITLE, status, summary);
    it.detail = detail(
        &["Node", "Disk used", "Reached", "Free"],
        hits.into_iter().take(DETAIL_ROWS).map(|h| h.2).collect(),
        total,
    );
    it.link = link("nodes", None);
    it
}

/// The data nodes of the snapshot: row, role mask, and the limit factor (frozen-only nodes may
/// hold three times as many shards).
fn data_node_rows(snap: &ClusterSnapshot) -> Vec<(NodeRow, u32)> {
    (0..snap.nodes.len())
        .filter_map(|i| {
            let mask = snap.nodes.role_mask.get(i).copied().unwrap_or(0);
            if mask & DATA_ROLES == 0 {
                return None;
            }
            let factor = if mask & NON_FROZEN_DATA_ROLES == 0 {
                3
            } else {
                1
            };
            Some((snap.nodes.row(i), factor))
        })
        .collect()
}

fn check_shards_per_node(snap: &ClusterSnapshot, cfg: &HealthCheckConfig) -> HealthCheckItem {
    const ID: &str = "shards_per_node";
    const TITLE: &str = "Shards per node";
    if nodes_refused(snap) || shards_refused(snap) {
        return refused(ID, TITLE, "the node and shard lists");
    }
    let nodes = data_node_rows(snap);
    if nodes.is_empty() {
        return mk(ID, TITLE, St::NotChecked, "No data node is listed.");
    }
    let (w, c) = (
        f64::from(cfg.shards_per_node_warning),
        f64::from(cfg.shards_per_node_critical),
    );
    let mut status = St::Ok;
    let mut over: Vec<(f64, Vec<String>)> = Vec::new();
    let mut busiest = 0u32;
    for (n, factor) in &nodes {
        let per = f64::from(n.shards) / f64::from(*factor);
        busiest = busiest.max(n.shards);
        let s = level(per, w, c);
        if s != St::Ok {
            if s == St::Critical {
                status = St::Critical;
            } else if status == St::Ok {
                status = St::Warning;
            }
            over.push((
                per,
                vec![
                    n.name.clone(),
                    n.shards.to_string(),
                    (cfg.shards_per_node_critical * factor).to_string(),
                ],
            ));
        }
    }
    let total = over.len();
    over.sort_by(|a, b| b.0.total_cmp(&a.0));
    let summary = if total == 0 {
        format!(
            "The busiest data node holds {busiest} shards (warning at {}).",
            cfg.shards_per_node_warning
        )
    } else {
        format!(
            "{} hold too many shards; the busiest has {busiest}.",
            plural(total, "data node", "data nodes")
        )
    };
    let mut it = mk(ID, TITLE, status, summary);
    it.detail = detail(
        &["Node", "Shards", "Critical at"],
        over.into_iter().take(DETAIL_ROWS).map(|o| o.1).collect(),
        total,
    );
    it.link = link("nodes", None);
    it
}

fn check_shards_per_heap(snap: &ClusterSnapshot, cfg: &HealthCheckConfig) -> HealthCheckItem {
    const ID: &str = "shards_per_heap";
    const TITLE: &str = "Shards per GB of heap";
    if nodes_refused(snap) || shards_refused(snap) {
        return refused(ID, TITLE, "the node and shard lists");
    }
    let (w, c) = (
        f64::from(cfg.shards_per_gb_heap_warning),
        f64::from(cfg.shards_per_gb_heap_critical),
    );
    let mut seen = 0usize;
    let mut worst = 0f64;
    let mut status = St::Ok;
    let mut over: Vec<(f64, Vec<String>)> = Vec::new();
    for (n, _) in data_node_rows(snap) {
        let Some(heap) = n.heap_max_bytes.filter(|h| *h > 0) else {
            continue;
        };
        seen += 1;
        let ratio = f64::from(n.shards) / (heap as f64 / GIB as f64);
        worst = worst.max(ratio);
        let s = level(ratio, w, c);
        if s != St::Ok {
            if s == St::Critical {
                status = St::Critical;
            } else if status == St::Ok {
                status = St::Warning;
            }
            over.push((
                ratio,
                vec![
                    n.name,
                    n.shards.to_string(),
                    fmt_bytes(heap),
                    format!("{ratio:.1}"),
                ],
            ));
        }
    }
    if seen == 0 {
        return mk(ID, TITLE, St::NotChecked, "The nodes report no heap size.");
    }
    let total = over.len();
    over.sort_by(|a, b| b.0.total_cmp(&a.0));
    let summary = if total == 0 {
        format!(
            "At most {worst:.1} shards per GB of heap (warning at {}).",
            cfg.shards_per_gb_heap_warning
        )
    } else {
        format!(
            "{} exceed the guideline; the worst has {worst:.1} shards per GB of heap.",
            plural(total, "node", "nodes")
        )
    };
    let mut it = mk(ID, TITLE, status, summary);
    it.detail = detail(
        &["Node", "Shards", "Heap", "Shards per GB"],
        over.into_iter().take(DETAIL_ROWS).map(|o| o.1).collect(),
        total,
    );
    it.link = link("nodes", None);
    it
}

fn shard_index_name(snap: &ClusterSnapshot, i: usize) -> String {
    match snap.shards.index.get(i).copied() {
        Some(idx) if idx != NONE_ID && (idx as usize) < snap.indices.len() => {
            snap.indices.name(idx as usize).to_owned()
        }
        _ => "?".to_owned(),
    }
}

fn shard_node_name(snap: &ClusterSnapshot, i: usize) -> String {
    match snap.shards.node.get(i).copied() {
        Some(n) if n != NONE_ID && (n as usize) < snap.nodes.len() => {
            snap.nodes.name(n as usize).to_owned()
        }
        _ => "-".to_owned(),
    }
}

fn check_tiny_shards(snap: &ClusterSnapshot, cfg: &HealthCheckConfig) -> HealthCheckItem {
    const ID: &str = "tiny_shards";
    const TITLE: &str = "Many tiny shards";
    if shards_refused(snap) {
        return refused(ID, TITLE, "the shard list (_cat/shards)");
    }
    let limit = u64::from(cfg.tiny_shard_mb) * MIB;
    let s = &snap.shards;
    let mut per_index: HashMap<u32, u32> = HashMap::new();
    let (mut tiny, mut primaries) = (0u32, 0u32);
    for i in 0..s.len() {
        if !s.is_primary(i) || s.state(i) != ShardState::Started {
            continue;
        }
        primaries += 1;
        let size = s.store.get(i).copied().unwrap_or(NULL_U64);
        if size != NULL_U64 && size < limit {
            tiny += 1;
            *per_index
                .entry(s.index.get(i).copied().unwrap_or(NONE_ID))
                .or_default() += 1;
        }
    }
    let status = if tiny >= cfg.tiny_shards_warning {
        St::Warning
    } else {
        St::Ok
    };
    let total = per_index.len();
    let mut list: Vec<(u32, u32)> = per_index.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let rows = list
        .into_iter()
        .take(DETAIL_ROWS)
        .map(|(idx, n)| {
            let name = if idx != NONE_ID && (idx as usize) < snap.indices.len() {
                snap.indices.name(idx as usize).to_owned()
            } else {
                "?".to_owned()
            };
            vec![name, n.to_string()]
        })
        .collect();
    let mut it = mk(
        ID,
        TITLE,
        status,
        format!(
            "{tiny} of {primaries} primary shards are under {} MB (warning at {}).",
            cfg.tiny_shard_mb, cfg.tiny_shards_warning
        ),
    );
    if status != St::Ok {
        it.detail = detail(&["Index", "Tiny primary shards"], rows, total);
    }
    it.link = link("indices", None);
    it
}

fn check_huge_shards(snap: &ClusterSnapshot, cfg: &HealthCheckConfig) -> HealthCheckItem {
    const ID: &str = "huge_shards";
    const TITLE: &str = "Huge shards";
    if shards_refused(snap) {
        return refused(ID, TITLE, "the shard list (_cat/shards)");
    }
    let warn = u64::from(cfg.huge_shard_gb_warning) * GIB;
    let crit = u64::from(cfg.huge_shard_gb_critical) * GIB;
    let s = &snap.shards;
    let mut hits: Vec<(u64, usize)> = Vec::new();
    for i in 0..s.len() {
        if !s.is_primary(i) {
            continue;
        }
        let size = s.store.get(i).copied().unwrap_or(NULL_U64);
        if size != NULL_U64 && size >= warn {
            hits.push((size, i));
        }
    }
    let status = if hits.iter().any(|h| h.0 >= crit) {
        St::Critical
    } else if hits.is_empty() {
        St::Ok
    } else {
        St::Warning
    };
    let total = hits.len();
    hits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let largest = hits.first().map(|h| h.0);
    let rows = hits
        .iter()
        .take(DETAIL_ROWS)
        .map(|&(size, i)| {
            vec![
                shard_index_name(snap, i),
                s.shard.get(i).copied().unwrap_or(0).to_string(),
                fmt_bytes(size),
                shard_node_name(snap, i),
            ]
        })
        .collect();
    let summary = match largest {
        None => format!(
            "No primary shard is above {} GB.",
            cfg.huge_shard_gb_warning
        ),
        Some(l) => format!(
            "{} above {} GB; the largest is {}.",
            plural(total, "primary shard is", "primary shards are"),
            cfg.huge_shard_gb_warning,
            fmt_bytes(l)
        ),
    };
    let mut it = mk(ID, TITLE, status, summary);
    it.detail = detail(&["Index", "Shard", "Size", "Node"], rows, total);
    it.link = link("indices", None);
    it
}

fn check_zero_replicas(snap: &ClusterSnapshot) -> HealthCheckItem {
    const ID: &str = "zero_replicas";
    const TITLE: &str = "Indices without replicas";
    if nodes_refused(snap) || indices_refused(snap) {
        return refused(ID, TITLE, "the node and index lists");
    }
    let data_nodes = (0..snap.nodes.len())
        .filter(|&i| snap.nodes.role_mask.get(i).copied().unwrap_or(0) & DATA_ROLES != 0)
        .count();
    if data_nodes < 2 {
        return mk(
            ID,
            TITLE,
            St::NotUsed,
            "The cluster has a single data node, so replicas cannot be assigned.",
        );
    }
    let t = &snap.indices;
    let mut hits: Vec<(u64, usize)> = Vec::new();
    for i in 0..t.len() {
        if t.closed.get(i).copied().unwrap_or(false) || t.rep.get(i).copied() != Some(0) {
            continue;
        }
        if replica_relevant(t.name(i)) {
            hits.push((t.store_of(i).unwrap_or(0), i));
        }
    }
    let total = hits.len();
    hits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let rows = hits
        .iter()
        .take(DETAIL_ROWS)
        .map(|&(size, i)| {
            vec![
                t.name(i).to_owned(),
                t.pri.get(i).copied().unwrap_or(0).to_string(),
                fmt_bytes(size),
            ]
        })
        .collect();
    let (status, summary) = if total == 0 {
        (
            St::Ok,
            "Every open index has at least one replica.".to_owned(),
        )
    } else {
        (
            St::Warning,
            format!(
                "{} no replica; losing one node loses their data.",
                plural(total, "index has", "indices have")
            ),
        )
    };
    let mut it = mk(ID, TITLE, status, summary);
    it.note = (total > 0).then(|| {
        "System indices (leading dot) and mounted searchable snapshots are not counted.".to_owned()
    });
    it.detail = detail(&["Index", "Primary shards", "Size"], rows, total);
    it.link = link("indices", None);
    it
}

fn node_percent_check(
    snap: &ClusterSnapshot,
    id: &str,
    title: &str,
    what: &str,
    pick: impl Fn(&NodeRow) -> Option<f64>,
    warning: u32,
    critical: u32,
) -> HealthCheckItem {
    if nodes_refused(snap) {
        return refused(id, title, "the node list (_cat/nodes)");
    }
    let mut seen = 0usize;
    let mut worst = 0f64;
    let mut status = St::Ok;
    let mut over: Vec<(f64, Vec<String>)> = Vec::new();
    for i in 0..snap.nodes.len() {
        let n = snap.nodes.row(i);
        let Some(v) = pick(&n) else { continue };
        seen += 1;
        worst = worst.max(v);
        let s = level(v, f64::from(warning), f64::from(critical));
        if s != St::Ok {
            if s == St::Critical {
                status = St::Critical;
            } else if status == St::Ok {
                status = St::Warning;
            }
            over.push((v, vec![n.name, fmt_pct(v), n.roles]));
        }
    }
    if seen == 0 {
        return mk(
            id,
            title,
            St::NotChecked,
            format!("The nodes report no {what}."),
        );
    }
    let total = over.len();
    over.sort_by(|a, b| b.0.total_cmp(&a.0));
    let summary = if total == 0 {
        format!(
            "Highest {what} is {} (warning at {warning}%).",
            fmt_pct(worst)
        )
    } else {
        format!(
            "{} above {warning}% {what}; the highest is {}.",
            plural(total, "node is", "nodes are"),
            fmt_pct(worst)
        )
    };
    let mut it = mk(id, title, status, summary);
    it.detail = detail(
        &["Node", what, "Roles"],
        over.into_iter().take(DETAIL_ROWS).map(|o| o.1).collect(),
        total,
    );
    it.link = link("nodes", None);
    it
}

fn check_heap(snap: &ClusterSnapshot, cfg: &HealthCheckConfig) -> HealthCheckItem {
    node_percent_check(
        snap,
        "heap",
        "Heap usage",
        "heap use",
        |n| n.heap_pct,
        cfg.heap_warning_percent,
        cfg.heap_critical_percent,
    )
}

fn check_cpu(snap: &ClusterSnapshot, cfg: &HealthCheckConfig) -> HealthCheckItem {
    let mut it = node_percent_check(
        snap,
        "cpu",
        "CPU usage",
        "CPU use",
        |n| n.cpu_pct,
        cfg.cpu_warning_percent,
        cfg.cpu_critical_percent,
    );
    if it.status != St::NotChecked {
        it.note = Some("A momentary value from the last snapshot refresh.".to_owned());
    }
    it
}

fn check_masters(snap: &ClusterSnapshot) -> HealthCheckItem {
    const ID: &str = "master_nodes";
    const TITLE: &str = "Master-eligible nodes";
    if nodes_refused(snap) {
        return refused(ID, TITLE, "the node list (_cat/nodes)");
    }
    let total_nodes = snap.nodes.len();
    let eligible: Vec<usize> = (0..total_nodes)
        .filter(|&i| snap.nodes.role_mask.get(i).copied().unwrap_or(0) & role::MASTER != 0)
        .collect();
    if total_nodes <= 1 {
        return mk(
            ID,
            TITLE,
            St::NotUsed,
            "A single-node cluster has no master election to protect.",
        );
    }
    let n = eligible.len();
    let (status, summary) = if n == 0 {
        (
            St::NotChecked,
            "No master-eligible node is listed.".to_owned(),
        )
    } else if n < 3 {
        (
            St::Warning,
            format!(
                "Only {} master-eligible; the cluster cannot lose one and keep a quorum.",
                n
            ),
        )
    } else if n.is_multiple_of(2) {
        (
            St::Warning,
            format!(
                "{n} master-eligible nodes: an even number adds no resilience over {}.",
                n - 1
            ),
        )
    } else {
        (St::Ok, format!("{n} master-eligible nodes."))
    };
    let rows = eligible
        .iter()
        .take(DETAIL_ROWS)
        .map(|&i| {
            let r = snap.nodes.row(i);
            vec![
                r.name,
                r.roles,
                if r.master { "elected" } else { "" }.to_owned(),
            ]
        })
        .collect();
    let mut it = mk(ID, TITLE, status, summary);
    if status == St::Warning {
        it.detail = detail(&["Node", "Roles", "Master"], rows, n);
    }
    it.link = link("nodes", None);
    it
}

fn check_versions(snap: &ClusterSnapshot) -> HealthCheckItem {
    const ID: &str = "versions";
    const TITLE: &str = "Elasticsearch versions";
    if nodes_refused(snap) {
        return refused(ID, TITLE, "the node list (_cat/nodes)");
    }
    let mut counts: HashMap<&str, u32> = HashMap::new();
    for i in 0..snap.nodes.len() {
        let v = snap.nodes.versions.get(i);
        if !v.is_empty() {
            *counts.entry(v).or_default() += 1;
        }
    }
    if counts.is_empty() {
        return mk(ID, TITLE, St::NotChecked, "The nodes report no version.");
    }
    if counts.len() == 1 {
        let v = counts.keys().next().copied().unwrap_or("");
        return mk(ID, TITLE, St::Ok, format!("All nodes run {v}."));
    }
    let mut list: Vec<(&str, u32)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let n = list.len();
    let mut it = mk(
        ID,
        TITLE,
        St::Warning,
        format!("{n} different versions run in the cluster."),
    );
    it.note = Some("Expected only while a rolling upgrade is in progress.".to_owned());
    it.detail = detail(
        &["Version", "Nodes"],
        list.into_iter()
            .take(DETAIL_ROWS)
            .map(|(v, c)| vec![v.to_owned(), c.to_string()])
            .collect(),
        n,
    );
    it.link = link("nodes", None);
    it
}

// ---------------------------------------------------------------- remote checks

async fn check_pending(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "pending_tasks";
    const TITLE: &str = "Master queue";
    let cfg = inp.config;
    match inp
        .ops
        .pending_tasks(inp.client, inp.auth, inp.cluster, inp.user_key, DETAIL_ROWS)
        .await
    {
        Ok(p) => {
            let status = level(
                f64::from(p.count),
                f64::from(cfg.pending_tasks_warning),
                f64::from(cfg.pending_tasks_critical),
            );
            let summary = if p.count == 0 {
                "The master has no pending task.".to_owned()
            } else {
                format!(
                    "{} waiting; the longest for {}.",
                    plural(p.count as usize, "task is", "tasks are"),
                    fmt_ms(p.max_time_in_queue_ms)
                )
            };
            let rows = p
                .rows
                .iter()
                .map(|r| {
                    vec![
                        r.priority.clone(),
                        r.source.clone(),
                        fmt_ms(r.time_in_queue_ms),
                    ]
                })
                .collect();
            let mut it = mk(ID, TITLE, status, summary);
            if status != St::Ok {
                it.detail = detail(&["Priority", "Source", "Waiting"], rows, p.count as usize);
            }
            it.link = link("ops", Some("queue"));
            it
        }
        Err(e) => not_checked(ID, TITLE, "the master queue (_cluster/pending_tasks)", &e),
    }
}

async fn check_rejections(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "thread_pool_rejections";
    const TITLE: &str = "Thread pool rejections";
    let cfg = inp.config;
    let raw = match inp
        .ops
        .thread_pool_raw(inp.client, inp.auth, inp.cluster, inp.user_key)
        .await
    {
        Ok(r) => r,
        Err(e) => return not_checked(ID, TITLE, "the thread pool stats (_nodes/stats)", &e),
    };
    let warn = u64::from(cfg.rejections_warning);
    let crit = u64::from(cfg.rejections_critical);
    let mut hits: Vec<&crate::opsinsight::PoolRaw> =
        raw.rows.iter().filter(|r| r.rejected >= warn).collect();
    let status = if hits.iter().any(|r| r.rejected >= crit) {
        St::Critical
    } else if hits.is_empty() {
        St::Ok
    } else {
        St::Warning
    };
    let total = hits.len();
    hits.sort_by_key(|a| std::cmp::Reverse(a.rejected));
    let sum: u64 = raw.rows.iter().map(|r| r.rejected).sum();
    let summary = if total == 0 {
        "No thread pool has rejected a request.".to_owned()
    } else {
        format!(
            "{} rejected requests ({sum} in all).",
            plural(total, "node and pool pair has", "node and pool pairs have")
        )
    };
    let rows = hits
        .iter()
        .take(DETAIL_ROWS)
        .map(|r| {
            vec![
                r.node.clone(),
                r.pool.clone(),
                r.rejected.to_string(),
                r.queue.to_string(),
            ]
        })
        .collect();
    let mut it = mk(ID, TITLE, status, summary);
    it.note = Some("Counters since each node started, not a recent rate.".to_owned());
    it.detail = detail(&["Node", "Pool", "Rejected", "Queue now"], rows, total);
    it.link = link("ops", None);
    it
}

async fn check_pressure(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "indexing_pressure";
    const TITLE: &str = "Indexing pressure";
    let cfg = inp.config;
    let raw = match inp
        .ops
        .pressure_raw(inp.client, inp.auth, inp.cluster, inp.user_key)
        .await
    {
        Ok(r) => r,
        Err(e) => return not_checked(ID, TITLE, "the indexing pressure stats (_nodes/stats)", &e),
    };
    let warn = u64::from(cfg.rejections_warning);
    let crit = u64::from(cfg.rejections_critical);
    let mut hits: Vec<(u64, Vec<String>)> = Vec::new();
    for n in &raw.nodes {
        let rejected = n
            .coordinating_rejections
            .saturating_add(n.primary_rejections)
            .saturating_add(n.replica_rejections);
        if rejected >= warn {
            let share = n.limit.filter(|l| *l > 0).map_or_else(String::new, |l| {
                fmt_pct(n.combined as f64 * 100.0 / l as f64)
            });
            hits.push((rejected, vec![n.node.clone(), rejected.to_string(), share]));
        }
    }
    let status = if hits.iter().any(|h| h.0 >= crit) {
        St::Critical
    } else if hits.is_empty() {
        St::Ok
    } else {
        St::Warning
    };
    let total = hits.len();
    hits.sort_by_key(|a| std::cmp::Reverse(a.0));
    let summary = if total == 0 {
        "No node has rejected a bulk request for memory reasons.".to_owned()
    } else {
        format!(
            "{} rejected indexing requests for memory reasons.",
            plural(total, "node has", "nodes have")
        )
    };
    let mut it = mk(ID, TITLE, status, summary);
    it.note = Some("Counters since each node started, not a recent rate.".to_owned());
    it.detail = detail(
        &["Node", "Rejections", "Limit in use now"],
        hits.into_iter().take(DETAIL_ROWS).map(|h| h.1).collect(),
        total,
    );
    it.link = link("ops", Some("pressure"));
    it
}

/// One `_nodes/stats/process,breaker` call, two checks.
async fn check_node_stats(inp: &Inputs<'_>) -> Vec<HealthCheckItem> {
    const FD: (&str, &str) = ("file_descriptors", "File descriptors");
    const BR: (&str, &str) = ("circuit_breakers", "Circuit breakers");
    let cfg = inp.config;
    let body: Value = match inp.client.get_json(inp.auth, NODE_STATS_PATH).await {
        Ok(v) => v,
        Err(e) => {
            let what = "the process and breaker stats (_nodes/stats)";
            return vec![
                not_checked(FD.0, FD.1, what, &e),
                not_checked(BR.0, BR.1, what, &e),
            ];
        }
    };
    let Some(nodes) = body.get("nodes").and_then(Value::as_object) else {
        let e = EsError::Invalid("no nodes in the stats".to_owned());
        let what = "the process and breaker stats (_nodes/stats)";
        return vec![
            not_checked(FD.0, FD.1, what, &e),
            not_checked(BR.0, BR.1, what, &e),
        ];
    };

    let (mut fd_seen, mut fd_worst) = (0usize, 0f64);
    let mut fd_status = St::Ok;
    let mut fd_over: Vec<(f64, Vec<String>)> = Vec::new();
    let mut trips: Vec<(u64, Vec<String>)> = Vec::new();
    for (id, n) in nodes {
        let name = n
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_owned();
        if let (Some(open), Some(max)) = (
            n.pointer("/process/open_file_descriptors")
                .and_then(Value::as_u64),
            n.pointer("/process/max_file_descriptors")
                .and_then(Value::as_u64),
        ) && max > 0
        {
            fd_seen += 1;
            let pct = open as f64 * 100.0 / max as f64;
            fd_worst = fd_worst.max(pct);
            let s = level(
                pct,
                f64::from(cfg.file_descriptors_warning_percent),
                f64::from(cfg.file_descriptors_critical_percent),
            );
            if s != St::Ok {
                if s == St::Critical {
                    fd_status = St::Critical;
                } else if fd_status == St::Ok {
                    fd_status = St::Warning;
                }
                fd_over.push((
                    pct,
                    vec![name.clone(), format!("{open} of {max}"), fmt_pct(pct)],
                ));
            }
        }
        if let Some(b) = n.get("breakers").and_then(Value::as_object) {
            for (breaker, v) in b {
                let t = v.get("tripped").and_then(Value::as_u64).unwrap_or(0);
                if t > 0 {
                    trips.push((t, vec![name.clone(), breaker.clone(), t.to_string()]));
                }
            }
        }
    }

    let mut fd = if fd_seen == 0 {
        mk(
            FD.0,
            FD.1,
            St::NotChecked,
            "The nodes report no file descriptor figures.",
        )
    } else {
        let total = fd_over.len();
        fd_over.sort_by(|a, b| b.0.total_cmp(&a.0));
        let summary = if total == 0 {
            format!(
                "The busiest node uses {} of its file descriptors (warning at {}%).",
                fmt_pct(fd_worst),
                cfg.file_descriptors_warning_percent
            )
        } else {
            format!(
                "{} close to the file descriptor limit.",
                plural(total, "node is", "nodes are")
            )
        };
        let mut it = mk(FD.0, FD.1, fd_status, summary);
        it.detail = detail(
            &["Node", "Open of limit", "Used"],
            fd_over.into_iter().take(DETAIL_ROWS).map(|o| o.1).collect(),
            total,
        );
        it
    };
    fd.link = link("nodes", None);

    let total = trips.len();
    trips.sort_by_key(|a| std::cmp::Reverse(a.0));
    let (status, summary) = if total == 0 {
        (St::Ok, "No circuit breaker has tripped.".to_owned())
    } else {
        (
            St::Warning,
            format!(
                "{} tripped and refused requests.",
                plural(total, "breaker on a node has", "breakers on nodes have")
            ),
        )
    };
    let mut br = mk(BR.0, BR.1, status, summary);
    br.note = Some("Counters since each node started, not a recent rate.".to_owned());
    br.detail = detail(
        &["Node", "Breaker", "Tripped"],
        trips.into_iter().take(DETAIL_ROWS).map(|t| t.1).collect(),
        total,
    );
    br.link = link("nodes", None);
    vec![fd, br]
}

async fn check_read_only(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "read_only_blocks";
    const TITLE: &str = "Read-only indices";
    let bytes = match inp.client.get_bytes(inp.auth, READ_ONLY_PATH).await {
        Ok(b) => b,
        Err(e) => return not_checked(ID, TITLE, "the index settings (_settings)", &e),
    };
    let parsed = run_build(move || serde_json::from_slice::<Value>(&bytes)).await;
    let body = match parsed {
        Ok(Ok(v)) => v,
        _ => {
            return not_checked(
                ID,
                TITLE,
                "the index settings (_settings)",
                &EsError::Invalid("cannot parse the index settings".to_owned()),
            );
        }
    };
    let mut hits: Vec<(String, &'static str)> = Vec::new();
    if let Some(map) = body.as_object() {
        for (index, v) in map {
            let blocks = v.pointer("/settings/index/blocks");
            let is = |key: &str| {
                blocks
                    .and_then(|b| b.get(key))
                    .is_some_and(|x| x.as_str() == Some("true") || x.as_bool() == Some(true))
            };
            if is("read_only_allow_delete") {
                hits.push((index.clone(), "read_only_allow_delete"));
            } else if is("read_only") {
                hits.push((index.clone(), "read_only"));
            }
        }
    }
    hits.sort();
    let total = hits.len();
    let (status, summary) = if total == 0 {
        (St::Ok, "No index is blocked for writes.".to_owned())
    } else {
        (
            St::Critical,
            format!(
                "{} blocked for writes.",
                plural(total, "index is", "indices are")
            ),
        )
    };
    let mut it = mk(ID, TITLE, status, summary);
    it.note = (total > 0).then(|| {
        "Elasticsearch lifts the flood-stage block itself once the disk is below the high watermark; a block set by hand stays."
            .to_owned()
    });
    it.detail = detail(
        &["Index", "Block"],
        hits.into_iter()
            .take(DETAIL_ROWS)
            .map(|(i, b)| vec![i, format!("index.blocks.{b}")])
            .collect(),
        total,
    );
    it.link = link("indices", None);
    it
}

/// Flattens a nested settings object into `a.b.c` keys with text values.
fn flatten(prefix: &str, v: &Value, out: &mut Vec<(String, String)>) {
    match v {
        Value::Object(map) => {
            for (k, x) in map {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(&key, x, out);
            }
        }
        Value::Array(items) => {
            let text: Vec<String> = items
                .iter()
                .map(|i| i.as_str().map_or_else(|| i.to_string(), str::to_owned))
                .collect();
            out.push((prefix.to_owned(), text.join(",")));
        }
        Value::String(s) => out.push((prefix.to_owned(), s.clone())),
        Value::Null => {}
        other => out.push((prefix.to_owned(), other.to_string())),
    }
}

/// The routing and block settings that are set (a transient value wins over a persistent one).
fn effective_settings(body: &Value) -> Vec<(String, String, &'static str)> {
    let mut merged: HashMap<String, (String, &'static str)> = HashMap::new();
    for (scope, label) in [("persistent", "persistent"), ("transient", "transient")] {
        if let Some(v) = body.get(scope) {
            let mut flat = Vec::new();
            flatten("", v, &mut flat);
            for (k, val) in flat {
                merged.insert(k, (val, label));
            }
        }
    }
    let mut out: Vec<_> = merged.into_iter().map(|(k, (v, s))| (k, v, s)).collect();
    out.sort();
    out
}

fn settings_findings(settings: &[(String, String, &'static str)]) -> (St, Vec<Vec<String>>) {
    let mut status = St::Ok;
    let mut rows = Vec::new();
    let raise = |s: St, status: &mut St| {
        if s == St::Critical || (s == St::Warning && *status == St::Ok) {
            *status = s;
        }
    };
    for (key, value, scope) in settings {
        let v = value.trim();
        let finding = match key.as_str() {
            "cluster.routing.allocation.enable" if !v.eq_ignore_ascii_case("all") => {
                Some(if v.eq_ignore_ascii_case("none") {
                    St::Critical
                } else {
                    St::Warning
                })
            }
            "cluster.routing.rebalance.enable" if !v.eq_ignore_ascii_case("all") => {
                Some(St::Warning)
            }
            "cluster.routing.allocation.disk.threshold_enabled"
                if v.eq_ignore_ascii_case("false") =>
            {
                Some(St::Warning)
            }
            "cluster.blocks.read_only" | "cluster.blocks.read_only_allow_delete"
                if v.eq_ignore_ascii_case("true") =>
            {
                Some(St::Critical)
            }
            k if (k.starts_with("cluster.routing.allocation.exclude.")
                || k.starts_with("cluster.routing.allocation.include.")
                || k.starts_with("cluster.routing.allocation.require."))
                && !v.is_empty() =>
            {
                Some(St::Warning)
            }
            _ => None,
        };
        if let Some(s) = finding {
            raise(s, &mut status);
            rows.push(vec![key.clone(), value.clone(), (*scope).to_owned()]);
        }
    }
    (status, rows)
}

async fn check_settings(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "allocation_settings";
    const TITLE: &str = "Allocation settings";
    let body: Value = match inp.client.get_json(inp.auth, CLUSTER_SETTINGS_PATH).await {
        Ok(v) => v,
        Err(e) => return not_checked(ID, TITLE, "the cluster settings (_cluster/settings)", &e),
    };
    let (status, rows) = settings_findings(&effective_settings(&body));
    let total = rows.len();
    let summary = if total == 0 {
        "Allocation and rebalancing are enabled and no exclude rule or block is set.".to_owned()
    } else {
        format!(
            "{} that can stop shards from moving or writes from working.",
            plural(total, "cluster setting is set", "cluster settings are set")
        )
    };
    let mut it = mk(ID, TITLE, status, summary);
    it.detail = detail(
        &["Setting", "Value", "Set as"],
        rows.into_iter().take(DETAIL_ROWS).collect(),
        total,
    );
    it.link = link("settings", None);
    it
}

/// The explanation of the first unassigned shard as one line; `None` when Elasticsearch says
/// there is nothing to explain.
async fn fetch_explain(client: &EsClient, auth: &BasicAuth) -> Result<Option<String>, EsError> {
    let body: Value = match client.get_json(auth, EXPLAIN_PATH).await {
        Ok(v) => v,
        Err(EsError::Es(f)) if f.status == 400 => return Ok(None),
        Err(e) => return Err(e),
    };
    Ok(Some(explain_text(&body)))
}

fn explain_text(body: &Value) -> String {
    let index = body.get("index").and_then(Value::as_str).unwrap_or("?");
    let shard = body.get("shard").and_then(Value::as_u64).unwrap_or(0);
    let kind = if body
        .get("primary")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "primary"
    } else {
        "replica"
    };
    let reason = body
        .pointer("/unassigned_info/reason")
        .and_then(Value::as_str)
        .unwrap_or("unknown reason");
    let mut text = format!("Example: {index} shard {shard} ({kind}), {reason}.");
    if let Some(e) = body.get("allocate_explanation").and_then(Value::as_str) {
        text.push(' ');
        text.push_str(e);
    }
    let mut seen: Vec<String> = Vec::new();
    if let Some(nodes) = body
        .get("node_allocation_decisions")
        .and_then(Value::as_array)
    {
        for n in nodes {
            let Some(deciders) = n.get("deciders").and_then(Value::as_array) else {
                continue;
            };
            for d in deciders {
                if d.get("decision").and_then(Value::as_str) != Some("NO") {
                    continue;
                }
                if let Some(e) = d.get("explanation").and_then(Value::as_str)
                    && !seen.iter().any(|s| s == e)
                    && seen.len() < 2
                {
                    seen.push(e.to_owned());
                }
            }
        }
    }
    for s in seen {
        text.push_str(" Blocked: ");
        text.push_str(&s);
    }
    truncate(&text, MAX_TEXT * 2)
}

async fn check_ilm(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "ilm";
    const TITLE: &str = "Index lifecycle management";
    const WHAT: &str = "the ILM status and explain (_ilm)";
    let status: Value = match inp.client.get_json(inp.auth, "/_ilm/status").await {
        Ok(v) => v,
        Err(e) => return not_checked(ID, TITLE, WHAT, &e),
    };
    let mode = status
        .get("operation_mode")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN")
        .to_owned();
    let explain: Value = match inp.client.get_json(inp.auth, ILM_EXPLAIN_PATH).await {
        Ok(v) => v,
        Err(e) => return not_checked(ID, TITLE, WHAT, &e),
    };
    let mut errors: Vec<(String, String, String)> = Vec::new();
    if let Some(map) = explain.get("indices").and_then(Value::as_object) {
        for (name, v) in map {
            let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
            errors.push((
                v.get("index")
                    .and_then(Value::as_str)
                    .unwrap_or(name)
                    .to_owned(),
                s("policy"),
                {
                    let failed = s("failed_step");
                    if failed.is_empty() { s("step") } else { failed }
                },
            ));
        }
    }
    errors.sort();
    let total = errors.len();
    let stopped = mode != "RUNNING";
    let st = if total > 0 || stopped {
        St::Warning
    } else {
        St::Ok
    };
    let summary = match (stopped, total) {
        (true, 0) => format!("ILM is {mode}: no index moves through its lifecycle."),
        (true, n) => format!(
            "ILM is {mode} and {} in the ERROR step.",
            plural(n, "index is", "indices are")
        ),
        (false, 0) => "ILM is running and no index is in the ERROR step.".to_owned(),
        (false, n) => format!(
            "{} in the ERROR step.",
            plural(n, "index is", "indices are")
        ),
    };
    let mut it = mk(ID, TITLE, st, summary);
    it.detail = detail(
        &["Index", "Policy", "Failed step"],
        errors
            .into_iter()
            .take(DETAIL_ROWS)
            .map(|(i, p, s)| vec![i, p, s])
            .collect(),
        total,
    );
    it.link = link("ilm", None);
    it
}

async fn check_slm(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "slm";
    const TITLE: &str = "Snapshots and SLM";
    let cfg = inp.config;
    let repos: Value = match inp
        .client
        .get_json(inp.auth, "/_snapshot?filter_path=*.type")
        .await
    {
        Ok(v) => v,
        Err(EsError::NotFound(_)) => Value::Null,
        Err(e) => return not_checked(ID, TITLE, "the snapshot repositories (_snapshot)", &e),
    };
    let repo_count = repos.as_object().map_or(0, |m| m.len());
    let policies: Value = match inp.client.get_json(inp.auth, "/_slm/policy").await {
        Ok(v) => v,
        Err(EsError::NotFound(_)) => Value::Null,
        Err(e) => {
            if repo_count == 0 && !matches!(e, EsError::Forbidden(_) | EsError::Unauthorized(_)) {
                Value::Null
            } else {
                return not_checked(
                    ID,
                    TITLE,
                    "the snapshot lifecycle policies (_slm/policy)",
                    &e,
                );
            }
        }
    };
    let slm_mode = inp
        .client
        .get_json::<Value>(inp.auth, "/_slm/status")
        .await
        .ok()
        .and_then(|v| {
            v.get("operation_mode")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let empty = serde_json::Map::new();
    let map = policies.as_object().unwrap_or(&empty);

    if repo_count == 0 && map.is_empty() {
        let mut it = mk(
            ID,
            TITLE,
            St::NotUsed,
            "No snapshot repository and no snapshot policy exist.",
        );
        it.link = link("snapshots", None);
        return it;
    }
    let mut it;
    if map.is_empty() {
        it = mk(
            ID,
            TITLE,
            St::Warning,
            format!(
                "{} registered but no snapshot lifecycle policy takes snapshots automatically.",
                plural(repo_count, "repository is", "repositories are")
            ),
        );
        it.note = Some("Ignore this when another tool takes the snapshots.".to_owned());
        it.link = link("snapshots", None);
        return it;
    }
    let now = now_ms();
    let max_age_ms = i64::from(cfg.slm_max_snapshot_age_hours) * 3_600_000;
    let time_of = |p: &Value, key: &str| -> i64 {
        p.get(key)
            .and_then(|o| o.get("time").or_else(|| o.get("start_time")))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    let mut status = St::Ok;
    let mut rows: Vec<(St, Vec<String>)> = Vec::new();
    for (name, p) in map {
        let success = time_of(p, "last_success");
        let failure = time_of(p, "last_failure");
        let modified = p
            .get("modified_date_millis")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let issue = if failure > 0 && failure > success {
            Some((St::Critical, "the last run failed"))
        } else if success > 0 && now - success > max_age_ms {
            Some((St::Warning, "the last success is too old"))
        } else if success == 0 && modified > 0 && now - modified > max_age_ms {
            Some((St::Warning, "never succeeded"))
        } else {
            None
        };
        if let Some((s, text)) = issue {
            if s == St::Critical || status == St::Ok {
                status = s;
            }
            rows.push((
                s,
                vec![
                    name.clone(),
                    fmt_ago(success, now),
                    fmt_ago(failure, now),
                    text.to_owned(),
                ],
            ));
        }
    }
    let stopped = slm_mode.as_deref().is_some_and(|m| m != "RUNNING");
    if stopped && status == St::Ok {
        status = St::Warning;
    }
    rows.sort_by(|a, b| {
        (b.0 == St::Critical)
            .cmp(&(a.0 == St::Critical))
            .then_with(|| a.1[0].cmp(&b.1[0]))
    });
    let total = rows.len();
    let summary = match (stopped, total) {
        (false, 0) => format!(
            "{} succeeded within {} hours.",
            plural(map.len(), "snapshot policy", "snapshot policies"),
            cfg.slm_max_snapshot_age_hours
        ),
        (true, 0) => "SLM is stopped: no policy runs.".to_owned(),
        (s, n) => format!(
            "{} of {} need attention{}.",
            n,
            plural(map.len(), "snapshot policy", "snapshot policies"),
            if s { "; SLM is stopped" } else { "" }
        ),
    };
    it = mk(ID, TITLE, status, summary);
    it.note = Some("Repository verification is not run by this check.".to_owned());
    it.detail = detail(
        &["Policy", "Last success", "Last failure", "Problem"],
        rows.into_iter().take(DETAIL_ROWS).map(|r| r.1).collect(),
        total,
    );
    it.link = link("snapshots", None);
    it
}

async fn check_license(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "license";
    const TITLE: &str = "License";
    let cfg = inp.config;
    let body: Value = match inp.client.get_json(inp.auth, LICENSE_PATH).await {
        Ok(v) => v,
        Err(e) => return not_checked(ID, TITLE, "the license (_license)", &e),
    };
    let Some(lic) = body.get("license") else {
        return not_checked(
            ID,
            TITLE,
            "the license (_license)",
            &EsError::Invalid("no license in the answer".to_owned()),
        );
    };
    let kind = lic.get("type").and_then(Value::as_str).unwrap_or("unknown");
    let state = lic
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let Some(expiry) = lic.get("expiry_date_in_millis").and_then(Value::as_i64) else {
        return mk(
            ID,
            TITLE,
            St::Ok,
            format!("A {kind} license does not expire."),
        );
    };
    let days = (expiry - now_ms()).div_euclid(86_400_000);
    let (status, summary) = if state != "active" || days < 0 {
        (
            St::Critical,
            format!("The {kind} license is {state} (expired)."),
        )
    } else if days <= i64::from(cfg.license_critical_days) {
        (
            St::Critical,
            format!("The {kind} license expires in {days} days."),
        )
    } else if days <= i64::from(cfg.license_warning_days) {
        (
            St::Warning,
            format!("The {kind} license expires in {days} days."),
        )
    } else {
        (
            St::Ok,
            format!("The {kind} license is {state} for another {days} days."),
        )
    };
    mk(ID, TITLE, status, summary)
}

// ---------------------------------------------------------------- ILM: indices without a policy

/// An index that is expected to carry an ILM policy: open, not a system index (a leading dot,
/// except backing indices of data streams) and not a mounted searchable snapshot.
fn ilm_candidate(name: &str) -> bool {
    replica_relevant(name)
}

/// Names of backing indices that a data stream lifecycle manages (from `GET _data_stream`).
fn dsl_managed(body: &Value) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if let Some(streams) = body.get("data_streams").and_then(Value::as_array) {
        for stream in streams {
            let Some(indices) = stream.get("indices").and_then(Value::as_array) else {
                continue;
            };
            for i in indices {
                if i.get("managed_by").and_then(Value::as_str) == Some("Data stream lifecycle")
                    && let Some(name) = i.get("index_name").and_then(Value::as_str)
                {
                    out.insert(name.to_owned());
                }
            }
        }
    }
    out
}

/// The verdict of the unmanaged-index check from its count: informational (`ok`) up to the
/// threshold, a warning above it.
fn unmanaged_status(total: usize, warning: u32) -> St {
    if total > warning as usize {
        St::Warning
    } else {
        St::Ok
    }
}

async fn check_ilm_unmanaged(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "ilm_unmanaged";
    const TITLE: &str = "Indices without an ILM policy";
    const WHAT: &str = "the ILM policies (_ilm/policy)";
    let cfg = inp.config;
    if indices_refused(&inp.snapshot) {
        return refused(ID, TITLE, "the index list (_cat/indices)");
    }
    let table = match inp
        .ilm
        .policies
        .get(inp.cluster, inp.user_key, || {
            fetch_policies(inp.client, inp.auth)
        })
        .await
    {
        Ok(t) => t,
        Err(e) => return not_checked(ID, TITLE, WHAT, &e),
    };
    if !table.in_use() {
        let mut it = mk(
            ID,
            TITLE,
            St::NotUsed,
            "No ILM policy is used by an index or a data stream.",
        );
        it.link = link("ilm", None);
        return it;
    }
    let snap = Arc::clone(&inp.snapshot);
    let t2 = Arc::clone(&table);
    // (store size, row) of the candidates that no policy lists, largest first.
    let found = run_build(move || {
        let t = &snap.indices;
        let flags = t2.managed_flags((0..t.len()).map(|i| t.name(i)));
        let mut out: Vec<(u64, usize)> = (0..t.len())
            .filter(|&i| {
                !flags[i] && !t.closed.get(i).copied().unwrap_or(false) && ilm_candidate(t.name(i))
            })
            .map(|i| (t.store_of(i).unwrap_or(0), i))
            .collect();
        out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        out
    })
    .await;
    let Ok(mut unmanaged) = found else {
        return mk(
            ID,
            TITLE,
            St::NotChecked,
            "The index list could not be compared with the ILM policies.",
        );
    };
    let mut note = None;
    let t = &inp.snapshot.indices;
    if unmanaged
        .iter()
        .any(|&(_, i)| t.name(i).starts_with(".ds-"))
    {
        match inp
            .client
            .get_json::<Value>(inp.auth, DATA_STREAMS_PATH)
            .await
        {
            Ok(body) => {
                let dsl = dsl_managed(&body);
                unmanaged.retain(|&(_, i)| !dsl.contains(t.name(i)));
            }
            Err(_) => {
                unmanaged.retain(|&(_, i)| !t.name(i).starts_with(".ds-"));
                note = Some(
                    "Data stream backing indices were left out because the data streams could not be read."
                        .to_owned(),
                );
            }
        }
    }
    let total = unmanaged.len();
    let status = unmanaged_status(total, cfg.ilm_unmanaged_warning);
    let summary = if total == 0 {
        "Every open index is managed by an ILM policy or a data stream lifecycle.".to_owned()
    } else {
        format!(
            "{} no ILM policy (warning above {}).",
            plural(total, "index has", "indices have"),
            cfg.ilm_unmanaged_warning
        )
    };
    let mut it = mk(ID, TITLE, status, summary);
    it.note = note.or_else(|| {
        (total > 0).then(|| {
            "Informational: not every index needs a lifecycle. System indices, mounted searchable snapshots, and data streams under a data stream lifecycle are not counted."
                .to_owned()
        })
    });
    it.detail = detail(
        &["Index", "Size"],
        unmanaged
            .iter()
            .take(DETAIL_ROWS)
            .map(|&(size, i)| vec![t.name(i).to_owned(), fmt_bytes(size)])
            .collect(),
        total,
    );
    it.link = link("ilm", Some("unmanaged"));
    it
}

// ---------------------------------------------------------------- dated data stream names

const DATED_ID: &str = "datastream_dated_names";
const DATED_TITLE: &str = "Dated data stream names";

/// The delete age of every ILM policy that has a delete phase (`None` for one without), by name.
fn ilm_delete_ages(table: &crate::ilm::PolicyTable) -> HashMap<&str, Option<i64>> {
    table
        .rows()
        .iter()
        .map(|r| (r.name.as_str(), r.retention.delete_after_ms))
        .collect()
}

/// How a stream is retained: the `data_retention` of its lifecycle, or the delete `min_age` of
/// its ILM policy. `ages` is `None` when the policies could not be read.
fn stream_retention(s: &StreamFacts<'_>, ages: Option<&HashMap<&str, Option<i64>>>) -> Retention {
    match s.retention_kind {
        "dsl" => match s.retention {
            None => Retention::Forever,
            Some(text) => crate::ilm::age_to_ms(text)
                .filter(|&ms| ms > 0)
                .map_or(Retention::Unknown, |ms| {
                    Retention::After(ms, Source::Lifecycle)
                }),
        },
        "ilm" => match (ages, s.ilm_policy) {
            (Some(ages), Some(policy)) => match ages.get(policy) {
                Some(Some(ms)) if *ms > 0 => Retention::After(*ms, Source::Ilm),
                Some(_) => Retention::Forever,
                None => Retention::Unknown,
            },
            _ => Retention::Unknown,
        },
        _ => Retention::Forever,
    }
}

/// The exact figures of the data streams whose names carry a time token, from the snapshot.
fn dated_members(
    snap: &ClusterSnapshot,
    table: &DataStreamTable,
    ages: Option<&HashMap<&str, Option<i64>>>,
) -> Vec<Member> {
    let streams = table.streams_matching(|n| datedstreams::parse_token(n).is_some());
    let wanted: rustc_hash::FxHashSet<&str> = streams
        .iter()
        .flat_map(|s| s.backing.iter().copied())
        .collect();
    let t = &snap.indices;
    let mut at: rustc_hash::FxHashMap<&str, usize> = rustc_hash::FxHashMap::default();
    at.reserve(wanted.len());
    for i in 0..t.len() {
        let name = t.name(i);
        if wanted.contains(name) {
            at.insert(name, i);
        }
    }
    streams
        .iter()
        .filter(|s| !s.system)
        .map(|s| {
            let mut m = Member {
                name: s.name.to_owned(),
                first_backing_created: s
                    .backing
                    .first()
                    .and_then(|n| at.get(n).and_then(|&i| t.created_of(i))),
                first_backing_generation: s
                    .backing
                    .first()
                    .and_then(|n| datedstreams::backing_generation(n)),
                shards: 0,
                primary_shards: 0,
                store: 0,
                primary_store: 0,
                write_shards: 0,
                write_store: 0,
                missing_backing: 0,
                retention: stream_retention(s, ages),
            };
            for (n, name) in s.backing.iter().enumerate() {
                let Some(&i) = at.get(name) else {
                    m.missing_backing += 1;
                    continue;
                };
                let pri = u64::from(t.pri.get(i).copied().unwrap_or(0));
                let rep = u64::from(t.rep.get(i).copied().unwrap_or(0));
                m.primary_shards += pri;
                m.shards += pri * (1 + rep);
                if n + 1 == s.backing.len() {
                    m.write_shards = pri * (1 + rep);
                    m.write_store = t.store_of(i).unwrap_or(0);
                }
                m.store += t.store_of(i).unwrap_or(0);
                m.primary_store += t.pri_store_of(i).unwrap_or(0);
            }
            m
        })
        .collect()
}

fn fmt_count(v: f64) -> String {
    format!("{:.0}", v.round())
}

fn fmt_size_f(v: f64) -> String {
    fmt_bytes(v.max(0.0) as u64)
}

fn fmt_rate(v: f64) -> String {
    if v >= 10.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

fn fmt_days(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{:.0} d", v.round())
    } else {
        format!("{v:.1} d")
    }
}

/// The forecast cell. It always says what it is.
fn forecast_cell(g: &Group) -> String {
    match &g.forecast {
        Forecast::NotEnoughHistory => "not enough history".to_owned(),
        Forecast::NoNewStreams => "no new stream in the last 7 days".to_owned(),
        Forecast::StreamsOnly { streams, reason } => format!(
            "forecast: +{} streams per 30 days; retention {reason}, no size forecast",
            fmt_count(*streams)
        ),
        Forecast::GrowsWithoutLimit {
            streams,
            write_shards,
            write_store,
            window_shards,
            window_store,
            ..
        } => format!(
            "forecast: grows without limit, +{} streams per 30 days, ~{} shards, ~{} ({} shards and {} of that leave again with the retention)",
            fmt_count(*streams),
            fmt_count(write_shards + window_shards),
            fmt_size_f(write_store + window_store),
            fmt_count(*window_shards),
            fmt_size_f(*window_store)
        ),
        Forecast::SteadyState {
            shards,
            store,
            retention_days,
            ..
        } => format!(
            "forecast: ~{} shards, ~{} at steady state (ILM, {} retention)",
            fmt_count(*shards),
            fmt_size_f(*store),
            fmt_days(*retention_days)
        ),
        Forecast::Growth30 { shards, store, .. } => format!(
            "forecast: +{} shards, +{} per 30 days (no deletion)",
            fmt_count(*shards),
            fmt_size_f(*store)
        ),
    }
}

/// The row tooltip: the exact numbers, the windows, and the inputs of the forecast.
fn dated_tip(g: &Group) -> String {
    let mut lines = vec![
        format!(
            "Name format: {}. Exact now: {} streams, {} shards ({} primary), {} on disk ({} primary).",
            g.kind.label(),
            g.members,
            g.shards,
            g.primary_shards,
            fmt_bytes(g.store),
            fmt_bytes(g.primary_store)
        ),
        format!(
            "First stream created {}, last {}{}.",
            datedstreams::fmt_date(g.first_created),
            datedstreams::fmt_date(g.last_created),
            if g.created_from_name > 0 {
                format!(
                    " ({} of {} creation times taken from the date in the name, because the first backing index is gone)",
                    g.created_from_name, g.members
                )
            } else {
                String::new()
            }
        ),
        format!(
            "New streams per day: {}/day over the last {} ({} created); {}/day over the last {} ({} created).",
            fmt_rate(g.per_day7),
            fmt_days(g.window7),
            g.last7,
            fmt_rate(g.per_day30),
            fmt_days(g.window30),
            g.last30
        ),
    ];
    if g.window7 < 7.0 {
        lines.push(format!(
            "The group is only {} old, so the windows are shorter than 7 and 30 days.",
            fmt_days(g.window30)
        ));
    }
    let footprint = format!(
        "{} created in the last 7 days have a median of {} shards and {}",
        g.recent,
        fmt_count(g.median_shards),
        fmt_size_f(g.median_store)
    );
    match &g.forecast {
        Forecast::SteadyState {
            streams,
            retention_days,
            ..
        } => {
            lines.push(format!(
                "Forecast (an estimate, not a measurement): {}/day x {} retention ({}) = {} streams at steady state, x the median footprint of the recent streams ({footprint}).",
                fmt_rate(g.per_day7),
                fmt_days(*retention_days),
                Source::Ilm.label(),
                fmt_count(*streams)
            ));
            lines.push(
                "ILM deletes a whole data stream once its only remaining index is older than min_age (the age of a write index that never rolled over counts from its creation), so a stream that stops receiving data disappears after about that time and the count levels off. This is an estimate."
                    .to_owned(),
            );
        }
        Forecast::GrowsWithoutLimit {
            streams,
            write_shards,
            write_store,
            window_shards,
            window_store,
            retention_days,
        } => {
            lines.push(
                "Forecast (an estimate, not a measurement): this group grows without limit. The data stream lifecycle deletes old backing indices but never the write index and never the stream itself, so every stream keeps at least its write index."
                    .to_owned(),
            );
            lines.push(format!(
                "Part 1, what stays: {}/day x 30 days = {} new streams, x the median write index of the recent streams ({} shards, {}) = {} shards, {}. This is a lower bound for streams that no longer receive data: a write index that holds data stays until the stream itself is deleted.",
                fmt_rate(g.per_day7),
                fmt_count(*streams),
                fmt_count(g.median_write_shards),
                fmt_size_f(g.median_write_store),
                fmt_count(*write_shards),
                fmt_size_f(*write_store)
            ));
            lines.push(format!(
                "Part 2, what leaves again: the older backing indices inside the {} retention ({}): {}/day x {} x the median footprint of the recent streams without their write index ({footprint}, minus the write index), floored at 0 = {} shards, {}.",
                fmt_days(*retention_days),
                Source::Lifecycle.label(),
                fmt_rate(g.per_day7),
                fmt_days(*retention_days),
                fmt_count(*window_shards),
                fmt_size_f(*window_store)
            ));
            lines.push(
                "The total is part 1 plus part 2; the parts do not overlap."
                    .to_owned(),
            );
        }
        Forecast::StreamsOnly { streams, reason } => lines.push(format!(
            "Forecast (an estimate, not a measurement): the retention of the streams is {reason} (members are retained in different ways, or the ILM policies could not be read), so only the growth of the number of streams is given: {}/day x 30 days = {} more streams. No size forecast.",
            fmt_rate(g.per_day7),
            fmt_count(*streams)
        )),
        Forecast::Growth30 { streams, .. } => lines.push(format!(
            "Forecast (an estimate, not a measurement): no retention deletes these streams, so {}/day x 30 days = {} more streams, x the median footprint of the recent streams ({footprint}).",
            fmt_rate(g.per_day7),
            fmt_count(*streams)
        )),
        Forecast::NotEnoughHistory => lines.push(format!(
            "No forecast: it needs at least {} streams created on at least {} different days; this group has {} on {}.",
            datedstreams::MIN_MEMBERS,
            datedstreams::MIN_DAYS,
            g.members,
            plural(g.distinct_days, "day", "days")
        )),
        Forecast::NoNewStreams => lines.push(
            "No forecast: no stream was created in the last 7 days, so nothing grows at the moment."
                .to_owned(),
        ),
    }
    if g.missing_backing > 0 {
        lines.push(format!(
            "{} backing indices are not in the index list the account may see; they are not in the sums.",
            g.missing_backing
        ));
    }
    lines.join("\n")
}

/// The verdict and the table from the analyzed groups. The severity comes from the groups that
/// are still growing; the others (no new stream in 7 days) are only counted as old streams to
/// clean up. Groups the configuration ignores are not looked at.
fn dated_item(groups: &[Group], streams_total: usize, cfg: &HealthCheckConfig) -> HealthCheckItem {
    let (warning, critical) = (
        cfg.dated_ds_warning as usize,
        cfg.dated_ds_critical as usize,
    );
    let kept: Vec<&Group> = groups
        .iter()
        .filter(|g| !datedstreams::is_ignored(&g.base, &cfg.dated_ds_ignore))
        .collect();
    let shown: Vec<&Group> = kept
        .iter()
        .copied()
        .filter(|g| g.members >= warning)
        .collect();
    let active: Vec<&Group> = shown.iter().copied().filter(|g| g.is_active()).collect();
    let old: Vec<&Group> = shown.iter().copied().filter(|g| !g.is_active()).collect();
    let old_streams: usize = old.iter().map(|g| g.members).sum();
    let worst = active.iter().copied().max_by_key(|g| g.members);
    let status = match worst {
        Some(g) if g.members >= critical => St::Critical,
        Some(_) => St::Warning,
        None => St::Ok,
    };
    let mut summary = match worst {
        None => match kept.iter().copied().max_by_key(|g| g.members) {
            None => format!(
                "None of the {streams_total} data streams has a name that ends in a date or time."
            ),
            Some(g) if old.is_empty() => format!(
                "No group of data streams that differ only by a date has {warning} or more members; the largest, {}, has {}.",
                g.display, g.members
            ),
            Some(_) => {
                "No group of data streams that differ only by a date is still growing.".to_owned()
            }
        },
        Some(g) => format!(
            "{} of data streams that are still growing differ only by a date in their name; the largest, {}, has {} streams (warning from {warning}, critical from {critical}).",
            plural(active.len(), "group", "groups"),
            g.display,
            g.members
        ),
    };
    if !old.is_empty() {
        summary.push_str(&format!(
            " {} to clean up in {} that no longer {}.",
            plural(old_streams, "old stream", "old streams"),
            plural(old.len(), "group", "groups"),
            if old.len() == 1 { "grows" } else { "grow" }
        ));
    }
    let mut it = mk(DATED_ID, DATED_TITLE, status, summary);
    if !shown.is_empty() {
        it.note = Some(
            "Shards and sizes are exact for the streams that exist now. The forecast is an estimate from the streams created in the last 7 days, never a measurement; its inputs are in the tooltip of the row. Groups that still grow come first; the severity counts only them."
                .to_owned(),
        );
        let rows: Vec<Vec<String>> = shown
            .iter()
            .take(DETAIL_ROWS)
            .map(|g| {
                vec![
                    g.display.clone(),
                    g.members.to_string(),
                    format!(
                        "{} ({}/day over {})",
                        g.last7,
                        fmt_rate(g.per_day7),
                        fmt_days(g.window7)
                    ),
                    format!("{} ({} primary)", g.shards, g.primary_shards),
                    format!(
                        "{} ({} primary)",
                        fmt_bytes(g.store),
                        fmt_bytes(g.primary_store)
                    ),
                    forecast_cell(g),
                    g.first.clone(),
                    g.last.clone(),
                ]
            })
            .collect();
        let tips: Vec<String> = shown
            .iter()
            .take(DETAIL_ROWS)
            .map(|g| dated_tip(g))
            .collect();
        it.detail = detail(
            &[
                "Group",
                "Streams now",
                "New in 7 days",
                "Shards now",
                "Size now",
                "Forecast",
                "First stream",
                "Last stream",
            ],
            rows,
            shown.len(),
        );
        if let Some(d) = it.detail.as_mut() {
            d.tips = Some(tips);
        }
    }
    it.link = link("datastreams", None);
    it
}

/// What the dated stream check and its page endpoint read.
enum DatedLoad {
    /// The index list was refused.
    Refused,
    NoStreams,
    /// The groups (default order) and the number of data streams.
    Groups(Vec<Group>, usize),
}

async fn load_dated_groups(inp: &Inputs<'_>) -> Result<DatedLoad, EsError> {
    if indices_refused(&inp.snapshot) {
        return Ok(DatedLoad::Refused);
    }
    let table = inp
        .streams
        .get(inp.cluster, inp.user_key, || {
            fetch_streams(inp.client, inp.auth)
        })
        .await?;
    if table.is_empty() {
        return Ok(DatedLoad::NoStreams);
    }
    // The ILM policies are only needed for a stream that is under ILM, and a failure of that
    // call only makes the retention of those streams unknown.
    let any_ilm = !table
        .streams_matching(|n| datedstreams::parse_token(n).is_some())
        .iter()
        .all(|s| s.retention_kind != "ilm");
    let policies = if any_ilm {
        inp.ilm
            .policies
            .get(inp.cluster, inp.user_key, || {
                fetch_policies(inp.client, inp.auth)
            })
            .await
            .ok()
    } else {
        None
    };
    let snap = Arc::clone(&inp.snapshot);
    let total = table.len();
    run_build(move || {
        let ages = policies.as_deref().map(ilm_delete_ages);
        let members = dated_members(&snap, &table, ages.as_ref());
        DatedLoad::Groups(datedstreams::analyze(&members, now_ms()), total)
    })
    .await
}

async fn check_dated_names(inp: &Inputs<'_>) -> HealthCheckItem {
    const WHAT: &str = "the data streams (_data_stream)";
    match load_dated_groups(inp).await {
        Ok(DatedLoad::Refused) => refused(DATED_ID, DATED_TITLE, "the index list (_cat/indices)"),
        Ok(DatedLoad::NoStreams) => mk(
            DATED_ID,
            DATED_TITLE,
            St::NotUsed,
            "There are no data streams.",
        ),
        Ok(DatedLoad::Groups(groups, total)) => {
            let cfg = inp.config.clone();
            run_build(move || dated_item(&groups, total, &cfg))
                .await
                .unwrap_or_else(|_| {
                    mk(
                        DATED_ID,
                        DATED_TITLE,
                        St::NotChecked,
                        "The data stream names could not be examined.",
                    )
                })
        }
        Err(e) => not_checked(DATED_ID, DATED_TITLE, WHAT, &e),
    }
}

/// Default and largest window of the dated stream groups endpoint.
pub const DATED_PAGE_DEFAULT: usize = 25;
pub const DATED_PAGE_MAX: usize = 200;

/// The row of one group on the page of all dated stream groups.
fn dated_row(g: &Group) -> ap_api::DatedStreamGroup {
    ap_api::DatedStreamGroup {
        display: g.display.clone(),
        base: g.base.clone(),
        members: u32::try_from(g.members).unwrap_or(u32::MAX),
        new7: u32::try_from(g.last7).unwrap_or(u32::MAX),
        per_day7: g.per_day7,
        window7: g.window7,
        new30: u32::try_from(g.last30).unwrap_or(u32::MAX),
        shards: g.shards,
        primary_shards: g.primary_shards,
        store: g.store,
        primary_store: g.primary_store,
        forecast: forecast_cell(g),
        first: g.first.clone(),
        last: g.last.clone(),
        active: g.is_active(),
        resolved: g.is_resolved(),
        tip: dated_tip(g),
    }
}

/// The window of the filtered, sorted groups for one request (pure part of the endpoint).
fn dated_page_of(
    groups: Vec<Group>,
    prefixes: &[String],
    q: &ap_api::DatedStreamsQuery,
    taken_at: i64,
) -> ap_api::DatedStreamsPage {
    let before = groups.len();
    let groups: Vec<Group> = groups
        .into_iter()
        .filter(|g| !datedstreams::is_ignored(&g.base, prefixes))
        .collect();
    let ignored = before - groups.len();
    let active = groups.iter().filter(|g| g.is_active()).count();
    let filter = datedstreams::Filter {
        only_active: q.only_active.unwrap_or(false),
        hide_resolved: q.hide_resolved.unwrap_or(false),
    };
    let offset = q.offset.unwrap_or(0) as usize;
    let limit = (q.limit.unwrap_or(DATED_PAGE_DEFAULT as u32) as usize).clamp(1, DATED_PAGE_MAX);
    let desc = q.dir.as_deref() == Some("desc");
    let sort = q
        .sort
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| (s, desc));
    let (window, matched) = datedstreams::page(&groups, filter, sort, offset, limit, forecast_cell);
    let names = q.names.unwrap_or(false).then(|| {
        let (all, _) = datedstreams::page(&groups, filter, sort, 0, usize::MAX, forecast_cell);
        all.iter().map(|g| format!("{}*", g.base)).collect()
    });
    let u = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    ap_api::DatedStreamsPage {
        taken_at,
        offset: u(offset),
        matched: u(matched),
        active: u(active),
        inactive: u(groups.len() - active),
        ignored: u(ignored),
        groups: window.into_iter().map(dated_row).collect(),
        names,
    }
}

/// `GET /c/{c}/healthcheck/dated-streams`: a window of ALL groups of dated data streams, the
/// ones that still grow first, with the filters of the screen. The configured ignore prefixes and
/// the ones of the caller are applied first. `Ok(None)` when the index list was refused.
pub async fn dated_streams_page(
    inp: &Inputs<'_>,
    q: &ap_api::DatedStreamsQuery,
) -> Result<Option<ap_api::DatedStreamsPage>, EsError> {
    let groups = match load_dated_groups(inp).await? {
        DatedLoad::Refused => return Ok(None),
        DatedLoad::NoStreams => Vec::new(),
        DatedLoad::Groups(groups, _) => groups,
    };
    let mut prefixes = inp.config.dated_ds_ignore.clone();
    if let Some(extra) = q.ignore.as_deref() {
        prefixes.extend(
            extra
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_owned),
        );
    }
    let q = q.clone();
    let page = run_build(move || dated_page_of(groups, &prefixes, &q, now_ms())).await?;
    Ok(Some(page))
}

// ---------------------------------------------------------------- mapping field limit

/// The number of fields that count against `index.mapping.total_fields.limit` in the `mappings`
/// object of one index: every field and object mapping under `properties` (nested at any depth),
/// every multi-field under `fields`, and every runtime field.
pub fn count_fields(mappings: &Value) -> usize {
    fn properties(props: &Value) -> usize {
        let Some(map) = props.as_object() else {
            return 0;
        };
        map.values()
            .map(|def| {
                1 + def
                    .get("fields")
                    .and_then(Value::as_object)
                    .map_or(0, serde_json::Map::len)
                    + def.get("properties").map_or(0, properties)
            })
            .sum()
    }
    mappings.get("properties").map_or(0, properties)
        + mappings
            .get("runtime")
            .and_then(Value::as_object)
            .map_or(0, serde_json::Map::len)
}

/// The share of the limit that a field count uses and the verdict for it.
pub fn fields_level(count: usize, limit: u64, warning: u32, critical: u32) -> (St, f64) {
    if limit == 0 {
        return (St::Ok, 0.0);
    }
    let pct = count as f64 * 100.0 / limit as f64;
    (level(pct, f64::from(warning), f64::from(critical)), pct)
}

/// The field limit of every index of a `_settings` answer (missing: the default 1000).
fn fields_limits(body: &Value) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    if let Some(map) = body.as_object() {
        for (name, v) in map {
            let limit = v
                .pointer("/settings/index/mapping/total_fields/limit")
                .and_then(|l| {
                    l.as_str()
                        .map(str::to_owned)
                        .or_else(|| l.as_u64().map(|n| n.to_string()))
                })
                .and_then(|l| l.trim().parse::<u64>().ok())
                .unwrap_or(DEFAULT_FIELDS_LIMIT);
            out.insert(name.clone(), limit);
        }
    }
    out
}

/// The `n` open indices with the most documents (ties: lower row first), by row.
fn largest_indices(snap: &ClusterSnapshot, n: usize) -> Vec<usize> {
    let t = &snap.indices;
    let mut rows: Vec<(u64, usize)> = (0..t.len())
        .filter(|&i| !t.closed.get(i).copied().unwrap_or(false))
        .filter_map(|i| t.docs_of(i).map(|d| (d, i)))
        .collect();
    let by = |a: &(u64, usize), b: &(u64, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
    if rows.len() > n {
        rows.select_nth_unstable_by(n, by);
        rows.truncate(n);
    }
    rows.sort_by(by);
    rows.into_iter().map(|r| r.1).collect()
}

fn names_path(names: &[&str]) -> String {
    names
        .iter()
        .map(|n| crate::detail::path_segment(n))
        .collect::<Vec<_>>()
        .join(",")
}

/// Field counts and limits of one chunk of exact index names.
async fn read_fields(
    inp: &Inputs<'_>,
    names: &[&str],
) -> Result<Vec<(String, usize, u64)>, EsError> {
    let list = names_path(names);
    let mapping_path = format!("/{list}/_mapping?{MAPPING_FILTER}");
    let settings_path = format!("/{list}/_settings?{LIMIT_FILTER}");
    let (mappings, limits) = tokio::join!(
        inp.client.get_bytes(inp.auth, &mapping_path),
        inp.client.get_bytes(inp.auth, &settings_path),
    );
    let mappings = mappings?;
    let limits = limits?;
    run_build(move || -> Result<Vec<(String, usize, u64)>, EsError> {
        let m: Value =
            serde_json::from_slice(&mappings).map_err(|e| EsError::Invalid(e.to_string()))?;
        let l: Value =
            serde_json::from_slice(&limits).map_err(|e| EsError::Invalid(e.to_string()))?;
        let limits = fields_limits(&l);
        let mut out = Vec::new();
        if let Some(map) = m.as_object() {
            for (name, v) in map {
                let count = v.get("mappings").map_or(0, count_fields);
                let limit = limits.get(name).copied().unwrap_or(DEFAULT_FIELDS_LIMIT);
                out.push((name.clone(), count, limit));
            }
        }
        Ok(out)
    })
    .await
    .map_err(|_| EsError::Invalid("cannot parse the mappings".to_owned()))?
}

async fn check_total_fields(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "total_fields_limit";
    const TITLE: &str = "Mapping field limit";
    const WHAT: &str = "the mappings and settings of the largest indices";
    let cfg = inp.config;
    if indices_refused(&inp.snapshot) {
        return refused(ID, TITLE, "the index list (_cat/indices)");
    }
    let max = cfg.total_fields_max_indices as usize;
    let rows = largest_indices(&inp.snapshot, max);
    if rows.is_empty() {
        return mk(ID, TITLE, St::Ok, "No open index to examine.");
    }
    let t = &inp.snapshot.indices;
    let names: Vec<&str> = rows.iter().map(|&i| t.name(i)).collect();
    let mut found: Vec<(String, usize, u64)> = Vec::new();
    let mut failed = 0usize;
    let mut first_error: Option<EsError> = None;
    for chunk in names.chunks(FIELDS_CHUNK) {
        match read_fields(inp, chunk).await {
            Ok(mut v) => found.append(&mut v),
            Err(e) => {
                failed += chunk.len();
                first_error.get_or_insert(e);
            }
        }
    }
    if found.is_empty() {
        return match first_error {
            Some(e) => not_checked(ID, TITLE, WHAT, &e),
            None => mk(ID, TITLE, St::Ok, "No open index to examine."),
        };
    }
    let (warn, crit) = (
        cfg.total_fields_warning_percent,
        cfg.total_fields_critical_percent,
    );
    let mut status = St::Ok;
    let mut worst: Option<(f64, String, usize, u64)> = None;
    let mut hits: Vec<(f64, Vec<String>)> = Vec::new();
    for (name, count, limit) in &found {
        let (s, pct) = fields_level(*count, *limit, warn, crit);
        if worst.as_ref().is_none_or(|w| pct > w.0) {
            worst = Some((pct, name.clone(), *count, *limit));
        }
        if s != St::Ok {
            if s == St::Critical {
                status = St::Critical;
            } else if status == St::Ok {
                status = St::Warning;
            }
            hits.push((
                pct,
                vec![
                    name.clone(),
                    count.to_string(),
                    limit.to_string(),
                    fmt_pct(pct),
                ],
            ));
        }
    }
    let total = hits.len();
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
    let examined = found.len();
    let summary = match (&worst, total) {
        (Some((pct, name, count, limit)), 0) => format!(
            "The fullest of the {examined} largest indices uses {} of its field limit ({count} of {limit} fields in {name}; warning at {warn}%).",
            fmt_pct(*pct)
        ),
        (Some((pct, ..)), n) => format!(
            "{} of the {examined} largest indices use at least {warn}% of their field limit; the fullest uses {}.",
            n,
            fmt_pct(*pct)
        ),
        (None, _) => "No index to examine.".to_owned(),
    };
    let mut note = format!(
        "Only the {} largest indices by document count were examined (of {} indices), because reading every mapping is too heavy on a big cluster.",
        examined,
        t.len()
    );
    if failed > 0 {
        note.push_str(&format!(" {failed} could not be read."));
    }
    let mut it = mk(ID, TITLE, status, summary);
    it.note = Some(note);
    it.detail = detail(
        &["Index", "Fields", "Limit", "Used"],
        hits.into_iter().take(DETAIL_ROWS).map(|h| h.1).collect(),
        total,
    );
    it.link = link("indices", None);
    it
}

// ---------------------------------------------------------------- upgrade deprecations

/// What `GET _migration/deprecations` reports for cluster, node, and index settings.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DeprecationSummary {
    pub critical: usize,
    pub warnings: usize,
    /// (scope, name, level, message), critical first, at most [`DETAIL_ROWS`].
    pub rows: Vec<[String; 4]>,
}

/// Counts the entries of the three setting groups; `info` and `none` entries are ignored.
pub fn summarize_deprecations(body: &Value) -> DeprecationSummary {
    let mut out = DeprecationSummary::default();
    let mut all: Vec<(bool, [String; 4])> = Vec::new();
    let mut take = |scope: &str, name: &str, entry: &Value| {
        let level = entry.get("level").and_then(Value::as_str).unwrap_or("");
        let critical = match level {
            "critical" => true,
            "warning" => false,
            _ => return,
        };
        if critical {
            out.critical += 1;
        } else {
            out.warnings += 1;
        }
        let message = entry.get("message").and_then(Value::as_str).unwrap_or("");
        all.push((
            critical,
            [
                scope.to_owned(),
                name.to_owned(),
                level.to_owned(),
                truncate(message, MAX_TEXT),
            ],
        ));
    };
    for (key, scope) in [("cluster_settings", "cluster"), ("node_settings", "node")] {
        if let Some(list) = body.get(key).and_then(Value::as_array) {
            for e in list {
                take(scope, "-", e);
            }
        }
    }
    if let Some(map) = body.get("index_settings").and_then(Value::as_object) {
        let mut names: Vec<&String> = map.keys().collect();
        names.sort();
        for name in names {
            if let Some(list) = map[name].as_array() {
                for e in list {
                    take("index", name, e);
                }
            }
        }
    }
    // Stable: critical before warnings, the group order kept inside each.
    all.sort_by_key(|(critical, _)| !*critical);
    out.rows = all.into_iter().take(DETAIL_ROWS).map(|a| a.1).collect();
    out
}

async fn check_deprecations(inp: &Inputs<'_>) -> HealthCheckItem {
    const ID: &str = "upgrade_deprecations";
    const TITLE: &str = "Upgrade deprecations";
    let bytes = match inp.client.get_bytes(inp.auth, DEPRECATIONS_PATH).await {
        Ok(b) => b,
        Err(EsError::NotFound(_)) => return no_deprecations(ID, TITLE),
        Err(EsError::Es(f)) if f.status == 400 => return no_deprecations(ID, TITLE),
        Err(e) => {
            return not_checked(
                ID,
                TITLE,
                "the deprecation report (_migration/deprecations)",
                &e,
            );
        }
    };
    let parsed = run_build(move || {
        serde_json::from_slice::<Value>(&bytes).map(|v| summarize_deprecations(&v))
    })
    .await;
    let summary = match parsed {
        Ok(Ok(s)) => s,
        _ => {
            return not_checked(
                ID,
                TITLE,
                "the deprecation report (_migration/deprecations)",
                &EsError::Invalid("cannot parse the deprecation report".to_owned()),
            );
        }
    };
    let status = if summary.critical > 0 {
        St::Critical
    } else if summary.warnings > 0 {
        St::Warning
    } else {
        St::Ok
    };
    let text = if status == St::Ok {
        "No deprecation issues reported in cluster, node, or index settings.".to_owned()
    } else {
        format!(
            "{} critical and {} warning deprecations in cluster, node, and index settings.",
            summary.critical, summary.warnings
        )
    };
    let total = summary.critical + summary.warnings;
    let mut it = mk(ID, TITLE, status, text);
    it.note = (status != St::Ok).then(|| {
        "Critical issues must be fixed before the upgrade to the next major version.".to_owned()
    });
    it.detail = detail(
        &["Scope", "Name", "Level", "Issue"],
        summary.rows.into_iter().map(Vec::from).collect(),
        total,
    );
    it.link = link("settings", None);
    it
}

fn no_deprecations(id: &str, title: &str) -> HealthCheckItem {
    let mut it = mk(id, title, St::Ok, "No deprecation issues reported.");
    it.note = Some(
        "This Elasticsearch version has no deprecation report to read, so there is nothing to fix before an upgrade."
            .to_owned(),
    );
    it.link = link("settings", None);
    it
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_health_check_id_has_its_calls_in_the_table() {
        for id in ap_config::HEALTH_CHECK_IDS {
            let calls = needs_of(id);
            assert!(!calls.is_empty(), "no calls in CHECK_CALLS for {id}");
            for c in calls {
                assert!(!c.call.is_empty() && !c.privilege.is_empty() && !c.action.is_empty());
                assert!(
                    c.privilege.contains("privilege"),
                    "{id}: the privilege names its kind"
                );
                assert!(
                    !c.action.contains("unverified") && !c.action.contains('?'),
                    "{id}: a made-up action is never shown"
                );
            }
        }
        for (id, _) in CHECK_CALLS {
            assert!(
                ap_config::HEALTH_CHECK_IDS.contains(id),
                "{id} is not a health check id"
            );
        }
    }

    fn failure(status: u16) -> crate::error::EsFailure {
        crate::error::EsFailure {
            status,
            kind: None,
            reason: None,
            privilege: None,
            ..Default::default()
        }
    }

    #[test]
    fn a_refused_check_names_the_privilege_and_the_readonlyrest_action() {
        let it = not_checked(
            "slm",
            "Snapshots and SLM",
            "the snapshot repositories (_snapshot)",
            &EsError::Forbidden(failure(403)),
        );
        assert_eq!(it.status, St::NotChecked);
        let needs = it.needs.expect("needs");
        assert!(needs.iter().any(|n| n.action == "cluster:admin/slm/get"
            && n.privilege == "the cluster privilege \"read_slm\""));
        let note = it.note.expect("note");
        assert!(note.contains("Elastic with security: the cluster privilege \"read_slm\""));
        assert!(note.contains("ReadonlyREST: allow the action cluster:admin/slm/get"));
        // A failure that is not a refusal carries no guidance.
        let other = not_checked("slm", "x", "y", &EsError::Unavailable("down".to_owned()));
        assert!(other.needs.is_none());
        let r = refused("heap", "Heap", "the node list (_cat/nodes)");
        assert_eq!(r.needs.expect("needs")[0].action, "cluster:monitor/*");
    }

    #[test]
    fn counts_objects_leaves_multifields_and_runtime_fields() {
        let m = json!({
            "properties": {
                "@timestamp": {"type": "date"},
                "message": {"type": "text", "fields": {"keyword": {"type": "keyword"}, "raw": {"type": "keyword"}}},
                "host": {"properties": {"name": {"type": "keyword"}, "ip": {"type": "ip"}}},
            },
            "runtime": {"day": {"type": "keyword"}}
        });
        // @timestamp 1, message 1 + 2, host 1 + name + ip = 3, runtime 1.
        assert_eq!(count_fields(&m), 1 + 3 + 3 + 1);
        assert_eq!(count_fields(&json!({})), 0);
        assert_eq!(count_fields(&json!({"properties": "bad"})), 0);
    }

    #[test]
    fn field_levels_follow_the_thresholds() {
        assert_eq!(fields_level(799, 1000, 80, 95).0, St::Ok);
        assert_eq!(fields_level(800, 1000, 80, 95).0, St::Warning);
        assert_eq!(fields_level(949, 1000, 80, 95).0, St::Warning);
        assert_eq!(fields_level(950, 1000, 80, 95).0, St::Critical);
        assert_eq!(fields_level(5000, 1000, 80, 95).0, St::Critical);
        // A raised limit moves the thresholds with it.
        assert_eq!(fields_level(1700, 2000, 80, 95).0, St::Warning);
        assert_eq!(fields_level(10, 0, 80, 95).0, St::Ok);
    }

    #[test]
    fn the_limit_defaults_to_one_thousand() {
        let body = json!({
            "a": {"settings": {"index": {"mapping": {"total_fields": {"limit": "2000"}}}}},
            "b": {},
            "c": {"settings": {"index": {"mapping": {"total_fields": {"limit": 50}}}}},
            "d": {"settings": {"index": {"mapping": {"total_fields": {"limit": "x"}}}}},
        });
        let l = fields_limits(&body);
        assert_eq!(l["a"], 2000);
        assert_eq!(l["b"], 1000);
        assert_eq!(l["c"], 50);
        assert_eq!(l["d"], 1000);
    }

    #[test]
    fn unmanaged_is_informational_up_to_the_threshold() {
        assert_eq!(unmanaged_status(0, 100), St::Ok);
        assert_eq!(unmanaged_status(100, 100), St::Ok);
        assert_eq!(unmanaged_status(101, 100), St::Warning);
    }

    #[test]
    fn system_and_mounted_indices_are_not_candidates() {
        assert!(ilm_candidate("logs-1"));
        assert!(ilm_candidate(".ds-logs-2026.01.01-000001"));
        assert!(!ilm_candidate(".kibana_1"));
        assert!(!ilm_candidate("partial-x"));
        assert!(!ilm_candidate("restored-x"));
    }

    #[test]
    fn data_stream_lifecycle_backing_indices_are_found() {
        let body = json!({"data_streams": [
            {"indices": [
                {"index_name": ".ds-a-1", "managed_by": "Data stream lifecycle"},
                {"index_name": ".ds-a-2", "managed_by": "Index Lifecycle Management"},
                {"index_name": ".ds-a-3", "managed_by": "Unmanaged"},
            ]},
            {"indices": [{"index_name": ".ds-b-1", "managed_by": "Data stream lifecycle"}]},
        ]});
        let set = dsl_managed(&body);
        assert!(set.contains(".ds-a-1") && set.contains(".ds-b-1"));
        assert_eq!(set.len(), 2);
        assert!(dsl_managed(&json!({})).is_empty());
    }

    // ---- dated data stream names

    const DAY: i64 = 86_400_000;
    const T0: i64 = 1_800_000_000_000;

    /// `n` daily data streams `base-2026.11.NN` with one backing index each (2 primaries, 1
    /// replica, 1000 bytes in all, 500 for the primaries), created `i + 0.5` days before `T0`.
    fn dated_fixture(
        base: &str,
        n: usize,
        lifecycle: serde_json::Value,
    ) -> (DataStreamTable, ClusterSnapshot) {
        let mut streams = Vec::new();
        let mut rows = Vec::new();
        for i in 0..n {
            let name = format!("{base}2026.11.{:02}", i + 1);
            let backing = format!(".ds-{name}-2026.11.{:02}-000001", i + 1);
            let mut s = json!({"name": name, "status": "GREEN", "generation": 1,
                "indices": [{"index_name": backing}]});
            if !lifecycle.is_null() {
                s["lifecycle"] = lifecycle.clone();
            }
            streams.push(s);
            rows.push(
                json!({"index": backing, "uuid": "u", "health": "green", "status": "open",
                "pri": "2", "rep": "1", "docs.count": "10", "store.size": "1000",
                "pri.store.size": "500",
                "creation.date": (T0 - (i as i64 * DAY) - DAY / 2).to_string()}),
            );
        }
        let table = crate::datastreams::parse_table(
            &serde_json::to_vec(&json!({ "data_streams": streams })).unwrap(),
            1,
        )
        .unwrap();
        let snap = ClusterSnapshot::from_bodies(
            &serde_json::to_vec(&rows).unwrap(),
            b"[]",
            b"[]",
            br#"{"cluster_name":"c","status":"green"}"#,
            false,
            2_000,
        )
        .unwrap();
        (table, snap)
    }

    fn dated_cfg(warning: u32, critical: u32) -> HealthCheckConfig {
        HealthCheckConfig {
            dated_ds_warning: warning,
            dated_ds_critical: critical,
            ..HealthCheckConfig::default()
        }
    }

    fn dated_run(
        table: &DataStreamTable,
        snap: &ClusterSnapshot,
        cfg: &HealthCheckConfig,
    ) -> HealthCheckItem {
        let members = dated_members(snap, table, None);
        let groups = datedstreams::analyze(&members, T0);
        dated_item(&groups, table.len(), cfg)
    }

    #[test]
    fn dated_members_sum_the_backing_indices_exactly() {
        let (table, snap) = dated_fixture("logs-d-", 6, json!(null));
        let members = dated_members(&snap, &table, None);
        assert_eq!(members.len(), 6);
        for m in &members {
            assert_eq!((m.shards, m.primary_shards), (4, 2));
            assert_eq!((m.store, m.primary_store), (1000, 500));
            assert_eq!(m.missing_backing, 0);
            assert_eq!(m.first_backing_generation, Some(1));
        }
        let groups = datedstreams::analyze(&members, T0);
        assert_eq!(groups.len(), 1);
        assert_eq!((groups[0].shards, groups[0].store), (24, 6000));
        assert_eq!(groups[0].first_created, T0 - 5 * DAY - DAY / 2);
    }

    #[test]
    fn dated_status_follows_the_thresholds() {
        for (n, want) in [
            (4, St::Ok),
            (5, St::Warning),
            (19, St::Warning),
            (20, St::Critical),
            (25, St::Critical),
        ] {
            let (table, snap) = dated_fixture("logs-d-", n, json!(null));
            let it = dated_run(&table, &snap, &dated_cfg(5, 20));
            assert_eq!(it.status, want, "{n} streams");
            assert_eq!(it.detail.is_some(), want != St::Ok);
        }
        // The thresholds are the configured ones.
        let (table, snap) = dated_fixture("logs-d-", 3, json!(null));
        assert_eq!(
            dated_run(&table, &snap, &dated_cfg(2, 3)).status,
            St::Critical
        );
        assert_eq!(
            dated_run(&table, &snap, &dated_cfg(2, 4)).status,
            St::Warning
        );
    }

    /// The members of `n` streams `base-...`, all `shift_days` older than the fixture makes them.
    fn dated_members_shifted(base: &str, n: usize, shift_days: i64) -> Vec<Member> {
        let (table, snap) = dated_fixture(base, n, json!(null));
        let mut members = dated_members(&snap, &table, None);
        for m in &mut members {
            m.first_backing_created = m.first_backing_created.map(|c| c - shift_days * DAY);
        }
        members
    }

    fn dated_run_members(members: &[Member], cfg: &HealthCheckConfig) -> HealthCheckItem {
        let groups = datedstreams::analyze(members, T0);
        dated_item(&groups, members.len(), cfg)
    }

    #[test]
    fn dated_inactive_groups_never_set_the_severity() {
        let old = dated_members_shifted("logs-old-", 25, 60);
        let it = dated_run_members(&old, &dated_cfg(5, 20));
        assert_eq!(it.status, St::Ok);
        assert!(
            it.summary.contains("25 old streams to clean up"),
            "{}",
            it.summary
        );
        assert!(it.summary.contains("still growing"), "{}", it.summary);
        assert!(it.detail.is_some(), "the old group is still listed");

        let mut both = dated_members_shifted("logs-new-", 6, 0);
        both.extend(old);
        let it = dated_run_members(&both, &dated_cfg(5, 20));
        assert_eq!(
            it.status,
            St::Warning,
            "the 25 old streams do not make it critical"
        );
        assert!(
            it.summary
                .contains("1 group of data streams that are still growing")
        );
        assert!(it.summary.contains("25 old streams to clean up in 1 group"));
        let d = it.detail.unwrap();
        assert_eq!(d.rows[0][0], "logs-new-<date>", "growing groups come first");
        assert_eq!(d.rows[1][0], "logs-old-<date>");
    }

    #[test]
    fn dated_ignored_prefixes_are_not_reported() {
        let mut members = dated_members_shifted("logs-legacy-", 25, 0);
        members.extend(dated_members_shifted("logs-keep-", 6, 0));
        let mut cfg = dated_cfg(5, 20);
        assert_eq!(dated_run_members(&members, &cfg).status, St::Critical);
        cfg.dated_ds_ignore = vec!["logs-legacy-".to_owned()];
        let it = dated_run_members(&members, &cfg);
        assert_eq!(it.status, St::Warning);
        let d = it.detail.unwrap();
        assert_eq!(d.rows.len(), 1);
        assert_eq!(d.rows[0][0], "logs-keep-<date>");
        cfg.dated_ds_ignore.push("logs-".to_owned());
        assert_eq!(dated_run_members(&members, &cfg).status, St::Ok);
    }

    #[test]
    fn dated_page_filters_pages_sorts_and_ignores() {
        let mut members = dated_members_shifted("a-grow-", 6, 0);
        members.extend(dated_members_shifted("b-grow-", 3, 0));
        members.extend(dated_members_shifted("c-quiet-", 8, 15));
        members.extend(dated_members_shifted("d-gone-", 9, 90));
        let groups = datedstreams::analyze(&members, T0);
        let q = ap_api::DatedStreamsQuery::default();
        let page = dated_page_of(groups.clone(), &[], &q, 7);
        assert_eq!(page.taken_at, 7);
        assert_eq!(
            (page.matched, page.active, page.inactive, page.ignored),
            (4, 2, 2, 0)
        );
        let order: Vec<&str> = page.groups.iter().map(|g| g.base.as_str()).collect();
        assert_eq!(order, ["b-grow-", "a-grow-", "d-gone-", "c-quiet-"]);
        assert!(page.names.is_none());
        assert!(page.groups[0].active && !page.groups[0].resolved);
        assert!(page.groups[2].resolved && !page.groups[2].active);
        assert!(!page.groups[3].resolved && !page.groups[3].active);

        let q = ap_api::DatedStreamsQuery {
            only_active: Some(true),
            names: Some(true),
            limit: Some(1),
            ..Default::default()
        };
        let page = dated_page_of(groups.clone(), &[], &q, 0);
        assert_eq!((page.matched, page.groups.len()), (2, 1));
        assert_eq!(
            page.names.as_deref(),
            Some(&["b-grow-*".to_owned(), "a-grow-*".to_owned()][..])
        );

        let q = ap_api::DatedStreamsQuery {
            hide_resolved: Some(true),
            offset: Some(2),
            ..Default::default()
        };
        let page = dated_page_of(groups.clone(), &[], &q, 0);
        assert_eq!((page.matched, page.offset), (3, 2));
        assert_eq!(page.groups.len(), 1);
        assert_eq!(page.groups[0].base, "c-quiet-");

        let q = ap_api::DatedStreamsQuery {
            sort: Some("members".to_owned()),
            dir: Some("desc".to_owned()),
            ..Default::default()
        };
        let page = dated_page_of(groups.clone(), &["b-".to_owned()], &q, 0);
        assert_eq!((page.matched, page.ignored, page.active), (3, 1, 1));
        let order: Vec<&str> = page.groups.iter().map(|g| g.base.as_str()).collect();
        assert_eq!(order, ["d-gone-", "c-quiet-", "a-grow-"]);
    }

    #[test]
    fn dated_table_has_one_cell_and_one_tip_per_column_and_row() {
        let (table, snap) = dated_fixture(
            "logs-d-",
            12,
            json!({"enabled": true, "data_retention": "30d"}),
        );
        let it = dated_run(&table, &snap, &dated_cfg(5, 20));
        let d = it.detail.unwrap();
        assert_eq!(d.rows.len(), 1);
        assert_eq!(d.rows[0].len(), d.columns.len());
        assert_eq!(d.tips.as_ref().map(Vec::len), Some(1));
        let row = &d.rows[0];
        assert_eq!(row[0], "logs-d-<date>");
        assert_eq!(row[1], "12");
        assert_eq!(row[3], "48 (24 primary)");
        assert!(row[4].starts_with("11.7 KB"), "{}", row[4]);
        // 7 in the last 7 days; 12 streams a day apart; the forecast is labeled and uses 30 days.
        assert!(row[2].starts_with("7 (1.00/day over 7 d)"), "{}", row[2]);
        assert!(
            row[5].starts_with("forecast: grows without limit, +30 streams per 30 days"),
            "{}",
            row[5]
        );
        // The oldest stream is the one with the highest day number in this fixture.
        assert_eq!(row[6], "logs-d-2026.11.12");
        assert_eq!(row[7], "logs-d-2026.11.01");
        let tip = &d.tips.unwrap()[0];
        assert!(tip.contains("not a measurement") && tip.contains("data stream lifecycle"));
        assert!(tip.contains("never the write index and never the stream"));
        assert!(tip.contains("Part 1, what stays") && tip.contains("Part 2, what leaves again"));
        assert_eq!(it.link.unwrap().tab, "datastreams");
        assert!(it.summary.contains("logs-d-<date>"));
    }

    #[test]
    fn dated_forecast_without_retention_and_with_little_history() {
        let (table, snap) = dated_fixture("logs-d-", 8, json!(null));
        let d = dated_run(&table, &snap, &dated_cfg(5, 20)).detail.unwrap();
        assert!(d.rows[0][5].starts_with("forecast: +"), "{}", d.rows[0][5]);
        assert!(d.rows[0][5].contains("no deletion"));
        let (table, snap) = dated_fixture("logs-d-", 2, json!(null));
        let d = dated_run(&table, &snap, &dated_cfg(2, 20)).detail.unwrap();
        assert_eq!(d.rows[0][5], "not enough history");
    }

    #[test]
    fn dated_names_outside_a_group_and_system_streams_are_left_alone() {
        let body = json!({"data_streams": [
            {"name": "plain", "indices": []},
            {"name": "logs-2026-prod", "indices": []},
            {"name": ".sys-2026.11.01", "system": true, "indices": []},
            {"name": "ok-2026.11.01", "indices": []},
        ]});
        let table =
            crate::datastreams::parse_table(&serde_json::to_vec(&body).unwrap(), 1).unwrap();
        let snap = ClusterSnapshot::from_bodies(
            b"[]",
            b"[]",
            b"[]",
            br#"{"cluster_name":"c","status":"green"}"#,
            false,
            2_000,
        )
        .unwrap();
        let members = dated_members(&snap, &table, None);
        assert_eq!(
            members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            ["ok-2026.11.01"]
        );
        let it = dated_run(&table, &snap, &dated_cfg(5, 20));
        assert_eq!(it.status, St::Ok);
        assert!(it.detail.is_none());
    }

    #[test]
    fn dated_retention_comes_from_the_lifecycle_or_the_ilm_delete_age() {
        let body = json!({"data_streams": [
            {"name": "a-2026.11.01", "lifecycle": {"enabled": true, "data_retention": "7d"}, "indices": []},
            {"name": "b-2026.11.01", "lifecycle": {"enabled": true}, "indices": []},
            {"name": "c-2026.11.01", "ilm_policy": "p30", "indices": []},
            {"name": "d-2026.11.01", "ilm_policy": "keep", "indices": []},
            {"name": "e-2026.11.01", "ilm_policy": "gone", "indices": []},
            {"name": "f-2026.11.01", "indices": []},
        ]});
        let table =
            crate::datastreams::parse_table(&serde_json::to_vec(&body).unwrap(), 1).unwrap();
        let ages: HashMap<&str, Option<i64>> =
            HashMap::from([("p30", Some(30 * DAY)), ("keep", None)]);
        let facts = table.streams_matching(|_| true);
        let of = |ages: Option<&HashMap<&str, Option<i64>>>| -> Vec<Retention> {
            facts.iter().map(|s| stream_retention(s, ages)).collect()
        };
        assert_eq!(
            of(Some(&ages)),
            [
                Retention::After(7 * DAY, Source::Lifecycle),
                Retention::Forever,
                Retention::After(30 * DAY, Source::Ilm),
                Retention::Forever,
                Retention::Unknown,
                Retention::Forever,
            ]
        );
        // Policies that could not be read make the ILM streams unknown, not forever.
        assert_eq!(of(None)[2], Retention::Unknown);
        assert_eq!(of(None)[0], Retention::After(7 * DAY, Source::Lifecycle));
    }

    #[test]
    fn deprecations_count_critical_and_warning_entries() {
        let body = json!({
            "cluster_settings": [{"level": "warning", "message": "c1"}],
            "node_settings": [{"level": "critical", "message": "n1"}, {"level": "info", "message": "skip"}],
            "index_settings": {
                "b": [{"level": "critical", "message": "b1"}, {"level": "none", "message": "skip"}],
                "a": [{"level": "warning", "message": "a1"}],
            },
            "data_streams": {"x": [{"level": "critical", "message": "not counted"}]},
        });
        let s = summarize_deprecations(&body);
        assert_eq!((s.critical, s.warnings), (2, 2));
        let levels: Vec<&str> = s.rows.iter().map(|r| r[2].as_str()).collect();
        assert_eq!(levels, ["critical", "critical", "warning", "warning"]);
        assert_eq!(s.rows[1][0], "index");
        assert_eq!(s.rows[1][1], "b");
        assert_eq!(
            summarize_deprecations(&json!({})),
            DeprecationSummary::default()
        );
    }

    #[test]
    fn deprecation_rows_are_bounded() {
        let many: Vec<Value> = (0..40)
            .map(|i| json!({"level": "critical", "message": format!("m{i}")}))
            .collect();
        let s = summarize_deprecations(&json!({"node_settings": many}));
        assert_eq!(s.critical, 40);
        assert_eq!(s.rows.len(), DETAIL_ROWS);
    }

    #[test]
    fn disabled_ids_are_listed_in_the_order_of_the_known_ids() {
        let cfg = vec![
            "license".to_owned(),
            "tiny_shards".to_owned(),
            "license".to_owned(),
        ];
        assert_eq!(disabled_ids(&cfg), ["tiny_shards", "license"]);
        assert!(disabled_ids(&[]).is_empty());
    }

    #[test]
    fn index_names_are_escaped_in_the_path() {
        assert_eq!(names_path(&["a", ".ds-b", "c d"]), "a,.ds-b,c%20d");
    }
}
