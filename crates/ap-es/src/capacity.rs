//! The Capacity planner (ARCHITECTURE 5.29), analysis only: the estimate of a move of indices
//! between data tiers, and the "what if" of an edited ILM policy. Nothing is changed in the
//! cluster; every function here is pure over the cluster snapshot (and the small tables the caller
//! fetched), so the heavy loops run on the blocking pool and the answer is small.

use std::collections::{HashMap, HashSet};

use ap_api::{
    CapacityCount, CapacityDuration, CapacityIlmRequest, CapacityIlmResult, CapacityIlmTier,
    CapacityIndex, CapacityMoveRequest, CapacityMoveResult, CapacityName, CapacityPhaseEdit,
    CapacitySource, CapacityTier, CapacityUnplaceable, IlmPolicyRow, RelocationSettings,
};
use regex_automata::meta::Regex;

use crate::ilm::{ExplainTable, PolicyTable, age_to_ms};
use crate::query::QueryError;
use crate::relocating::RawMove;
use crate::snapshot::ClusterSnapshot;
use crate::tables::{NONE_ID, NULL_U64, role};

/// Unplaceable indices listed (the count is exact).
pub const MAX_UNPLACEABLE: usize = 20;
/// Indices in the `top` list.
pub const TOP: usize = 25;
/// Policies one what-if covers.
pub const MAX_POLICIES: usize = 20;
/// Longest name value and regular expression accepted.
const MAX_VALUE: usize = 256;
const MAX_REGEX: usize = 512;
/// Largest age of a phase accepted, in days.
const MAX_DAYS: f64 = 100_000.0;
const DAY_MS: f64 = 86_400_000.0;
/// Default limit of ES for `indices.recovery.max_bytes_per_sec` when the cluster reports none.
const DEFAULT_RECOVERY_BPS: u64 = 40 * 1024 * 1024;
const DEFAULT_CONCURRENCY: u32 = 2;
/// A recovery must run longer than this for its speed to count.
const MIN_OBSERVED_MS: u64 = 5_000;
/// Days of creation dates the daily ingest looks at.
const INGEST_WINDOW_DAYS: f64 = 14.0;
const INGEST_MIN_DAYS: f64 = 2.0;

pub const TIERS: [&str; 4] = ["hot", "warm", "cold", "frozen"];
const OTHER: usize = 4;
const PHASE_NAMES: [&str; 5] = ["hot", "warm", "cold", "frozen", "delete"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CapacityError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    NotFound(String),
}

fn bad(message: impl Into<String>) -> CapacityError {
    CapacityError::BadRequest(message.into())
}

impl From<QueryError> for CapacityError {
    fn from(e: QueryError) -> Self {
        let QueryError::BadRequest(m) = e;
        CapacityError::BadRequest(m)
    }
}

// ---- name matcher ----

/// A compiled [`CapacityName`]. The whole name must match.
pub enum Matcher {
    Exact(String),
    Prefix(String),
    Glob(Vec<u8>),
    Regex(Regex),
}

impl Matcher {
    /// `what` names the field in the error messages.
    pub fn new(what: &str, name: &CapacityName) -> Result<Self, CapacityError> {
        let value = name.value.as_str();
        if value.is_empty() {
            return Err(bad(format!("{what}: the value must not be empty")));
        }
        let limit = if name.kind == "regex" {
            MAX_REGEX
        } else {
            MAX_VALUE
        };
        if value.len() > limit {
            return Err(bad(format!(
                "{what}: the value is longer than {limit} bytes"
            )));
        }
        if value.chars().any(char::is_control) {
            return Err(bad(format!(
                "{what}: the value must not contain control characters"
            )));
        }
        match name.kind.as_str() {
            "exact" => Ok(Self::Exact(value.to_owned())),
            "prefix" => Ok(Self::Prefix(value.to_owned())),
            "glob" => Ok(Self::Glob(value.as_bytes().to_vec())),
            "regex" => {
                let config = regex_automata::meta::Config::new()
                    .nfa_size_limit(Some(1 << 20))
                    .hybrid_cache_capacity(1 << 20);
                let build = |p: &str| {
                    Regex::builder()
                        .configure(config.clone())
                        .build(p)
                        .map_err(|e| e.to_string())
                };
                // The expression alone first, so the message talks about what was typed.
                build(value).map_err(|e| {
                    bad(format!(
                        "{what}: invalid regular expression ({})",
                        e.lines().last().unwrap_or("syntax error").trim()
                    ))
                })?;
                let whole = build(&format!("\\A(?:{value})\\z")).map_err(|_| {
                    bad(format!(
                        "{what}: this regular expression cannot be used as a whole-name match"
                    ))
                })?;
                Ok(Self::Regex(whole))
            }
            other => Err(bad(format!(
                "{what}: unknown kind {other:?} (use exact, prefix, glob, or regex)"
            ))),
        }
    }

    pub fn is_match(&self, text: &str) -> bool {
        match self {
            Self::Exact(v) => text == v,
            Self::Prefix(v) => text.starts_with(v.as_str()),
            Self::Glob(p) => glob_match(p, text),
            Self::Regex(r) => r.is_match(text),
        }
    }
}

