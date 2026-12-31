//! The Relocating tab (`docs/ARCHITECTURE.md` 5.16): active shard moves from
//! `_cat/recovery?active_only=true`, the master's planned moves from the **internal, unsupported**
//! `GET _internal/desired_balance`, the throttling settings that explain "why is nothing moving",
//! and a bounded digest of `_cluster/allocation/explain`.
//!
//! Everything here is read-only. The three bulk sources are cached per (cluster, user) for a few
//! seconds with single-flight ([`RelocationCache`]); big bodies are decompressed and parsed on the
//! blocking pool, and the desired balance (one entry per shard of the cluster) is parsed as a
//! stream that keeps only the moves.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ap_api::{
    ExplainDecider, ExplainFact, ExplainNode, ExplainNodeGroup, ExplainResponse, PlannedMove,
    PlannedQuery, PlannedResponse, PlannedSourceNode, PlannedStats, PlannedTargetNode,
    RelocationNode, RelocationQuery, RelocationRow, RelocationSetting, RelocationSettings,
    RelocationSummary, RelocationsResponse,
};
use bytes::Bytes;
use serde::Deserialize;
use serde::de::{
    DeserializeSeed, Deserializer, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use serde_json::{Value, json};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::validate_index_name;
use crate::error::EsError;
use crate::query::{MAX_LIMIT, QueryError};
use crate::snapshot::{ClusterSnapshot, now_ms};
use crate::tables::{NONE_ID, NULL_U64, ShardState};
use crate::ttlcache::TtlCache;

/// Active recoveries kept; more are dropped and the answer says `truncated`.
pub const MAX_ACTIVE_ROWS: usize = 20_000;
/// Planned moves kept; more are counted (`total_moves`) and the answer says `truncated`.
pub const MAX_PLANNED_MOVES: usize = 5_000;
/// Nodes listed in the per-node strip.
pub const MAX_NODES: usize = 100;
/// Target nodes listed in the planned summary (the rest is only counted).
pub const MAX_TARGET_NODES: usize = 100;
/// Source nodes listed in the planned summary (the rest is only counted). Generous because the
/// time estimate takes the maximum over them; a 200-node cluster fits.
pub const MAX_SOURCE_NODES: usize = 300;
/// Rows per page when the client does not say.
pub const DEFAULT_PAGE: u32 = 100;
/// Candidate nodes kept in an explain digest.
const MAX_EXPLAIN_NODES: usize = 50;
/// Deciders kept per node or fact in an explain digest.
const MAX_EXPLAIN_DECIDERS: usize = 20;
/// Node groups kept in an explain digest (nodes with the same verdict and deciders are one group).
const MAX_EXPLAIN_GROUPS: usize = 12;
/// Names listed per node group.
const MAX_GROUP_NAMES: usize = 8;
/// Longest explanation text kept in an explain digest.
const MAX_EXPLAIN_TEXT: usize = 500;
/// Bodies at or below this size are parsed inline.
const INLINE_PARSE_LIMIT: usize = 64 * 1024;

/// Lifetimes of the cached sources.
pub const ACTIVE_TTL: Duration = Duration::from_secs(2);
pub const PLANNED_TTL: Duration = Duration::from_secs(5);
pub const SETTINGS_TTL: Duration = Duration::from_secs(15);
/// The disk watermarks change rarely; one read per minute per user is plenty.
pub const WATERMARKS_TTL: Duration = Duration::from_secs(60);

const ACTIVE_PATH: &str = "/_cat/recovery?active_only=true&format=json&bytes=b&time=ms&h=index,shard,type,stage,source_node,target_node,bytes_percent,bytes_recovered,bytes,files_percent,files_recovered,files,translog_ops_percent,time";

/// `filter_path` of the desired balance: everything this module reads and nothing else (the
/// full answer repeats forecasts, tiers, and per-node disk figures for every shard; verified on
/// ES 8.19 and 9.3 that the filter is honored and cuts the body by about two thirds).
const PLANNED_PATH: &str = "/_internal/desired_balance?filter_path=stats,cluster_info.nodes.*.node_name,routing_table.*.*.current.state,routing_table.*.*.current.primary,routing_table.*.*.current.node,routing_table.*.*.current.relocating_node,routing_table.*.*.desired.node_ids";

/// The settings shown in the context strip, in display order.
pub const SETTING_KEYS: &[&str] = &[
    "cluster.routing.allocation.node_concurrent_recoveries",
    "cluster.routing.allocation.node_concurrent_incoming_recoveries",
    "cluster.routing.allocation.node_concurrent_outgoing_recoveries",
    "cluster.routing.allocation.cluster_concurrent_rebalance",
    "cluster.routing.rebalance.enable",
    "cluster.routing.allocation.enable",
    "indices.recovery.max_bytes_per_sec",
    "indices.recovery.max_concurrent_operations",
];

const SETTINGS_PATH: &str = "/_cluster/settings?include_defaults=true&filter_path=*.cluster.routing.allocation.node_concurrent_recoveries,*.cluster.routing.allocation.node_concurrent_incoming_recoveries,*.cluster.routing.allocation.node_concurrent_outgoing_recoveries,*.cluster.routing.allocation.cluster_concurrent_rebalance,*.cluster.routing.allocation.enable,*.cluster.routing.rebalance.enable,*.indices.recovery.max_bytes_per_sec,*.indices.recovery.max_concurrent_operations";

// ---------------------------------------------------------------- query parsing

/// A glob (`*`) over a whole field or a case-insensitive substring.
#[derive(Debug, Clone)]
pub(crate) enum Matcher {
    Any,
    Substring(String),
    Glob(Vec<String>, bool, bool),
}

impl Matcher {
    pub(crate) fn new(q: Option<&str>) -> Result<Self, QueryError> {
        let q = q.map(str::trim).unwrap_or("");
        if q.is_empty() {
            return Ok(Self::Any);
        }
        if q.bytes().any(|b| b.is_ascii_control()) {
            return Err(QueryError::BadRequest(
                "q must not contain control characters".to_owned(),
            ));
        }
        let q = q.to_lowercase();
        if !q.contains('*') {
            return Ok(Self::Substring(q));
        }
        let parts: Vec<String> = q
            .split('*')
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        if parts.is_empty() {
            return Ok(Self::Any);
        }
        Ok(Self::Glob(parts, !q.starts_with('*'), !q.ends_with('*')))
    }

    pub(crate) fn matches(&self, field: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Substring(s) => field.to_lowercase().contains(s.as_str()),
            Self::Glob(parts, anchored_start, anchored_end) => {
                let f = field.to_lowercase();
                let mut rest = f.as_str();
                let last = parts.len() - 1;
                for (i, p) in parts.iter().enumerate() {
                    if i == 0 && *anchored_start {
                        if !rest.starts_with(p.as_str()) {
                            return false;
                        }
                        rest = &rest[p.len()..];
                    } else if i == last && *anchored_end {
                        return rest.len() >= p.len() && rest.ends_with(p.as_str());
                    } else {
                        match rest.find(p.as_str()) {
                            Some(at) => rest = &rest[at + p.len()..],
                            None => return false,
                        }
                    }
                }
                true
            }
        }
    }

    pub(crate) fn is_any(&self) -> bool {
        matches!(self, Self::Any)
    }
}

/// A validated window request.
#[derive(Debug, Clone)]
pub struct Page {
    offset: usize,
    limit: usize,
    desc: bool,
    /// The free-text filter: every word has to match a column of the row.
    terms: crate::search::Terms,
}

impl Page {
    fn new(
        offset: Option<u32>,
        limit: Option<u32>,
        dir: Option<&str>,
        q: Option<&str>,
    ) -> Result<Self, QueryError> {
        let desc = match dir {
            None | Some("asc") => false,
            Some("desc") => true,
            Some(other) => {
                return Err(QueryError::BadRequest(format!(
                    "unknown dir {other:?}: use asc or desc"
                )));
            }
        };
        let limit = limit.unwrap_or(DEFAULT_PAGE).min(MAX_LIMIT);
        if limit == 0 {
            return Err(QueryError::BadRequest(
                "limit must be at least 1".to_owned(),
            ));
        }
        Ok(Self {
            offset: offset.unwrap_or(0) as usize,
            limit: limit as usize,
            desc,
            terms: {
                // Validates the text (no control characters).
                Matcher::new(q)?;
                crate::search::Terms::new(q)
            },
        })
    }
}

/// Sort keys of the active moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveSort {
    Index,
    Shard,
    Reason,
    Type,
    Stage,
    Source,
    Target,
    Progress,
    Bytes,
    Files,
    Time,
    /// Estimated time left, as the screen shows it (`remaining_ms`).
    Eta,
}

/// Recoveries younger than this have no estimate (the same limit as the screen).
const MIN_ESTIMATE_AGE_MS: u64 = 5_000;

/// Estimated time left of a recovery from the share copied so far; `None` when it is too young,
/// has copied nothing, or the figures are unknown, zero when it has copied everything.
fn remaining_ms(done: Option<u64>, total: Option<u64>, elapsed: Option<u64>) -> Option<f64> {
    let (done, total, elapsed) = (done?, total?, elapsed?);
    if total == 0 || done == 0 || elapsed < MIN_ESTIMATE_AGE_MS {
        return None;
    }
    let p = (done as f64 / total as f64).min(1.0);
    if p >= 1.0 {
        return Some(0.0);
    }
    Some(elapsed as f64 * (1.0 - p) / p)
}

/// A validated active-moves request.
#[derive(Debug, Clone)]
pub struct ActiveQuery {
    page: Page,
    sort: ActiveSort,
}

impl ActiveQuery {
    pub fn parse(q: &RelocationQuery) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref() {
            None | Some("index") => ActiveSort::Index,
            Some("shard") => ActiveSort::Shard,
            Some("reason") => ActiveSort::Reason,
            Some("type") => ActiveSort::Type,
            Some("stage") => ActiveSort::Stage,
            Some("source") => ActiveSort::Source,
            Some("target") => ActiveSort::Target,
            Some("progress") => ActiveSort::Progress,
            Some("bytes") => ActiveSort::Bytes,
            Some("files") => ActiveSort::Files,
            Some("time") => ActiveSort::Time,
            Some("eta") => ActiveSort::Eta,
            Some(other) => {
                return Err(QueryError::BadRequest(format!(
                    "unknown sort field {other:?}: use index, shard, reason, type, stage, source, target, progress, bytes, files, time, or eta"
                )));
            }
        };
        Ok(Self {
            page: Page::new(q.offset, q.limit, q.dir.as_deref(), q.q.as_deref())?,
            sort,
        })
    }
}

/// Sort keys of the planned moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlannedSort {
    Index,
    Shard,
    From,
    To,
    Bytes,
}

/// A validated planned-moves request.
#[derive(Debug, Clone)]
pub struct PlannedWindowQuery {
    page: Page,
    sort: PlannedSort,
}

impl PlannedWindowQuery {
    pub fn parse(q: &PlannedQuery) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref() {
            None | Some("index") => PlannedSort::Index,
            Some("shard") => PlannedSort::Shard,
            Some("from") => PlannedSort::From,
            Some("to") => PlannedSort::To,
            Some("bytes") => PlannedSort::Bytes,
            Some(other) => {
                return Err(QueryError::BadRequest(format!(
                    "unknown sort field {other:?}: use index, shard, from, to, or bytes"
                )));
            }
        };
        Ok(Self {
            page: Page::new(q.offset, q.limit, q.dir.as_deref(), q.q.as_deref())?,
            sort,
        })
    }
}

pub(crate) fn cmp_opt<T: PartialOrd>(a: Option<T>, b: Option<T>, desc: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a, b) {
        (Some(a), Some(b)) => {
            let o = a.partial_cmp(&b).unwrap_or(Equal);
            if desc { o.reverse() } else { o }
        }
        // Missing values sort last in both directions.
        (Some(_), None) => Less,
        (None, Some(_)) => Greater,
        (None, None) => Equal,
    }
}

pub(crate) fn cmp_text(a: &str, b: &str, desc: bool) -> std::cmp::Ordering {
    let o = a.to_lowercase().cmp(&b.to_lowercase());
    if desc { o.reverse() } else { o }
}

// ---------------------------------------------------------------- active moves

/// One row of `_cat/recovery`, before the reason is known.
#[derive(Debug, Clone, PartialEq)]
pub struct RawMove {
    pub index: String,
    pub shard: u32,
    pub recovery_type: String,
    pub stage: String,
    pub source: Option<String>,
    pub target: Option<String>,
    pub bytes_percent: Option<f64>,
    pub bytes_recovered: Option<u64>,
    pub bytes_to_copy: Option<u64>,
    pub files_percent: Option<f64>,
    pub files_recovered: Option<u64>,
    pub files_to_copy: Option<u64>,
    pub translog_percent: Option<f64>,
    pub time_ms: Option<u64>,
}

/// The cached active-recovery table.
#[derive(Debug, Clone)]
pub struct ActiveRaw {
    pub taken_at: i64,
    pub rows: Vec<RawMove>,
    pub truncated: bool,
}

#[derive(Deserialize)]
struct Cells {
    index: Option<String>,
    shard: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    stage: Option<String>,
    source_node: Option<String>,
    target_node: Option<String>,
    bytes_percent: Option<String>,
    bytes_recovered: Option<String>,
    bytes: Option<String>,
    files_percent: Option<String>,
    files_recovered: Option<String>,
    files: Option<String>,
    translog_ops_percent: Option<String>,
    time: Option<String>,
}

fn present(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.is_empty() && v != "-" && v != "n/a")
}

