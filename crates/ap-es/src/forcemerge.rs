//! The force merge advisor: `GET /c/{c}/forcemerge/advice` (per index) and
//! `GET /c/{c}/forcemerge/ilm` (per ILM policy). Read-only; nothing is merged here (the action
//! goes through the operations of the Indices screen).
//!
//! Segment data is heavy (`_cat/segments` has a row per segment and shard copy), so it is read
//! only for the candidates of the requested page:
//!
//! 1. A pre-filter over the cluster snapshot (and the cached data stream, alias, ILM, and rate
//!    sources) sorts every index into `candidate`, `do_not_write_index`, or `skipped` without any
//!    segment call: closed, system, frozen and searchable snapshot indices, write indices,
//!    indices that are indexing now, unhealthy and empty indices, small shards, young indices,
//!    and indices that are deleted soon.
//! 2. Candidates are listed first (largest primary data first). The segments of the candidates
//!    in the requested page (at most `max_candidates`) come from `_cat/segments` over their
//!    exact names, in a few bounded requests.
//! 3. [`decide`] turns the numbers into a verdict and reason codes. The wording lives in the
//!    frontend.
//!
//! A whole answer is cached for [`TTL`] per (cluster, user, query) with single-flight. The
//! thresholds come from the `[force_merge]` section of the config.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use ap_api::{
    ForceMergeIlmFinding, ForceMergeIlmPolicy, ForceMergeIlmResponse, ForceMergeNote,
    ForceMergeQuery, ForceMergeResponse, ForceMergeRow, ForceMergeThresholds, ForceMergeVerdict,
    IlmIndexRow, Watermarks,
};
use ap_config::ForceMergeConfig;
use serde::Deserialize;
use serde_json::Value;

use crate::aliases::AliasTable;
use crate::client::{BasicAuth, EsClient};
use crate::datastreams::DataStreamTable;
use crate::detail::{path_segment, validate_index_name};
use crate::error::EsError;
use crate::ilm::{ExplainFetch, ExplainTable, IlmCaches, PolicyTable, age_to_ms, fetch_explain};
use crate::opsinsight::{OpsInsightCache, fetch_parse, json_err, run_build};
use crate::query::QueryError;
use crate::rates::{IndexActivity, lenient_u64};
use crate::relocating::RelocationCache;
use crate::snapshot::{ClusterSnapshot, now_ms};
use crate::tables::{NONE_ID, NULL_U64, ShardState, role};
use crate::ttlcache::TtlCache;
use crate::watermarks::marks_for;
use crate::workprogress::Progress;

// ---------------------------------------------------------------- constants

/// How long a finished answer is reused.
pub const TTL: Duration = Duration::from_secs(10);
pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 200;
/// Segments per shard a merge leaves behind.
pub const TARGET_SEGMENTS: u32 = 1;
/// A shard of at least this size gets the `huge_shard` note (a merge needs that much free disk).
pub const HUGE_SHARD_BYTES: u64 = 50 * (1 << 30);
/// A node with at least this many merges running at the same time counts as busy merging.
pub const BUSY_MERGES_PER_NODE: u64 = 4;
/// Longest request path of a `_cat/segments` call (Elasticsearch refuses request lines over 4 KB).
const MAX_PATH_BYTES: usize = 3_500;
/// Chunks of one fetch that run at the same time.
const MAX_PARALLEL_CHUNKS: usize = 3;
const GIB: u64 = 1 << 30;
const DAY_MS: f64 = 86_400_000.0;
const NON_FROZEN_DATA_ROLES: u16 = role::COLD | role::DATA | role::HOT | role::CONTENT | role::WARM;

const SEGMENT_COLUMNS: &str =
    "index,shard,prirep,segment,docs.count,docs.deleted,size,committed,searchable";
const MERGE_STATS_PATH: &str =
    "/_nodes/stats/indices/merge?filter_path=nodes.*.indices.merges.current";

// ---------------------------------------------------------------- the cache

/// The finished answers, one per (cluster, user, query).
pub struct ForceMergeCache {
    advice: TtlCache<ForceMergeResponse>,
    pile_ups: TtlCache<Vec<PileUpGroup>>,
}

impl Default for ForceMergeCache {
    fn default() -> Self {
        Self {
            advice: TtlCache::new(TTL),
            pile_ups: TtlCache::new(TTL),
        }
    }
}

/// The cached sources the advice reads (all best effort except the snapshot).
pub struct Sources<'a> {
    pub streams: &'a TtlCache<DataStreamTable>,
    pub aliases: &'a TtlCache<AliasTable>,
    pub ilm: &'a IlmCaches,
    pub ops: &'a OpsInsightCache,
    pub relocation: &'a RelocationCache,
}

/// Everything one request needs.
pub struct Inputs<'a> {
    pub client: &'a EsClient,
    pub auth: &'a BasicAuth,
    pub cluster: &'a str,
    pub user_key: &'a str,
    pub snapshot: Arc<ClusterSnapshot>,
    pub sources: Sources<'a>,
    pub config: &'a ForceMergeConfig,
    /// Where the run reports its progress (does nothing unless the caller asked for it).
    pub progress: Progress,
}

impl ForceMergeCache {
    pub fn sweep(&self) -> usize {
        self.advice.sweep() + self.pile_ups.sweep()
    }

    /// The policies without a forcemerge action whose warm or cold indices pile up segments,
    /// from a run no older than [`TTL`] (see [`decide_pile_up`]).
    pub async fn pile_ups(&self, inputs: Inputs<'_>) -> Result<Arc<Vec<PileUpGroup>>, EsError> {
        self.pile_ups
            .get(inputs.cluster, inputs.user_key, || {
                collect_pile_ups(&inputs)
            })
            .await
    }

    /// The advice for `query`, from a run no older than [`TTL`].
    pub async fn advice(
        &self,
        inputs: Inputs<'_>,
        query: &ParsedQuery,
    ) -> Result<Arc<ForceMergeResponse>, EsError> {
        let key = format!("{}\u{1}{}", inputs.user_key, query.key());
        self.advice
            .get(inputs.cluster, &key, || execute(&inputs, query))
            .await
    }
}

// ---------------------------------------------------------------- the query

/// A validated request.
#[derive(Debug, Clone)]
pub struct ParsedQuery {
    offset: usize,
    limit: usize,
    verdict: Option<ForceMergeVerdict>,
    q_lc: String,
    /// The words of `q`: every one has to match a column the list knows before the segments
    /// are read (the index columns of the snapshot and the reason an index is skipped).
    terms: crate::search::Terms,
}

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