/// `*` (any run) and `?` (one character) over the whole text.
fn glob_match(pattern: &[u8], text: &str) -> bool {
    let t = text.as_bytes();
    let (mut p, mut s) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    let char_len = |at: usize| text[at..].chars().next().map_or(1, char::len_utf8);
    while s < t.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star = Some((p, s));
            p += 1;
        } else if p < pattern.len() && pattern[p] == b'?' {
            s += char_len(s);
            p += 1;
        } else if p < pattern.len() && pattern[p] == t[s] {
            p += 1;
            s += 1;
        } else if let Some((sp, ss)) = star {
            let next = ss + char_len(ss);
            star = Some((sp, next));
            p = sp + 1;
            s = next;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

fn tier_index(what: &str, name: &str) -> Result<usize, CapacityError> {
    TIERS
        .iter()
        .position(|t| *t == name)
        .ok_or_else(|| bad(format!("{what} must be one of hot, warm, cold, frozen")))
}

fn check_factor(factor: Option<f64>, what: &str) -> Result<f64, CapacityError> {
    match factor {
        None => Ok(1.0),
        Some(f) if f.is_finite() && (0.1..=1.0).contains(&f) => Ok(f),
        Some(_) => Err(bad(format!("{what} must be between 0.1 and 1.0"))),
    }
}

fn check_days(what: &str, days: Option<f64>) -> Result<Option<f64>, CapacityError> {
    match days {
        None => Ok(None),
        Some(d) if d.is_finite() && (0.0..=MAX_DAYS).contains(&d) => Ok(Some(d)),
        Some(_) => Err(bad(format!(
            "{what} must be a number of days from 0 to {MAX_DAYS}"
        ))),
    }
}

// ---- the move ----

/// A validated move request. The sets of the data stream and ILM filters are filled in by the
/// caller (they need fetches that only happen when the filter is used).
pub struct MoveQuery {
    names: Option<Matcher>,
    data_stream: Option<Matcher>,
    ilm_policy: Option<Matcher>,
    from: Option<usize>,
    to: usize,
    min_age_ms: Option<f64>,
    max_age_ms: Option<f64>,
    min_size: Option<u64>,
    include_hidden: bool,
    factor: f64,
    manual_speed: Option<u64>,
    concurrent: Option<u32>,
    stream_indices: Option<HashSet<String>>,
    ilm_indices: Option<HashSet<String>>,
}

impl MoveQuery {
    pub fn parse(req: &CapacityMoveRequest) -> Result<Self, CapacityError> {
        let to = tier_index("to_tier", &req.to_tier)?;
        let from = req
            .from_tier
            .as_deref()
            .map(|f| tier_index("from_tier", f))
            .transpose()?;
        let min_age = check_days("min_age_days", req.min_age_days)?;
        let max_age = check_days("max_age_days", req.max_age_days)?;
        if let (Some(a), Some(b)) = (min_age, max_age)
            && a > b
        {
            return Err(bad("min_age_days must not be greater than max_age_days"));
        }
        let params = req.params.clone().unwrap_or_default();
        if params.recovery_bytes_per_sec == Some(0) {
            return Err(bad("recovery_bytes_per_sec must be greater than 0"));
        }
        if params.concurrent_per_node == Some(0) {
            return Err(bad("concurrent_per_node must be at least 1"));
        }
        Ok(Self {
            names: req
                .names
                .as_ref()
                .map(|n| Matcher::new("names", n))
                .transpose()?,
            data_stream: req
                .data_stream
                .as_ref()
                .map(|n| Matcher::new("data_stream", n))
                .transpose()?,
            ilm_policy: req
                .ilm_policy
                .as_ref()
                .map(|n| Matcher::new("ilm_policy", n))
                .transpose()?,
            from,
            to,
            min_age_ms: min_age.map(|d| d * DAY_MS),
            max_age_ms: max_age.map(|d| d * DAY_MS),
            min_size: req.min_size_bytes,
            include_hidden: req.include_hidden.unwrap_or(false),
            factor: check_factor(params.forcemerge_factor, "forcemerge_factor")?,
            manual_speed: params.recovery_bytes_per_sec,
            concurrent: params.concurrent_per_node,
            stream_indices: None,
            ilm_indices: None,
        })
    }

    pub fn data_stream_matcher(&self) -> Option<&Matcher> {
        self.data_stream.as_ref()
    }

    pub fn ilm_policy_matcher(&self) -> Option<&Matcher> {
        self.ilm_policy.as_ref()
    }

    pub fn set_data_stream_indices(&mut self, names: HashSet<String>) {
        self.stream_indices = Some(names);
    }

    pub fn set_ilm_indices(&mut self, names: HashSet<String>) {
        self.ilm_indices = Some(names);
    }

    /// The speed set in the request, bytes per second.
    pub fn manual_speed(&self) -> Option<u64> {
        self.manual_speed
    }

    /// The concurrency set in the request.
    pub fn concurrent(&self) -> Option<u32> {
        self.concurrent
    }
}

/// What the cluster says about the speed of a recovery: the limit and the concurrency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxBps {
    Bytes(u64),
    /// 0 or -1: no limit.
    Unlimited,
    /// The cluster reports no value: the default of Elasticsearch applies.
    NotReported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsPace {
    pub max_bps: MaxBps,
    pub incoming: u32,
    pub outgoing: u32,
}

/// What the duration estimate knows besides the request. `samples` are bytes per second of the
/// running recoveries ([`observed_samples`]); `settings` is `None` when the settings could not
/// be read.
#[derive(Debug, Clone, Default)]
pub struct PaceInput {
    pub samples: Vec<f64>,
    pub settings: Option<SettingsPace>,
    /// The disk watermarks of the cluster (`watermarks::fetch`); `None` assumes the defaults.
    pub watermarks: Option<ap_api::Watermarks>,
}

/// One sentence naming where the disk watermarks of a result come from.
fn watermark_warning(w: &ap_api::Watermarks) -> String {
    if !w.enabled {
        return "The disk watermarks are switched off in this cluster (cluster.routing.allocation.disk.threshold_enabled is false), so no tier is reported as over a watermark.".to_owned();
    }
    let marks = format!(
        "low {}, high {}, flood stage {}",
        w.low.raw, w.high.raw, w.flood.raw
    );
    if w.source == "cluster" {
        format!(
            "The disk figures use the watermarks read from the cluster settings ({marks}); a percentage capped by max_headroom needs at most that much free space per node, and a tier counts as over a mark when its use passes the sum of its nodes' marks."
        )
    } else {
        let why = w.note.as_deref().unwrap_or("they were not read");
        format!(
            "The disk figures use the default watermarks of Elasticsearch ({marks}) because {why}; the cluster's own values may differ."
        )
    }
}

/// Speed in bytes per second of each active peer recovery that has run longer than 5 s and
/// copied something.
pub fn observed_samples(rows: &[RawMove]) -> Vec<f64> {
    rows.iter()
        .filter(|r| r.recovery_type == "peer")
        .filter_map(|r| {
            let (ms, bytes) = (r.time_ms?, r.bytes_recovered?);
            (ms > MIN_OBSERVED_MS && bytes > 0).then(|| bytes as f64 * 1000.0 / ms as f64)
        })
        .collect()
}

fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let mid = v.len() / 2;
    Some(if v.len() % 2 == 1 {
        v[mid]
    } else {
        (v[mid - 1] + v[mid]) / 2.0
    })
}