fn parse_u64(s: &Option<String>) -> Option<u64> {
    let s = s.as_deref()?.trim();
    s.parse::<u64>().ok().or_else(|| {
        s.parse::<f64>()
            .ok()
            .filter(|f| *f >= 0.0)
            .map(|f| f as u64)
    })
}

fn parse_percent(s: &Option<String>) -> Option<f64> {
    let s = s.as_deref()?.trim().trim_end_matches('%');
    s.parse::<f64>().ok().filter(|f| f.is_finite())
}

/// `76`, `1.2s`, `350ms`, `2m`, `1.5h`, `3d`, `500micros` to milliseconds.
fn parse_duration_ms(s: &Option<String>) -> Option<u64> {
    let s = s.as_deref()?.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().ok()?;
    let factor = match unit {
        "" | "ms" => 1.0,
        "s" => 1_000.0,
        "m" => 60_000.0,
        "h" => 3_600_000.0,
        "d" => 86_400_000.0,
        "micros" | "us" | "µs" => 0.001,
        "nanos" | "ns" => 0.000_001,
        _ => return None,
    };
    Some((n * factor).round() as u64)
}

impl From<Cells> for RawMove {
    fn from(c: Cells) -> Self {
        Self {
            shard: c.shard.as_deref().and_then(|s| s.parse().ok()).unwrap_or(0),
            index: c.index.unwrap_or_default(),
            recovery_type: c.kind.unwrap_or_default(),
            stage: c.stage.unwrap_or_default(),
            source: present(c.source_node),
            target: present(c.target_node),
            bytes_percent: parse_percent(&c.bytes_percent),
            bytes_recovered: parse_u64(&c.bytes_recovered),
            bytes_to_copy: parse_u64(&c.bytes),
            files_percent: parse_percent(&c.files_percent),
            files_recovered: parse_u64(&c.files_recovered),
            files_to_copy: parse_u64(&c.files),
            translog_percent: parse_percent(&c.translog_ops_percent),
            time_ms: parse_duration_ms(&c.time),
        }
    }
}

struct RowsVisitor<'a> {
    rows: &'a mut Vec<RawMove>,
    truncated: &'a mut bool,
}

impl<'de> Visitor<'de> for RowsVisitor<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of recovery rows")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while self.rows.len() < MAX_ACTIVE_ROWS {
            match seq.next_element::<Cells>()? {
                Some(cells) => self.rows.push(cells.into()),
                None => return Ok(()),
            }
        }
        // Past the cap: skip the rest without building it.
        while seq.next_element::<IgnoredAny>()?.is_some() {
            *self.truncated = true;
        }
        Ok(())
    }
}

/// Parses `_cat/recovery?format=json`. CPU-bound: call from the blocking pool for big bodies.
pub fn parse_active(body: &[u8], taken_at: i64) -> Result<ActiveRaw, EsError> {
    let mut rows = Vec::new();
    let mut truncated = false;
    let mut de = serde_json::Deserializer::from_slice(body);
    de.deserialize_seq(RowsVisitor {
        rows: &mut rows,
        truncated: &mut truncated,
    })
    .and_then(|()| de.end())
    .map_err(|e| EsError::Invalid(format!("cannot parse _cat/recovery response: {e}")))?;
    Ok(ActiveRaw {
        taken_at,
        rows,
        truncated,
    })
}

/// A relocation the cluster snapshot knows: whether the moving copy is a primary and the node it
/// leaves (the node that holds the copy while it is RELOCATING).
pub type Moving = (bool, Option<String>);

/// Relocations the cluster snapshot knows, by `(index, shard, target node name)`.
pub type RelocSet = HashMap<(String, u32, String), Moving>;

/// The relocating shards of a snapshot, for telling relocations from other peer recoveries.
pub fn relocation_set(s: &ClusterSnapshot) -> RelocSet {
    let sh = &s.shards;
    sh.relocating_to
        .iter()
        .filter_map(|&(row, node)| {
            let row = row as usize;
            let index = *sh.index.get(row)?;
            if index == NONE_ID || node == NONE_ID {
                return None;
            }
            Some((
                (
                    s.indices.name(index as usize).to_owned(),
                    u32::from(*sh.shard.get(row)?),
                    s.nodes.name(node as usize).to_owned(),
                ),
                (
                    sh.is_primary(row),
                    sh.node
                        .get(row)
                        .filter(|&&n| n != NONE_ID)
                        .map(|&n| s.nodes.name(n as usize).to_owned()),
                ),
            ))
        })
        .collect()
}

/// Why a recovery runs, from its ES type and the known relocations.
pub fn classify(m: &RawMove, relocations: &RelocSet) -> &'static str {
    match m.recovery_type.as_str() {
        "peer" => {
            let known = m
                .target
                .as_ref()
                .is_some_and(|t| relocations.contains_key(&(m.index.clone(), m.shard, t.clone())));
            if known {
                "relocation"
            } else {
                "replica_recovery"
            }
        }
        "existing_store" => "primary_recovery",
        "snapshot" => "snapshot_restore",
        "empty_store" => "new_shard",
        _ => "other",
    }
}

/// Whether the recovering copy is a primary, when that follows from what is known: a confirmed
/// relocation says so in the snapshot, a peer recovery that is no relocation builds a replica, a
/// recovery from the local store or of an empty shard is a primary. A restore can be either.
fn primary_of(m: &RawMove, reason: &str, relocations: &RelocSet) -> Option<bool> {
    match reason {
        "relocation" => m.target.as_ref().and_then(|t| {
            relocations
                .get(&(m.index.clone(), m.shard, t.clone()))
                .map(|v| v.0)
        }),
        "replica_recovery" => Some(false),
        "primary_recovery" | "new_shard" => Some(true),
        _ => None,
    }
}

/// The node a copy leaves. For a relocation that is the node the snapshot shows the copy on:
/// `_cat/recovery` names the node the data is read from, which for a relocating replica is the
/// primary's node (a different node, and in a zone-aware cluster usually the other zone).
fn source_of<'a>(m: &'a RawMove, reason: &str, relocations: &'a RelocSet) -> Option<&'a str> {
    if reason == "relocation"
        && let Some(from) = m.target.as_ref().and_then(|t| {
            relocations
                .get(&(m.index.clone(), m.shard, t.clone()))
                .and_then(|v| v.1.as_deref())
        })
    {
        return Some(from);
    }
    m.source.as_deref()
}

fn to_row(m: &RawMove, reason: &str, primary: Option<bool>, source: Option<&str>) -> RelocationRow {
    RelocationRow {
        primary,
        index: m.index.clone(),
        shard: m.shard,
        reason: reason.to_owned(),
        recovery_type: m.recovery_type.clone(),
        stage: m.stage.clone(),
        source_node: source.map(str::to_owned),
        target_node: m.target.clone(),
        bytes_percent: m.bytes_percent,
        bytes_recovered: m.bytes_recovered,
        bytes_to_copy: m.bytes_to_copy,
        files_percent: m.files_percent,
        files_recovered: m.files_recovered,
        files_to_copy: m.files_to_copy,
        translog_percent: m.translog_percent,
        time_ms: m.time_ms,
    }
}

/// Cuts the answer of `GET relocations` out of the cached table: classifies every row, sums the
/// totals and the per-node counts over all rows, then filters, sorts, and pages. CPU-bound (a few
/// ms for thousands of rows).
pub fn active_window(
    raw: &ActiveRaw,
    relocations: &RelocSet,
    q: &ActiveQuery,
) -> RelocationsResponse {
    let reasons: Vec<&'static str> = raw.rows.iter().map(|m| classify(m, relocations)).collect();
    let sources: Vec<Option<&str>> = raw
        .rows
        .iter()
        .zip(&reasons)
        .map(|(m, r)| source_of(m, r, relocations))
        .collect();
    let mut summary = RelocationSummary::default();
    let mut per_node: HashMap<&str, (u32, u32)> = HashMap::new();
    for ((m, reason), source) in raw.rows.iter().zip(&reasons).zip(&sources) {
        if *reason == "relocation" {
            summary.relocating += 1;
        } else {
            summary.other += 1;
        }
        summary.bytes_recovered += m.bytes_recovered.unwrap_or(0);
        summary.bytes_to_copy += m.bytes_to_copy.unwrap_or(0);
        if let Some(t) = &m.target {
            per_node.entry(t.as_str()).or_default().0 += 1;
        }
        if let Some(s) = source {
            per_node.entry(s).or_default().1 += 1;
        }
    }
    summary.bytes_remaining = summary
        .bytes_to_copy
        .saturating_sub(summary.bytes_recovered);
    let mut nodes: Vec<RelocationNode> = per_node
        .into_iter()
        .map(|(name, (incoming, outgoing))| RelocationNode {
            name: name.to_owned(),
            incoming,
            outgoing,
        })
        .collect();
    nodes.sort_by(|a, b| {
        (b.incoming + b.outgoing)
            .cmp(&(a.incoming + a.outgoing))
            .then_with(|| a.name.cmp(&b.name))
    });
    let nodes_total = clamp(nodes.len());
    nodes.truncate(MAX_NODES);

    let page = &q.page;
    let mut keep: Vec<u32> = (0..raw.rows.len() as u32)
        .filter(|&i| {
            if page.terms.is_any() {
                return true;
            }
            // The row as the screen shows it, plus the estimated time left.
            let (m, reason) = (&raw.rows[i as usize], reasons[i as usize]);
            let primary = primary_of(m, reason, relocations);
            let row = to_row(m, reason, primary, sources[i as usize]);
            let mut text = crate::search::values_lower(&row);
            if primary == Some(false) {
                text.push(crate::search::SEP);
                text.push_str("replica");
            }
            if let Some(ms) = remaining_ms(m.bytes_recovered, m.bytes_to_copy, m.time_ms) {
                text.push(crate::search::SEP);
                text.push_str(&crate::search::format_duration(ms));
            }
            page.terms.matches(&text)
        })
        .collect();
    let desc = page.desc;
    keep.sort_by(|&a, &b| {
        let (ma, mb) = (&raw.rows[a as usize], &raw.rows[b as usize]);
        let primary = match q.sort {
            ActiveSort::Index => cmp_text(&ma.index, &mb.index, desc),
            ActiveSort::Shard => cmp_opt(Some(ma.shard), Some(mb.shard), desc),
            ActiveSort::Reason => cmp_text(reasons[a as usize], reasons[b as usize], desc),
            ActiveSort::Type => cmp_text(&ma.recovery_type, &mb.recovery_type, desc),
            ActiveSort::Stage => cmp_text(&ma.stage, &mb.stage, desc),
            ActiveSort::Source => cmp_opt(
                sources[a as usize].map(str::to_lowercase),
                sources[b as usize].map(str::to_lowercase),
                desc,
            ),
            ActiveSort::Target => cmp_opt(
                ma.target.as_deref().map(str::to_lowercase),
                mb.target.as_deref().map(str::to_lowercase),
                desc,
            ),
            ActiveSort::Progress => cmp_opt(ma.bytes_percent, mb.bytes_percent, desc),
            ActiveSort::Bytes => cmp_opt(ma.bytes_to_copy, mb.bytes_to_copy, desc),
            ActiveSort::Files => cmp_opt(ma.files_percent, mb.files_percent, desc),
            ActiveSort::Time => cmp_opt(ma.time_ms, mb.time_ms, desc),
            ActiveSort::Eta => cmp_opt(
                remaining_ms(ma.bytes_recovered, ma.bytes_to_copy, ma.time_ms),
                remaining_ms(mb.bytes_recovered, mb.bytes_to_copy, mb.time_ms),
                desc,
            ),
        };
        // Stable and deterministic: index, shard, then the position in the ES answer.
        primary
            .then_with(|| cmp_text(&ma.index, &mb.index, false))
            .then_with(|| ma.shard.cmp(&mb.shard))
            .then_with(|| a.cmp(&b))
    });
    let matched = keep.len();
    let rows = keep
        .iter()
        .skip(page.offset)
        .take(page.limit)
        .map(|&i| {
            let (m, reason) = (&raw.rows[i as usize], reasons[i as usize]);
            to_row(
                m,
                reason,
                primary_of(m, reason, relocations),
                sources[i as usize],
            )
        })
        .collect();
    RelocationsResponse {
        version: u64::try_from(raw.taken_at).unwrap_or(0),
        taken_at: raw.taken_at,
        total: clamp(raw.rows.len()),
        matched: clamp(matched),
        offset: clamp(page.offset),
        truncated: raw.truncated,
        summary,
        nodes_total,
        nodes,
        rows,
    }
}

fn clamp(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Fetches and parses `_cat/recovery?active_only=true` (no caching).
pub async fn fetch_active(client: &EsClient, auth: &BasicAuth) -> Result<ActiveRaw, EsError> {
    let raw = client.get_raw(auth, ACTIVE_PATH).await?;
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || {
        let body = raw.decode(max)?;
        parse_active(&body, taken_at)
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "recovery parse task failed");
        EsError::Invalid("internal parse task failed".to_owned())
    })?
}

// ---------------------------------------------------------------- planned moves

/// A string that borrows from the input when it can and copies when it must (escapes).
struct CowStr<'a>(Cow<'a, str>);