impl ParsedQuery {
    pub fn parse(q: &ForceMergeQuery) -> Result<Self, QueryError> {
        let limit = q.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
        if limit == 0 {
            return Err(bad("limit must be at least 1"));
        }
        let verdict = match q.verdict.as_deref().map(str::trim) {
            None | Some("") | Some("all") => None,
            Some("recommended") => Some(ForceMergeVerdict::Recommended),
            Some("optional") => Some(ForceMergeVerdict::Optional),
            Some("not_useful") => Some(ForceMergeVerdict::NotUseful),
            Some("do_not_write_index") => Some(ForceMergeVerdict::DoNotWriteIndex),
            Some("skipped") => Some(ForceMergeVerdict::Skipped),
            Some(other) => {
                return Err(bad(format!(
                    "unknown verdict {other:?}: use recommended, optional, not_useful, do_not_write_index, or skipped"
                )));
            }
        };
        let text = q.q.as_deref().map(str::trim).unwrap_or("");
        if text.len() > 255 || text.bytes().any(|b| b.is_ascii_control()) {
            return Err(bad(
                "q must be at most 255 bytes without control characters",
            ));
        }
        Ok(Self {
            offset: q.offset.unwrap_or(0) as usize,
            limit: limit as usize,
            verdict,
            q_lc: text.to_lowercase(),
            terms: crate::search::Terms::new(Some(text)),
        })
    }

    fn key(&self) -> String {
        format!(
            "{}|{}|{:?}|{}",
            self.offset, self.limit, self.verdict, self.q_lc
        )
    }
}

// ---------------------------------------------------------------- pre-filter

/// What the pre-filter says about one index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Candidate,
    WriteIndex,
    Skipped,
}

/// One index after the pre-filter.
#[derive(Debug, Clone, Copy)]
struct Pre {
    i: u32,
    kind: Kind,
    /// Why it is not a candidate (empty for a candidate).
    reason: &'static str,
    /// Primary data, the sort key of the candidates.
    size: u64,
}

/// The cached sources joined to the snapshot, borrowed for one pass.
struct Ctx<'a> {
    snap: &'a ClusterSnapshot,
    cfg: &'a ForceMergeConfig,
    now: i64,
    streams: Option<&'a DataStreamTable>,
    alias_write: HashSet<&'a str>,
    explain: HashMap<&'a str, &'a IlmIndexRow>,
    /// Policy name to the age at which it deletes an index.
    delete_after: HashMap<&'a str, Option<i64>>,
    activity: Option<&'a IndexActivity>,
}

/// Lifecycle facts of one index.
struct Facts<'a> {
    age_days: Option<f64>,
    remaining_days: Option<f64>,
    policy: Option<&'a str>,
    phase: Option<&'a str>,
    newest_backing: bool,
}

impl<'a> Ctx<'a> {
    fn facts(&self, i: usize) -> Facts<'a> {
        let name = self.snap.indices.name(i);
        let backing = self.streams.and_then(|s| s.backing_facts(name));
        let explain = self.explain.get(name).copied();
        let policy = explain
            .and_then(|r| r.policy.as_deref())
            .or_else(|| backing.and_then(|b| b.policy));
        let phase = explain.and_then(|r| r.phase.as_deref());
        let origin = explain
            .and_then(|r| r.lifecycle_ms)
            .or_else(|| self.snap.indices.created_of(i));
        let age_ms = origin.map(|o| (self.now - o).max(0));
        let delete_after = backing
            .and_then(|b| b.retention)
            .and_then(age_to_ms)
            .or_else(|| {
                policy
                    .and_then(|p| self.delete_after.get(p))
                    .copied()
                    .flatten()
            });
        Facts {
            age_days: age_ms.map(|a| a as f64 / DAY_MS),
            remaining_days: age_ms
                .zip(delete_after)
                .map(|(age, del)| (del - age) as f64 / DAY_MS),
            policy,
            phase,
            newest_backing: backing.is_some_and(|b| b.newest),
        }
    }

    /// True when every started copy sits on a node that has the frozen role only.
    fn on_frozen_nodes_only(&self, i: usize) -> bool {
        let shards = &self.snap.shards;
        let rows = shards.by_index(self.snap.indices.len()).of(i);
        let mut seen = false;
        for &r in rows {
            let r = r as usize;
            if shards.state(r) != ShardState::Started {
                continue;
            }
            let node = shards.node.get(r).copied().unwrap_or(NONE_ID);
            let Some(mask) = self.snap.nodes.role_mask.get(node as usize).copied() else {
                return false;
            };
            if mask & role::FROZEN == 0 || mask & NON_FROZEN_DATA_ROLES != 0 {
                return false;
            }
            seen = true;
        }
        seen
    }

    fn pre(&self, i: usize) -> Pre {
        let idx = &self.snap.indices;
        let name = idx.name(i);
        let size = idx.pri_store_of(i).unwrap_or(0);
        let make = |kind, reason| Pre {
            i: i as u32,
            kind,
            reason,
            size,
        };
        let skip = |reason| make(Kind::Skipped, reason);
        if idx.closed.get(i).copied().unwrap_or(false) {
            return skip("closed");
        }
        if name.starts_with('.') && !name.starts_with(".ds-") {
            return skip("system");
        }
        let facts = self.facts(i);
        if name.starts_with("partial-") || name.starts_with("restored-") {
            return skip("searchable_snapshot");
        }
        if facts.phase == Some("frozen") || self.on_frozen_nodes_only(i) {
            return skip("frozen");
        }
        if facts.newest_backing || self.alias_write.contains(name) {
            return make(Kind::WriteIndex, "write_index");
        }
        if self.activity.is_some_and(|a| a.indexing.contains(name)) {
            return make(Kind::WriteIndex, "recent_indexing");
        }
        if idx.health_of(i) == Some(crate::tables::Health::Red) {
            return skip("unhealthy");
        }
        if idx.docs_of(i).unwrap_or(0) == 0 {
            return skip("empty");
        }
        let pri = u64::from(idx.pri.get(i).copied().unwrap_or(1).max(1));
        if self.cfg.min_shard_gb > 0 && size / pri < u64::from(self.cfg.min_shard_gb) * GIB {
            return skip("small_shards");
        }
        if self.cfg.min_age_days > 0
            && facts
                .age_days
                .is_some_and(|d| d < f64::from(self.cfg.min_age_days))
        {
            return skip("too_young");
        }
        if self.cfg.min_remaining_lifetime_days > 0
            && facts
                .remaining_days
                .is_some_and(|d| d < f64::from(self.cfg.min_remaining_lifetime_days))
        {
            return skip("short_lifetime");
        }
        make(Kind::Candidate, "")
    }
}

/// Group of the listing: candidates, then write indices, then the skipped ones.
fn group(kind: Kind) -> u8 {
    match kind {
        Kind::Candidate => 0,
        Kind::WriteIndex => 1,
        Kind::Skipped => 2,
    }
}

