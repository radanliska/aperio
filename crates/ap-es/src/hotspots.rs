//! The "Hot spots" view: where indexing concentrates.
//!
//! * Hot nodes: the per-node indexing rate of the rates view, compared to the average of the
//!   node's tier, next to the node's write thread pool and indexing pressure. Nothing new is read
//!   from Elasticsearch: the cached sources of the other views are reused.
//! * Hot shards: shard counters are NEVER read for the whole cluster (100,000 shards and more).
//!   Only candidate indices are sampled: the newest backing index of each data stream, the write
//!   index of each alias, and the indices whose index-level indexing counter increased between
//!   the two samples of the rates view (the busiest first). The candidates are capped at
//!   [`MAX_CANDIDATES`], and their shards come from `_cat/shards` over their exact names in a few
//!   bounded requests. A [`crate::sampling::PairStore`] keeps the latest and a reference sample;
//!   a rate is the two-point difference, `None` on the first sample and after a counter reset.
//! * Skew inside one index: one `_cat/shards/<index>` call, docs and size per primary shard.
//! * Placement: shard counts per data node and tier from the cached snapshot, and write indices
//!   that have fewer primaries than their tier has data nodes.
//!
//! The thresholds that decide findings are the constants below. The rules are pure functions
//! kept apart from the IO.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use ap_api::{
    CandidateSource, FindingSeverity, HotNodeRow, HotNodesResponse, HotShardRow, HotShardsQuery,
    HotShardsResponse, HotTierSummary, IndexingPressureResponse, OpsFinding, PlacementNodeRow,
    PlacementResponse, PlacementTier, RatesResponse, SkewResponse, SkewShardRow, ThreadPoolsQuery,
    ThreadPoolsResponse,
};
use serde::Deserialize;

use crate::client::{BasicAuth, EsClient};
use crate::detail::{path_segment, validate_index_name};
use crate::error::EsError;
use crate::opsinsight::{
    MAX_PAGE, OpsInsightCache, ThreadPoolsParsed, bad, fetch_parse, finding, json_err, len32,
    run_build, sort_findings,
};
use crate::query::QueryError;
use crate::rates::{ActiveIndices, lenient_u64};
use crate::sampling::{MIN_RATE_ELAPSED_MS, Stamped, rate_between};
use crate::snapshot::{ClusterSnapshot, now_ms};
use crate::tables::{NONE_ID, role};
use crate::workprogress::Progress;

// ---------------------------------------------------------------- constants

/// Lifetime of the sampled shards of the candidates.
pub const SHARD_SAMPLE_TTL: Duration = Duration::from_secs(2);
/// Series of the shard pair store (one per user and cluster).
pub const MAX_SHARD_PAIRS: usize = 16;
/// Candidate indices sampled at most.
pub const MAX_CANDIDATES: usize = 200;
pub const DEFAULT_SHARD_LIMIT: u32 = 25;
pub const MAX_SHARD_LIMIT: u32 = 100;
/// Longest request path of a `_cat/shards` call (Elasticsearch refuses request lines over 4 KB).
const MAX_PATH_BYTES: usize = 3_500;
/// Chunks of one sample that run at the same time.
const MAX_PARALLEL_CHUNKS: usize = 4;

/// A data node is hot when its rate is at least this many times the average of its tier ...
pub const HOT_NODE_FACTOR: f64 = 2.0;
/// ... and it carries at least this percent of the cluster indexing rate ...
pub const HOT_NODE_MIN_SHARE_PERCENT: f64 = 25.0;
/// ... and the cluster has at least this many data nodes.
pub const HOT_NODE_MIN_DATA_NODES: usize = 3;

/// A shard copy is hot when its rate is at least this many times the average of the sampled
/// copies of the same kind of its index, and at least [`HOT_SHARD_MIN_PER_S`].
pub const HOT_SHARD_FACTOR: f64 = 3.0;
pub const HOT_SHARD_MIN_PER_S: f64 = 1.0;
const MAX_SHARD_FINDINGS: usize = 10;

/// An index is skewed when its largest primary is at least this many times the average ...
pub const SKEW_RATIO: f64 = 2.0;
/// ... critical from this ratio ...
pub const SKEW_CRIT_RATIO: f64 = 5.0;
/// ... with at least this many primaries with a value ...
pub const SKEW_MIN_PRIMARIES: usize = 2;
/// ... and a largest primary of at least this size (or this many documents for the docs ratio).
pub const SKEW_MIN_BYTES: u64 = 64 * 1024 * 1024;
pub const SKEW_MIN_DOCS: u64 = 100_000;

/// A node holds an uneven number of shards when it has this many times the average of its tier
/// and at least [`UNEVEN_MIN_DIFF`] more shards.
pub const UNEVEN_FACTOR: f64 = 1.5;
pub const UNEVEN_MIN_DIFF: f64 = 10.0;
const MAX_PLACEMENT_FINDINGS: usize = 20;