/// A size such as `40mb`, `1gb`, `512` (bytes). `None` for text that is not one.
pub fn parse_byte_size(text: &str) -> Option<i64> {
    let text = text.trim().to_ascii_lowercase();
    let split = text
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.trim().parse().ok()?;
    let unit: f64 = match unit {
        "" | "b" => 1.0,
        "k" | "kb" => 1024.0,
        "m" | "mb" => 1024.0 * 1024.0,
        "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" => 1024.0_f64.powi(4),
        "p" | "pb" => 1024.0_f64.powi(5),
        _ => return None,
    };
    let v = (number * unit).round();
    (v.is_finite() && v.abs() < 9.0e18).then_some(v as i64)
}

/// The speed limit and concurrency from the relocation settings.
pub fn pace_from_settings(settings: &RelocationSettings) -> SettingsPace {
    let value = |key: &str| {
        settings
            .settings
            .iter()
            .find(|s| s.key == key)
            .and_then(|s| s.value.as_deref())
    };
    let count = |key: &str| value(key).and_then(|v| v.trim().parse::<u32>().ok());
    let both = count("cluster.routing.allocation.node_concurrent_recoveries");
    let max_bps = match value("indices.recovery.max_bytes_per_sec") {
        None => MaxBps::NotReported,
        Some(v) => match parse_byte_size(v) {
            Some(n) if n > 0 => MaxBps::Bytes(n as u64),
            Some(_) => MaxBps::Unlimited,
            None => MaxBps::NotReported,
        },
    };
    SettingsPace {
        max_bps,
        incoming: count("cluster.routing.allocation.node_concurrent_incoming_recoveries")
            .or(both)
            .unwrap_or(DEFAULT_CONCURRENCY)
            .max(1),
        outgoing: count("cluster.routing.allocation.node_concurrent_outgoing_recoveries")
            .or(both)
            .unwrap_or(DEFAULT_CONCURRENCY)
            .max(1),
    }
}

#[derive(Default, Clone, Copy)]
struct Tally {
    copies: u32,
    primary: u32,
    primary_bytes: u64,
    bytes: u64,
}

impl Tally {
    fn add(&mut self, primary: bool, bytes: u64) {
        self.copies += 1;
        self.bytes = self.bytes.saturating_add(bytes);
        if primary {
            self.primary += 1;
            self.primary_bytes = self.primary_bytes.saturating_add(bytes);
        }
    }

    fn count(&self) -> CapacityCount {
        CapacityCount {
            primary: self.primary,
            replica: self.copies - self.primary,
            total: self.copies,
            primary_bytes: self.primary_bytes,
            replica_bytes: self.bytes - self.primary_bytes,
            total_bytes: self.bytes,
        }
    }
}

fn node_tier_bits(mask: u16) -> u8 {
    let mut bits = 0;
    for (i, flag) in [role::HOT, role::WARM, role::COLD, role::FROZEN]
        .into_iter()
        .enumerate()
    {
        if mask & flag != 0 {
            bits |= 1 << i;
        }
    }
    bits
}

fn tier_name(i: usize) -> &'static str {
    TIERS.get(i).copied().unwrap_or("other")
}

fn pct(used: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        used as f64 * 100.0 / total as f64
    }
}

fn round_secs(v: f64) -> u64 {
    if v.is_finite() && v >= 0.0 {
        v.ceil().min(9.0e18) as u64
    } else {
        0
    }
}

fn age_ms_of(created: i64, now: i64) -> f64 {
    (now.saturating_sub(created)).max(0) as f64
}

/// Dot-prefixed names are hidden, except the backing indices of data streams (`.ds-`): they are
/// what the planner is mostly used for.
fn is_hidden(name: &str) -> bool {
    name.starts_with('.') && !name.starts_with(".ds-")
}