/// The whole listing, sorted: candidates (largest primary data first), write indices, skipped
/// (each by name). Pure.
fn prefilter(ctx: &Ctx<'_>) -> Vec<Pre> {
    let names = &ctx.snap.indices;
    let mut all: Vec<Pre> = (0..names.len()).map(|i| ctx.pre(i)).collect();
    all.sort_unstable_by(|a, b| {
        group(a.kind)
            .cmp(&group(b.kind))
            .then_with(|| {
                if a.kind == Kind::Candidate {
                    b.size.cmp(&a.size)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| names.name(a.i as usize).cmp(names.name(b.i as usize)))
    });
    all
}

// ---------------------------------------------------------------- segments

/// One segment row of a primary shard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentRaw {
    pub index: String,
    pub shard: u32,
    pub primary: bool,
    pub docs: u64,
    pub deleted: u64,
    pub size: u64,
}

#[derive(Deserialize)]
struct CatSegmentRow {
    index: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    shard: Option<u64>,
    prirep: Option<String>,
    #[serde(rename = "docs.count", default, deserialize_with = "lenient_u64")]
    docs: Option<u64>,
    #[serde(rename = "docs.deleted", default, deserialize_with = "lenient_u64")]
    deleted: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    size: Option<u64>,
}

/// Parses a `_cat/segments` body (`bytes=b`).
pub fn parse_segments(body: &[u8]) -> Result<Vec<SegmentRaw>, EsError> {
    let rows: Vec<CatSegmentRow> =
        serde_json::from_slice(body).map_err(|e| json_err("the segments", e))?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            Some(SegmentRaw {
                index: r.index?,
                shard: u32::try_from(r.shard?).ok()?,
                primary: r.prirep.as_deref() == Some("p"),
                docs: r.docs.unwrap_or(0),
                deleted: r.deleted.unwrap_or(0),
                size: r.size.unwrap_or(0),
            })
        })
        .collect())
}

/// The `_cat/segments` request paths for `names`, with the names each path covers: exact,
/// escaped names joined by commas, in as many requests as keep every path within
/// [`MAX_PATH_BYTES`]. Pure.
pub fn segment_paths(names: &[String]) -> Vec<(String, Vec<String>)> {
    let suffix = format!("?h={SEGMENT_COLUMNS}&bytes=b&format=json");
    let prefix = "/_cat/segments/";
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut covered: Vec<String> = Vec::new();
    for n in names {
        let seg = path_segment(n);
        if !cur.is_empty()
            && prefix.len() + cur.len() + 1 + seg.len() + suffix.len() > MAX_PATH_BYTES
        {
            out.push((
                format!("{prefix}{cur}{suffix}"),
                std::mem::take(&mut covered),
            ));
            cur.clear();
        }
        if !cur.is_empty() {
            cur.push(',');
        }
        cur.push_str(&seg);
        covered.push(n.clone());
    }
    if !cur.is_empty() {
        out.push((format!("{prefix}{cur}{suffix}"), covered));
    }
    out
}

/// A chunk that names an index which is gone (404) or closed (400) fails as a whole: retry its
/// names one by one and drop the ones that fail that way.
fn is_gone(e: &EsError) -> bool {
    matches!(e, EsError::NotFound(_)) || matches!(e, EsError::Es(f) if f.status == 400)
}