impl<'de: 'a, 'a> serde::Deserialize<'de> for CowStr<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<'a>(std::marker::PhantomData<&'a ()>);
        impl<'de: 'a, 'a> Visitor<'de> for V<'a> {
            type Value = CowStr<'a>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string")
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                v: &'de str,
            ) -> Result<Self::Value, E> {
                Ok(CowStr(Cow::Borrowed(v)))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(CowStr(Cow::Owned(v.to_owned())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(CowStr(Cow::Owned(v)))
            }
        }
        d.deserialize_str(V(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
struct CurrentCopy<'a> {
    #[serde(borrow, default)]
    state: Option<CowStr<'a>>,
    #[serde(default)]
    primary: Option<bool>,
    #[serde(borrow, default)]
    node: Option<CowStr<'a>>,
    #[serde(borrow, default)]
    relocating_node: Option<CowStr<'a>>,
}

#[derive(Deserialize)]
struct DesiredShard<'a> {
    #[serde(borrow, default)]
    node_ids: Vec<CowStr<'a>>,
}

#[derive(Deserialize)]
struct ShardEntry<'a> {
    #[serde(borrow, default)]
    current: Vec<CurrentCopy<'a>>,
    #[serde(borrow, default)]
    desired: Option<DesiredShard<'a>>,
}

#[derive(Deserialize, Default)]
struct ClusterInfoRaw {
    #[serde(default)]
    nodes: HashMap<String, NodeInfoRaw>,
}

#[derive(Deserialize, Default)]
struct NodeInfoRaw {
    #[serde(default)]
    node_name: Option<String>,
}

/// A planned move with node ids, before they are mapped to names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdMove {
    pub index: String,
    pub shard: u32,
    pub primary: Option<bool>,
    pub from: Option<String>,
    pub to: Option<String>,
}

/// What the stream parse of the desired balance keeps.
#[derive(Debug, Default)]
pub struct Balance {
    pub stats: Option<PlannedStats>,
    pub moves: Vec<IdMove>,
    pub total_moves: u64,
    /// Shards examined.
    pub shards: u64,
    /// Node id to name, from `cluster_info.nodes`.
    pub names: HashMap<String, String>,
    pub has_routing_table: bool,
    /// EVERY planned move (also beyond the cap of `moves`, whose entries come first in the same
    /// order) in 16 bytes each, for the size estimate: the moves of a 50,000-index cluster stay a
    /// few MB. Strings are interned in `index_names` and `node_ids`.
    pub refs: Vec<MoveRef>,
    pub index_names: Vec<String>,
    pub node_ids: Vec<String>,
    node_ix: HashMap<String, u32>,
}

/// A planned move with interned strings (positions in [`Balance::index_names`] and
/// [`Balance::node_ids`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveRef {
    pub index: u32,
    pub shard: u32,
    pub from: u32,
    pub to: u32,
}

impl Balance {
    fn intern_node(&mut self, id: &str) -> u32 {
        if let Some(&ix) = self.node_ix.get(id) {
            return ix;
        }
        let ix = u32::try_from(self.node_ids.len()).unwrap_or(u32::MAX);
        self.node_ids.push(id.to_owned());
        self.node_ix.insert(id.to_owned(), ix);
        ix
    }
}

/// `(state, primary, node, relocating_node)` of one copy in the routing table.
type CopyView<'a> = (&'a str, Option<bool>, Option<&'a str>, Option<&'a str>);

/// The moves of one shard: the copies that are on a node the desired allocation does not list,
/// paired with desired nodes that hold no copy yet. A relocating copy counts as already on its
/// target (that move is running, it is not planned); unassigned copies are not moves. `current`
/// is `(state, primary, node, relocating_node)` per copy.
pub fn shard_moves<'a>(
    current: &[CopyView<'a>],
    desired: &[&'a str],
) -> Vec<(&'a str, &'a str, Option<bool>)> {
    // Where the copies effectively are (deduplicated: ES may list both ends of a relocation).
    let mut effective: Vec<(&str, Option<bool>)> = Vec::with_capacity(current.len());
    for &(state, primary, node, relocating) in current {
        let at = if state.eq_ignore_ascii_case("RELOCATING") {
            relocating.or(node)
        } else if state.eq_ignore_ascii_case("UNASSIGNED") {
            None
        } else {
            node
        };
        if let Some(at) = at
            && !effective.iter().any(|(n, _)| *n == at)
        {
            effective.push((at, primary));
        }
    }
    let leaving = effective.iter().filter(|(n, _)| !desired.contains(n));
    let mut arriving = desired
        .iter()
        .filter(|d| !effective.iter().any(|(n, _)| n == *d));
    let mut out = Vec::new();
    for &(from, primary) in leaving {
        let Some(&to) = arriving.next() else { break };
        out.push((from, to, primary));
    }
    out
}

struct TableSeed<'a>(&'a mut Balance);

impl<'de> DeserializeSeed<'de> for TableSeed<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for TableSeed<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the routing_table object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(index) = map.next_key::<CowStr>()? {
            map.next_value_seed(IndexSeed {
                balance: &mut *self.0,
                index: &index.0,
            })?;
        }
        Ok(())
    }
}

struct IndexSeed<'a, 'i> {
    balance: &'a mut Balance,
    index: &'i str,
}

impl<'de> DeserializeSeed<'de> for IndexSeed<'_, '_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for IndexSeed<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the shards of an index")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        // The interned position of this index, set at its first move.
        let mut index_ix: Option<u32> = None;
        while let Some(shard) = map.next_key::<CowStr>()? {
            let shard_no: u32 = shard
                .0
                .parse()
                .map_err(|_| A::Error::custom("a shard number is not a number"))?;
            let entry: ShardEntry = map.next_value()?;
            self.balance.shards += 1;
            let Some(desired) = entry.desired else {
                continue;
            };
            let current: Vec<CopyView> = entry
                .current
                .iter()
                .map(|c| {
                    (
                        c.state.as_ref().map_or("", |s| s.0.as_ref()),
                        c.primary,
                        c.node.as_ref().map(|n| n.0.as_ref()),
                        c.relocating_node.as_ref().map(|n| n.0.as_ref()),
                    )
                })
                .collect();
            let want: Vec<&str> = desired.node_ids.iter().map(|n| n.0.as_ref()).collect();
            for (from, to, primary) in shard_moves(&current, &want) {
                self.balance.total_moves += 1;
                let index = *index_ix.get_or_insert_with(|| {
                    self.balance.index_names.push(self.index.to_owned());
                    u32::try_from(self.balance.index_names.len() - 1).unwrap_or(u32::MAX)
                });
                let (from_ix, to_ix) =
                    (self.balance.intern_node(from), self.balance.intern_node(to));
                self.balance.refs.push(MoveRef {
                    index,
                    shard: shard_no,
                    from: from_ix,
                    to: to_ix,
                });
                if self.balance.moves.len() < MAX_PLANNED_MOVES {
                    self.balance.moves.push(IdMove {
                        index: self.index.to_owned(),
                        shard: shard_no,
                        primary,
                        from: Some(from.to_owned()),
                        to: Some(to.to_owned()),
                    });
                }
            }
        }
        Ok(())
    }
}

struct BalanceVisitor<'a>(&'a mut Balance);