const DATA_ROLES: u16 =
    role::COLD | role::DATA | role::FROZEN | role::HOT | role::CONTENT | role::WARM;

const SHARD_COLUMNS: &str = "index,shard,prirep,node,state,indexing.index_total,docs,store";

// ---------------------------------------------------------------- tiers and nodes

/// Tier of a node from its role bits; a data node without a tier role is plain `data`.
pub fn tier_of_mask(mask: u16) -> &'static str {
    if mask & role::HOT != 0 {
        "data_hot"
    } else if mask & role::WARM != 0 {
        "data_warm"
    } else if mask & role::COLD != 0 {
        "data_cold"
    } else if mask & role::FROZEN != 0 {
        "data_frozen"
    } else if mask & role::CONTENT != 0 {
        "data_content"
    } else {
        "data"
    }
}

fn tier_rank(tier: &str) -> u8 {
    match tier {
        "data_hot" => 0,
        "data_warm" => 1,
        "data_cold" => 2,
        "data_frozen" => 3,
        "data_content" => 4,
        _ => 5,
    }
}

/// A data node of the snapshot.
#[derive(Debug, Clone)]
pub struct NodeMeta {
    pub name: String,
    pub tier: &'static str,
    /// Shard copies on the node, and how many of them are primaries.
    pub shards: u32,
    pub primaries: u32,
}

/// The data nodes of the snapshot (nodes that hold data in any tier), in snapshot order.
pub fn data_nodes(snapshot: &ClusterSnapshot) -> Vec<NodeMeta> {
    let t = &snapshot.nodes;
    (0..t.len())
        .filter_map(|i| {
            let mask = t.role_mask.get(i).copied().unwrap_or(0);
            (mask & DATA_ROLES != 0).then(|| NodeMeta {
                name: t.name(i).to_owned(),
                tier: tier_of_mask(mask),
                shards: t.shard_count.get(i).copied().unwrap_or(0),
                primaries: t.primary_count.get(i).copied().unwrap_or(0),
            })
        })
        .collect()
}

// ---------------------------------------------------------------- hot nodes

#[derive(Default)]
struct TierAcc {
    nodes: u32,
    sum: f64,
    with_rate: u32,
}

impl TierAcc {
    fn average(&self) -> Option<f64> {
        (self.with_rate > 0).then(|| self.sum / f64::from(self.with_rate))
    }
}