async fn fetch_chunk(
    client: &EsClient,
    auth: &BasicAuth,
    path: String,
    names: Vec<String>,
) -> Result<Vec<SegmentRaw>, EsError> {
    match fetch_parse(client, auth, &path, parse_segments).await {
        Err(e) if is_gone(&e) && names.len() > 1 => {
            let mut rows = Vec::new();
            for n in &names {
                let Some((single, _)) = segment_paths(std::slice::from_ref(n)).into_iter().next()
                else {
                    continue;
                };
                match fetch_parse(client, auth, &single, parse_segments).await {
                    Ok(mut r) => rows.append(&mut r),
                    Err(e) if is_gone(&e) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(rows)
        }
        Err(e) if is_gone(&e) => Ok(Vec::new()),
        other => other,
    }
}

/// The segments of `names`; no request at all for no names.
///
/// Progress: one unit per chunk of names, weighted by the number of indices the chunk covers (the
/// rows to read and parse grow with it), so the total is the number of indices.
async fn fetch_segments(
    client: &EsClient,
    auth: &BasicAuth,
    names: &[String],
    progress: &Progress,
) -> Result<Vec<SegmentRaw>, EsError> {
    let mut rows: Vec<SegmentRaw> = Vec::new();
    let paths = segment_paths(names);
    if !paths.is_empty() {
        progress.phase(
            "Reading segments",
            names.len() as u64,
            paths.len() as u64,
            "chunks",
        );
    }
    let mut pending = paths.into_iter();
    let mut set = tokio::task::JoinSet::new();
    loop {
        while set.len() < MAX_PARALLEL_CHUNKS
            && let Some((path, covered)) = pending.next()
        {
            let (client, auth) = (client.clone(), auth.clone());
            let weight = covered.len() as u64;
            set.spawn(async move { (weight, fetch_chunk(&client, &auth, path, covered).await) });
        }
        let Some(joined) = set.join_next().await else {
            break;
        };
        match joined.map(|(weight, rows)| {
            progress.tick(weight);
            rows
        }) {
            Ok(Ok(mut r)) => rows.append(&mut r),
            Ok(Err(e)) => {
                set.abort_all();
                return Err(e);
            }
            Err(e) => {
                tracing::error!(error = %e, "force merge segment task failed");
                return Err(EsError::Invalid("internal task failed".to_owned()));
            }
        }
    }
    Ok(rows)
}

/// What the primary segments of one index add up to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentStats {
    pub shards: u32,
    pub segments_avg: f64,
    pub segments_max: u32,
    pub deleted_docs: u64,
    pub deleted_percent: f64,
    /// Estimated bytes of deleted documents in the primary segments.
    pub reclaim_primary_bytes: u64,
}

/// Adds up the primary segment rows of one index. `None` without any. Pure.
pub fn segment_stats(rows: &[&SegmentRaw]) -> Option<SegmentStats> {
    let mut per_shard: HashMap<u32, u32> = HashMap::new();
    let (mut docs, mut deleted) = (0_u64, 0_u64);
    let mut reclaim = 0.0_f64;
    for r in rows.iter().filter(|r| r.primary) {
        *per_shard.entry(r.shard).or_default() += 1;
        docs = docs.saturating_add(r.docs);
        deleted = deleted.saturating_add(r.deleted);
        let all = r.docs.saturating_add(r.deleted);
        if all > 0 {
            reclaim += r.size as f64 * r.deleted as f64 / all as f64;
        }
    }
    if per_shard.is_empty() {
        return None;
    }
    let total: u32 = per_shard.values().sum();
    let shards = u32::try_from(per_shard.len()).unwrap_or(u32::MAX);
    let all_docs = docs.saturating_add(deleted);
    Some(SegmentStats {
        shards,
        segments_avg: f64::from(total) / f64::from(shards),
        segments_max: per_shard.values().copied().max().unwrap_or(0),
        deleted_docs: deleted,
        deleted_percent: if all_docs > 0 {
            deleted as f64 * 100.0 / all_docs as f64
        } else {
            0.0
        },
        reclaim_primary_bytes: reclaim as u64,
    })
}

// ---------------------------------------------------------------- the verdict

/// The numbers and flags a verdict is made from.
#[derive(Debug, Clone, Copy)]
pub struct Signals {
    pub segments_avg: f64,
    pub segments_max: u32,
    pub deleted_percent: f64,
    pub never_searched: bool,
    pub disk_low: bool,
    pub huge_shard: bool,
    pub cold_phase: bool,
}

/// The verdict of an index whose segments were read, with reason codes (most important first).
/// Pure.
pub fn decide(s: &Signals, cfg: &ForceMergeConfig) -> (ForceMergeVerdict, Vec<&'static str>) {
    let min_segments = f64::from(cfg.min_segments_per_shard);
    let min_deleted = f64::from(cfg.min_deleted_percent);
    let many = s.segments_avg >= min_segments;
    let uneven = !many && f64::from(s.segments_max) >= min_segments;
    let high_deleted = s.deleted_percent >= min_deleted;
    let some_deleted = !high_deleted && s.deleted_percent >= (min_deleted / 2.0).max(1.0);
    if !(many || uneven || high_deleted || some_deleted) {
        return (ForceMergeVerdict::NotUseful, vec!["few_segments"]);
    }
    let mut reasons: Vec<&'static str> = Vec::new();
    for (on, code) in [
        (many, "many_segments"),
        (uneven, "uneven_segments"),
        (high_deleted, "high_deleted"),
        (some_deleted, "some_deleted"),
    ] {
        if on {
            reasons.push(code);
        }
    }
    let mut verdict = if many || high_deleted {
        ForceMergeVerdict::Recommended
    } else {
        ForceMergeVerdict::Optional
    };
    for (on, code) in [
        (s.never_searched, "never_searched"),
        (s.disk_low, "disk_low"),
    ] {
        if on {
            reasons.push(code);
            verdict = ForceMergeVerdict::Optional;
        }
    }
    if s.huge_shard {
        reasons.push("huge_shard");
    }
    if s.cold_phase {
        reasons.push("codec_hint");
    }
    (verdict, reasons)
}

/// The disk side of one index: the largest shard on any node that holds a copy is the transient
/// need there; the node with the least room left after it decides.
#[derive(Debug, Clone, Default)]
struct DiskFacts {
    shard_bytes: Option<u64>,
    transient: Option<u64>,
    node_free: Option<u64>,
    node: Option<String>,
    crosses_low: bool,
}

fn disk_facts(snap: &ClusterSnapshot, i: usize, marks: &Watermarks) -> DiskFacts {
    let shards = &snap.shards;
    let rows = shards.by_index(snap.indices.len()).of(i);
    let mut per_node: HashMap<u32, u64> = HashMap::new();
    let mut largest: Option<u64> = None;
    for &r in rows {
        let r = r as usize;
        if !matches!(
            shards.state(r),
            ShardState::Started | ShardState::Relocating
        ) {
            continue;
        }
        let store = shards.store.get(r).copied().unwrap_or(NULL_U64);
        if store == NULL_U64 {
            continue;
        }
        if shards.is_primary(r) {
            largest = Some(largest.map_or(store, |l| l.max(store)));
        }
        let node = shards.node.get(r).copied().unwrap_or(NONE_ID);
        if node != NONE_ID {
            let slot = per_node.entry(node).or_default();
            *slot = (*slot).max(store);
        }
    }
    let nodes = &snap.nodes;
    let mut out = DiskFacts {
        shard_bytes: largest,
        ..DiskFacts::default()
    };
    let mut worst_margin: Option<i128> = None;
    for (node, need) in per_node {
        let n = node as usize;
        let (total, used) = (
            nodes.disk_total.get(n).copied().unwrap_or(NULL_U64),
            nodes.disk_used.get(n).copied().unwrap_or(NULL_U64),
        );
        if total == NULL_U64 || used == NULL_U64 || total == 0 {
            continue;
        }
        let free = total.saturating_sub(used);
        let margin = i128::from(free) - i128::from(need);
        if worst_margin.is_none_or(|m| margin < m) {
            worst_margin = Some(margin);
            out.node_free = Some(free);
            out.transient = Some(need);
            out.node = Some(nodes.name(n).to_owned());
        }
        if marks_for(marks, total).is_some_and(|m| used.saturating_add(need) >= m.low) {
            out.crosses_low = true;
        }
    }
    out
}

// ---------------------------------------------------------------- the run

fn len32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// A row for an index that was not analyzed (or whose segments could not be read).
fn plain_row(ctx: &Ctx<'_>, p: &Pre, reasons: Vec<&'static str>) -> ForceMergeRow {
    let i = p.i as usize;
    let idx = &ctx.snap.indices;
    let facts = ctx.facts(i);
    let verdict = match p.kind {
        Kind::WriteIndex => ForceMergeVerdict::DoNotWriteIndex,
        _ => ForceMergeVerdict::Skipped,
    };
    ForceMergeRow {
        index: idx.name(i).to_owned(),
        verdict,
        reasons: reasons.into_iter().map(str::to_owned).collect(),
        primaries: idx.pri.get(i).copied().unwrap_or(0),
        replicas: idx.rep.get(i).copied().unwrap_or(0),
        docs: idx.docs_of(i),
        size_bytes: idx.store_of(i),
        pri_size_bytes: idx.pri_store_of(i),
        shard_bytes: None,
        segments_avg: None,
        segments_max: None,
        segments_target: TARGET_SEGMENTS,
        deleted_docs: None,
        deleted_percent: None,
        reclaim_bytes: None,
        transient_bytes: None,
        node_free_bytes: None,
        node: None,
        age_days: facts.age_days.map(round1),
        remaining_days: facts.remaining_days.map(round1),
        policy: facts.policy.map(str::to_owned),
        phase: facts.phase.map(str::to_owned),
    }
}

fn analyzed_row(ctx: &Ctx<'_>, p: &Pre, rows: &[&SegmentRaw], marks: &Watermarks) -> ForceMergeRow {
    let i = p.i as usize;
    let mut row = plain_row(ctx, p, vec!["no_segments"]);
    let Some(stats) = segment_stats(rows) else {
        return row;
    };
    let disk = disk_facts(ctx.snap, i, marks);
    let name = ctx.snap.indices.name(i);
    let facts = ctx.facts(i);
    let signals = Signals {
        segments_avg: stats.segments_avg,
        segments_max: stats.segments_max,
        deleted_percent: stats.deleted_percent,
        never_searched: ctx
            .activity
            .is_some_and(|a| a.never_searched.contains(name)),
        disk_low: disk.crosses_low,
        huge_shard: disk.shard_bytes.is_some_and(|b| b >= HUGE_SHARD_BYTES),
        cold_phase: matches!(facts.phase, Some("warm" | "cold")),
    };
    let (verdict, reasons) = decide(&signals, ctx.cfg);
    let copies = u64::from(row.replicas) + 1;
    row.verdict = verdict;
    row.reasons = reasons.into_iter().map(str::to_owned).collect();
    row.shard_bytes = disk.shard_bytes;
    row.segments_avg = Some(round1(stats.segments_avg));
    row.segments_max = Some(stats.segments_max);
    row.deleted_docs = Some(stats.deleted_docs);
    row.deleted_percent = Some(round1(stats.deleted_percent));
    row.reclaim_bytes = Some(stats.reclaim_primary_bytes.saturating_mul(copies));
    row.transient_bytes = disk.transient;
    row.node_free_bytes = disk.node_free;
    row.node = disk.node;
    row
}

/// Merges running now, summed over the nodes, and the busiest node; best effort.
async fn merge_load(client: &EsClient, auth: &BasicAuth) -> Option<(u64, u64)> {
    let body: Value = client.get_json(auth, MERGE_STATS_PATH).await.ok()?;
    let nodes = body.get("nodes")?.as_object()?;
    let currents: Vec<u64> = nodes
        .values()
        .filter_map(|n| n.pointer("/indices/merges/current")?.as_u64())
        .collect();
    Some((
        currents.iter().sum(),
        currents.iter().copied().max().unwrap_or(0),
    ))
}

/// Awaits `f` and counts it as one finished call of the current phase.
async fn ticked<F: std::future::Future>(progress: &Progress, f: F) -> F::Output {
    let out = f.await;
    progress.tick(1);
    out
}

async fn execute(inputs: &Inputs<'_>, query: &ParsedQuery) -> Result<ForceMergeResponse, EsError> {
    let (client, auth, cluster, user) =
        (inputs.client, inputs.auth, inputs.cluster, inputs.user_key);
    let src = &inputs.sources;
    let explain_fetch = ExplainFetch {
        pattern: "*".to_owned(),
        only_managed: true,
        only_errors: false,
    };
    let explain_key = format!("{user}\u{1}{}", explain_fetch.key());
    let progress = &inputs.progress;
    // Seven reads of unequal, unknowable size: the calls are counted, but no percentage is shown.
    progress.indeterminate_counted("Reading the cluster lists", 7, "requests");
    let (streams, aliases, policies, explain, activity, marks, merges) = tokio::join!(
        ticked(
            progress,
            src.streams
                .get(cluster, user, || crate::datastreams::fetch_table(
                    client, auth
                ))
        ),
        ticked(
            progress,
            src.aliases
                .get(cluster, user, || crate::aliases::fetch_table(client, auth))
        ),
        ticked(
            progress,
            src.ilm
                .policies
                .get(cluster, user, || crate::ilm::fetch_policies(client, auth))
        ),
        ticked(
            progress,
            src.ilm.explain.get(cluster, &explain_key, || fetch_explain(
                client,
                auth,
                &explain_fetch
            ))
        ),
        ticked(
            progress,
            src.ops.index_activity(client, auth, cluster, user)
        ),
        ticked(
            progress,
            src.relocation.watermarks(client, auth, cluster, user)
        ),
        ticked(progress, merge_load(client, auth)),
    );
    let (streams, aliases) = (streams.ok(), aliases.ok());
    let (policies, explain) = (policies.ok(), explain.ok());
    let activity = activity.ok().map(Arc::new);

    let mut notes: Vec<ForceMergeNote> = Vec::new();
    let note = |code: &str, level: &str, value: Option<f64>| ForceMergeNote {
        code: code.to_owned(),
        level: level.to_owned(),
        value,
    };
    if !activity.as_ref().is_some_and(|a| a.ready) {
        notes.push(note("rates_unknown", "info", None));
    }
    if explain.is_none() || policies.is_none() {
        notes.push(note("ilm_unknown", "info", None));
    }
    if let Some((total, busiest)) = merges
        && busiest >= BUSY_MERGES_PER_NODE
    {
        notes.push(note("busy_merging", "warning", Some(total as f64)));
    }

    let alias_names: Arc<Vec<String>> = Arc::new(
        aliases
            .as_ref()
            .map(|a| a.write_indices())
            .unwrap_or_default(),
    );
    let config = Arc::new(inputs.config.clone());
    let sources = Arc::new(Joined {
        snapshot: Arc::clone(&inputs.snapshot),
        streams,
        alias_names,
        policies,
        explain,
        activity,
    });

    // The pre-filter and the page on the blocking pool, then the segment call, then the verdicts.
    progress.indeterminate("Choosing the indices to examine");
    let planned = {
        let (sources, config, q) = (Arc::clone(&sources), Arc::clone(&config), query.clone());
        run_build(move || plan(&sources.ctx(&config), &q)).await?
    };
    let segments = fetch_segments(client, auth, &planned.targets, &inputs.progress).await?;
    progress.indeterminate("Working out the verdicts");
    let done = {
        let (sources, config, q) = (Arc::clone(&sources), Arc::clone(&config), query.clone());
        run_build(move || {
            let mut by_index: HashMap<&str, Vec<&SegmentRaw>> = HashMap::new();
            for s in &segments {
                by_index.entry(s.index.as_str()).or_default().push(s);
            }
            finish(&sources.ctx(&config), &q, planned, &by_index, &marks)
        })
        .await?
    };

    if done.capped {
        notes.push(note(
            "capped",
            "info",
            Some(f64::from(inputs.config.max_candidates)),
        ));
    }
    let c = inputs.config;
    Ok(ForceMergeResponse {
        taken_at: now_ms(),
        total: done.total,
        matched: done.matched,
        offset: len32(query.offset),
        rows: done.rows,
        candidates: done.candidates,
        analyzed: done.analyzed,
        capped: done.capped,
        notes,
        thresholds: ForceMergeThresholds {
            min_segments_per_shard: c.min_segments_per_shard,
            min_deleted_percent: c.min_deleted_percent,
            min_age_days: c.min_age_days,
            min_remaining_lifetime_days: c.min_remaining_lifetime_days,
            min_shard_gb: c.min_shard_gb,
            max_candidates: c.max_candidates,
        },
    })
}

/// The owned sources of one request, shared with the blocking pool.
struct Joined {
    snapshot: Arc<ClusterSnapshot>,
    streams: Option<Arc<DataStreamTable>>,
    alias_names: Arc<Vec<String>>,
    policies: Option<Arc<PolicyTable>>,
    explain: Option<Arc<ExplainTable>>,
    activity: Option<Arc<IndexActivity>>,
}

impl Joined {
    fn ctx<'a>(&'a self, cfg: &'a ForceMergeConfig) -> Ctx<'a> {
        make_ctx(
            &self.snapshot,
            cfg,
            self.streams.as_deref(),
            &self.alias_names,
            self.policies.as_deref(),
            self.explain.as_deref(),
            self.activity.as_deref(),
        )
    }
}

fn make_ctx<'a>(
    snap: &'a ClusterSnapshot,
    cfg: &'a ForceMergeConfig,
    streams: Option<&'a DataStreamTable>,
    alias_names: &'a [String],
    policies: Option<&'a PolicyTable>,
    explain: Option<&'a ExplainTable>,
    activity: Option<&'a IndexActivity>,
) -> Ctx<'a> {
    Ctx {
        snap,
        cfg,
        now: now_ms(),
        streams,
        alias_write: alias_names.iter().map(String::as_str).collect(),
        explain: explain
            .map(|t| t.rows().iter().map(|r| (r.index.as_str(), r)).collect())
            .unwrap_or_default(),
        delete_after: policies
            .map(|t| {
                t.rows()
                    .iter()
                    .map(|r| (r.name.as_str(), r.retention.delete_after_ms))
                    .collect()
            })
            .unwrap_or_default(),
        activity,
    }
}