impl<'de> Visitor<'de> for BalanceVisitor<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the desired balance object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<CowStr>()? {
            match key.0.as_ref() {
                "stats" => {
                    let v: Value = map.next_value()?;
                    self.0.stats = Some(stats_of(&v));
                }
                "routing_table" => {
                    self.0.has_routing_table = true;
                    map.next_value_seed(TableSeed(&mut *self.0))?;
                }
                "cluster_info" => {
                    let info: ClusterInfoRaw = map.next_value()?;
                    self.0.names = info
                        .nodes
                        .into_iter()
                        .filter_map(|(id, n)| n.node_name.map(|name| (id, name)))
                        .collect();
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

fn stats_of(v: &Value) -> PlannedStats {
    let u = |k: &str| v.get(k).and_then(Value::as_u64);
    let active = v.get("computation_active").and_then(Value::as_bool);
    let (submitted, executed) = (u("computation_submitted"), u("computation_executed"));
    PlannedStats {
        computation_active: active,
        converged: active.map(|a| !a && submitted == executed),
        computation_submitted: submitted,
        computation_executed: executed,
        computation_iterations: u("computation_iterations"),
        computed_shard_movements: u("computed_shard_movements"),
        computation_time_in_millis: u("computation_time_in_millis"),
        reconciliation_time_in_millis: u("reconciliation_time_in_millis"),
        unassigned_shards: u("unassigned_shards"),
        total_allocations: u("total_allocations"),
        undesired_allocations: u("undesired_allocations"),
        undesired_allocations_ratio: v.get("undesired_allocations_ratio").and_then(Value::as_f64),
    }
}

/// Parses the desired-balance answer as a stream, keeping only the planned moves. The error is
/// the reason shown to the user ("unexpected response shape").
pub fn parse_balance(body: &[u8]) -> Result<Balance, String> {
    let mut balance = Balance::default();
    let mut de = serde_json::Deserializer::from_slice(body);
    de.deserialize_map(BalanceVisitor(&mut balance))
        .and_then(|()| de.end())
        .map_err(|e| format!("unexpected response shape ({e})"))?;
    if !balance.has_routing_table {
        return Err("unexpected response shape (no routing_table)".to_owned());
    }
    Ok(balance)
}

/// The cached planned moves of a cluster, or the reason they are not available.
#[derive(Debug, Clone)]
pub struct PlannedData {
    pub taken_at: i64,
    pub available: bool,
    pub reason: Option<String>,
    pub es_status: Option<u16>,
    pub stats: Option<PlannedStats>,
    pub moves: Vec<PlannedMove>,
    pub total_moves: u64,
    pub truncated: bool,
    /// Estimated bytes of all `total_moves` (see [`PlannedResponse::moves_bytes_total`]).
    pub moves_bytes_total: u64,
    pub moves_unknown_size: u64,
    /// Target nodes with the most bytes first, at most [`MAX_TARGET_NODES`].
    pub target_nodes: Vec<PlannedTargetNode>,
    pub target_nodes_more: u32,
    /// Source nodes with the most bytes first, at most [`MAX_SOURCE_NODES`].
    pub source_nodes: Vec<PlannedSourceNode>,
    pub source_nodes_more: u32,
}

impl PlannedData {
    fn unavailable(reason: String, es_status: Option<u16>) -> Self {
        Self {
            taken_at: now_ms(),
            available: false,
            reason: Some(reason),
            es_status,
            stats: None,
            moves: Vec::new(),
            total_moves: 0,
            truncated: false,
            moves_bytes_total: 0,
            moves_unknown_size: 0,
            target_nodes: Vec::new(),
            target_nodes_more: 0,
            source_nodes: Vec::new(),
            source_nodes_more: 0,
        }
    }
}

/// Where the store size of a shard copy comes from: `(index, shard, node name)` to bytes, None
/// when that copy is not known.
pub trait ShardSizes {
    fn size(&self, index: &str, shard: u32, node: &str) -> Option<u64>;
}

impl<F: Fn(&str, u32, &str) -> Option<u64>> ShardSizes for F {
    fn size(&self, index: &str, shard: u32, node: &str) -> Option<u64> {
        self(index, shard, node)
    }
}

/// The shard sizes of a cluster snapshot: the store size of the copy of `index`/`shard` on the
/// node named `node`. A copy that is unassigned, on a node the snapshot does not know, or without
/// a reported size is unknown.
pub struct SnapshotSizes<'a> {
    snapshot: &'a ClusterSnapshot,
    nodes: HashMap<&'a str, u32>,
    indices: HashMap<&'a str, u32>,
}

impl<'a> SnapshotSizes<'a> {
    pub fn new(snapshot: &'a ClusterSnapshot) -> Self {
        let nodes = (0..snapshot.nodes.len())
            .map(|i| (snapshot.nodes.name(i), i as u32))
            .collect();
        let mut indices = HashMap::with_capacity(snapshot.indices.len());
        for i in 0..snapshot.indices.len() {
            indices.insert(snapshot.indices.name(i), i as u32);
        }
        Self {
            snapshot,
            nodes,
            indices,
        }
    }
}

impl ShardSizes for SnapshotSizes<'_> {
    fn size(&self, index: &str, shard: u32, node: &str) -> Option<u64> {
        let (&ix, &node) = self.indices.get(index).zip(self.nodes.get(node))?;
        let sh = &self.snapshot.shards;
        let shard = u16::try_from(shard).ok()?;
        let rows = sh.by_index(self.snapshot.indices.len()).of(ix as usize);
        rows.iter().find_map(|&row| {
            let row = row as usize;
            if sh.shard.get(row) != Some(&shard)
                || sh.node.get(row) != Some(&node)
                || sh.state(row) == ShardState::Unassigned
            {
                return None;
            }
            sh.store.get(row).copied().filter(|&b| b != NULL_U64)
        })
    }
}

/// Re-pairs the planned moves of one shard by zone. The desired balance lists the nodes a shard
/// should be on, not which copy goes where, so when several copies of one shard move
/// [`shard_moves`] pairs `from` and `to` in listing order. With forced awareness a copy moves
/// within its zone, so each `from` takes a not yet used `to` of its own zone (`zone_of(name)`),
/// or the first one left when none matches. Without zones nothing changes. The moves of one shard
/// are consecutive in `refs` (and in `moves`, which is a prefix of `refs`).
pub fn pair_by_zone(
    balance: &mut Balance,
    names: &HashMap<String, String>,
    zone_of: &dyn Fn(&str) -> Option<String>,
) {
    let zones: Vec<Option<String>> = balance
        .node_ids
        .iter()
        .map(|id| {
            let name = balance
                .names
                .get(id)
                .or_else(|| names.get(id))
                .unwrap_or(id);
            zone_of(name)
        })
        .collect();
    if zones.iter().all(Option::is_none) {
        return;
    }
    let refs = &mut balance.refs;
    let mut start = 0;
    while start < refs.len() {
        let (index, shard) = (refs[start].index, refs[start].shard);
        let mut end = start + 1;
        while end < refs.len() && (refs[end].index, refs[end].shard) == (index, shard) {
            end += 1;
        }
        if end - start > 1 {
            let mut left: Vec<u32> = refs[start..end].iter().map(|r| r.to).collect();
            for r in &mut refs[start..end] {
                let want = &zones[r.from as usize];
                let pick = want
                    .as_ref()
                    .and_then(|z| {
                        left.iter()
                            .position(|&t| zones[t as usize].as_ref() == Some(z))
                    })
                    .unwrap_or(0);
                r.to = left.remove(pick);
            }
            for (k, r) in refs[start..end].iter().enumerate() {
                if let Some(m) = balance.moves.get_mut(start + k) {
                    m.to = Some(balance.node_ids[r.to as usize].clone());
                }
            }
        }
        start = end;
    }
}

/// Maps ids to names (an id with no name stays an id), estimates the bytes of every move with
/// `sizes` (none: every size is unknown), and builds the cacheable result: the first moves (at
/// most [`MAX_PLANNED_MOVES`]) with their sizes, the totals over ALL moves, and a summary per
/// target node.
pub fn planned_from_balance(
    balance: Balance,
    names: &HashMap<String, String>,
    sizes: Option<&dyn ShardSizes>,
) -> PlannedData {
    let name_of = |id: &str| -> String {
        balance
            .names
            .get(id)
            .or_else(|| names.get(id))
            .cloned()
            .unwrap_or_else(|| id.to_owned())
    };
    let node_names: Vec<String> = balance.node_ids.iter().map(|id| name_of(id)).collect();
    // Per interned node: (moves, bytes), as target and as source.
    let mut per_target: Vec<(u64, u64)> = vec![(0, 0); node_names.len()];
    let mut per_source: Vec<(u64, u64)> = vec![(0, 0); node_names.len()];
    let (mut bytes_total, mut unknown) = (0u64, 0u64);
    let mut moves = Vec::with_capacity(balance.moves.len());
    for (i, r) in balance.refs.iter().enumerate() {
        let index = &balance.index_names[r.index as usize];
        let (from, to) = (&node_names[r.from as usize], &node_names[r.to as usize]);
        let bytes = sizes.and_then(|s| s.size(index, r.shard, from));
        match bytes {
            Some(b) => bytes_total = bytes_total.saturating_add(b),
            None => unknown += 1,
        }
        for slot in [
            &mut per_target[r.to as usize],
            &mut per_source[r.from as usize],
        ] {
            slot.0 += 1;
            slot.1 = slot.1.saturating_add(bytes.unwrap_or(0));
        }
        if let Some(m) = balance.moves.get(i) {
            moves.push(PlannedMove {
                index: m.index.clone(),
                shard: m.shard,
                primary: m.primary,
                from: Some(from.clone()),
                to: Some(to.clone()),
                bytes,
            });
        }
    }
    let (targets, targets_more) = summarize_nodes(&node_names, &per_target, MAX_TARGET_NODES);
    let (sources, sources_more) = summarize_nodes(&node_names, &per_source, MAX_SOURCE_NODES);
    PlannedData {
        taken_at: now_ms(),
        available: true,
        reason: None,
        es_status: None,
        stats: balance.stats,
        moves,
        total_moves: balance.total_moves,
        truncated: balance.total_moves > MAX_PLANNED_MOVES as u64,
        moves_bytes_total: bytes_total,
        moves_unknown_size: unknown,
        target_nodes: targets
            .into_iter()
            .map(|(name, moves, bytes)| PlannedTargetNode { name, moves, bytes })
            .collect(),
        target_nodes_more: targets_more,
        source_nodes: sources
            .into_iter()
            .map(|(name, moves, bytes)| PlannedSourceNode { name, moves, bytes })
            .collect(),
        source_nodes_more: sources_more,
    }
}

/// `(name, moves, bytes)` per node with at least one move, the most bytes first (then moves, then
/// name), at most `cap`; the second value counts the nodes left out. Two ids with one name (it
/// happens in odd clusters) are one node.
fn summarize_nodes(
    names: &[String],
    per_node: &[(u64, u64)],
    cap: usize,
) -> (Vec<(String, u64, u64)>, u32) {
    let mut by_name: HashMap<&str, (u64, u64)> = HashMap::new();
    for (id, &(n, b)) in per_node.iter().enumerate() {
        if n > 0 {
            let e = by_name.entry(names[id].as_str()).or_default();
            e.0 += n;
            e.1 = e.1.saturating_add(b);
        }
    }
    let mut nodes: Vec<(String, u64, u64)> = by_name
        .into_iter()
        .map(|(name, (moves, bytes))| (name.to_owned(), moves, bytes))
        .collect();
    nodes.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then(b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    let more = nodes.len().saturating_sub(cap);
    nodes.truncate(cap);
    (nodes, clamp(more))
}

/// True for the answers that mean "this Elasticsearch has no such API for you": 404, 403, and the
/// 400/405/501 that ES gives unknown routes.
fn unavailable_status(e: &EsError) -> Option<u16> {
    match e {
        EsError::NotFound(f) | EsError::Forbidden(f) => Some(f.status),
        EsError::Es(f) if matches!(f.status, 400 | 405 | 501) => Some(f.status),
        _ => None,
    }
}

/// The sentence shown when `_internal/desired_balance` answered `status` (see [`unavailable_status`]).
/// The privilege is the one a real 403 named on ES 8.19 and 9.3: `monitor` does not grant it.
pub fn unavailable_reason(status: u16) -> String {
    match status {
        403 => "This account may not read the internal desired-balance API: \
                _internal/desired_balance needs the cluster privilege \"manage\" \
                (ReadonlyREST action cluster:admin/desired_balance/get); \
                \"monitor\" is not enough"
            .to_owned(),
        404 => "This Elasticsearch has no internal desired-balance API \
                (_internal/desired_balance answered 404)"
            .to_owned(),
        s => format!(
            "This Elasticsearch does not serve the internal desired-balance API \
             (_internal/desired_balance answered {s})"
        ),
    }
}

#[derive(Deserialize)]
struct IdName {
    id: Option<String>,
    name: Option<String>,
}

/// Fetches the desired balance and derives the planned moves. A missing, refused, or unreadable
/// internal API is not an error: the result says `available: false` and why.
///
/// `snapshot` supplies the shard sizes of the estimate (the store size of every copy that moves);
/// without one every size is unknown. The sizing runs on the blocking pool.
pub async fn fetch_planned(
    client: &EsClient,
    auth: &BasicAuth,
    snapshot: Option<Arc<ClusterSnapshot>>,
) -> Result<PlannedData, EsError> {
    let raw = match client.get_raw(auth, PLANNED_PATH).await {
        Ok(raw) => raw,
        Err(e) => {
            return match unavailable_status(&e) {
                Some(status) => Ok(PlannedData::unavailable(
                    unavailable_reason(status),
                    Some(status),
                )),
                None => Err(e),
            };
        }
    };
    let max = client.max_body_bytes();
    let parsed = tokio::task::spawn_blocking(move || {
        let body = raw.decode(max)?;
        Ok::<_, EsError>(parse_balance(&body))
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "desired balance parse task failed");
        EsError::Invalid("internal parse task failed".to_owned())
    })??;
    let balance = match parsed {
        Ok(b) => b,
        Err(reason) => return Ok(PlannedData::unavailable(reason, None)),
    };
    // Names come with the answer (`cluster_info`); ask `_cat/nodes` only for ids it did not name.
    let mut names = HashMap::new();
    let missing = balance
        .node_ids
        .iter()
        .any(|id| !balance.names.contains_key(id));
    if missing
        && let Ok(rows) = client
            .get_json::<Vec<IdName>>(auth, "/_cat/nodes?format=json&full_id=true&h=id,name")
            .await
    {
        names = rows
            .into_iter()
            .filter_map(|r| r.id.zip(r.name))
            .collect::<HashMap<_, _>>();
    }
    let size = move || {
        let mut balance = balance;
        if let Some(s) = snapshot.as_deref().filter(|s| !s.nodes.attrs.is_empty()) {
            let zones: HashMap<&str, &str> = (0..s.nodes.len())
                .filter_map(|i| {
                    s.nodes
                        .attrs
                        .get(i, crate::tables::ZONE_ATTR)
                        .map(|z| (s.nodes.name(i), z))
                })
                .collect();
            pair_by_zone(&mut balance, &names, &|n| {
                zones.get(n).map(|z| (*z).to_owned())
            });
        }
        let sizes = snapshot
            .as_deref()
            .filter(|_| !balance.refs.is_empty())
            .map(SnapshotSizes::new);
        planned_from_balance(
            balance,
            &names,
            sizes.as_ref().map(|s| s as &dyn ShardSizes),
        )
    };
    // Mapping a few thousand moves is trivial; the 50,000-index lookups are not.
    tokio::task::spawn_blocking(size).await.map_err(|e| {
        tracing::error!(error = %e, "planned sizing task failed");
        EsError::Invalid("internal sizing task failed".to_owned())
    })
}

/// Cuts the answer of `GET relocations/planned` out of the cached data.
pub fn planned_window(data: &PlannedData, q: &PlannedWindowQuery) -> PlannedResponse {
    let page = &q.page;
    let mut keep: Vec<u32> = (0..data.moves.len() as u32)
        .filter(|&i| {
            if page.terms.is_any() {
                return true;
            }
            let m = &data.moves[i as usize];
            let mut text = crate::search::values_lower(m);
            if m.primary == Some(false) {
                text.push(crate::search::SEP);
                text.push_str("replica");
            }
            page.terms.matches(&text)
        })
        .collect();
    let desc = page.desc;
    keep.sort_by(|&a, &b| {
        let (ma, mb) = (&data.moves[a as usize], &data.moves[b as usize]);
        let primary = match q.sort {
            PlannedSort::Index => cmp_text(&ma.index, &mb.index, desc),
            PlannedSort::Shard => cmp_opt(Some(ma.shard), Some(mb.shard), desc),
            PlannedSort::From => cmp_opt(
                ma.from.as_deref().map(str::to_lowercase),
                mb.from.as_deref().map(str::to_lowercase),
                desc,
            ),
            PlannedSort::To => cmp_opt(
                ma.to.as_deref().map(str::to_lowercase),
                mb.to.as_deref().map(str::to_lowercase),
                desc,
            ),
            // Unknown sizes sort last in both directions.
            PlannedSort::Bytes => cmp_opt(ma.bytes, mb.bytes, desc),
        };
        primary
            .then_with(|| cmp_text(&ma.index, &mb.index, false))
            .then_with(|| ma.shard.cmp(&mb.shard))
            .then_with(|| a.cmp(&b))
    });
    let matched = keep.len();
    let rows = keep
        .iter()
        .skip(page.offset)
        .take(page.limit)
        .map(|&i| data.moves[i as usize].clone())
        .collect();
    PlannedResponse {
        version: u64::try_from(data.taken_at).unwrap_or(0),
        taken_at: data.taken_at,
        available: data.available,
        reason: data.reason.clone(),
        es_status: data.es_status,
        stats: data.stats.clone(),
        total_moves: data.total_moves,
        truncated: data.truncated,
        total: clamp(data.moves.len()),
        matched: clamp(matched),
        offset: clamp(page.offset),
        moves_bytes_total: data.moves_bytes_total,
        moves_unknown_size: data.moves_unknown_size,
        target_nodes: data.target_nodes.clone(),
        target_nodes_more: data.target_nodes_more,
        source_nodes: data.source_nodes.clone(),
        source_nodes_more: data.source_nodes_more,
        rows,
    }
}

// ---------------------------------------------------------------- settings

pub(crate) fn lookup<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let obj = v.as_object()?;
    if let Some(found) = obj.get(key) {
        return Some(found);
    }
    // Nested form: `cluster` -> `routing` -> ... Any prefix of the key may be one object key.
    for (k, child) in obj {
        if let Some(rest) = key
            .strip_prefix(k.as_str())
            .and_then(|r| r.strip_prefix('.'))
            && let Some(found) = lookup(child, rest)
        {
            return Some(found);
        }
    }
    None
}

pub(crate) fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(scalar)
                .collect::<Vec<_>>()
                .join(","),
        ),
        _ => None,
    }
}

/// The effective value of the throttling settings: transient, else persistent, else default.
pub fn settings_from(body: &Value) -> RelocationSettings {
    let settings = SETTING_KEYS
        .iter()
        .map(|&key| {
            let found = ["transient", "persistent", "defaults"]
                .into_iter()
                .find_map(|source| {
                    body.get(source)
                        .and_then(|v| lookup(v, key))
                        .and_then(scalar)
                        .map(|value| (value, source))
                });
            match found {
                Some((value, source)) => RelocationSetting {
                    key: key.to_owned(),
                    value: Some(value),
                    source: source.trim_end_matches('s').to_owned(),
                },
                None => RelocationSetting {
                    key: key.to_owned(),
                    value: None,
                    source: "unset".to_owned(),
                },
            }
        })
        .collect();
    RelocationSettings {
        settings,
        can_edit: None,
    }
}

/// Fetches the throttling settings (no caching).
pub async fn fetch_settings(
    client: &EsClient,
    auth: &BasicAuth,
) -> Result<RelocationSettings, EsError> {
    let body: Value = client.get_json(auth, SETTINGS_PATH).await?;
    Ok(settings_from(&body))
}

// ---------------------------------------------------------------- allocation explain

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(|s| cut(s, MAX_EXPLAIN_TEXT))
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