/// The hot node answer from the rates, the data nodes, and (when readable) the write pool and
/// the indexing pressure. Pure.
pub fn build_hot_nodes(
    rates: &RatesResponse,
    nodes: &[NodeMeta],
    pools: Option<&ThreadPoolsResponse>,
    pressure: Option<&IndexingPressureResponse>,
) -> HotNodesResponse {
    let by_rate: HashMap<&str, Option<f64>> = rates
        .nodes
        .iter()
        .map(|n| (n.node.as_str(), n.indexing_per_s))
        .collect();
    let rate_of = |name: &str| by_rate.get(name).copied().flatten();
    let total = rates.totals.indexing_per_s.filter(|t| *t > 0.0);

    let mut tiers: BTreeMap<u8, (&'static str, TierAcc)> = BTreeMap::new();
    for n in nodes {
        let acc = &mut tiers
            .entry(tier_rank(n.tier))
            .or_insert((n.tier, TierAcc::default()))
            .1;
        acc.nodes += 1;
        if let Some(r) = rate_of(&n.name) {
            acc.sum += r;
            acc.with_rate += 1;
        }
    }
    let tier_avg = |tier: &str| tiers.get(&tier_rank(tier)).and_then(|t| t.1.average());

    let write: HashMap<&str, &ap_api::ThreadPoolRow> = pools
        .map(|p| {
            p.rows
                .iter()
                .filter(|r| r.pool == "write")
                .map(|r| (r.node.as_str(), r))
                .collect()
        })
        .unwrap_or_default();
    let pressure_of: HashMap<&str, f64> = pressure
        .map(|p| {
            p.rows
                .iter()
                .filter_map(|r| {
                    let v = match (r.combined_percent, r.replica_percent) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                    v.map(|v| (r.node.as_str(), v))
                })
                .collect()
        })
        .unwrap_or_default();

    let enough_nodes = nodes.len() >= HOT_NODE_MIN_DATA_NODES;
    let mut findings = Vec::new();
    let mut rows: Vec<HotNodeRow> = nodes
        .iter()
        .map(|n| {
            let rate = rate_of(&n.name);
            let avg = tier_avg(n.tier);
            let share = match (rate, total) {
                (Some(r), Some(t)) => Some(r * 100.0 / t),
                _ => None,
            };
            let deviation = match (rate, avg) {
                (Some(r), Some(a)) if a > 0.0 => Some((r - a) * 100.0 / a),
                _ => None,
            };
            let wp = write.get(n.name.as_str());
            let rejected = wp.and_then(|r| r.rejected_per_s);
            let hot = enough_nodes
                && matches!((rate, avg, share), (Some(r), Some(a), Some(s))
                    if a > 0.0 && r >= HOT_NODE_FACTOR * a && s >= HOT_NODE_MIN_SHARE_PERCENT);
            if hot && let (Some(s), Some(a), Some(t)) = (share, avg, total) {
                let mut f = finding(
                    "hot_node_indexing",
                    if rejected.is_some_and(|r| r > 0.0) {
                        FindingSeverity::Crit
                    } else {
                        FindingSeverity::Warn
                    },
                    s,
                );
                f.node = Some(n.name.clone());
                f.tier = Some(n.tier.to_owned());
                f.reference = Some(a * 100.0 / t);
                f.window_s = Some(rates.window_s);
                findings.push(f);
            }
            HotNodeRow {
                node: n.name.clone(),
                tier: n.tier.to_owned(),
                indexing_per_s: rate,
                share_percent: share,
                tier_average_per_s: avg,
                deviation_percent: deviation,
                write_queue: wp.map(|r| r.queue),
                write_rejected_per_s: rejected,
                pressure_percent: pressure_of.get(n.name.as_str()).copied(),
                hot,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        cmp_desc(a.indexing_per_s, b.indexing_per_s).then_with(|| a.node.cmp(&b.node))
    });
    sort_findings(&mut findings);
    HotNodesResponse {
        taken_at: rates.taken_at,
        sample_count: rates.sample_count,
        window_s: rates.window_s,
        ready: rates.sample_count >= 2 && rates.totals.indexing_per_s.is_some(),
        data_nodes: len32(nodes.len()),
        cluster_indexing_per_s: rates.totals.indexing_per_s,
        tiers: tiers
            .into_values()
            .map(|(tier, acc)| HotTierSummary {
                tier: tier.to_owned(),
                nodes: acc.nodes,
                total_per_s: (acc.with_rate > 0).then_some(acc.sum),
                average_per_s: acc.average(),
            })
            .collect(),
        nodes: rows,
        thread_pools_available: pools.is_some(),
        pressure_available: pressure.is_some(),
        findings,
    }
}

/// Larger first, a missing value last.
fn cmp_desc(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(a), Some(b)) => b.total_cmp(&a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

// ---------------------------------------------------------------- hot shards: candidates

/// Candidate indices chosen for sampling, and where they came from. Pure.
#[derive(Debug, Clone, Default)]
pub struct Candidates {
    pub names: Vec<String>,
    pub capped: bool,
    pub sources: Vec<CandidateSource>,
}

/// Merges the three sources (the busiest first, then data stream write indices, then alias write
/// indices), drops duplicates and invalid names, and keeps at most `cap` indices. `None` is a
/// source that could not be read.
pub fn select_candidates(
    changed: Option<&ActiveIndices>,
    data_streams: Option<&[String]>,
    aliases: Option<&[String]>,
    cap: usize,
) -> Candidates {
    let mut seen: HashSet<String> = HashSet::new();
    let mut names: Vec<String> = Vec::new();
    let mut capped = false;
    let mut sources = Vec::with_capacity(3);
    let mut take = |source: &str, available: bool, list: Vec<&str>| {
        let valid: Vec<&str> = list
            .into_iter()
            .filter(|n| validate_index_name(n).is_ok())
            .collect();
        let mut used = 0_u32;
        for n in &valid {
            if seen.contains(*n) {
                continue;
            }
            if names.len() >= cap {
                capped = true;
                continue;
            }
            seen.insert((*n).to_owned());
            names.push((*n).to_owned());
            used += 1;
        }
        sources.push(CandidateSource {
            source: source.to_owned(),
            available,
            found: len32(valid.len()),
            used,
        });
    };
    take(
        "counter_change",
        changed.is_some_and(|c| c.ready),
        changed
            .map(|c| c.rows.iter().map(|r| r.0.as_str()).collect())
            .unwrap_or_default(),
    );
    take(
        "data_stream_write",
        data_streams.is_some(),
        data_streams
            .map(|l| l.iter().map(String::as_str).collect())
            .unwrap_or_default(),
    );
    take(
        "alias_write",
        aliases.is_some(),
        aliases
            .map(|l| l.iter().map(String::as_str).collect())
            .unwrap_or_default(),
    );
    Candidates {
        names,
        capped,
        sources,
    }
}

/// The `_cat/shards` request paths for `names`: exact, escaped names joined by commas, in as
/// many requests as keep every path within [`MAX_PATH_BYTES`]. Pure.
pub fn shard_paths(names: &[String]) -> Vec<String> {
    let suffix = format!("?h={SHARD_COLUMNS}&bytes=b&format=json");
    let prefix = "/_cat/shards/";
    let mut out = Vec::new();
    let mut cur = String::new();
    for n in names {
        let seg = path_segment(n);
        if !cur.is_empty()
            && prefix.len() + cur.len() + 1 + seg.len() + suffix.len() > MAX_PATH_BYTES
        {
            out.push(format!("{prefix}{cur}{suffix}"));
            cur.clear();
        }
        if !cur.is_empty() {
            cur.push(',');
        }
        cur.push_str(&seg);
    }
    if !cur.is_empty() {
        out.push(format!("{prefix}{cur}{suffix}"));
    }
    out
}

// ---------------------------------------------------------------- hot shards: sample

/// One started shard copy of a candidate index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardRaw {
    pub index: String,
    pub shard: u32,
    pub primary: bool,
    pub node: String,
    pub counter: Option<u64>,
    pub docs: Option<u64>,
    pub size: Option<u64>,
}

/// The sampled shards of the candidates and what the candidates were.
#[derive(Debug, Clone, Default)]
pub struct ShardSample {
    pub rows: Vec<ShardRaw>,
    pub candidates: u32,
    pub capped: bool,
    pub sources: Vec<CandidateSource>,
}

#[derive(Deserialize)]
struct CatShardRow {
    index: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    shard: Option<u64>,
    prirep: Option<String>,
    node: Option<String>,
    state: Option<String>,
    #[serde(
        rename = "indexing.index_total",
        default,
        deserialize_with = "lenient_u64"
    )]
    counter: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    docs: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    store: Option<u64>,
}

