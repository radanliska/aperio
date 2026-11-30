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
    HealthCheckCounts, HealthCheckDetail, HealthCheckItem, HealthCheckLink, HealthCheckResponse,
    HealthCheckStatus as St, NodeRow, Watermarks,
};
use ap_config::HealthCheckConfig;
use serde_json::Value;

use crate::client::{BasicAuth, EsClient};
use crate::error::EsError;
use crate::opsinsight::{OpsInsightCache, run_build};
use crate::relocating::RelocationCache;
use crate::snapshot::{ClusterSnapshot, now_ms};
use crate::tables::{HEALTH_NONE, Health, NONE_ID, NULL_U64, ShardState, role};
use crate::ttlcache::TtlCache;
use crate::watermarks::marks_for;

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
    pub config: &'a HealthCheckConfig,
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

/// The check could not run: refused, or failed.
fn not_checked(id: &str, title: &str, what: &str, error: &EsError) -> HealthCheckItem {
    let (summary, note) = match error {
        EsError::Forbidden(_) | EsError::Unauthorized(_) => {
            (format!("No privilege to read {what}."), None)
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
    mk(
        id,
        title,
        St::NotChecked,
        format!("No privilege to read {what}."),
    )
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

async fn execute(inp: &Inputs<'_>) -> HealthCheckResponse {
    let unassigned = inp.snapshot.shards.counts.unassigned;
    let (snapshot_items, explain, pending, rejections, pressure, node_stats) = tokio::join!(
        snapshot_checks(inp),
        async {
            if unassigned > 0 {
                Some(fetch_explain(inp.client, inp.auth).await)
            } else {
                None
            }
        },
        check_pending(inp),
        check_rejections(inp),
        check_pressure(inp),
        check_node_stats(inp),
    );
    let (read_only, settings, ilm, slm, license) = tokio::join!(
        check_read_only(inp),
        check_settings(inp),
        check_ilm(inp),
        check_slm(inp),
        check_license(inp),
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
                        "The allocation explanation needs the monitor privilege.".to_owned()
                    }
                    _ => "The allocation explanation could not be read.".to_owned(),
                });
            }
        }
    }
    checks.push(pending);
    checks.push(rejections);
    checks.push(pressure);
    checks.extend(node_stats);
    checks.push(read_only);
    checks.push(settings);
    checks.push(ilm);
    checks.push(slm);
    checks.push(license);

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
    HealthCheckResponse {
        taken_at: now_ms(),
        counts,
        checks,
    }
}

/// The checks that read only the snapshot (and the watermarks, one cached call).
async fn snapshot_checks(inp: &Inputs<'_>) -> Vec<HealthCheckItem> {
    let marks = inp
        .relocation
        .watermarks(inp.client, inp.auth, inp.cluster, inp.user_key)
        .await;
    let snap = Arc::clone(&inp.snapshot);
    let cfg = inp.config.clone();
    run_build(move || snapshot_items(&snap, &cfg, &marks))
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
    marks: &Watermarks,
) -> Vec<HealthCheckItem> {
    let mut out = vec![check_cluster_status(snap), check_unassigned(snap)];
    out.push(check_disk(snap, marks));
    out.push(check_shards_per_node(snap, cfg));
    out.push(check_shards_per_heap(snap, cfg));
    out.push(check_tiny_shards(snap, cfg));
    out.push(check_huge_shards(snap, cfg));
    out.push(check_zero_replicas(snap));
    out.push(check_heap(snap, cfg));
    out.push(check_cpu(snap, cfg));
    out.push(check_masters(snap));
    out.push(check_versions(snap));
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