/// The move estimate. Pure CPU over the snapshot: run it on the blocking pool.
pub fn plan_move(
    snap: &ClusterSnapshot,
    q: &MoveQuery,
    pace: &PaceInput,
    now: i64,
) -> CapacityMoveResult {
    let t = &snap.indices;
    let nodes = &snap.nodes;
    let by_index = snap.shards.by_index(t.len());
    let bits: Vec<u8> = nodes.role_mask.iter().map(|&m| node_tier_bits(m)).collect();
    let watermarks = pace
        .watermarks
        .clone()
        .unwrap_or_else(|| crate::watermarks::defaults(Some("the watermarks were not read")));
    let target_bit = 1u8 << q.to;
    let target_nodes = bits.iter().filter(|&&b| b & target_bit != 0).count() as u32;

    let mut matched = 0u32;
    let mut moving_indices = 0u32;
    let mut closed = 0u32;
    let mut unassigned_copies = 0u64;
    let mut moving = Tally::default();
    let mut on_target = Tally::default();
    let mut per_source = [Tally::default(); 5];
    let mut source_nodes = vec![false; nodes.len()];
    let mut unplaceable: Vec<CapacityUnplaceable> = Vec::new();
    let mut unplaceable_count = 0u32;
    // (moving bytes, index) of every index with moving copies.
    let mut candidates: Vec<(u64, u32)> = Vec::new();

    for i in 0..t.len() {
        let name = t.name(i);
        if !q.include_hidden && is_hidden(name) {
            continue;
        }
        if q.names.as_ref().is_some_and(|m| !m.is_match(name)) {
            continue;
        }
        if q.stream_indices.as_ref().is_some_and(|s| !s.contains(name)) {
            continue;
        }
        if q.ilm_indices.as_ref().is_some_and(|s| !s.contains(name)) {
            continue;
        }
        if t.closed[i] {
            closed += 1;
            continue;
        }
        if q.min_age_ms.is_some() || q.max_age_ms.is_some() {
            let Some(created) = t.created_of(i) else {
                continue;
            };
            let age = age_ms_of(created, now);
            if q.min_age_ms.is_some_and(|m| age < m) || q.max_age_ms.is_some_and(|m| age > m) {
                continue;
            }
        }
        if let Some(min) = q.min_size
            && t.store_of(i).is_none_or(|s| s < min)
        {
            continue;
        }
        matched += 1;
        let mut index_moving = Tally::default();
        for &row in by_index.of(i) {
            let row = row as usize;
            let node = snap.shards.node[row];
            if node == NONE_ID || node as usize >= bits.len() {
                unassigned_copies += 1;
                continue;
            }
            let b = bits[node as usize];
            let bytes = match snap.shards.store[row] {
                NULL_U64 => 0,
                v => v,
            };
            let primary = snap.shards.is_primary(row);
            if b & target_bit != 0 {
                on_target.add(primary, bytes);
                continue;
            }
            let source = match q.from {
                Some(f) if b & (1 << f) != 0 => f,
                Some(_) => continue,
                None => (0..4).find(|k| b & (1 << k) != 0).unwrap_or(OTHER),
            };
            moving.add(primary, bytes);
            index_moving.add(primary, bytes);
            per_source[source].add(primary, bytes);
            source_nodes[node as usize] = true;
        }
        if index_moving.copies > 0 {
            moving_indices += 1;
            candidates.push((index_moving.bytes, i as u32));
            let copies = 1 + t.rep[i];
            if copies > target_nodes {
                unplaceable_count += 1;
                unplaceable.push(CapacityUnplaceable {
                    index: name.to_owned(),
                    copies,
                    target_nodes,
                });
            }
        }
    }

    unplaceable.sort_by(|a, b| b.copies.cmp(&a.copies).then_with(|| a.index.cmp(&b.index)));
    unplaceable.truncate(MAX_UNPLACEABLE);

    // Tiers: capacity before and after.
    let arriving = (moving.bytes as f64 * q.factor).round() as u64;
    let mut tiers = Vec::new();
    let mut any_shared = false;
    for (k, tier) in TIERS.iter().enumerate() {
        let members: Vec<usize> = (0..bits.len())
            .filter(|&n| bits[n] & (1 << k) != 0)
            .collect();
        if members.is_empty() {
            continue;
        }
        let shared = members
            .iter()
            .filter(|&&n| bits[n].count_ones() > 1)
            .count() as u32;
        any_shared |= shared > 0;
        let (mut total, mut used) = (0u64, 0u64);
        // Used bytes at which each node reaches a mark, added up over the tier: the tier is over a
        // mark when its use passes that sum (for a share without a headroom cap this is the share
        // of the whole tier; with caps or free-bytes marks it follows the disk sizes of the nodes).
        let (mut at_low, mut at_high, mut at_flood) = (0u64, 0u64, 0u64);
        for &n in &members {
            let (dt, du) = (nodes.disk_total[n], nodes.disk_used[n]);
            if dt != NULL_U64 && du != NULL_U64 {
                total = total.saturating_add(dt);
                used = used.saturating_add(du);
                if let Some(m) = crate::watermarks::marks_for(&watermarks, dt) {
                    at_low = at_low.saturating_add(m.low);
                    at_high = at_high.saturating_add(m.high);
                    at_flood = at_flood.saturating_add(m.flood);
                }
            }
        }
        let leaving = per_source[k].bytes;
        let incoming = if k == q.to { arriving } else { 0 };
        let after = used.saturating_sub(leaving).saturating_add(incoming);
        let after_pct = pct(after, total);
        tiers.push(CapacityTier {
            tier: (*tier).to_owned(),
            nodes: members.len() as u32,
            shared_nodes: shared,
            disk_total: total,
            used_before: used,
            used_after: after,
            delta: (i128::from(after) - i128::from(used))
                .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
            used_pct_before: pct(used, total),
            used_pct_after: after_pct,
            over_low_after: watermarks.enabled && total > 0 && after > at_low,
            over_high_after: watermarks.enabled && total > 0 && after > at_high,
            over_flood_after: watermarks.enabled && total > 0 && after > at_flood,
        });
    }

    let sources: Vec<CapacitySource> = (0..5)
        .filter(|&k| per_source[k].copies > 0)
        .map(|k| CapacitySource {
            tier: tier_name(k).to_owned(),
            shards: per_source[k].copies,
            bytes: per_source[k].bytes,
        })
        .collect();

    let src_node_count = source_nodes.iter().filter(|&&b| b).count() as u32;
    let duration = estimate_duration(q, pace, &moving, target_nodes, src_node_count);

    // Top indices by moving bytes.
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates.truncate(TOP);
    let top = candidates
        .iter()
        .map(|&(_, i)| top_entry(snap, &bits, i as usize, q, now))
        .collect();

    let mut warnings = Vec::new();
    if matched == 0 {
        warnings.push("No open index matches the filters.".to_owned());
    } else if moving.copies == 0 {
        warnings.push(format!(
            "Nothing to move: every selected copy is already on the {} tier or outside the source tier.",
            tier_name(q.to)
        ));
    }
    warnings.push(watermark_warning(&watermarks));
    if (q.factor - 1.0).abs() > f64::EPSILON {
        warnings.push(format!(
            "A force merge to {:.0} % of today's size is assumed: it scales the data that arrives in the {} tier, not the data that leaves; the move itself copies today's bytes, so the duration uses them.",
            q.factor * 100.0,
            tier_name(q.to)
        ));
    }
    if target_nodes == 0 {
        warnings.push(format!(
            "The {} tier has no nodes: nothing can be placed there and the duration is unknown.",
            tier_name(q.to)
        ));
    }
    if unplaceable_count > 0 {
        warnings.push(format!(
            "{unplaceable_count} indices have more copies of a shard than the {} tier has nodes, so not all their copies can be placed there (two copies of a shard never share a node).",
            tier_name(q.to)
        ));
    }
    if closed > 0 {
        warnings.push(format!(
            "{closed} closed indices match the filters and are ignored."
        ));
    }
    if unassigned_copies > 0 {
        warnings.push(format!(
            "{unassigned_copies} shard copies of the selected indices are unassigned or on unknown nodes; they hold no data and are left out."
        ));
    }
    if any_shared {
        warnings.push(
            "A node with several tier roles counts in each of its tiers, so the tier rows overlap."
                .to_owned(),
        );
    }
    if per_source[OTHER].copies > 0 {
        warnings.push(
            "Copies on nodes without a tier role (data, data_content) are listed as source \"other\"; their space is not part of any tier row."
                .to_owned(),
        );
    }

    limit_warnings(snap, &mut warnings);
    CapacityMoveResult {
        taken_at: snap.taken_at,
        matched_indices: matched,
        moving_indices,
        moving: moving.count(),
        already_on_target: on_target.count(),
        sources,
        tiers,
        duration,
        unplaceable_count,
        unplaceable,
        top,
        warnings,
        watermarks,
    }
}