/// The page that is wanted and the names whose segments must be read.
struct Planned {
    /// The listing after the name and pre-verdict filters; positions are into `listing`.
    listing: Vec<Pre>,
    total: u32,
    candidates: u32,
    capped: bool,
    /// Candidates to analyze, in listing order (names for the segment call).
    targets: Vec<String>,
    /// Indices of `listing` that `targets` came from.
    target_pos: Vec<usize>,
    segment_verdict: bool,
}

fn plan(ctx: &Ctx<'_>, q: &ParsedQuery) -> Planned {
    let all = prefilter(ctx);
    let total = len32(all.len());
    let candidates = len32(all.iter().filter(|p| p.kind == Kind::Candidate).count());
    let names = &ctx.snap.indices;
    let search = names.search_text();
    let segment_verdict = matches!(
        q.verdict,
        Some(
            ForceMergeVerdict::Recommended
                | ForceMergeVerdict::Optional
                | ForceMergeVerdict::NotUseful
        )
    );
    let listing: Vec<Pre> = all
        .into_iter()
        .filter(|p| {
            let by_kind = match q.verdict {
                Some(ForceMergeVerdict::DoNotWriteIndex) => p.kind == Kind::WriteIndex,
                Some(ForceMergeVerdict::Skipped) => p.kind == Kind::Skipped,
                Some(_) => p.kind == Kind::Candidate,
                None => true,
            };
            by_kind
                && (q.terms.is_any()
                    || q.terms.matches_with(search.get(p.i as usize), || {
                        Some(format!(
                            "{}{}{}",
                            p.reason,
                            crate::search::SEP,
                            p.reason.replace('_', " ")
                        ))
                    }))
        })
        .collect();
    let max = ctx.cfg.max_candidates as usize;
    let cand_positions = |range: std::ops::Range<usize>| -> Vec<usize> {
        range
            .filter(|&n| listing[n].kind == Kind::Candidate)
            .collect()
    };
    let (target_pos, capped) = if segment_verdict {
        let all_cand = cand_positions(0..listing.len());
        let capped = all_cand.len() > max;
        (all_cand.into_iter().take(max).collect::<Vec<_>>(), capped)
    } else {
        let end = (q.offset + q.limit).min(listing.len());
        let start = q.offset.min(end);
        (
            cand_positions(start..end).into_iter().take(max).collect(),
            false,
        )
    };
    let targets = target_pos
        .iter()
        .map(|&n| names.name(listing[n].i as usize).to_owned())
        .filter(|n| validate_index_name(n).is_ok())
        .collect();
    Planned {
        listing,
        total,
        candidates,
        capped,
        targets,
        target_pos,
        segment_verdict,
    }
}