fn deciders_of(v: Option<&Value>, truncated: &mut bool) -> Vec<ExplainDecider> {
    let Some(items) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    if items.len() > MAX_EXPLAIN_DECIDERS {
        *truncated = true;
    }
    items
        .iter()
        .take(MAX_EXPLAIN_DECIDERS)
        .map(|d| ExplainDecider {
            decider: text(d, "decider").unwrap_or_default(),
            decision: text(d, "decision").unwrap_or_default(),
            explanation: text(d, "explanation").unwrap_or_default(),
        })
        .collect()
}

/// Reduces the (possibly huge) `_cluster/allocation/explain` answer to what the panel shows.
pub fn digest_explain(index: &str, shard: u32, primary: bool, v: &Value) -> ExplainResponse {
    let mut truncated = false;
    let mut facts = Vec::new();
    for (label, decision_key, explanation_key, deciders_key) in [
        ("can_allocate", "can_allocate", "allocate_explanation", None),
        (
            "can_remain_on_current_node",
            "can_remain_on_current_node",
            "",
            Some("can_remain_decisions"),
        ),
        (
            "can_rebalance_cluster",
            "can_rebalance_cluster",
            "",
            Some("can_rebalance_cluster_decisions"),
        ),
        (
            "can_rebalance_to_other_node",
            "can_rebalance_to_other_node",
            "rebalance_explanation",
            None,
        ),
        (
            "can_move_to_other_node",
            "can_move_to_other_node",
            "move_explanation",
            None,
        ),
    ] {
        let decision = text(v, decision_key);
        let explanation = if explanation_key.is_empty() {
            None
        } else {
            text(v, explanation_key)
        };
        let deciders = deciders_of(deciders_key.and_then(|k| v.get(k)), &mut truncated);
        if decision.is_some() || explanation.is_some() || !deciders.is_empty() {
            facts.push(ExplainFact {
                label: label.to_owned(),
                decision,
                explanation,
                deciders,
            });
        }
    }
    let all_nodes = v
        .get("node_allocation_decisions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if all_nodes.len() > MAX_EXPLAIN_NODES {
        truncated = true;
    }
    let nodes = all_nodes
        .iter()
        .take(MAX_EXPLAIN_NODES)
        .map(|n| ExplainNode {
            name: text(n, "node_name")
                .or_else(|| text(n, "node_id"))
                .unwrap_or_default(),
            decision: text(n, "node_decision").unwrap_or_default(),
            weight_ranking: n
                .get("weight_ranking")
                .and_then(Value::as_u64)
                .and_then(|w| u32::try_from(w).ok()),
            deciders: deciders_of(n.get("deciders"), &mut truncated),
        })
        .collect();
    let (node_groups, groups_truncated) = node_groups_of(all_nodes);
    let info = v.get("unassigned_info");
    ExplainResponse {
        index: text(v, "index").unwrap_or_else(|| index.to_owned()),
        shard: v
            .get("shard")
            .and_then(Value::as_u64)
            .and_then(|s| u32::try_from(s).ok())
            .unwrap_or(shard),
        primary: v.get("primary").and_then(Value::as_bool).unwrap_or(primary),
        current_state: text(v, "current_state"),
        current_node: v.get("current_node").and_then(|n| text(n, "name")),
        unassigned_reason: info.and_then(|i| text(i, "reason")),
        unassigned_details: info.and_then(|i| text(i, "details")),
        last_allocation_status: info.and_then(|i| text(i, "last_allocation_status")),
        facts,
        nodes,
        nodes_total: u32::try_from(all_nodes.len()).unwrap_or(u32::MAX),
        node_groups,
        groups_truncated,
        truncated,
    }
}

/// Collapses the node-by-node verdicts of ALL nodes into groups of the same verdict and the same
/// non-yes deciders (the explanation text of the first node stands for the group). Counts are
/// exact for the groups kept; the flag says that more groups than [`MAX_EXPLAIN_GROUPS`] existed.
fn node_groups_of(all: &[Value]) -> (Vec<ExplainNodeGroup>, bool) {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<ExplainNodeGroup> = Vec::new();
    let mut truncated = false;
    for n in all {
        let decision = text(n, "node_decision").unwrap_or_default();
        let mut sink = false;
        let deciders: Vec<ExplainDecider> = deciders_of(n.get("deciders"), &mut sink)
            .into_iter()
            .filter(|d| !d.decision.eq_ignore_ascii_case("yes"))
            .collect();
        let mut key = decision.clone();
        for d in &deciders {
            key.push('\u{1}');
            key.push_str(&d.decider);
            key.push('\u{2}');
            key.push_str(&d.decision);
        }
        let name = text(n, "node_name")
            .or_else(|| text(n, "node_id"))
            .unwrap_or_default();
        let at = match index.get(&key) {
            Some(&at) => at,
            None if groups.len() >= MAX_EXPLAIN_GROUPS => {
                truncated = true;
                continue;
            }
            None => {
                groups.push(ExplainNodeGroup {
                    decision,
                    node_count: 0,
                    names: Vec::new(),
                    deciders,
                });
                index.insert(key, groups.len() - 1);
                groups.len() - 1
            }
        };
        let g = &mut groups[at];
        g.node_count = g.node_count.saturating_add(1);
        if g.names.len() < MAX_GROUP_NAMES {
            g.names.push(name);
        }
    }
    (groups, truncated)
}

/// Validates the explain request before anything is sent to ES.
pub fn validate_explain(
    index: Option<&str>,
    shard: Option<u32>,
) -> Result<(String, u32), QueryError> {
    let index = index
        .filter(|i| !i.is_empty())
        .ok_or_else(|| QueryError::BadRequest("index is required".to_owned()))?;
    validate_index_name(index)?;
    let shard = shard.ok_or_else(|| QueryError::BadRequest("shard is required".to_owned()))?;
    if shard > 65_535 {
        return Err(QueryError::BadRequest(
            "shard must be at most 65535".to_owned(),
        ));
    }
    Ok((index.to_owned(), shard))
}

/// `POST _cluster/allocation/explain` for one shard copy, reduced by [`digest_explain`]. The
/// request is a read; it is only a POST because ES takes the shard in a body.
pub async fn fetch_explain(
    client: &EsClient,
    auth: &BasicAuth,
    index: &str,
    shard: u32,
    primary: bool,
) -> Result<ExplainResponse, EsError> {
    let body = Bytes::from(json!({"index": index, "shard": shard, "primary": primary}).to_string());
    let answer = client
        .send_write(
            auth,
            WriteMethod::Post,
            "/_cluster/allocation/explain",
            Some(body),
            Duration::from_secs(30),
        )
        .await?;
    let inline = answer.len() <= INLINE_PARSE_LIMIT;
    let index = index.to_owned();
    let parse = move || {
        let v: Value = serde_json::from_slice(&answer)
            .map_err(|e| EsError::Invalid(format!("cannot parse allocation explain: {e}")))?;
        Ok::<_, EsError>(digest_explain(&index, shard, primary, &v))
    };
    if inline {
        parse()
    } else {
        tokio::task::spawn_blocking(parse)
            .await
            .map_err(|_| EsError::Invalid("internal parse task failed".to_owned()))?
    }
}

// ---------------------------------------------------------------- cache

/// The three cached sources of the Relocating tab, per (cluster, user).
pub struct RelocationCache {
    pub active: TtlCache<ActiveRaw>,
    pub planned: TtlCache<PlannedData>,
    pub settings: TtlCache<RelocationSettings>,
    /// The disk watermarks (`watermarks.rs`): read once and cached like the settings.
    pub watermarks: TtlCache<ap_api::Watermarks>,
}

impl Default for RelocationCache {
    fn default() -> Self {
        Self {
            active: TtlCache::new(ACTIVE_TTL),
            planned: TtlCache::new(PLANNED_TTL),
            settings: TtlCache::new(SETTINGS_TTL),
            // Served stale for up to four TTLs while one background read refreshes it: the Nodes
            // screen never waits for `_cluster/settings`.
            watermarks: TtlCache::new(WATERMARKS_TTL).tuned(
                WATERMARKS_TTL,
                WATERMARKS_TTL * 4,
                64,
                Arc::new(crate::ttlcache::ClassStats::default()),
            ),
        }
    }
}