/// What the account could not read when the snapshot was taken, as sentences.
fn limit_warnings(snap: &ClusterSnapshot, warnings: &mut Vec<String>) {
    for u in &snap.limits.unavailable {
        warnings.push(format!(
            "The account may not read {} ({}), so the numbers are incomplete.",
            u.path, u.message
        ));
    }
    if let Some(scope) = &snap.limits.scope {
        warnings.push(format!("The figures cover only the {scope}."));
    }
}

fn top_entry(
    snap: &ClusterSnapshot,
    bits: &[u8],
    i: usize,
    q: &MoveQuery,
    now: i64,
) -> CapacityIndex {
    let by = snap.shards.by_index(snap.indices.len());
    let (mut total, mut primary, mut shards_moving) = (0u64, 0u64, 0u32);
    let mut tier: Option<usize> = None;
    let mut mixed = false;
    let target_bit = 1u8 << q.to;
    for &row in by.of(i) {
        let row = row as usize;
        let node = snap.shards.node[row];
        if node == NONE_ID || node as usize >= bits.len() {
            continue;
        }
        let b = bits[node as usize];
        let bytes = match snap.shards.store[row] {
            NULL_U64 => 0,
            v => v,
        };
        total = total.saturating_add(bytes);
        if snap.shards.is_primary(row) {
            primary = primary.saturating_add(bytes);
        }
        let copy_tier = if b & target_bit != 0 {
            q.to
        } else {
            (0..4).find(|k| b & (1 << k) != 0).unwrap_or(OTHER)
        };
        if b & target_bit == 0 && q.from.is_none_or(|f| b & (1 << f) != 0) {
            shards_moving += 1;
        }
        match tier {
            None => tier = Some(copy_tier),
            Some(t) if t != copy_tier => mixed = true,
            _ => {}
        }
    }
    CapacityIndex {
        name: snap.indices.name(i).to_owned(),
        total_bytes: total,
        primary_bytes: primary,
        shards_moving,
        tier: if mixed {
            "mixed".to_owned()
        } else {
            tier.map_or("other", tier_name).to_owned()
        },
        age_days: snap
            .indices
            .created_of(i)
            .map(|c| age_ms_of(c, now) / DAY_MS),
    }
}