/// A relocating shard shows `from -> to ...`: the node it is on now is the first one.
fn current_node(text: &str) -> String {
    text.split(" -> ").next().unwrap_or(text).trim().to_owned()
}

/// Parses a `_cat/shards` body; shards that are not started (or relocating) have no usable
/// counters and are left out.
pub fn parse_shard_rows(body: &[u8]) -> Result<Vec<ShardRaw>, EsError> {
    let rows: Vec<CatShardRow> =
        serde_json::from_slice(body).map_err(|e| json_err("the shard counters", e))?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let state = r.state.as_deref().unwrap_or("");
            if !(state.eq_ignore_ascii_case("started") || state.eq_ignore_ascii_case("relocating"))
            {
                return None;
            }
            Some(ShardRaw {
                index: r.index?,
                shard: u32::try_from(r.shard?).ok()?,
                primary: r.prirep.as_deref() == Some("p"),
                node: current_node(r.node.as_deref()?),
                counter: r.counter,
                docs: r.docs,
                size: r.store,
            })
        })
        .collect())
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
) -> Result<Vec<ShardRaw>, EsError> {
    match fetch_parse(client, auth, &path, parse_shard_rows).await {
        Err(e) if is_gone(&e) && names.len() > 1 => {
            let mut rows = Vec::new();
            for n in &names {
                let single = shard_paths(std::slice::from_ref(n));
                let Some(path) = single.into_iter().next() else {
                    continue;
                };
                match fetch_parse(client, auth, &path, parse_shard_rows).await {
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

/// Reads the shards of the candidates: no request at all without candidates, else one request
/// per path chunk, a few at a time.
///
/// Progress: one unit per chunk of names, weighted by the indices the chunk covers.
pub async fn fetch_shard_sample(
    client: &EsClient,
    auth: &BasicAuth,
    candidates: Candidates,
    progress: &Progress,
) -> Result<Stamped<ShardSample>, EsError> {
    // Chunk the names, remembering which names went into which path (for the retry).
    let mut chunks: Vec<(String, Vec<String>)> = Vec::new();
    let mut at = 0;
    for path in shard_paths(&candidates.names) {
        // `shard_paths` keeps the order: count the names of this path by its comma list.
        let list = path
            .strip_prefix("/_cat/shards/")
            .and_then(|p| p.split('?').next())
            .unwrap_or("");
        let n = list.split(',').count();
        let end = (at + n).min(candidates.names.len());
        chunks.push((path, candidates.names[at..end].to_vec()));
        at = end;
    }
    let mut rows: Vec<ShardRaw> = Vec::new();
    if !chunks.is_empty() {
        progress.phase(
            "Reading shards",
            candidates.names.len() as u64,
            chunks.len() as u64,
            "chunks",
        );
    }
    let mut pending = chunks.into_iter();
    let mut set = tokio::task::JoinSet::new();
    loop {
        while set.len() < MAX_PARALLEL_CHUNKS
            && let Some((path, names)) = pending.next()
        {
            let (client, auth) = (client.clone(), auth.clone());
            let weight = names.len() as u64;
            set.spawn(async move { (weight, fetch_chunk(&client, &auth, path, names).await) });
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
                tracing::error!(error = %e, "hot shard fetch task failed");
                return Err(EsError::Invalid("internal task failed".to_owned()));
            }
        }
    }
    Ok(Stamped {
        at_ms: now_ms(),
        value: ShardSample {
            rows,
            candidates: len32(candidates.names.len()),
            capped: candidates.capped,
            sources: candidates.sources,
        },
    })
}

// ---------------------------------------------------------------- hot shards: build

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryFilter {
    Any,
    Primary,
    Replica,
}

/// A validated hot shards request.
#[derive(Debug, Clone)]
pub struct HotShardsParsed {
    limit: usize,
    primary: PrimaryFilter,
}

impl HotShardsParsed {
    pub fn parse(q: &HotShardsQuery) -> Result<Self, QueryError> {
        let limit = q.limit.unwrap_or(DEFAULT_SHARD_LIMIT).min(MAX_SHARD_LIMIT);
        if limit == 0 {
            return Err(bad("limit must be at least 1"));
        }
        let primary = match q.primary.as_deref() {
            None | Some("any") => PrimaryFilter::Any,
            Some("true") => PrimaryFilter::Primary,
            Some("false") => PrimaryFilter::Replica,
            Some(other) => {
                return Err(bad(format!(
                    "unknown primary value {other:?}: use true, false, or any"
                )));
            }
        };
        Ok(Self {
            limit: limit as usize,
            primary,
        })
    }

    fn name(&self) -> &'static str {
        match self.primary {
            PrimaryFilter::Any => "any",
            PrimaryFilter::Primary => "true",
            PrimaryFilter::Replica => "false",
        }
    }
}

/// Hot shard findings over rated copies `(row, rate)`: the busiest copy of an index and kind
/// whose rate is [`HOT_SHARD_FACTOR`] times the average of the sampled copies of that kind. Pure.
pub fn hot_shard_findings(
    rows: &[ShardRaw],
    rates: &[Option<f64>],
    window_s: f64,
) -> Vec<OpsFinding> {
    let mut groups: HashMap<(&str, bool), Vec<(usize, f64)>> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        if let Some(rate) = rates.get(i).copied().flatten() {
            groups
                .entry((r.index.as_str(), r.primary))
                .or_default()
                .push((i, rate));
        }
    }
    let mut out = Vec::new();
    for members in groups.values() {
        if members.len() < 2 {
            continue;
        }
        let avg = members.iter().map(|m| m.1).sum::<f64>() / members.len() as f64;
        let Some(&(i, max)) = members.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
            continue;
        };
        if avg > 0.0 && max >= HOT_SHARD_FACTOR * avg && max >= HOT_SHARD_MIN_PER_S {
            let r = &rows[i];
            let mut f = finding("hot_shard", FindingSeverity::Warn, max);
            f.index = Some(r.index.clone());
            f.shard = Some(r.shard);
            f.node = Some(r.node.clone());
            f.reference = Some(avg);
            f.window_s = Some(window_s);
            out.push(f);
        }
    }
    // Deterministic: the largest factor first.
    out.sort_by(|a, b| {
        let fa = a.value / a.reference.unwrap_or(1.0);
        let fb = b.value / b.reference.unwrap_or(1.0);
        fb.total_cmp(&fa).then_with(|| a.index.cmp(&b.index))
    });
    out.truncate(MAX_SHARD_FINDINGS);
    out
}

/// The top shards by indexing rate. Pure.
pub fn build_hot_shards(
    base: Option<&Stamped<ShardSample>>,
    cur: &Stamped<ShardSample>,
    q: &HotShardsParsed,
) -> HotShardsResponse {
    let elapsed = base.map_or(0, |b| cur.at_ms - b.at_ms);
    let ready = base.is_some() && elapsed >= MIN_RATE_ELAPSED_MS;
    let rows = &cur.value.rows;
    let mut rates: Vec<Option<f64>> = vec![None; rows.len()];
    if let (true, Some(b)) = (ready, base) {
        let before: HashMap<(&str, u32, bool, &str), Option<u64>> = b
            .value
            .rows
            .iter()
            .map(|r| {
                (
                    (r.index.as_str(), r.shard, r.primary, r.node.as_str()),
                    r.counter,
                )
            })
            .collect();
        for (i, r) in rows.iter().enumerate() {
            let old = before
                .get(&(r.index.as_str(), r.shard, r.primary, r.node.as_str()))
                .copied()
                .flatten();
            rates[i] = match (old, r.counter) {
                (Some(o), Some(n)) => rate_between(o, n, elapsed),
                _ => None,
            };
        }
    }
    let window_s = ready.then(|| elapsed as f64 / 1000.0);
    let findings = hot_shard_findings(rows, &rates, window_s.unwrap_or(0.0));

    let mut picked: Vec<usize> = (0..rows.len())
        .filter(|&i| {
            let kind_ok = match q.primary {
                PrimaryFilter::Any => true,
                PrimaryFilter::Primary => rows[i].primary,
                PrimaryFilter::Replica => !rows[i].primary,
            };
            kind_ok && rates[i].is_some_and(|v| v > 0.0)
        })
        .collect();
    let matching = len32(picked.len());
    picked.sort_by(|&a, &b| {
        cmp_desc(rates[a], rates[b])
            .then_with(|| rows[a].index.cmp(&rows[b].index))
            .then(rows[a].shard.cmp(&rows[b].shard))
            .then(rows[b].primary.cmp(&rows[a].primary))
    });
    picked.truncate(q.limit);
    HotShardsResponse {
        taken_at: cur.at_ms,
        ready,
        window_s,
        primary: q.name().to_owned(),
        candidates: cur.value.candidates,
        candidates_capped: cur.value.capped,
        max_candidates: len32(MAX_CANDIDATES),
        sources: cur.value.sources.clone(),
        sampled_shards: len32(rows.len()),
        matching,
        rows: picked
            .into_iter()
            .map(|i| HotShardRow {
                index: rows[i].index.clone(),
                shard: rows[i].shard,
                primary: rows[i].primary,
                node: Some(rows[i].node.clone()),
                indexing_per_s: rates[i],
                docs: rows[i].docs,
                size_bytes: rows[i].size,
            })
            .collect(),
        findings,
    }
}

// ---------------------------------------------------------------- skew inside one index

#[derive(Deserialize)]
struct CatSkewRow {
    #[serde(default, deserialize_with = "lenient_u64")]
    shard: Option<u64>,
    prirep: Option<String>,
    node: Option<String>,
    #[serde(default, deserialize_with = "lenient_u64")]
    docs: Option<u64>,
    #[serde(default, deserialize_with = "lenient_u64")]
    store: Option<u64>,
}

/// One shard copy of the skew request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkewRaw {
    pub shard: u32,
    pub primary: bool,
    pub node: Option<String>,
    pub docs: Option<u64>,
    pub size: Option<u64>,
}