impl RelocationCache {
    pub async fn active(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<Arc<ActiveRaw>, EsError> {
        self.active
            .get(cluster, user_key, || fetch_active(client, auth))
            .await
    }

    /// `snapshot` is awaited only when the cached moves are stale: it supplies the shard sizes
    /// (a failed snapshot only leaves the sizes unknown).
    pub async fn planned(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        snapshot: impl std::future::Future<Output = Option<Arc<ClusterSnapshot>>>,
    ) -> Result<Arc<PlannedData>, EsError> {
        self.planned
            .get(cluster, user_key, || async {
                fetch_planned(client, auth, snapshot.await).await
            })
            .await
    }

    pub async fn settings(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<Arc<RelocationSettings>, EsError> {
        self.settings
            .get(cluster, user_key, || fetch_settings(client, auth))
            .await
    }

    /// The disk watermarks of the cluster. Never fails: a refusal gives the defaults (labeled by
    /// `Watermarks::source`), and any other failure gives the defaults too and is kept for the
    /// short error share only.
    pub async fn watermarks(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Arc<ap_api::Watermarks> {
        let (client, auth) = (client.clone(), auth.clone());
        self.watermarks
            .get_swr(cluster, user_key, move |background| async move {
                crate::watermarks::fetch(&client.scoped(background), &auth).await
            })
            .await
            .map(|fetched| fetched.value)
            .unwrap_or_else(|_| Arc::new(crate::watermarks::unreadable()))
    }

    /// A cluster settings write happened: the next read of the settings strip and of the disk
    /// watermarks fetches again.
    pub fn settings_changed(&self, cluster: &str) {
        self.settings.invalidate_cluster(cluster);
        self.watermarks.invalidate_cluster(cluster);
    }

    /// Drops idle entries; returns how many were dropped.
    pub fn sweep(&self) -> usize {
        self.active.sweep() + self.planned.sweep() + self.settings.sweep() + self.watermarks.sweep()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body_active(extra: &str) -> String {
        format!(
            r#"[
          {{"index":"a","shard":"0","type":"peer","stage":"index","source_node":"n1","target_node":"n2","bytes_percent":"42.5%","bytes_recovered":"425","bytes":"1000","files_percent":"50.0%","files_recovered":"1","files":"2","translog_ops_percent":"-1.0%","time":"1500"}},
          {{"index":"b","shard":"3","type":"peer","stage":"translog","source_node":"n2","target_node":"n3","bytes_percent":"100.0%","bytes_recovered":"10","bytes":"10","files_percent":"100.0%","files_recovered":"1","files":"1","translog_ops_percent":"100.0%","time":"2.5s"}},
          {{"index":"c","shard":"1","type":"existing_store","stage":"index","source_node":"n/a","target_node":"n1","bytes_percent":"0.0%","bytes_recovered":"0","bytes":"0","files_percent":"0.0%","files_recovered":"0","files":"0","translog_ops_percent":"0.0%","time":"3"}}
          {extra}]"#
        )
    }

    fn raw() -> ActiveRaw {
        parse_active(body_active("").as_bytes(), 1_000).expect("parse")
    }

    fn reloc(items: &[(&str, u32, &str)]) -> RelocSet {
        items
            .iter()
            .map(|(i, s, t)| (((*i).to_owned(), *s, (*t).to_owned()), (true, None)))
            .collect()
    }

    #[test]
    fn parses_active_rows_with_units_and_missing_values() {
        let raw = raw();
        assert_eq!(raw.rows.len(), 3);
        let a = &raw.rows[0];
        assert_eq!((a.index.as_str(), a.shard), ("a", 0));
        assert_eq!(a.bytes_percent, Some(42.5));
        assert_eq!(
            (a.bytes_recovered, a.bytes_to_copy),
            (Some(425), Some(1000))
        );
        assert_eq!(a.time_ms, Some(1500));
        assert_eq!(raw.rows[1].time_ms, Some(2500), "1.5s style durations");
        assert_eq!(raw.rows[2].source, None, "n/a is no source");
        assert!(!raw.truncated);
        assert!(parse_active(b"{}", 0).is_err());
        assert_eq!(parse_active(b"[]", 0).expect("empty").rows.len(), 0);
    }

    #[test]
    fn the_row_cap_truncates() {
        let mut body = String::from("[");
        for i in 0..MAX_ACTIVE_ROWS + 5 {
            if i > 0 {
                body.push(',');
            }
            body.push_str(&format!(r#"{{"index":"i{i}","shard":"0","type":"peer"}}"#));
        }
        body.push(']');
        let raw = parse_active(body.as_bytes(), 0).expect("parse");
        assert_eq!(raw.rows.len(), MAX_ACTIVE_ROWS);
        assert!(raw.truncated);
    }

    #[test]
    fn classifies_by_type_and_snapshot() {
        let raw = raw();
        let known = reloc(&[("a", 0, "n2")]);
        let reasons: Vec<_> = raw.rows.iter().map(|m| classify(m, &known)).collect();
        assert_eq!(
            reasons,
            ["relocation", "replica_recovery", "primary_recovery"]
        );
        // The copy kind: from the snapshot for a relocation, by the type for the others.
        let q = ActiveQuery::parse(&RelocationQuery::default()).expect("query");
        let w = active_window(&raw, &known, &q);
        assert_eq!(
            w.rows.iter().map(|r| r.primary).collect::<Vec<_>>(),
            [Some(true), Some(false), Some(true)]
        );
        let mut replica_move = known.clone();
        replica_move.insert(("a".to_owned(), 0, "n2".to_owned()), (false, None));
        let w = active_window(&raw, &replica_move, &q);
        assert_eq!(w.rows[0].primary, Some(false), "a relocating replica");
        // A relocation to another node than the snapshot's is not confirmed.
        assert_eq!(
            classify(&raw.rows[0], &reloc(&[("a", 0, "n9")])),
            "replica_recovery"
        );
    }

    #[test]
    fn a_relocation_leaves_the_node_the_snapshot_shows_not_the_recovery_source() {
        // _cat/recovery names n1 (where a relocating replica reads from, the primary's node);
        // the snapshot says the replica itself sits on n7.
        let raw = raw();
        let mut known = RelocSet::new();
        known.insert(
            ("a".to_owned(), 0, "n2".to_owned()),
            (false, Some("n7".to_owned())),
        );
        let q = ActiveQuery::parse(&RelocationQuery::default()).expect("query");
        let w = active_window(&raw, &known, &q);
        assert_eq!(w.rows[0].source_node.as_deref(), Some("n7"));
        let out = |n: &str| w.nodes.iter().find(|x| x.name == n).map(|x| x.outgoing);
        assert_eq!(out("n7"), Some(1));
        assert_ne!(
            out("n1"),
            Some(1),
            "n1 is only the read side of the recovery"
        );
        // Other rows keep the recovery's own source.
        assert_eq!(w.rows[1].source_node.as_deref(), Some("n2"));
    }

    #[test]
    fn window_has_totals_per_node_counts_filter_sort_and_paging() {
        let raw = raw();
        let known = reloc(&[("a", 0, "n2"), ("b", 3, "n3")]);
        let q = |f: &dyn Fn(&mut RelocationQuery)| {
            let mut q = RelocationQuery::default();
            f(&mut q);
            ActiveQuery::parse(&q).expect("query")
        };
        let all = active_window(&raw, &known, &q(&|_| {}));
        assert_eq!((all.total, all.matched), (3, 3));
        assert_eq!((all.summary.relocating, all.summary.other), (2, 1));
        assert_eq!(all.summary.bytes_to_copy, 1010);
        assert_eq!(all.summary.bytes_recovered, 435);
        assert_eq!(all.summary.bytes_remaining, 575);
        let n2 = all.nodes.iter().find(|n| n.name == "n2").expect("n2");
        assert_eq!((n2.incoming, n2.outgoing), (1, 1));
        assert_eq!(all.nodes[0].name, "n1", "busiest first, ties by name");
        assert!(
            all.nodes
                .windows(2)
                .all(|w| w[0].incoming + w[0].outgoing >= w[1].incoming + w[1].outgoing)
        );
        // Sorted by index by default.
        assert_eq!(
            all.rows
                .iter()
                .map(|r| r.index.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        // Filter: totals stay, matched shrinks; node names are searched too.
        let f = active_window(&raw, &known, &q(&|q| q.q = Some("N3".to_owned())));
        assert_eq!((f.total, f.matched, f.rows.len()), (3, 1, 1));
        assert_eq!(f.summary.relocating, 2);
        let g = active_window(&raw, &known, &q(&|q| q.q = Some("n*".to_owned())));
        assert_eq!(g.matched, 3, "glob over a whole name");
        let none = active_window(&raw, &known, &q(&|q| q.q = Some("zzz".to_owned())));
        assert_eq!(none.matched, 0);
        // Sort by progress descending; the percent of "c" is lowest.
        let s = active_window(
            &raw,
            &known,
            &q(&|q| {
                q.sort = Some("progress".to_owned());
                q.dir = Some("desc".to_owned());
            }),
        );
        assert_eq!(s.rows[0].index, "b");
        assert_eq!(s.rows[2].index, "c");
        // Paging.
        let p = active_window(
            &raw,
            &known,
            &q(&|q| {
                q.offset = Some(1);
                q.limit = Some(1);
            }),
        );
        assert_eq!((p.rows.len(), p.rows[0].index.as_str()), (1, "b"));
        assert_eq!(p.offset, 1);
    }

    #[test]
    fn active_free_text_searches_every_column() {
        let raw = raw();
        let known = reloc(&[("a", 0, "n2"), ("b", 3, "n3")]);
        let run = |text: &str| {
            let q = ActiveQuery::parse(&RelocationQuery {
                q: Some(text.to_owned()),
                ..Default::default()
            })
            .expect("query");
            active_window(&raw, &known, &q)
                .rows
                .into_iter()
                .map(|r| r.index)
                .collect::<Vec<_>>()
        };
        assert_eq!(run("relocation"), ["a", "b"]);
        // The percent, the byte figures, and the words of each row.
        assert_eq!(run("42.5"), ["a"]);
        assert_eq!(run("425"), ["a"]);
        assert_eq!(run("relocation 42.5"), ["a"]);
        assert!(run("relocation zzz").is_empty());
    }

    #[test]
    fn the_estimate_matches_the_screen_and_sorts_with_unknowns_last() {
        // Half done after 10 s: 10 s left; a quarter after 6 s: 18 s left; too young: no estimate.
        assert_eq!(
            remaining_ms(Some(50), Some(100), Some(10_000)),
            Some(10_000.0)
        );
        assert_eq!(
            remaining_ms(Some(25), Some(100), Some(6_000)),
            Some(18_000.0)
        );
        assert_eq!(remaining_ms(Some(25), Some(100), Some(4_999)), None);
        assert_eq!(remaining_ms(Some(0), Some(100), Some(10_000)), None);
        assert_eq!(remaining_ms(Some(100), Some(100), Some(10_000)), Some(0.0));
        assert_eq!(remaining_ms(None, Some(100), Some(10_000)), None);
        let body = r#"[
          {"index":"slow","shard":"0","type":"peer","bytes_recovered":"25","bytes":"100","time":"6000"},
          {"index":"young","shard":"0","type":"peer","bytes_recovered":"25","bytes":"100","time":"1000"},
          {"index":"fast","shard":"0","type":"peer","bytes_recovered":"50","bytes":"100","time":"10000"}]"#;
        let raw = parse_active(body.as_bytes(), 0).expect("parse");
        for (dir, order) in [
            ("asc", ["fast", "slow", "young"]),
            ("desc", ["slow", "fast", "young"]),
        ] {
            let q = ActiveQuery::parse(&RelocationQuery {
                sort: Some("eta".to_owned()),
                dir: Some(dir.to_owned()),
                ..Default::default()
            })
            .expect("query");
            let w = active_window(&raw, &RelocSet::new(), &q);
            let got: Vec<&str> = w.rows.iter().map(|r| r.index.as_str()).collect();
            assert_eq!(got, order, "{dir}");
        }
    }

    #[test]
    fn missing_values_sort_last_in_both_directions() {
        let body = r#"[
          {"index":"x","shard":"0","type":"peer","bytes_percent":"10.0%"},
          {"index":"y","shard":"0","type":"peer"},
          {"index":"z","shard":"0","type":"peer","bytes_percent":"20.0%"}]"#;
        let raw = parse_active(body.as_bytes(), 0).expect("parse");
        for (dir, first) in [("asc", "x"), ("desc", "z")] {
            let q = ActiveQuery::parse(&RelocationQuery {
                sort: Some("progress".to_owned()),
                dir: Some(dir.to_owned()),
                ..Default::default()
            })
            .expect("query");
            let w = active_window(&raw, &RelocSet::new(), &q);
            assert_eq!(w.rows[0].index, first);
            assert_eq!(w.rows[2].index, "y");
        }
    }

    #[test]
    fn bad_queries_are_rejected() {
        let bad = |f: &dyn Fn(&mut RelocationQuery)| {
            let mut q = RelocationQuery::default();
            f(&mut q);
            ActiveQuery::parse(&q).is_err()
        };
        assert!(bad(&|q| q.sort = Some("nope".to_owned())));
        assert!(bad(&|q| q.dir = Some("sideways".to_owned())));
        assert!(bad(&|q| q.limit = Some(0)));
        assert!(bad(&|q| q.q = Some("a\u{1}b".to_owned())));
        let capped = ActiveQuery::parse(&RelocationQuery {
            limit: Some(10_000),
            ..Default::default()
        })
        .expect("query");
        assert_eq!(capped.page.limit, MAX_LIMIT as usize);
        assert!(
            PlannedWindowQuery::parse(&PlannedQuery {
                sort: Some("progress".to_owned()),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn shard_moves_pair_leaving_and_arriving_nodes() {
        // Started on A, desired B: one move A -> B.
        let cur = [("STARTED", Some(true), Some("A"), None)];
        assert_eq!(shard_moves(&cur, &["B"]), [("A", "B", Some(true))]);
        // Already where it should be.
        assert!(shard_moves(&cur, &["A"]).is_empty());
        // Primary and replica, the replica moves from C to D.
        let cur = [
            ("STARTED", Some(true), Some("A"), None),
            ("STARTED", Some(false), Some("C"), None),
        ];
        assert_eq!(shard_moves(&cur, &["A", "D"]), [("C", "D", Some(false))]);
        // A running relocation A -> B counts as already on B.
        let cur = [("RELOCATING", Some(true), Some("A"), Some("B"))];
        assert!(shard_moves(&cur, &["B"]).is_empty());
        // ... and moves on when the desired node is yet another one.
        assert_eq!(shard_moves(&cur, &["C"]), [("B", "C", Some(true))]);
        // ES may list both ends of the relocation.
        let cur = [
            ("RELOCATING", Some(true), Some("A"), Some("B")),
            ("INITIALIZING", Some(true), Some("B"), Some("A")),
        ];
        assert!(shard_moves(&cur, &["B"]).is_empty());
        // Unassigned copies are not moves, even with a desired node.
        let cur = [("UNASSIGNED", Some(false), None, None)];
        assert!(shard_moves(&cur, &["B"]).is_empty());
        // More current copies than desired nodes: nothing to pair with.
        let cur = [
            ("STARTED", Some(true), Some("A"), None),
            ("STARTED", Some(false), Some("B"), None),
        ];
        assert!(shard_moves(&cur, &["C"]).len() == 1);
    }

    const BALANCE: &str = r#"{
      "stats": {"computation_active": false, "computation_submitted": 5, "computation_executed": 5,
                "computed_shard_movements": 2, "unassigned_shards": 1, "total_allocations": 6,
                "undesired_allocations": 2, "undesired_allocations_ratio": 0.33},
      "routing_table": {
        "idx-a": {"0": {"current":[{"state":"STARTED","primary":true,"node":"id1","relocating_node":null}],
                        "desired":{"node_ids":["id2"],"unassigned":0}},
                  "1": {"current":[{"state":"STARTED","primary":true,"node":"id1","relocating_node":null}],
                        "desired":{"node_ids":["id1"],"unassigned":0}}},
        "idxAb": {"0": {"current":[{"state":"STARTED","primary":false,"node":"id3","relocating_node":null},
                                       {"state":"UNASSIGNED","primary":true,"node":null,"relocating_node":null}],
                             "desired":{"node_ids":["id2","id4"],"unassigned":0}}}
      },
      "cluster_info": {"nodes": {"id1": {"node_name": "hot-1"}, "id2": {"node_name": "warm-1"}, "id3": {"node_name": "hot-3"}},
                       "shard_sizes": {"[idx-a][0][p]_bytes": 12}}
    }"#;

    #[test]
    fn parses_the_desired_balance_and_maps_node_ids() {
        let b = parse_balance(BALANCE.as_bytes()).expect("parse");
        assert_eq!(b.shards, 3);
        assert_eq!(b.total_moves, 2);
        let stats = b.stats.clone().expect("stats");
        assert_eq!(stats.undesired_allocations, Some(2));
        assert_eq!(stats.converged, Some(true));
        let names = HashMap::from([("id4".to_owned(), "warm-9".to_owned())]);
        let data = planned_from_balance(b, &names, None);
        assert!(data.available && !data.truncated);
        let mut moves = data.moves.clone();
        moves.sort_by(|a, b| a.index.cmp(&b.index));
        assert_eq!(
            moves[0],
            PlannedMove {
                index: "idx-a".to_owned(),
                shard: 0,
                primary: Some(true),
                from: Some("hot-1".to_owned()),
                to: Some("warm-1".to_owned()),
                bytes: None,
            }
        );
        // Escapes in names are decoded; the fallback map names id4; ids stay ids when unknown.
        assert_eq!(moves[1].index, "idxAb");
        assert_eq!(moves[1].from.as_deref(), Some("hot-3"));
        assert_eq!(moves[1].to.as_deref(), Some("warm-1"));
    }

    /// A live capture of ES 9.3 (two shards of one index, trimmed to what matters, with the fields
    /// `filter_path` drops left in): shard 3 has a STARTED primary on an undesired node, shard 4 has a
    /// RELOCATING primary (node_is_desired false, relocating_node_is_desired true), shard 5 is where
    /// it should be. `undesired_allocations` counts both undesired copies; only the STARTED one is a
    /// planned move, because the relocating one is already running (and is on the Active tab).
    const LIVE_BALANCE: &str = r#"{
      "stats": {"computation_active": false, "computation_submitted": 68, "computation_executed": 68,
                "computed_shard_movements": 58, "unassigned_shards": 0, "total_allocations": 6,
                "undesired_allocations": 2, "undesired_allocations_ratio": 0.33},
      "routing_table": {"preview-live": {
        "3": {"current": [
          {"index": "preview-live", "shard_id": 3, "state": "STARTED", "primary": true, "node": "n-hot3", "node_is_desired": false, "relocating_node": null, "relocating_node_is_desired": null},
          {"index": "preview-live", "shard_id": 3, "state": "STARTED", "primary": false, "node": "n-warm1", "node_is_desired": true, "relocating_node": null, "relocating_node_is_desired": null}],
          "desired": {"node_ids": ["n-warm1", "n-warm2"], "total": 2, "unassigned": 0, "ignored": 0}},
        "4": {"current": [
          {"index": "preview-live", "shard_id": 4, "state": "RELOCATING", "primary": true, "node": "n-hot3", "node_is_desired": false, "relocating_node": "n-warm2", "relocating_node_is_desired": true},
          {"index": "preview-live", "shard_id": 4, "state": "STARTED", "primary": false, "node": "n-warm1", "node_is_desired": true, "relocating_node": null, "relocating_node_is_desired": null}],
          "desired": {"node_ids": ["n-warm1", "n-warm2"], "total": 2, "unassigned": 0, "ignored": 0}},
        "5": {"current": [
          {"index": "preview-live", "shard_id": 5, "state": "STARTED", "primary": true, "node": "n-warm1", "node_is_desired": true, "relocating_node": null, "relocating_node_is_desired": null},
          {"index": "preview-live", "shard_id": 5, "state": "STARTED", "primary": false, "node": "n-warm2", "node_is_desired": true, "relocating_node": null, "relocating_node_is_desired": null}],
          "desired": {"node_ids": ["n-warm1", "n-warm2"], "total": 2, "unassigned": 0, "ignored": 0}}}},
      "cluster_info": {"nodes": {"n-hot3": {"node_name": "es9-hot-3"}, "n-warm1": {"node_name": "es9-warm-1"}, "n-warm2": {"node_name": "es9-warm-2"}}}
    }"#;

    #[test]
    fn a_running_move_is_undesired_in_the_stats_but_is_not_a_planned_move() {
        let b = parse_balance(LIVE_BALANCE.as_bytes()).expect("parse");
        assert_eq!(
            b.stats.as_ref().and_then(|s| s.undesired_allocations),
            Some(2)
        );
        // Every planned move is one STARTED copy off its desired node: the relocating copy is not
        // listed, and the list has no entry that Elasticsearch would not carry out.
        assert_eq!(b.total_moves, 1);
        let data = planned_from_balance(b, &HashMap::new(), None);
        assert_eq!(data.moves.len(), 1);
        assert_eq!(
            (
                data.moves[0].shard,
                data.moves[0].from.as_deref(),
                data.moves[0].to.as_deref()
            ),
            (3, Some("es9-hot-3"), Some("es9-warm-2"))
        );
    }

    #[test]
    fn unexpected_shapes_are_reported_not_panicked_on() {
        assert!(parse_balance(b"[]").is_err());
        assert!(parse_balance(b"{}").is_err(), "no routing_table");
        assert!(parse_balance(b"not json").is_err());
        assert!(parse_balance(br#"{"routing_table":{"i":{"zero":{}}}}"#).is_err());
        assert!(parse_balance(br#"{"routing_table":{"i":[]}}"#).is_err());
        // Missing optional parts are fine.
        let b = parse_balance(br#"{"routing_table":{"i":{"0":{}}},"future_key":[1,2]}"#)
            .expect("parse");
        assert_eq!((b.shards, b.total_moves), (1, 0));
    }

    #[test]
    fn the_move_cap_keeps_a_sample_and_counts_all() {
        let mut body = String::from(r#"{"routing_table":{"#);
        let n = MAX_PLANNED_MOVES + 7;
        for i in 0..n {
            if i > 0 {
                body.push(',');
            }
            body.push_str(&format!(
                r#""i{i}":{{"0":{{"current":[{{"state":"STARTED","primary":true,"node":"a"}}],"desired":{{"node_ids":["b"]}}}}}}"#
            ));
        }
        body.push_str("}}");
        let b = parse_balance(body.as_bytes()).expect("parse");
        assert_eq!(b.total_moves, n as u64);
        assert_eq!(b.moves.len(), MAX_PLANNED_MOVES);
        let data = planned_from_balance(b, &HashMap::new(), None);
        assert!(data.truncated);
        assert_eq!(data.total_moves, n as u64);
    }

    #[test]
    fn planned_window_filters_sorts_and_pages() {
        let b = parse_balance(BALANCE.as_bytes()).expect("parse");
        let data = planned_from_balance(b, &HashMap::new(), None);
        let q = |f: &dyn Fn(&mut PlannedQuery)| {
            let mut q = PlannedQuery::default();
            f(&mut q);
            PlannedWindowQuery::parse(&q).expect("query")
        };
        let w = planned_window(&data, &q(&|_| {}));
        assert_eq!((w.total, w.matched, w.total_moves), (2, 2, 2));
        assert_eq!(w.rows[0].index, "idx-a");
        let w = planned_window(&data, &q(&|q| q.q = Some("hot-3".to_owned())));
        assert_eq!(w.matched, 1);
        let w = planned_window(
            &data,
            &q(&|q| {
                q.sort = Some("from".to_owned());
                q.dir = Some("desc".to_owned());
            }),
        );
        assert_eq!(w.rows[0].from.as_deref(), Some("hot-3"));
        let w = planned_window(&data, &q(&|q| q.offset = Some(5)));
        assert!(w.rows.is_empty());
        assert_eq!(w.matched, 2);
    }

    #[test]
    fn planned_free_text_searches_every_column() {
        let b = parse_balance(BALANCE.as_bytes()).expect("parse");
        let data = planned_from_balance(b, &HashMap::new(), None);
        let run = |text: &str| {
            let q = PlannedWindowQuery::parse(&PlannedQuery {
                q: Some(text.to_owned()),
                ..Default::default()
            })
            .expect("query");
            planned_window(&data, &q)
                .rows
                .into_iter()
                .map(|r| r.index)
                .collect::<Vec<_>>()
        };
        assert_eq!(run("warm-1"), ["idx-a", "idxAb"]);
        assert_eq!(run("hot-1 warm-1 primary"), ["idx-a"]);
        assert_eq!(run("replica"), ["idxAb"]);
        assert!(run("hot-1 hot-3").is_empty());
        assert!(run("zzz").is_empty());
    }

    #[test]
    fn unavailable_statuses_are_recognized() {
        let f = |status| crate::error::EsFailure {
            status,
            kind: None,
            reason: None,
            privilege: None,
            ..Default::default()
        };
        assert_eq!(unavailable_status(&EsError::NotFound(f(404))), Some(404));
        assert_eq!(unavailable_status(&EsError::Forbidden(f(403))), Some(403));
        assert_eq!(unavailable_status(&EsError::Es(f(400))), Some(400));
        assert_eq!(unavailable_status(&EsError::Es(f(405))), Some(405));
        assert_eq!(unavailable_status(&EsError::Es(f(500))), None);
        assert_eq!(unavailable_status(&EsError::Unauthorized(f(401))), None);
        assert_eq!(unavailable_status(&EsError::Unavailable("x".into())), None);
    }

    #[test]
    fn settings_use_transient_then_persistent_then_default() {
        let body = json!({
            "persistent": {"cluster": {"routing": {"allocation": {"enable": "primaries",
                           "node_concurrent_recoveries": "4"}}}},
            "transient": {"cluster": {"routing": {"allocation": {"node_concurrent_recoveries": "8"}}}},
            "defaults": {"cluster": {"routing": {"rebalance": {"enable": "all"},
                         "allocation": {"node_concurrent_recoveries": "2", "cluster_concurrent_rebalance": "2"}}},
                         "indices": {"recovery": {"max_bytes_per_sec": "40mb"}}}
        });
        let s = settings_from(&body).settings;
        let get = |key: &str| s.iter().find(|x| x.key == key).expect("key");
        let c = get("cluster.routing.allocation.node_concurrent_recoveries");
        assert_eq!(
            (c.value.as_deref(), c.source.as_str()),
            (Some("8"), "transient")
        );
        let e = get("cluster.routing.allocation.enable");
        assert_eq!(
            (e.value.as_deref(), e.source.as_str()),
            (Some("primaries"), "persistent")
        );
        let r = get("indices.recovery.max_bytes_per_sec");
        assert_eq!(
            (r.value.as_deref(), r.source.as_str()),
            (Some("40mb"), "default")
        );
        let missing = get("cluster.routing.allocation.node_concurrent_incoming_recoveries");
        assert_eq!(
            (missing.value.clone(), missing.source.as_str()),
            (None, "unset")
        );
        // Flat keys work as well.
        let flat = json!({"defaults": {"indices.recovery.max_bytes_per_sec": "10mb"}});
        let s = settings_from(&flat).settings;
        assert_eq!(
            s.iter()
                .find(|x| x.key == "indices.recovery.max_bytes_per_sec")
                .and_then(|x| x.value.clone())
                .as_deref(),
            Some("10mb")
        );
    }

    #[test]
    fn explain_is_digested_and_bounded() {
        let mut nodes = Vec::new();
        for i in 0..80 {
            nodes.push(json!({
                "node_id": format!("id{i}"), "node_name": format!("n{i}"), "node_decision": "no",
                "weight_ranking": i,
                "deciders": [{"decider": "filter", "decision": "NO", "explanation": "x".repeat(2000)}]
            }));
        }
        let v = json!({
            "index": "idx", "shard": 2, "primary": false, "current_state": "unassigned",
            "unassigned_info": {"reason": "NODE_LEFT", "last_allocation_status": "no_attempt"},
            "can_allocate": "no", "allocate_explanation": "cannot allocate",
            "node_allocation_decisions": nodes
        });
        let d = digest_explain("idx", 2, false, &v);
        assert_eq!(d.current_state.as_deref(), Some("unassigned"));
        assert_eq!(d.unassigned_reason.as_deref(), Some("NODE_LEFT"));
        assert_eq!(d.nodes.len(), MAX_EXPLAIN_NODES);
        assert!(d.truncated);
        assert!(d.nodes[0].deciders[0].explanation.chars().count() <= MAX_EXPLAIN_TEXT + 1);
        assert_eq!(d.facts[0].label, "can_allocate");
        assert_eq!(d.facts[0].explanation.as_deref(), Some("cannot allocate"));
        // A started shard: remain and rebalance decisions, current node name.
        let v = json!({
            "index": "idx", "shard": 0, "primary": true, "current_state": "started",
            "current_node": {"id": "x", "name": "hot-1", "weight_ranking": 1},
            "can_remain_on_current_node": "yes",
            "can_rebalance_cluster": "no",
            "can_rebalance_cluster_decisions": [{"decider": "rebalance_only_when_active", "decision": "NO", "explanation": "e"}],
            "can_rebalance_to_other_node": "no", "rebalance_explanation": "no better node"
        });
        let d = digest_explain("idx", 0, true, &v);
        assert_eq!(d.current_node.as_deref(), Some("hot-1"));
        assert_eq!(d.facts.len(), 3);
        assert_eq!(d.facts[1].deciders.len(), 1);
        assert!(!d.truncated);
        // Garbage in, empty digest out.
        let d = digest_explain("i", 1, true, &json!("nope"));
        assert_eq!((d.index.as_str(), d.shard, d.nodes.len()), ("i", 1, 0));
    }

    #[test]
    fn explain_requests_are_validated() {
        assert!(validate_explain(None, Some(0)).is_err());
        assert!(validate_explain(Some(""), Some(0)).is_err());
        assert!(validate_explain(Some("a*"), Some(0)).is_err());
        assert!(validate_explain(Some("a,b"), Some(0)).is_err());
        assert!(validate_explain(Some("ok"), None).is_err());
        assert!(validate_explain(Some("ok"), Some(70_000)).is_err());
        assert_eq!(
            validate_explain(Some("ok"), Some(3)).expect("ok"),
            ("ok".to_owned(), 3)
        );
    }

    /// Three nodes hold copies of `big` (shard 0 on a and b, shard 1 on a), `small` and `closed`.
    fn sized_snapshot() -> ClusterSnapshot {
        let node = |n: &str| {
            format!(
                r#"{{"name":"{n}","ip":"10.0.0.1","node.role":"dim","master":"-","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"}}"#
            )
        };
        let nodes = format!("[{},{},{},{}]", node("a"), node("b"), node("c"), node("d"));
        let idx = |n: &str, st: &str| {
            format!(
                r#"{{"index":"{n}","uuid":"u{n}","health":"green","status":"open","pri":"1","rep":"1","docs.count":"1","store.size":"{st}","pri.store.size":"{st}","creation.date":"1"}}"#
            )
        };
        let indices = format!("[{},{}]", idx("big", "700"), idx("small", "10"));
        let shards = r#"[
          {"index":"big","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"500","node":"a","unassigned.reason":null},
          {"index":"big","shard":"0","prirep":"r","state":"STARTED","docs":"1","store":"500","node":"b","unassigned.reason":null},
          {"index":"big","shard":"1","prirep":"p","state":"STARTED","docs":"1","store":"200","node":"a","unassigned.reason":null},
          {"index":"big","shard":"2","prirep":"p","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"NODE_LEFT"},
          {"index":"small","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":null,"node":"c","unassigned.reason":null}
        ]"#;
        ClusterSnapshot::from_bodies(
            indices.as_bytes(),
            shards.as_bytes(),
            nodes.as_bytes(),
            br#"{"status":"green"}"#,
            false,
            1,
        )
        .expect("snapshot")
    }

    /// A desired balance with one move per `(index, shard, from, to)`; ids are the names.
    fn balance_of(moves: &[(&str, u32, &str, &str)]) -> Balance {
        let mut table = serde_json::Map::new();
        for (index, shard, from, to) in moves {
            let entry = table
                .entry((*index).to_owned())
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("object");
            entry.insert(
                shard.to_string(),
                json!({"current":[{"state":"STARTED","primary":true,"node":from}],
                       "desired":{"node_ids":[to]}}),
            );
        }
        let body = json!({"routing_table": table}).to_string();
        parse_balance(body.as_bytes()).expect("parse")
    }

    fn pairs(b: &Balance) -> Vec<(u32, String, String)> {
        b.refs
            .iter()
            .map(|r| {
                (
                    r.shard,
                    b.node_ids[r.from as usize].clone(),
                    b.node_ids[r.to as usize].clone(),
                )
            })
            .collect()
    }

    #[test]
    fn pair_by_zone_uncrosses_the_copies_of_one_shard() {
        // Both copies move: a (dc1) and b (dc2) go to d (dc2) and c (dc1); the desired list is
        // in the order d, c, so the listing order would pair a -> d and b -> c.
        let body = json!({"routing_table": {"i": {
            "0": {"current": [
                    {"state":"STARTED","primary":true,"node":"a"},
                    {"state":"STARTED","primary":false,"node":"b"}],
                  "desired": {"node_ids": ["d", "c"]}},
            "1": {"current": [{"state":"STARTED","primary":true,"node":"a"}],
                  "desired": {"node_ids": ["d"]}}
        }}})
        .to_string();
        let zone = |n: &str| match n {
            "a" | "c" => Some("dc1".to_owned()),
            "b" | "d" => Some("dc2".to_owned()),
            _ => None,
        };
        let mut b = parse_balance(body.as_bytes()).expect("parse");
        let listing = pairs(&b);
        assert_eq!(listing[0], (0, "a".into(), "d".into()));
        assert_eq!(listing[1], (0, "b".into(), "c".into()));
        pair_by_zone(&mut b, &HashMap::new(), &zone);
        let got = pairs(&b);
        assert_eq!(got[0], (0, "a".into(), "c".into()));
        assert_eq!(got[1], (0, "b".into(), "d".into()));
        // A single move of a shard is left alone, whatever its zone.
        assert_eq!(got[2], (1, "a".into(), "d".into()));
        // Without any zone the listing order stays.
        let mut b = parse_balance(body.as_bytes()).expect("parse");
        pair_by_zone(&mut b, &HashMap::new(), &|_| None);
        assert_eq!(pairs(&b), listing);
        // A copy with no zone match takes the first target left.
        let mut b = parse_balance(body.as_bytes()).expect("parse");
        pair_by_zone(&mut b, &HashMap::new(), &|n| {
            (n == "a").then(|| "dc9".to_owned())
        });
        assert_eq!(pairs(&b)[0], (0, "a".into(), "d".into()));
    }

    #[test]
    fn planned_sizes_match_by_index_shard_and_source_node() {
        let snap = sized_snapshot();
        let sizes = SnapshotSizes::new(&snap);
        assert_eq!(sizes.size("big", 0, "a"), Some(500));
        assert_eq!(sizes.size("big", 0, "b"), Some(500));
        assert_eq!(sizes.size("big", 1, "a"), Some(200));
        // The copy is not on that node, the shard does not exist, the index is not known.
        assert_eq!(sizes.size("big", 1, "b"), None);
        assert_eq!(sizes.size("big", 9, "a"), None);
        assert_eq!(sizes.size("nope", 0, "a"), None);
        assert_eq!(sizes.size("big", 0, "zzz"), None);
        // No size reported, or unassigned: unknown.
        assert_eq!(sizes.size("small", 0, "c"), None);
        assert_eq!(sizes.size("big", 2, "a"), None);
    }

    #[test]
    fn planned_moves_carry_bytes_and_unknown_sizes_are_counted() {
        let snap = sized_snapshot();
        let b = balance_of(&[
            ("big", 0, "a", "c"),
            ("big", 1, "a", "d"),
            ("small", 0, "c", "d"),
            ("gone", 0, "a", "b"),
        ]);
        assert_eq!(b.refs.len(), 4);
        let sizes = SnapshotSizes::new(&snap);
        let data = planned_from_balance(b, &HashMap::new(), Some(&sizes));
        assert_eq!(data.total_moves, 4);
        assert_eq!(data.moves_bytes_total, 700);
        assert_eq!(
            data.moves_unknown_size, 2,
            "small has no size, gone is not in the snapshot"
        );
        let bytes: Vec<(String, Option<u64>)> = data
            .moves
            .iter()
            .map(|m| (m.index.clone(), m.bytes))
            .collect();
        assert!(bytes.contains(&("big".to_owned(), Some(500))));
        assert!(bytes.contains(&("big".to_owned(), Some(200))));
        assert!(bytes.contains(&("small".to_owned(), None)));
        // d receives 200 + 0 (small, unknown) in 2 moves, c receives 500, b receives 0 (unknown).
        let t: Vec<(&str, u64, u64)> = data
            .target_nodes
            .iter()
            .map(|t| (t.name.as_str(), t.moves, t.bytes))
            .collect();
        assert_eq!(t, [("c", 1, 500), ("d", 2, 200), ("b", 1, 0)]);
        assert_eq!(data.target_nodes_more, 0);
        // Without a snapshot every size is unknown and the totals say so.
        let none = planned_from_balance(balance_of(&[("big", 0, "a", "c")]), &HashMap::new(), None);
        assert_eq!((none.moves_bytes_total, none.moves_unknown_size), (0, 1));
        assert_eq!(none.moves[0].bytes, None);
    }

    #[test]
    fn the_byte_total_covers_all_moves_not_only_the_capped_list() {
        // One shard of 10 bytes on node a, then MAX + 7 moves that all read it.
        let n = MAX_PLANNED_MOVES + 7;
        let list: Vec<(String, u32, &str, &str)> = (0..n)
            .map(|i| {
                (
                    format!("i{i}"),
                    0u32,
                    "a",
                    if i % 2 == 0 { "x" } else { "y" },
                )
            })
            .collect();
        let refs: Vec<(&str, u32, &str, &str)> = list
            .iter()
            .map(|(i, s, f, t)| (i.as_str(), *s, *f, *t))
            .collect();
        let b = balance_of(&refs);
        assert_eq!(b.moves.len(), MAX_PLANNED_MOVES);
        assert_eq!(b.refs.len(), n);
        let sizer = |_: &str, _: u32, _: &str| Some(10u64);
        let data = planned_from_balance(b, &HashMap::new(), Some(&sizer));
        assert!(data.truncated);
        assert_eq!(data.moves.len(), MAX_PLANNED_MOVES);
        assert_eq!(data.moves_bytes_total, 10 * n as u64);
        assert_eq!(data.moves_unknown_size, 0);
        // The per-target summary also covers all moves: x gets the even ones.
        let x = data.target_nodes.iter().find(|t| t.name == "x").expect("x");
        assert_eq!(x.moves, n.div_ceil(2) as u64);
        assert_eq!(x.bytes, 10 * x.moves);
        // The rows hold sizes for the kept moves only.
        assert!(data.moves.iter().all(|m| m.bytes == Some(10)));
    }

    #[test]
    fn target_nodes_are_ordered_by_bytes_capped_and_the_rest_is_counted() {
        // 105 targets t000..t104; target i receives one move of i * 10 bytes (t000 has none).
        let list: Vec<(String, String)> = (0..105)
            .map(|i| (format!("i{i}"), format!("t{i:03}")))
            .collect();
        let refs: Vec<(&str, u32, &str, &str)> = list
            .iter()
            .map(|(i, t)| (i.as_str(), 0u32, "a", t.as_str()))
            .collect();
        let sizer =
            |index: &str, _: u32, _: &str| Some(index[1..].parse::<u64>().expect("number") * 10);
        let data = planned_from_balance(balance_of(&refs), &HashMap::new(), Some(&sizer));
        assert_eq!(data.target_nodes.len(), MAX_TARGET_NODES);
        assert_eq!(data.target_nodes_more, 5);
        assert_eq!(data.target_nodes[0].name, "t104");
        assert_eq!(data.target_nodes[0].bytes, 1040);
        assert!(
            data.target_nodes
                .windows(2)
                .all(|w| w[0].bytes >= w[1].bytes)
        );
        // Equal bytes order by moves, then by name.
        let tie = planned_from_balance(
            balance_of(&[
                ("p", 0, "a", "n2"),
                ("q", 0, "a", "n1"),
                ("r", 0, "a", "n1"),
            ]),
            &HashMap::new(),
            Some(&|_: &str, _: u32, _: &str| Some(0u64)),
        );
        let order: Vec<&str> = tie.target_nodes.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(order, ["n1", "n2"]);
    }

    #[test]
    fn source_nodes_sum_what_leaves_each_node_over_all_moves() {
        // a loses 3 shards (100 + 200 + unknown), b loses 1 (50); targets are irrelevant here.
        let sizer = |index: &str, _: u32, from: &str| match (index, from) {
            ("i0", "a") => Some(100u64),
            ("i1", "a") => Some(200),
            ("i3", "b") => Some(50),
            _ => None,
        };
        let data = planned_from_balance(
            balance_of(&[
                ("i0", 0, "a", "x"),
                ("i1", 0, "a", "y"),
                ("i2", 0, "a", "x"),
                ("i3", 0, "b", "y"),
            ]),
            &HashMap::new(),
            Some(&sizer),
        );
        let s: Vec<(&str, u64, u64)> = data
            .source_nodes
            .iter()
            .map(|n| (n.name.as_str(), n.moves, n.bytes))
            .collect();
        assert_eq!(s, [("a", 3, 300), ("b", 1, 50)]);
        assert_eq!(data.source_nodes_more, 0);
        // The sources agree with the totals.
        assert_eq!(
            data.source_nodes.iter().map(|n| n.bytes).sum::<u64>(),
            data.moves_bytes_total
        );
        assert_eq!(
            data.source_nodes.iter().map(|n| n.moves).sum::<u64>(),
            data.total_moves
        );
    }

    #[test]
    fn source_nodes_cover_moves_beyond_the_list_cap_and_are_capped_themselves() {
        // MAX + 7 moves, one per source node: the node summary is not capped at the list cap,
        // only at MAX_SOURCE_NODES, and the rest is counted.
        let n = MAX_SOURCE_NODES + 7;
        let list: Vec<(String, String)> = (0..n)
            .map(|i| (format!("i{i}"), format!("s{i:04}")))
            .collect();
        let refs: Vec<(&str, u32, &str, &str)> = list
            .iter()
            .map(|(i, s)| (i.as_str(), 0u32, s.as_str(), "t"))
            .collect();
        let sizer = |index: &str, _: u32, _: &str| Some(index[1..].parse::<u64>().expect("number"));
        let data = planned_from_balance(balance_of(&refs), &HashMap::new(), Some(&sizer));
        assert_eq!(data.source_nodes.len(), MAX_SOURCE_NODES);
        assert_eq!(data.source_nodes_more, 7);
        assert_eq!(data.source_nodes[0].name, format!("s{:04}", n - 1));
        assert!(
            data.source_nodes
                .windows(2)
                .all(|w| w[0].bytes >= w[1].bytes)
        );
        let w = planned_window(
            &data,
            &PlannedWindowQuery::parse(&PlannedQuery::default()).expect("query"),
        );
        assert_eq!(w.source_nodes.len(), MAX_SOURCE_NODES);
        assert_eq!(w.source_nodes_more, 7);
    }

    #[test]
    fn the_refused_desired_balance_names_the_manage_privilege() {
        let r = unavailable_reason(403);
        assert!(r.contains("\"manage\"") && r.contains("cluster:admin/desired_balance/get"));
        assert!(r.contains("\"monitor\" is not enough"));
        assert!(unavailable_reason(404).contains("404"));
        assert!(unavailable_reason(501).contains("501"));
    }

    #[test]
    fn planned_window_sorts_by_bytes_with_unknown_last_and_carries_the_totals() {
        let snap = sized_snapshot();
        let b = balance_of(&[
            ("small", 0, "c", "d"),
            ("big", 1, "a", "d"),
            ("big", 0, "a", "c"),
        ]);
        let sizes = SnapshotSizes::new(&snap);
        let data = planned_from_balance(b, &HashMap::new(), Some(&sizes));
        let q = |dir: &str| {
            PlannedWindowQuery::parse(&PlannedQuery {
                sort: Some("bytes".to_owned()),
                dir: Some(dir.to_owned()),
                ..PlannedQuery::default()
            })
            .expect("query")
        };
        let w = planned_window(&data, &q("desc"));
        let sizes: Vec<Option<u64>> = w.rows.iter().map(|r| r.bytes).collect();
        assert_eq!(sizes, [Some(500), Some(200), None]);
        let w = planned_window(&data, &q("asc"));
        let sizes: Vec<Option<u64>> = w.rows.iter().map(|r| r.bytes).collect();
        assert_eq!(
            sizes,
            [Some(200), Some(500), None],
            "unknown sizes stay last"
        );
        assert_eq!((w.moves_bytes_total, w.moves_unknown_size), (700, 1));
        assert_eq!(w.target_nodes.len(), 2);
        assert_eq!(w.target_nodes[0].name, "c");
    }

    #[test]
    fn durations_parse() {
        let p = |s: &str| parse_duration_ms(&Some(s.to_owned()));
        assert_eq!(p("76"), Some(76));
        assert_eq!(p("350ms"), Some(350));
        assert_eq!(p("1.2s"), Some(1200));
        assert_eq!(p("2m"), Some(120_000));
        assert_eq!(p("1.5h"), Some(5_400_000));
        assert_eq!(p("500micros"), Some(1));
        assert_eq!(p("x"), None);
        assert_eq!(p("3weeks"), None);
    }
}