fn estimate_duration(
    q: &MoveQuery,
    pace: &PaceInput,
    moving: &Tally,
    target_nodes: u32,
    source_nodes: u32,
) -> CapacityDuration {
    let (incoming, outgoing) = match (q.concurrent, pace.settings) {
        (Some(c), _) => (c, c),
        (None, Some(s)) => (s.incoming, s.outgoing),
        (None, None) => (DEFAULT_CONCURRENCY, DEFAULT_CONCURRENCY),
    };
    let parallel = if moving.copies == 0 || target_nodes == 0 {
        0
    } else {
        target_nodes
            .saturating_mul(incoming)
            .min(source_nodes.saturating_mul(outgoing))
            .min(moving.copies)
            .max(1)
    };
    let observed = median(&pace.samples);
    let (basis, speed, note_speed): (&str, Option<u64>, String) = if let Some(v) = q.manual_speed {
        ("manual", Some(v), "the speed set in the request".to_owned())
    } else if let Some(v) = observed {
        (
            "observed",
            Some(v.round().max(1.0) as u64),
            format!(
                "the median speed of the {} recoveries running now",
                pace.samples.len()
            ),
        )
    } else {
        match pace.settings.map(|s| s.max_bps) {
            Some(MaxBps::Bytes(v)) => (
                "settings",
                Some(v),
                "a weaker estimate: the configured limit indices.recovery.max_bytes_per_sec, which can be off or very high while slow disks make the real speed lower".to_owned(),
            ),
            Some(MaxBps::NotReported) => (
                "settings",
                Some(DEFAULT_RECOVERY_BPS),
                "a weaker estimate: the cluster reports no indices.recovery.max_bytes_per_sec, so the Elasticsearch default of 40 MB/s is assumed, and slow disks can make the real speed lower".to_owned(),
            ),
            Some(MaxBps::Unlimited) => (
                "unknown",
                None,
                "the recovery speed limit is off, so the speed depends on disks and network".to_owned(),
            ),
            None => (
                "unknown",
                None,
                "no recovery is running and the cluster settings could not be read".to_owned(),
            ),
        }
    };
    let active = if basis == "observed" {
        pace.samples.len() as u32
    } else {
        0
    };
    let seconds = if moving.copies == 0 {
        Some(0.0)
    } else {
        speed
            .filter(|_| parallel > 0)
            .map(|s| moving.bytes as f64 / (f64::from(parallel) * s as f64))
    };
    let note = match (seconds, basis) {
        (Some(_), _) if moving.copies == 0 => "Nothing moves.".to_owned(),
        (Some(_), _) => format!(
            "Basis {basis}: {note_speed}; {parallel} recoveries at the same time. An order of magnitude, not a promise: real time depends on the load of the cluster. The range is half and double the speed."
        ),
        (None, _) if target_nodes == 0 => {
            "The duration is unknown: the target tier has no nodes.".to_owned()
        }
        (None, _) => format!(
            "The duration is unknown: {note_speed}. Set a recovery speed to get an estimate."
        ),
    };
    CapacityDuration {
        basis: basis.to_owned(),
        per_recovery_bytes_per_sec: speed,
        parallel,
        active_recoveries: active,
        seconds: seconds.map(round_secs),
        seconds_low: seconds.map(|s| round_secs(s / 2.0)),
        seconds_high: seconds.map(|s| round_secs(s * 2.0)),
        note,
    }
}

// ---- the ILM what-if ----

/// One phase edit: new age in ms, or removal.
#[derive(Clone, Copy)]
enum Edit {
    Keep,
    Age(i64),
    Remove,
}

/// Warm, cold, frozen, delete edits of a request, validated.
fn parse_edits(
    warm: &Option<CapacityPhaseEdit>,
    cold: &Option<CapacityPhaseEdit>,
    frozen: &Option<CapacityPhaseEdit>,
    delete: &Option<CapacityPhaseEdit>,
) -> Result<[Edit; 4], CapacityError> {
    let mut edits = [Edit::Keep; 4];
    for (k, (name, edit)) in [
        ("warm", warm),
        ("cold", cold),
        ("frozen", frozen),
        ("delete", delete),
    ]
    .into_iter()
    .enumerate()
    {
        let Some(e) = edit else { continue };
        let days = check_days(&format!("{name}.min_age_days"), e.min_age_days)?;
        edits[k] = if e.remove == Some(true) {
            Edit::Remove
        } else if let Some(d) = days {
            Edit::Age((d * DAY_MS).round() as i64)
        } else {
            Edit::Keep
        };
    }
    Ok(edits)
}

/// A validated what-if request.
pub struct IlmQuery {
    policy: Matcher,
    /// Warm, cold, frozen, delete.
    edits: [Edit; 4],
    factor: f64,
}

impl IlmQuery {
    pub fn parse(req: &CapacityIlmRequest) -> Result<Self, CapacityError> {
        let edits = parse_edits(&req.warm, &req.cold, &req.frozen, &req.delete)?;
        Ok(Self {
            policy: Matcher::new("policy", &req.policy)?,
            edits,
            factor: check_factor(req.forcemerge_factor, "forcemerge_factor")?,
        })
    }

    /// The policies that match, at most [`MAX_POLICIES`] (the flag says there were more); a
    /// `NotFound` error when none does.
    pub fn matching<'a>(
        &self,
        table: &'a PolicyTable,
    ) -> Result<(Vec<&'a IlmPolicyRow>, bool), CapacityError> {
        let mut found: Vec<&IlmPolicyRow> = table
            .rows()
            .iter()
            .filter(|r| self.policy.is_match(&r.name))
            .collect();
        if found.is_empty() {
            return Err(CapacityError::NotFound(
                "no ILM policy matches the name".to_owned(),
            ));
        }
        let more = found.len() > MAX_POLICIES;
        found.truncate(MAX_POLICIES);
        Ok((found, more))
    }
}

/// When each of hot, warm, cold, frozen, delete starts, in ms of index age; `None` for a phase
/// the policy does not have. Hot always starts at 0.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Schedule {
    start: [Option<i64>; 5],
}

impl Schedule {
    fn hot_only() -> Self {
        Self {
            start: [Some(0), None, None, None, None],
        }
    }

    fn stored(row: &IlmPolicyRow) -> Self {
        let mut start = [None; 5];
        start[0] = Some(0);
        for p in &row.phases {
            let Some(k) = PHASE_NAMES.iter().position(|n| *n == p.name) else {
                continue;
            };
            if k == 0 {
                continue;
            }
            // A phase whose age cannot be read counts as absent, as in the retention columns.
            if let Some(ms) = age_to_ms(&p.min_age) {
                start[k] = Some(ms.max(0));
            }
        }
        Self { start }
    }