pub fn parse_skew_rows(body: &[u8]) -> Result<Vec<SkewRaw>, EsError> {
    let rows: Vec<CatSkewRow> =
        serde_json::from_slice(body).map_err(|e| json_err("the shard list", e))?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            Some(SkewRaw {
                shard: u32::try_from(r.shard?).ok()?,
                primary: r.prirep.as_deref() == Some("p"),
                node: r
                    .node
                    .as_deref()
                    .map(current_node)
                    .filter(|n| !n.is_empty()),
                docs: r.docs,
                size: r.store,
            })
        })
        .collect())
}

fn skew_path(index: &str) -> String {
    format!(
        "/_cat/shards/{}?h=shard,prirep,node,docs,store&bytes=b&format=json",
        path_segment(index)
    )
}

/// Average, largest (with its shard position), and ratio of the known values.
fn spread(values: &[Option<u64>]) -> (Option<f64>, Option<(usize, u64)>, Option<f64>) {
    let known: Vec<(usize, u64)> = values
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.map(|v| (i, v)))
        .collect();
    if known.is_empty() {
        return (None, None, None);
    }
    let avg = known.iter().map(|k| k.1 as f64).sum::<f64>() / known.len() as f64;
    let max = known
        .iter()
        .copied()
        .max_by_key(|k| k.1)
        .unwrap_or(known[0]);
    let ratio = (known.len() >= SKEW_MIN_PRIMARIES && avg > 0.0).then(|| max.1 as f64 / avg);
    (Some(avg), Some(max), ratio)
}