struct Finished {
    rows: Vec<ForceMergeRow>,
    total: u32,
    matched: u32,
    candidates: u32,
    analyzed: u32,
    capped: bool,
}

fn finish(
    ctx: &Ctx<'_>,
    q: &ParsedQuery,
    planned: Planned,
    segments: &HashMap<&str, Vec<&SegmentRaw>>,
    marks: &Watermarks,
) -> Finished {
    let names = &ctx.snap.indices;
    let analyzed_set: HashSet<usize> = planned.target_pos.iter().copied().collect();
    let row_of = |n: usize| -> ForceMergeRow {
        let p = &planned.listing[n];
        if p.kind == Kind::Candidate {
            if analyzed_set.contains(&n) {
                let name = names.name(p.i as usize);
                let rows = segments.get(name).map_or(&[][..], Vec::as_slice);
                return analyzed_row(ctx, p, rows, marks);
            }
            return plain_row(ctx, p, vec!["not_analyzed"]);
        }
        plain_row(ctx, p, vec![p.reason])
    };
    let (rows, matched) = if planned.segment_verdict {
        // Only the analyzed candidates can have a verdict of this kind.
        let wanted = q.verdict;
        let hits: Vec<ForceMergeRow> = planned
            .target_pos
            .iter()
            .map(|&n| row_of(n))
            .filter(|r| Some(r.verdict) == wanted)
            .collect();
        let matched = len32(hits.len());
        (
            hits.into_iter().skip(q.offset).take(q.limit).collect(),
            matched,
        )
    } else {
        let end = (q.offset + q.limit).min(planned.listing.len());
        let start = q.offset.min(end);
        (
            (start..end).map(row_of).collect(),
            len32(planned.listing.len()),
        )
    };
    Finished {
        rows,
        total: planned.total,
        matched,
        candidates: planned.candidates,
        analyzed: len32(planned.target_pos.len()),
        capped: planned.capped,
    }
}

// ---------------------------------------------------------------- piling segments

/// The most indices whose segments one pile-up run reads, over all policies.
pub const PILE_UP_MAX_INDICES: usize = 1_000;
const CODE_PILE_UP: &str = "segments_pile_up";

/// One sampled warm or cold index of a policy, with the average segments per primary shard.
#[derive(Debug, Clone, Copy)]
pub struct PileIndex<'a> {
    pub policy: &'a str,
    pub phase: &'a str,
    pub segments_avg: f64,
}

/// A policy without a forcemerge action whose indices pile up segments.
#[derive(Debug, Clone, PartialEq)]
pub struct PileUpGroup {
    pub policy: String,
    /// The phase (`warm` or `cold`) with the most counted indices.
    pub phase: String,
    /// Sampled indices at or above `min_segments_per_shard`.
    pub indices: u32,
    pub segments_avg: f64,
    /// More indices qualified for the sample than were examined.
    pub sampled: bool,
}