    fn edited(&self, edits: &[Edit; 4]) -> Self {
        let mut out = *self;
        for (k, e) in edits.iter().enumerate() {
            match e {
                Edit::Keep => {}
                Edit::Age(ms) => out.start[k + 1] = Some(*ms),
                Edit::Remove => out.start[k + 1] = None,
            }
        }
        out
    }

    fn validate(&self, policy: &str) -> Result<(), CapacityError> {
        let mut prev: Option<(usize, i64)> = None;
        for (k, s) in self.start.iter().enumerate() {
            let Some(s) = *s else { continue };
            if let Some((pk, ps)) = prev
                && s < ps
            {
                return Err(bad(format!(
                    "policy {policy}: the {} phase starts at {} days, before the {} phase at {} days; ages must not decrease from hot to warm, cold, frozen, delete",
                    PHASE_NAMES[k],
                    days_text(s),
                    PHASE_NAMES[pk],
                    days_text(ps)
                )));
            }
            prev = Some((k, s));
        }
        Ok(())
    }

    /// The latest phase whose age has been reached.
    fn by_age(&self, age_ms: i64) -> usize {
        (0..5)
            .rev()
            .find(|&k| self.start[k].is_some_and(|s| s <= age_ms))
            .unwrap_or(0)
    }

    /// Days in a tier (`None` for the open-ended last one; delete has none).
    fn days(&self, k: usize) -> Option<f64> {
        if k >= 4 {
            return None;
        }
        let Some(start) = self.start[k] else {
            return Some(0.0);
        };
        let next = self.start[k + 1..].iter().flatten().next()?;
        Some(((next - start).max(0)) as f64 / DAY_MS)
    }
}

fn days_text(ms: i64) -> String {
    let d = ms as f64 / DAY_MS;
    if (d - d.round()).abs() < 1e-9 {
        format!("{}", d.round() as i64)
    } else {
        format!("{d:.2}")
    }
}

fn phase_rank(name: Option<&str>) -> Option<usize> {
    match name {
        None | Some("new") => Some(0),
        Some(n) => PHASE_NAMES.iter().position(|p| *p == n),
    }
}

#[derive(Default)]
struct PolicyAcc {
    /// (creation date, size) of the usable indices.
    sizes: Vec<(i64, u64)>,
}

/// Indices and bytes per phase (hot, warm, cold, frozen, delete), before and after.
struct Counts {
    idx_before: [u32; 5],
    idx_after: [u32; 5],
    bytes_before: [u64; 5],
    bytes_after: [u64; 5],
}

/// The per-tier rows of an ILM estimate; the closures give the days and the steady state of a tier.
fn ilm_tier_rows(
    c: &Counts,
    days_before: impl Fn(usize) -> Option<f64>,
    days_after: impl Fn(usize) -> Option<f64>,
    steady_before: impl Fn(usize) -> Option<u64>,
    steady_after: impl Fn(usize) -> Option<u64>,
) -> Vec<CapacityIlmTier> {
    (0..5)
        .map(|k| CapacityIlmTier {
            tier: PHASE_NAMES[k].to_owned(),
            indices_before: c.idx_before[k],
            indices_after: c.idx_after[k],
            bytes_before: c.bytes_before[k],
            bytes_after: c.bytes_after[k],
            delta: (i128::from(c.bytes_after[k]) - i128::from(c.bytes_before[k]))
                .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64,
            days_before: days_before(k),
            days_after: days_after(k),
            steady_before: steady_before(k),
            steady_after: steady_after(k),
        })
        .collect()
}