/// The skew answer of one index from its shard list. Pure.
pub fn build_skew(index: &str, rows: Vec<SkewRaw>) -> SkewResponse {
    let mut primaries: Vec<&SkewRaw> = rows.iter().filter(|r| r.primary).collect();
    primaries.sort_by_key(|r| r.shard);
    let mut replica_counts: HashMap<u32, u32> = HashMap::new();
    for r in rows.iter().filter(|r| !r.primary) {
        *replica_counts.entry(r.shard).or_default() += 1;
    }
    let docs: Vec<Option<u64>> = primaries.iter().map(|r| r.docs).collect();
    let sizes: Vec<Option<u64>> = primaries.iter().map(|r| r.size).collect();
    let (docs_avg, docs_max, docs_ratio) = spread(&docs);
    let (size_avg, size_max, size_ratio) = spread(&sizes);

    let mut best: Option<(f64, &'static str, usize, f64)> = None;
    if let (Some(ratio), Some((at, max)), Some(avg)) = (size_ratio, size_max, size_avg)
        && ratio >= SKEW_RATIO
        && max >= SKEW_MIN_BYTES
    {
        best = Some((ratio, "size", at, avg));
    }
    if let (Some(ratio), Some((at, max)), Some(avg)) = (docs_ratio, docs_max, docs_avg)
        && ratio >= SKEW_RATIO
        && max >= SKEW_MIN_DOCS
        && best.is_none_or(|b| ratio > b.0)
    {
        best = Some((ratio, "docs", at, avg));
    }
    let findings = best
        .map(|(ratio, metric, at, avg)| {
            let mut f = finding(
                "shard_skew",
                if ratio >= SKEW_CRIT_RATIO {
                    FindingSeverity::Crit
                } else {
                    FindingSeverity::Warn
                },
                ratio,
            );
            f.index = Some(index.to_owned());
            f.metric = Some(metric.to_owned());
            f.shard = Some(primaries[at].shard);
            f.node = primaries[at].node.clone();
            f.reference = Some(avg);
            vec![f]
        })
        .unwrap_or_default();

    SkewResponse {
        index: index.to_owned(),
        found: !rows.is_empty(),
        primaries: len32(primaries.len()),
        replicas: replica_counts.values().copied().max().unwrap_or(0),
        shards: primaries
            .iter()
            .map(|r| SkewShardRow {
                shard: r.shard,
                node: r.node.clone(),
                docs: r.docs,
                size_bytes: r.size,
            })
            .collect(),
        docs_average: docs_avg,
        docs_max: docs_max.map(|m| m.1),
        docs_ratio,
        size_average: size_avg,
        size_max: size_max.map(|m| m.1),
        size_ratio,
        findings,
    }
}

/// One `_cat/shards/<index>` call (`index` must be validated as an exact name). An index that is
/// not there answers `found: false`.
pub async fn fetch_skew(
    client: &EsClient,
    auth: &BasicAuth,
    index: &str,
) -> Result<SkewResponse, EsError> {
    let path = skew_path(index);
    match fetch_parse(client, auth, &path, parse_skew_rows).await {
        Ok(rows) => Ok(build_skew(index, rows)),
        Err(EsError::NotFound(_)) => Ok(build_skew(index, Vec::new())),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------- placement

/// Placement of shards over the data nodes of the snapshot. `newest` is the newest backing index
/// of each data stream (None when the list could not be read); with `active` rates only the
/// indices that were indexing are checked. Pure.
pub fn build_placement(
    snapshot: &ClusterSnapshot,
    newest: Option<&[String]>,
    active: Option<&ActiveIndices>,
) -> PlacementResponse {
    let nodes = data_nodes(snapshot);
    let mut by_tier: BTreeMap<u8, (&'static str, Vec<&NodeMeta>)> = BTreeMap::new();
    for n in &nodes {
        by_tier
            .entry(tier_rank(n.tier))
            .or_insert((n.tier, Vec::new()))
            .1
            .push(n);
    }
    let mut findings = Vec::new();
    let mut tiers = Vec::new();
    for (tier, members) in by_tier.values() {
        let total: u64 = members.iter().map(|n| u64::from(n.shards)).sum();
        let avg = total as f64 / members.len() as f64;
        let mut list: Vec<PlacementNodeRow> = members
            .iter()
            .map(|n| PlacementNodeRow {
                node: n.name.clone(),
                shards: n.shards,
                primaries: n.primaries,
            })
            .collect();
        list.sort_by(|a, b| b.shards.cmp(&a.shards).then_with(|| a.node.cmp(&b.node)));
        let max = list.first().map_or(0, |n| n.shards);
        let min = list.last().map_or(0, |n| n.shards);
        if members.len() >= 2
            && f64::from(max) >= UNEVEN_FACTOR * avg
            && f64::from(max) - avg >= UNEVEN_MIN_DIFF
            && let Some(top) = list.first()
        {
            let mut f = finding("uneven_shard_count", FindingSeverity::Warn, f64::from(max));
            f.node = Some(top.node.clone());
            f.tier = Some((*tier).to_owned());
            f.reference = Some(avg);
            findings.push(f);
        }
        tiers.push(PlacementTier {
            tier: (*tier).to_owned(),
            average_shards: avg,
            max_shards: max,
            min_shards: min,
            nodes: list,
        });
    }

    let mut notes = Vec::new();
    let mut checked = 0_u32;
    let mut idle: Vec<OpsFinding> = Vec::new();
    match newest {
        None => notes.push("data_streams_unavailable".to_owned()),
        Some(newest) => {
            let ranked: Vec<&str> = match active.filter(|a| a.ready) {
                Some(a) => {
                    let set: HashSet<&str> = newest.iter().map(String::as_str).collect();
                    a.rows
                        .iter()
                        .filter(|r| set.contains(r.0.as_str()))
                        .map(|r| r.0.as_str())
                        .collect()
                }
                None => {
                    notes.push("activity_unknown".to_owned());
                    newest.iter().map(String::as_str).collect()
                }
            };
            let wanted: HashSet<&str> = ranked.iter().copied().collect();
            let it = &snapshot.indices;
            let by_index = snapshot.shards.by_index(it.len());
            let mut tier_nodes: HashMap<&str, u32> = HashMap::new();
            for n in &nodes {
                *tier_nodes.entry(n.tier).or_default() += 1;
            }
            for i in 0..it.len() {
                let name = it.name(i);
                if !wanted.contains(name) {
                    continue;
                }
                checked += 1;
                let mut counts: HashMap<&'static str, u32> = HashMap::new();
                for &row in by_index.of(i) {
                    let node = snapshot
                        .shards
                        .node
                        .get(row as usize)
                        .copied()
                        .unwrap_or(NONE_ID);
                    if node == NONE_ID {
                        continue;
                    }
                    let mask = snapshot
                        .nodes
                        .role_mask
                        .get(node as usize)
                        .copied()
                        .unwrap_or(0);
                    if mask & DATA_ROLES != 0 {
                        *counts.entry(tier_of_mask(mask)).or_default() += 1;
                    }
                }
                let Some((tier, _)) = counts
                    .iter()
                    .max_by(|a, b| a.1.cmp(b.1).then(tier_rank(b.0).cmp(&tier_rank(a.0))))
                    .map(|(t, c)| (*t, *c))
                else {
                    continue;
                };
                let n_nodes = tier_nodes.get(tier).copied().unwrap_or(0);
                let pri = it.pri.get(i).copied().unwrap_or(0);
                if n_nodes >= 2 && pri > 0 && pri < n_nodes {
                    let mut f = finding(
                        "idle_nodes_for_write_index",
                        FindingSeverity::Warn,
                        f64::from(pri),
                    );
                    f.index = Some(name.to_owned());
                    f.tier = Some(tier.to_owned());
                    f.reference = Some(f64::from(n_nodes));
                    idle.push(f);
                }
            }
        }
    }
    // The most idle nodes first.
    idle.sort_by(|a, b| {
        let da = a.reference.unwrap_or(0.0) - a.value;
        let db = b.reference.unwrap_or(0.0) - b.value;
        db.total_cmp(&da).then_with(|| a.index.cmp(&b.index))
    });
    findings.extend(idle);
    findings.truncate(MAX_PLACEMENT_FINDINGS);
    PlacementResponse {
        taken_at: snapshot.taken_at,
        tiers,
        write_indices_checked: checked,
        notes,
        findings,
    }
}

// ---------------------------------------------------------------- cache methods

/// The candidate lists read by the caller (`None`: not readable).
#[derive(Debug, Clone, Default)]
pub struct CandidateLists {
    pub data_stream_write: Option<Vec<String>>,
    pub alias_write: Option<Vec<String>>,
}

impl OpsInsightCache {
    /// Hot nodes from the cached sources of the other views (node rates, write pool, indexing
    /// pressure); the pool and pressure are best effort.
    pub async fn hot_nodes(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        nodes: Vec<NodeMeta>,
    ) -> Result<HotNodesResponse, EsError> {
        let pool_q = ThreadPoolsParsed::parse(&ThreadPoolsQuery {
            pool: Some("write".to_owned()),
            limit: Some(MAX_PAGE),
            ..ThreadPoolsQuery::default()
        })
        .map_err(|e| EsError::Invalid(e.to_string()))?;
        let (rates, pools, pressure) = tokio::join!(
            self.rates(client, auth, cluster, user_key),
            self.thread_pools(client, auth, cluster, user_key, pool_q),
            self.indexing_pressure(client, auth, cluster, user_key),
        );
        let rates = rates?;
        let (pools, pressure) = (pools.ok(), pressure.ok());
        run_build(move || build_hot_nodes(&rates, &nodes, pools.as_ref(), pressure.as_ref())).await
    }

    /// The top shards of the candidate indices.
    #[allow(clippy::too_many_arguments)]
    pub async fn hot_shards(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        q: HotShardsParsed,
        lists: CandidateLists,
        progress: &Progress,
    ) -> Result<HotShardsResponse, EsError> {
        progress.indeterminate("Finding the indices that are being written to");
        let changed = self
            .active_indices(client, auth, cluster, user_key)
            .await
            .ok();
        let selected = select_candidates(
            changed.as_ref(),
            lists.data_stream_write.as_deref(),
            lists.alias_write.as_deref(),
            MAX_CANDIDATES,
        );
        let cur = self
            .shard_samples
            .get(cluster, user_key, || {
                fetch_shard_sample(client, auth, selected, progress)
            })
            .await?;
        progress.indeterminate("Ranking the shards");
        let pair = self.shard_pairs.advance(cluster, user_key, "shards", cur);
        run_build(move || build_hot_shards(pair.base.as_deref(), &pair.cur, &q)).await
    }

    /// The activity of the indices for the placement view; None when it cannot be read.
    pub async fn placement_activity(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Option<ActiveIndices> {
        self.active_indices(client, auth, cluster, user_key)
            .await
            .ok()
    }
}