/// Which policies pile up segments: for every policy that is not in `with_merge`, the indices
/// in the warm or cold phase (never hot) whose segments per shard are at or above
/// `min_segments_per_shard`; a policy with at least `ilm_pile_up_min_indices` of them is
/// reported. Sorted by policy name. Pure.
pub fn decide_pile_up(
    items: &[PileIndex<'_>],
    with_merge: &HashSet<&str>,
    cfg: &ForceMergeConfig,
) -> Vec<PileUpGroup> {
    // policy -> (warm count, cold count, sum of averages)
    let mut per: std::collections::BTreeMap<&str, (u32, u32, f64)> = Default::default();
    for it in items {
        if with_merge.contains(it.policy)
            || !(it.phase == "warm" || it.phase == "cold")
            || it.segments_avg < f64::from(cfg.min_segments_per_shard)
        {
            continue;
        }
        let e = per.entry(it.policy).or_default();
        if it.phase == "warm" {
            e.0 += 1;
        } else {
            e.1 += 1;
        }
        e.2 += it.segments_avg;
    }
    per.into_iter()
        .filter_map(|(policy, (warm, cold, sum))| {
            let n = warm + cold;
            (n >= cfg.ilm_pile_up_min_indices).then(|| PileUpGroup {
                policy: policy.to_owned(),
                phase: if warm >= cold { "warm" } else { "cold" }.to_owned(),
                indices: n,
                segments_avg: round1(sum / f64::from(n)),
                sampled: false,
            })
        })
        .collect()
}

/// Policy names that have a forcemerge action in any phase.
fn policies_with_merge(table: &PolicyTable) -> HashSet<&str> {
    table
        .rows()
        .iter()
        .filter(|r| {
            r.phases
                .iter()
                .any(|p| p.actions.iter().any(|a| a == "forcemerge"))
        })
        .map(|r| r.name.as_str())
        .collect()
}

/// The indices whose segments are read for the pile-up check.
struct PilePlan {
    names: Vec<String>,
    /// Index name to (policy, phase).
    owner: HashMap<String, (String, String)>,
    /// Policies with more qualifying candidates than were sampled.
    sampled: HashSet<String>,
}

/// Picks, per policy without a forcemerge action, up to `max_candidates` pre-filtered
/// candidates (largest first) that sit in the warm or cold phase. Pure.
fn plan_pile_up(ctx: &Ctx<'_>, with_merge: &HashSet<&str>) -> PilePlan {
    let max = ctx.cfg.max_candidates as usize;
    let idx = &ctx.snap.indices;
    let mut taken: HashMap<&str, usize> = HashMap::new();
    let mut plan = PilePlan {
        names: Vec::new(),
        owner: HashMap::new(),
        sampled: HashSet::new(),
    };
    for p in prefilter(ctx).iter().filter(|p| p.kind == Kind::Candidate) {
        let f = ctx.facts(p.i as usize);
        let (Some(policy), Some(phase)) = (f.policy, f.phase) else {
            continue;
        };
        if !(phase == "warm" || phase == "cold") || with_merge.contains(policy) {
            continue;
        }
        let name = idx.name(p.i as usize);
        let n = taken.entry(policy).or_default();
        if *n >= max
            || plan.names.len() >= PILE_UP_MAX_INDICES
            || validate_index_name(name).is_err()
        {
            plan.sampled.insert(policy.to_owned());
            continue;
        }
        *n += 1;
        plan.names.push(name.to_owned());
        plan.owner
            .insert(name.to_owned(), (policy.to_owned(), phase.to_owned()));
    }
    plan
}

async fn collect_pile_ups(inputs: &Inputs<'_>) -> Result<Vec<PileUpGroup>, EsError> {
    let (client, auth, cluster, user) =
        (inputs.client, inputs.auth, inputs.cluster, inputs.user_key);
    let src = &inputs.sources;
    let explain_fetch = ExplainFetch {
        pattern: "*".to_owned(),
        only_managed: true,
        only_errors: false,
    };
    let explain_key = format!("{user}\u{1}{}", explain_fetch.key());
    let (streams, aliases, policies, explain, activity) = tokio::join!(
        src.streams
            .get(cluster, user, || crate::datastreams::fetch_table(
                client, auth
            )),
        src.aliases
            .get(cluster, user, || crate::aliases::fetch_table(client, auth)),
        src.ilm
            .policies
            .get(cluster, user, || crate::ilm::fetch_policies(client, auth)),
        src.ilm.explain.get(cluster, &explain_key, || fetch_explain(
            client,
            auth,
            &explain_fetch
        )),
        src.ops.index_activity(client, auth, cluster, user),
    );
    // Without the policies or the phases of the indices nothing can be said.
    let (Ok(policies), Ok(explain)) = (policies, explain) else {
        return Ok(Vec::new());
    };
    let joined = Arc::new(Joined {
        snapshot: Arc::clone(&inputs.snapshot),
        streams: streams.ok(),
        alias_names: Arc::new(aliases.ok().map(|a| a.write_indices()).unwrap_or_default()),
        policies: Some(policies),
        explain: Some(explain),
        activity: activity.ok().map(Arc::new),
    });
    let config = Arc::new(inputs.config.clone());
    let plan = {
        let (joined, config) = (Arc::clone(&joined), Arc::clone(&config));
        run_build(move || {
            let with_merge = joined
                .policies
                .as_deref()
                .map(policies_with_merge)
                .unwrap_or_default();
            plan_pile_up(&joined.ctx(&config), &with_merge)
        })
        .await?
    };
    let segments = fetch_segments(client, auth, &plan.names, &inputs.progress).await?;
    run_build(move || {
        let mut by_index: HashMap<&str, Vec<&SegmentRaw>> = HashMap::new();
        for s in &segments {
            by_index.entry(s.index.as_str()).or_default().push(s);
        }
        let items: Vec<PileIndex<'_>> = by_index
            .iter()
            .filter_map(|(name, rows)| {
                let (policy, phase) = plan.owner.get(*name)?;
                Some(PileIndex {
                    policy,
                    phase,
                    segments_avg: segment_stats(rows)?.segments_avg,
                })
            })
            .collect();
        let with_merge = joined
            .policies
            .as_deref()
            .map(policies_with_merge)
            .unwrap_or_default();
        let mut groups = decide_pile_up(&items, &with_merge, &config);
        for g in &mut groups {
            g.sampled = plan.sampled.contains(&g.policy);
        }
        groups
    })
    .await
}

/// Appends a `segments_pile_up` finding per group to `resp`. Pure.
pub fn add_pile_up_findings(
    resp: &mut ForceMergeIlmResponse,
    table: &PolicyTable,
    groups: &[PileUpGroup],
) {
    for g in groups {
        let Some(row) = table.rows().iter().find(|r| r.name == g.policy) else {
            continue;
        };
        let phase = row.phases.iter().find(|p| p.name == g.phase);
        let warm = row.phases.iter().find(|p| p.name == "warm");
        let start = phase
            .and_then(|p| age_to_ms(&p.min_age))
            .unwrap_or(0)
            .max(0);
        resp.findings.push(ForceMergeIlmFinding {
            policy: row.name.clone(),
            code: CODE_PILE_UP.to_owned(),
            severity: "info".to_owned(),
            phase: g.phase.clone(),
            phase_min_age: phase.map(|p| p.min_age.clone()).unwrap_or_default(),
            warm_min_age: warm.map(|p| p.min_age.clone()),
            has_warm_phase: warm.is_some(),
            days_to_delete: row
                .retention
                .delete_after_ms
                .map(|d| round1(((d - start) as f64 / DAY_MS).max(0.0))),
            in_use_indices: row.in_use_indices,
            in_use_data_streams: row.in_use_data_streams,
            indices_counted: Some(g.indices),
            segments_avg: Some(g.segments_avg),
            sampled: Some(g.sampled),
        });
    }
}

// ---------------------------------------------------------------- the ILM view

/// Findings about the forcemerge actions of the ILM policies: a forcemerge in the hot phase
/// (the index is still written to), and a forcemerge in a policy whose delete phase follows
/// sooner than `min_remaining_lifetime_days`. Pure.
pub fn build_ilm(
    table: &PolicyTable,
    cfg: &ForceMergeConfig,
    taken_at: i64,
) -> ForceMergeIlmResponse {
    let mut policies = Vec::new();
    let mut findings = Vec::new();
    for row in table.rows() {
        let with_merge: Vec<&ap_api::IlmPhaseSummary> = row
            .phases
            .iter()
            .filter(|p| p.actions.iter().any(|a| a == "forcemerge"))
            .collect();
        if with_merge.is_empty() {
            continue;
        }
        policies.push(ForceMergeIlmPolicy {
            name: row.name.clone(),
            phases: with_merge.iter().map(|p| p.name.clone()).collect(),
            in_use_indices: row.in_use_indices,
            in_use_data_streams: row.in_use_data_streams,
        });
        let warm = row.phases.iter().find(|p| p.name == "warm");
        let warm_min_age = warm.map(|p| p.min_age.clone());
        for phase in with_merge {
            let start = if phase.name == "hot" {
                0
            } else {
                age_to_ms(&phase.min_age).unwrap_or(0).max(0)
            };
            let days_to_delete = row
                .retention
                .delete_after_ms
                .map(|d| ((d - start) as f64 / DAY_MS).max(0.0));
            let in_use = row.in_use_indices > 0 || row.in_use_data_streams > 0;
            let mut push = |code: &str, severity: &str| {
                findings.push(ForceMergeIlmFinding {
                    policy: row.name.clone(),
                    code: code.to_owned(),
                    severity: severity.to_owned(),
                    phase: phase.name.clone(),
                    phase_min_age: phase.min_age.clone(),
                    warm_min_age: warm_min_age.clone(),
                    has_warm_phase: warm.is_some(),
                    days_to_delete: days_to_delete.map(round1),
                    in_use_indices: row.in_use_indices,
                    in_use_data_streams: row.in_use_data_streams,
                    indices_counted: None,
                    segments_avg: None,
                    sampled: None,
                });
            };
            if phase.name == "hot" {
                push("forcemerge_in_hot", if in_use { "warning" } else { "info" });
            }
            if cfg.min_remaining_lifetime_days > 0
                && days_to_delete.is_some_and(|d| d < f64::from(cfg.min_remaining_lifetime_days))
            {
                push(
                    "forcemerge_before_delete",
                    if in_use { "warning" } else { "info" },
                );
            }
        }
    }
    ForceMergeIlmResponse {
        taken_at,
        policies_total: len32(table.len()),
        policies,
        findings,
        min_remaining_lifetime_days: cfg.min_remaining_lifetime_days,
        min_age_days: cfg.min_age_days,
    }
}

#[cfg(test)]
mod text_filter_tests {
    use super::*;

    #[test]
    fn the_text_is_split_into_words_that_all_have_to_match() {
        let q = |text: &str| {
            ParsedQuery::parse(&ForceMergeQuery {
                q: Some(text.to_owned()),
                ..Default::default()
            })
            .unwrap()
        };
        assert!(q("  ").terms.is_any());
        let words = q("Logs  green");
        assert!(words.terms.matches("logs-1\ngreen\n3"));
        assert!(!words.terms.matches("logs-1\nred"));
        // The reason an index is skipped is searched like a column.
        assert!(
            q("write index")
                .terms
                .matches_with("logs-1", || Some("write_index\nwrite index".to_owned()))
        );
        assert!(
            ParsedQuery::parse(&ForceMergeQuery {
                q: Some("a\u{1}".to_owned()),
                ..Default::default()
            })
            .is_err()
        );
    }
}

#[cfg(test)]
mod pile_up_tests {
    use super::*;

    fn it<'a>(policy: &'a str, phase: &'a str, segments_avg: f64) -> PileIndex<'a> {
        PileIndex {
            policy,
            phase,
            segments_avg,
        }
    }

    fn cfg() -> ForceMergeConfig {
        ForceMergeConfig::default()
    }

    #[test]
    fn reports_a_policy_from_the_minimum_number_of_indices() {
        let two = [it("p", "warm", 8.0), it("p", "warm", 6.0)];
        assert!(decide_pile_up(&two, &HashSet::new(), &cfg()).is_empty());
        let three = [
            it("p", "warm", 8.0),
            it("p", "warm", 6.0),
            it("p", "cold", 7.0),
        ];
        let g = decide_pile_up(&three, &HashSet::new(), &cfg());
        assert_eq!(g.len(), 1);
        assert_eq!((g[0].indices, g[0].phase.as_str()), (3, "warm"));
        assert_eq!(g[0].segments_avg, 7.0);
        let mut low = cfg();
        low.ilm_pile_up_min_indices = 2;
        assert_eq!(decide_pile_up(&two, &HashSet::new(), &low).len(), 1);
    }

    #[test]
    fn counts_only_indices_at_or_above_the_segment_threshold() {
        let items = [
            it("p", "warm", 5.0),
            it("p", "warm", 4.9),
            it("p", "warm", 5.0),
            it("p", "warm", 9.0),
        ];
        let g = decide_pile_up(&items, &HashSet::new(), &cfg());
        assert_eq!(g[0].indices, 3);
        assert_eq!(g[0].segments_avg, 6.3);
    }

    #[test]
    fn skips_policies_with_a_forcemerge_action_and_the_hot_phase() {
        let items = [
            it("merged", "warm", 9.0),
            it("merged", "warm", 9.0),
            it("merged", "warm", 9.0),
            it("hot_only", "hot", 9.0),
            it("hot_only", "hot", 9.0),
            it("hot_only", "hot", 9.0),
            it("frozen", "frozen", 9.0),
            it("frozen", "frozen", 9.0),
            it("frozen", "frozen", 9.0),
            it("plain", "cold", 9.0),
            it("plain", "cold", 9.0),
            it("plain", "cold", 9.0),
        ];
        let with_merge: HashSet<&str> = ["merged"].into_iter().collect();
        let g = decide_pile_up(&items, &with_merge, &cfg());
        assert_eq!(g.len(), 1);
        assert_eq!(
            (g[0].policy.as_str(), g[0].phase.as_str()),
            ("plain", "cold")
        );
    }

    #[test]
    fn names_the_phase_with_the_most_indices() {
        let items = [
            it("p", "cold", 9.0),
            it("p", "cold", 9.0),
            it("p", "warm", 9.0),
            it("q", "warm", 9.0),
            it("q", "cold", 9.0),
            it("q", "cold", 9.0),
            it("q", "warm", 9.0),
        ];
        let g = decide_pile_up(&items, &HashSet::new(), &cfg());
        assert_eq!(g[0].phase, "cold");
        assert_eq!(g[1].phase, "warm");
    }
}