/// The ILM what-if. Pure CPU: run it on the blocking pool.
pub fn plan_ilm(
    snap: &ClusterSnapshot,
    policies: &PolicyTable,
    explain: &ExplainTable,
    q: &IlmQuery,
    now: i64,
) -> Result<CapacityIlmResult, CapacityError> {
    let (matched, more) = q.matching(policies)?;
    let mut stored = Vec::new();
    let mut edited = Vec::new();
    for row in &matched {
        let s = Schedule::stored(row);
        let e = s.edited(&q.edits);
        e.validate(&row.name)?;
        stored.push(s);
        edited.push(e);
    }
    let by_name: HashMap<&str, usize> = matched
        .iter()
        .enumerate()
        .map(|(k, r)| (r.name.as_str(), k))
        .collect();
    let mut at: HashMap<&str, u32> = HashMap::with_capacity(snap.indices.len());
    for i in 0..snap.indices.len() {
        at.insert(snap.indices.name(i), i as u32);
    }

    let mut idx_before = [0u32; 5];
    let mut idx_after = [0u32; 5];
    let mut bytes_before = [0u64; 5];
    let mut bytes_after = [0u64; 5];
    let (mut kept_count, mut kept_bytes, mut skipped) = (0u32, 0u64, 0u32);
    let (mut total_indices, mut total_bytes) = (0u32, 0u64);
    let mut acc: Vec<PolicyAcc> = matched.iter().map(|_| PolicyAcc::default()).collect();

    for row in explain.rows() {
        let Some(&k) = row
            .managed
            .then_some(row.policy.as_deref())
            .flatten()
            .and_then(|p| by_name.get(p))
        else {
            continue;
        };
        let usable = (|| {
            if row.failed {
                return None;
            }
            let lifecycle = row.lifecycle_ms?;
            let i = *at.get(row.index.as_str())? as usize;
            let size = snap.indices.store_of(i)?;
            let created = snap.indices.created_of(i);
            Some((lifecycle, size, created))
        })();
        let Some((lifecycle, size, created)) = usable else {
            skipped += 1;
            continue;
        };
        let age = now.saturating_sub(lifecycle).max(0);
        let by_stored = stored[k].by_age(age);
        let actual = if row.phase.as_deref() == Some("completed") {
            Some(by_stored)
        } else {
            phase_rank(row.phase.as_deref())
        }
        .unwrap_or(0);
        let before = actual.max(by_stored);
        let by_edit = edited[k].by_age(age);
        let after = actual.max(by_edit);
        if by_edit < actual {
            kept_count += 1;
            kept_bytes = kept_bytes.saturating_add(size);
        }
        let after_size = if after != before && (1..=3).contains(&after) {
            (size as f64 * q.factor).round() as u64
        } else {
            size
        };
        idx_before[before] += 1;
        bytes_before[before] = bytes_before[before].saturating_add(size);
        idx_after[after] += 1;
        bytes_after[after] = bytes_after[after].saturating_add(after_size);
        total_indices += 1;
        total_bytes = total_bytes.saturating_add(size);
        if let Some(c) = created {
            acc[k].sizes.push((c, size));
        }
    }

    // Daily ingest per policy, then the steady state per tier.
    let ingest: Vec<Option<f64>> = acc.iter().map(|a| daily_ingest(&a.sizes, now)).collect();
    let used: Vec<usize> = (0..acc.len())
        .filter(|&k| !acc[k].sizes.is_empty())
        .collect();
    let all_known = !used.is_empty() && used.iter().all(|&k| ingest[k].is_some());
    let daily_total: Option<f64> = all_known.then(|| used.iter().filter_map(|&k| ingest[k]).sum());

    let steady = |sched: &[Schedule], k: usize, factor: f64| -> Option<u64> {
        if k >= 4 || !all_known {
            return None;
        }
        let mut sum = 0.0;
        for &p in &used {
            sum += ingest[p]? * sched[p].days(k)?;
        }
        let f = if (1..=3).contains(&k) { factor } else { 1.0 };
        Some(round_secs(sum * f))
    };
    let agree = |sched: &[Schedule], k: usize| -> Option<f64> {
        let first = sched.first()?.days(k);
        sched
            .iter()
            .all(|s| s.days(k) == first)
            .then_some(first)
            .flatten()
    };

    let tiers = ilm_tier_rows(
        &Counts {
            idx_before,
            idx_after,
            bytes_before,
            bytes_after,
        },
        |k| agree(&stored, k),
        |k| agree(&edited, k),
        |k| steady(&stored, k, 1.0),
        |k| steady(&edited, k, q.factor),
    );

    let mut warnings = vec![
        "ILM never moves an index back to an earlier phase: an index already in a later phase than the edited ages imply stays where it is (the kept row counts them).".to_owned(),
        "The age counts from rollover (the lifecycle date of the index), not from its creation.".to_owned(),
    ];
    if more {
        warnings.push(format!(
            "More than {MAX_POLICIES} policies match; only the first {MAX_POLICIES} (by name) are used."
        ));
    }
    if explain.truncated {
        warnings.push(
            "The ILM explain list was cut at its row limit; the numbers cover part of the managed indices."
                .to_owned(),
        );
    }
    if total_indices == 0 {
        warnings.push(
            "No usable index is managed by the matched policies, so the numbers are empty."
                .to_owned(),
        );
    }
    if skipped > 0 {
        warnings.push(format!(
            "{skipped} managed indices have no usable lifecycle date or size, or are in an error step, and are left out."
        ));
    }
    if (q.factor - 1.0).abs() > f64::EPSILON {
        warnings.push(
            "The force merge factor is applied only to indices that change tier because of the edit, and to the steady state of the warm, cold, and frozen tiers."
                .to_owned(),
        );
    }
    let frozen_used = idx_after[3] > 0
        || idx_before[3] > 0
        || stored.iter().chain(&edited).any(|s| s.start[3].is_some());
    if frozen_used {
        warnings.push(
            "A frozen index is a searchable snapshot that keeps only a cache on local disk; the frozen bytes shown are an upper bound for the local disk."
                .to_owned(),
        );
    }
    for row in &matched {
        let found = policies.unmodelled(&row.name);
        if !found.is_empty() {
            warnings.push(format!(
                "Policy {} has actions that change sizes and are not modelled: {}.",
                row.name,
                found.join(", ")
            ));
        }
    }

    limit_warnings(snap, &mut warnings);
    Ok(CapacityIlmResult {
        taken_at: snap.taken_at,
        policies: matched.iter().map(|r| r.name.clone()).collect(),
        indices: total_indices,
        bytes: total_bytes,
        kept_count,
        kept_bytes,
        skipped,
        tiers,
        daily_ingest_bytes: daily_total.map(round_secs),
        warnings,
    })
}

/// Bytes per day created in the last 14 days, or in the whole span when it is shorter; `None`
/// when the span is under 2 days.
fn daily_ingest(sizes: &[(i64, u64)], now: i64) -> Option<f64> {
    let oldest = sizes
        .iter()
        .map(|&(c, _)| age_ms_of(c, now))
        .fold(0.0, f64::max);
    let span_days = (oldest / DAY_MS).min(INGEST_WINDOW_DAYS);
    if span_days < INGEST_MIN_DAYS {
        return None;
    }
    let from = now as f64 - span_days * DAY_MS;
    let total: f64 = sizes
        .iter()
        .filter(|&&(c, _)| c as f64 >= from - 1.0)
        .map(|&(_, s)| s as f64)
        .sum();
    Some(total / span_days)
}

mod switch;
pub use switch::{SwitchQuery, plan_switch};

#[cfg(test)]
mod tests;
