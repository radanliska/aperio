//! The ILM screen (ARCHITECTURE 5.20): the policy list and the explain table of indices, both kept
//! in memory for a few seconds and served in sorted, searched windows; one policy and one index
//! in full; and the validation and forwarding of every write (policy put and delete, retry,
//! move to a step, remove the policy, assign a policy, start and stop).
//!
//! Nothing here reads `_cluster/state`. The explain call is filtered to the fields the table
//! needs (`filter_path`) and limited to the managed indices by default, because the unfiltered
//! answer of a cluster with tens of thousands of indices is huge.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ap_api::{
    IlmAssignRequest, IlmInUse, IlmIndexDetail, IlmIndexQuery, IlmIndexRow, IlmIndexWindow,
    IlmMoveRequest, IlmPhaseSummary, IlmPolicyDetail, IlmPolicyQuery, IlmPolicyRow,
    IlmPolicyWindow, IlmRetention, IlmStatus, IlmTierSpan,
};
use bytes::Bytes;
use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::{path_segment, validate_index_name};
use crate::error::EsError;
use crate::query::{DEFAULT_LIMIT, MAX_LIMIT, QueryError};
use crate::search::{Flags, SearchIndex, Terms, values_lower};
use crate::snapshot::{ClusterSnapshot, now_ms};
use crate::ttlcache::TtlCache;

/// Explain rows kept; more are dropped and the window says `truncated`.
pub const MAX_ROWS: usize = 250_000;
/// Names kept in each "in use by" list of one policy (the totals stay exact).
pub const IN_USE_CAP: usize = 200;
/// Characters of a step's reason or message kept in the table.
pub const REASON_CAP: usize = 300;
/// Tables with fewer rows are searched and sorted inline.
const INLINE_ROWS: usize = 2_000;
/// Answers shorter than this are parsed on the runtime thread.
const INLINE_BYTES: usize = 64 * 1024;
/// A long `stack_trace` in the explain of one index is cut to this many characters.
const STACK_TRACE_CAP: usize = 6_000;
/// Timeout of the writes.
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the policy list and the explain tables stay in memory.
pub const TTL: Duration = Duration::from_secs(5);

/// The phases of a policy, in the order they run, then the two pseudo phases an index shows.
pub const PHASES: &[&str] = &[
    "new",
    "hot",
    "warm",
    "cold",
    "frozen",
    "delete",
    "completed",
];

/// The caches behind the ILM screen, one table per (cluster, user): the policy list and one
/// explain table per fetch key (name pattern and the two server-side flags).
pub struct IlmCaches {
    pub policies: TtlCache<PolicyTable>,
    pub explain: TtlCache<ExplainTable>,
}

impl Default for IlmCaches {
    fn default() -> Self {
        Self {
            policies: TtlCache::new(TTL),
            explain: TtlCache::new(TTL),
        }
    }
}

impl IlmCaches {
    /// Policies are slow-changing, the explain tables fast-changing.
    pub fn with_classes(classes: &crate::ttlcache::CacheClasses) -> Self {
        Self {
            policies: classes.static_cache(),
            explain: classes.dynamic_cache(),
        }
    }
}

impl IlmCaches {
    /// A write changed what the tables show: the next read fetches again.
    pub fn invalidate_cluster(&self, cluster: &str) {
        self.policies.invalidate_cluster(cluster);
        self.explain.invalidate_cluster(cluster);
    }

    pub fn sweep(&self) {
        self.policies.sweep();
        self.explain.sweep();
    }
}

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

fn blocking_failed(what: &str, e: tokio::task::JoinError) -> EsError {
    tracing::error!(error = %e, "{what} task failed");
    EsError::Invalid("internal parse task failed".to_owned())
}

fn cmp_ci(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    for (x, y) in a.iter().zip(b) {
        let o = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if o.is_ne() {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

fn parse_dir(dir: Option<&str>) -> Result<bool, QueryError> {
    match dir {
        None | Some("") | Some("asc") => Ok(false),
        Some("desc") => Ok(true),
        Some(other) => Err(bad(format!("invalid dir {other:?} (use asc or desc)"))),
    }
}

fn check_q(q: &str) -> Result<(), QueryError> {
    if q.bytes().any(|b| b.is_ascii_control()) {
        return Err(bad("q must not contain control characters"));
    }
    Ok(())
}

// ---- time ----

/// Epoch milliseconds of an ISO 8601 instant (`2026-11-05T10:20:30.123Z`, a numeric offset is
/// honored). `None` when the text is not one. Elasticsearch answers `modified_date` this way
/// (older versions with a number, which the caller handles).
pub fn iso_to_ms(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = text.get(from..from + len)?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (h, mi, s) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let mut pos = 19;
    let mut millis = 0i64;
    if b.get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        let digits = &text[start..pos];
        if digits.is_empty() {
            return None;
        }
        let first3: String = digits.chars().chain("000".chars()).take(3).collect();
        millis = first3.parse().ok()?;
    }
    let offset_minutes = match b.get(pos) {
        None | Some(b'Z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let (oh, om) = (
                num(pos + 1, 2)?,
                num(pos + 4, 2).or_else(|| num(pos + 3, 2))?,
            );
            let total = oh * 60 + om;
            if *sign == b'+' { total } else { -total }
        }
        Some(_) => return None,
    };
    // Days from civil (Howard Hinnant's algorithm).
    let y_adj = if mo <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3_600 + mi * 60 + s - offset_minutes * 60;
    Some(secs * 1000 + millis)
}

fn modified_ms(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => iso_to_ms(s).or_else(|| s.parse().ok()),
        _ => None,
    }
}

// ---- names and patterns ----

const FORBIDDEN: &str = " \"\\<|,>/?#:%";

/// The name of a policy: 1 to 255 bytes, no control or whitespace character, none of
/// `* / \ , ? " < > | # : %`, and no leading `_`, `-`, or `+`. Elasticsearch has the last word;
/// this only keeps the name safe as a URL segment.
pub fn validate_policy_name(name: &str) -> Result<(), QueryError> {
    let bad_name = |m: &str| Err(bad(format!("invalid policy name: {m}")));
    if name.is_empty() {
        return bad_name("empty");
    }
    if name.len() > 255 {
        return bad_name("longer than 255 bytes");
    }
    if name == "." || name == ".." {
        return bad_name("must not be . or ..");
    }
    if name.starts_with(['_', '-', '+']) {
        return bad_name("must not start with _, - or +");
    }
    if name
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '*' || FORBIDDEN.contains(c))
    {
        return bad_name(
            "spaces, wildcards, and the characters \\ / , ? \" < > | # : % are not allowed",
        );
    }
    Ok(())
}

/// A step or phase or action name of the move request.
fn validate_step_part(what: &str, value: &str) -> Result<(), QueryError> {
    if value.is_empty() || value.len() > 128 {
        return Err(bad(format!("{what} must be 1 to 128 characters")));
    }
    if !value
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
    {
        return Err(bad(format!(
            "{what} may only contain letters, digits, and the characters _ - ."
        )));
    }
    Ok(())
}

fn validate_phase(what: &str, value: &str) -> Result<(), QueryError> {
    if PHASES.contains(&value) {
        Ok(())
    } else {
        Err(bad(format!("{what} must be one of {}", PHASES.join(", "))))
    }
}

// ---- phase summary ----

/// The order Elasticsearch runs the actions of a phase in; anything else goes after these.
const ACTION_ORDER: &[&str] = &[
    "set_priority",
    "unfollow",
    "rollover",
    "readonly",
    "downsample",
    "shrink",
    "forcemerge",
    "searchable_snapshot",
    "allocate",
    "migrate",
    "freeze",
    "wait_for_snapshot",
    "delete",
];

fn action_rank(name: &str) -> usize {
    ACTION_ORDER
        .iter()
        .position(|a| *a == name)
        .unwrap_or(ACTION_ORDER.len())
}

fn phase_rank(name: &str) -> usize {
    PHASES
        .iter()
        .position(|p| *p == name)
        .unwrap_or(PHASES.len())
}

/// Which phases a policy has, when each starts, and the names of its actions. Phases come in
/// the order they run, actions in the order Elasticsearch runs them.
pub fn phase_summaries(phases: &Value) -> Vec<IlmPhaseSummary> {
    let Some(map) = phases.as_object() else {
        return Vec::new();
    };
    let mut out: Vec<IlmPhaseSummary> = map
        .iter()
        .map(|(name, phase)| {
            let min_age = phase
                .get("min_age")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("0ms")
                .to_owned();
            let mut actions: Vec<String> = phase
                .get("actions")
                .and_then(Value::as_object)
                .map(|a| a.keys().cloned().collect())
                .unwrap_or_default();
            actions.sort_by(|a, b| action_rank(a).cmp(&action_rank(b)).then_with(|| a.cmp(b)));
            IlmPhaseSummary {
                name: name.clone(),
                min_age,
                actions,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        phase_rank(&a.name)
            .cmp(&phase_rank(&b.name))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

// ---- retention ----

/// Milliseconds of an ILM time value: a number (a decimal one is fine) and a unit, `d`, `h`,
/// `m`, `s`, `ms`, `micros`, or `nanos`. Rounded to the millisecond; `None` for anything else.
pub fn age_to_ms(text: &str) -> Option<i64> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = text.split_at(split);
    let number: f64 = number.trim().parse().ok()?;
    let per_unit_ms = match unit {
        "d" => 86_400_000.0,
        "h" => 3_600_000.0,
        "m" => 60_000.0,
        "s" => 1_000.0,
        "ms" => 1.0,
        "micros" => 0.001,
        "nanos" => 0.000_001,
        _ => return None,
    };
    let ms = (number * per_unit_ms).round();
    (ms.is_finite() && ms.abs() < 9.0e15).then_some(ms as i64)
}

/// How long a policy keeps an index in each tier, from the `min_age` of its phases (the
/// `phases` object of the policy). The duration in a tier is the start of the next phase the
/// policy has minus the start of this one, and the hot phase starts at 0. A negative result
/// (a later phase that starts earlier) is 0, and a tier with no later phase has no end
/// (`None`). The delete phase is not a tier: `delete_after_ms` is its `min_age`, the total age
/// at deletion. A phase whose `min_age` cannot be read counts as absent.
pub fn retention(phases: &Value) -> IlmRetention {
    let Some(map) = phases.as_object() else {
        return IlmRetention::default();
    };
    // (name, start in ms) of the phases the policy has, in run order.
    let present: Vec<(&str, i64)> = ["hot", "warm", "cold", "frozen", "delete"]
        .into_iter()
        .filter_map(|name| {
            let phase = map.get(name)?;
            let start = match phase.get("min_age").and_then(Value::as_str) {
                None | Some("") => 0,
                Some(text) => age_to_ms(text)?,
            };
            Some((name, if name == "hot" { 0 } else { start.max(0) }))
        })
        .collect();
    let tiers = present
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| *name != "delete")
        .map(|(i, (name, start))| IlmTierSpan {
            name: (*name).to_owned(),
            duration_ms: present.get(i + 1).map(|(_, next)| (next - start).max(0)),
        })
        .collect();
    let delete_after_ms = present
        .iter()
        .find(|(name, _)| *name == "delete")
        .map(|(_, start)| *start);
    IlmRetention {
        tiers,
        delete_after_ms,
    }
}

/// The sort key of one tier or of `delete` and `retention`: the milliseconds, the longest
/// possible for a span with no end, `None` when the policy has nothing to say.
fn retention_sort_key(r: &IlmRetention, column: PolicyColumn) -> Option<i64> {
    let tier = |name: &str| {
        r.tiers
            .iter()
            .find(|t| t.name == name)
            .map(|t| t.duration_ms.unwrap_or(i64::MAX))
    };
    match column {
        PolicyColumn::Hot => tier("hot"),
        PolicyColumn::Warm => tier("warm"),
        PolicyColumn::Cold => tier("cold"),
        PolicyColumn::Frozen => tier("frozen"),
        PolicyColumn::Delete => r.delete_after_ms,
        // The total time until delete; a policy with phases that never deletes is forever.
        _ => (!r.tiers.is_empty() || r.delete_after_ms.is_some())
            .then(|| r.delete_after_ms.unwrap_or(i64::MAX)),
    }
}

// ---- the policy list ----

/// A sequence that is only counted: 50,000 index names in "in use by" cost no memory.
#[derive(Default)]
struct Count(u32);

/// The indices that use a policy, as 64-bit hashes of their names: enough to join them with the
/// sizes of the cluster snapshot later (8 bytes per index instead of the name; a collision among
/// 100,000 names has a probability of about 3e-10).
#[derive(Default)]
struct NameHashes(Vec<u64>);

/// Hash of an index name for [`NameHashes`] and the join.
fn name_hash(name: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    name.hash(&mut h);
    h.finish()
}

impl<'de> Deserialize<'de> for NameHashes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = NameHashes;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an array of names")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<NameHashes, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(1 << 20));
                while let Some(name) = seq.next_element::<std::borrow::Cow<'de, str>>()? {
                    out.push(name_hash(&name));
                }
                out.shrink_to_fit();
                Ok(NameHashes(out))
            }
            fn visit_unit<E>(self) -> Result<NameHashes, E> {
                Ok(NameHashes::default())
            }
        }
        d.deserialize_any(V)
    }
}

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Count;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Count, A::Error> {
                let mut n = 0u32;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    n = n.saturating_add(1);
                }
                Ok(Count(n))
            }
            fn visit_unit<E>(self) -> Result<Count, E> {
                Ok(Count(0))
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Deserialize, Default)]
struct InUseCounts {
    #[serde(default)]
    indices: NameHashes,
    #[serde(default)]
    data_streams: Count,
    #[serde(default)]
    composable_templates: Count,
}

#[derive(Deserialize)]
struct PolicyListItem {
    #[serde(default)]
    version: Option<u64>,
    #[serde(default)]
    modified_date: Option<Value>,
    #[serde(default)]
    policy: Option<PolicyBody>,
    #[serde(default)]
    in_use_by: InUseCounts,
}

#[derive(Deserialize, Default)]
struct PolicyBody {
    #[serde(default)]
    phases: Value,
}

/// The policy list as an immutable table.
pub struct PolicyTable {
    rows: Vec<IlmPolicyRow>,
    /// Per row (same order): hashes of the names of the indices that use the policy.
    index_hashes: Vec<Vec<u64>>,
    /// Per row: the total size of those indices, filled on the first request that wants it.
    data_bytes: std::sync::OnceLock<Vec<u64>>,
    /// Per policy: the actions of the warm, cold, and frozen phases that change the size of an
    /// index (`warm: shrink`), for the capacity planner. Policies without any are absent.
    unmodelled: HashMap<String, Vec<String>>,
    pub taken_at: i64,
    search: SearchIndex,
}

impl std::fmt::Debug for PolicyTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PolicyTable")
            .field("rows", &self.rows.len())
            .finish()
    }
}

/// `GET _ilm/policy` without `_meta` of the policies. The `in_use_by` lists stay: they are the
/// only source of the counts.
const POLICIES_PATH: &str =
    "/_ilm/policy?filter_path=*.version,*.modified_date,*.policy.phases,*.in_use_by";

/// Builds the table from the answer. Pure CPU: run it on the blocking pool.
pub fn parse_policies(bytes: &[u8], taken_at: i64) -> Result<PolicyTable, EsError> {
    let items: HashMap<String, PolicyListItem> =
        serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut unmodelled: HashMap<String, Vec<String>> = HashMap::new();
    for (name, item) in &items {
        if let Some(policy) = &item.policy {
            let found = size_changing_actions(&policy.phases);
            if !found.is_empty() {
                unmodelled.insert(name.clone(), found);
            }
        }
    }
    let mut rows: Vec<(IlmPolicyRow, Vec<u64>)> = items
        .into_iter()
        .map(|(name, item)| {
            let hashes = item.in_use_by.indices.0;
            (
                IlmPolicyRow {
                    phases: item
                        .policy
                        .as_ref()
                        .map(|p| phase_summaries(&p.phases))
                        .unwrap_or_default(),
                    retention: item
                        .policy
                        .as_ref()
                        .map(|p| retention(&p.phases))
                        .unwrap_or_default(),
                    version: item.version,
                    modified_ms: modified_ms(item.modified_date.as_ref()),
                    in_use_indices: u32::try_from(hashes.len()).unwrap_or(u32::MAX),
                    in_use_data_streams: item.in_use_by.data_streams.0,
                    in_use_templates: item.in_use_by.composable_templates.0,
                    data_bytes: None,
                    name,
                },
                hashes,
            )
        })
        .collect();
    rows.sort_by(|(a, _), (b, _)| cmp_ci(&a.name, &b.name).then_with(|| a.name.cmp(&b.name)));
    let (rows, index_hashes) = rows.into_iter().unzip();
    let table = PolicyTable {
        rows,
        index_hashes,
        data_bytes: std::sync::OnceLock::new(),
        unmodelled,
        taken_at,
        search: SearchIndex::default(),
    };
    table.search_text();
    Ok(table)
}

/// The actions of the warm, cold, and frozen phases that change what an index occupies: shrink,
/// searchable snapshot, and an allocate action that sets the number of replicas. Each entry is
/// `phase: action`.
fn size_changing_actions(phases: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for phase in ["warm", "cold", "frozen"] {
        let Some(actions) = phases
            .get(phase)
            .and_then(|p| p.get("actions"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        for action in ["shrink", "searchable_snapshot"] {
            if actions.contains_key(action) {
                out.push(format!("{phase}: {action}"));
            }
        }
        if actions
            .get("allocate")
            .is_some_and(|a| a.get("number_of_replicas").is_some())
        {
            out.push(format!("{phase}: allocate (number_of_replicas)"));
        }
    }
    out
}

/// Fetches and parses the policy list (no caching).
pub async fn fetch_policies(client: &EsClient, auth: &BasicAuth) -> Result<PolicyTable, EsError> {
    let raw = client.get_raw(auth, POLICIES_PATH).await?;
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || {
        let bytes = raw.decode(max)?;
        parse_policies(&bytes, taken_at)
    })
    .await
    .map_err(|e| blocking_failed("ilm policy parse", e))?
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PolicyColumn {
    Name,
    Version,
    Modified,
    Phases,
    Indices,
    DataStreams,
    Templates,
    Retention,
    Hot,
    Warm,
    Cold,
    Frozen,
    Delete,
    Data,
}

impl PolicyColumn {
    fn parse(name: &str) -> Result<Self, QueryError> {
        Ok(match name {
            "name" => Self::Name,
            "version" => Self::Version,
            "modified" => Self::Modified,
            "phases" => Self::Phases,
            "indices" => Self::Indices,
            "data_streams" => Self::DataStreams,
            "templates" => Self::Templates,
            "retention" => Self::Retention,
            "hot" => Self::Hot,
            "warm" => Self::Warm,
            "cold" => Self::Cold,
            "frozen" => Self::Frozen,
            "delete" => Self::Delete,
            "data" => Self::Data,
            other => return Err(bad(format!("unknown sort column {other:?}"))),
        })
    }
}

impl PolicyTable {
    /// The policies, sorted by name.
    pub fn rows(&self) -> &[IlmPolicyRow] {
        &self.rows
    }

    /// Whether any policy is used by an index or a data stream.
    pub fn in_use(&self) -> bool {
        self.rows
            .iter()
            .any(|r| r.in_use_indices > 0 || r.in_use_data_streams > 0)
    }

    /// For each name: whether some policy lists the index as using it (the join of the health
    /// check on unmanaged indices). Pure CPU: run it on the blocking pool.
    pub fn managed_flags<'a>(&self, names: impl Iterator<Item = &'a str>) -> Vec<bool> {
        let managed: rustc_hash::FxHashSet<u64> =
            self.index_hashes.iter().flatten().copied().collect();
        names.map(|n| managed.contains(&name_hash(n))).collect()
    }

    /// Size-changing actions of one policy, see [`size_changing_actions`] (empty when none).
    pub fn unmodelled(&self, policy: &str) -> &[String] {
        self.unmodelled.get(policy).map_or(&[], Vec::as_slice)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The total size (primaries and replicas) of the indices that use each policy, one value per
    /// row of [`PolicyTable::rows`]: the names the policy list holds (as hashes) joined with the
    /// store sizes of the cluster snapshot. Worked out once per table (a few milliseconds on
    /// 50,000 indices) and kept with it; an index that the snapshot does not know, or a closed
    /// one, counts 0. Pure CPU: run it on the blocking pool.
    pub fn data_bytes(&self, snap: &ClusterSnapshot) -> &[u64] {
        self.data_bytes.get_or_init(|| {
            let t = &snap.indices;
            let mut sizes: rustc_hash::FxHashMap<u64, u64> =
                rustc_hash::FxHashMap::with_capacity_and_hasher(t.len(), Default::default());
            for i in 0..t.len() {
                if let Some(b) = t.store_of(i) {
                    sizes.insert(name_hash(t.name(i)), b);
                }
            }
            self.index_hashes
                .iter()
                .map(|hashes| {
                    hashes
                        .iter()
                        .filter_map(|h| sizes.get(h))
                        .fold(0u64, |acc, &b| acc.saturating_add(b))
                })
                .collect()
        })
    }

    /// The text the free-text filter searches, one lowercase string per policy: every column as
    /// the screen shows it. Built once per table.
    pub fn search_text(&self) -> &crate::search::RowText {
        self.search.of(&self.rows, Flags::Plain)
    }

    /// Search, sort and cut one window. Pure CPU: see [`policy_window`].
    pub fn window(&self, query: &IlmPolicyQuery) -> Result<IlmPolicyWindow, QueryError> {
        self.window_with(query, None)
    }

    /// [`PolicyTable::window`] with the sizes of [`PolicyTable::data_bytes`]: rows then carry
    /// `data_bytes` and the sort `data` has something to sort by.
    pub fn window_with(
        &self,
        query: &IlmPolicyQuery,
        sizes: Option<&[u64]>,
    ) -> Result<IlmPolicyWindow, QueryError> {
        let offset = query.offset.unwrap_or(0) as usize;
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let desc = parse_dir(query.dir.as_deref())?;
        let sort = match query.sort.as_deref().filter(|s| !s.is_empty()) {
            None => None,
            Some(name) => Some(PolicyColumn::parse(name)?),
        };
        let q = query.q.as_deref().unwrap_or("");
        check_q(q)?;
        let terms = Terms::new(Some(q));
        let text = self.search_text();
        let mut ids: Vec<u32> = (0..self.rows.len() as u32)
            .filter(|&i| {
                // The size of the data is a column of the request (`usage`); it is tried for a
                // row whose cached text did not match.
                terms.matches_with(text.get(i as usize), || {
                    let bytes = sizes?.get(i as usize).copied()?;
                    Some(values_lower(&serde_json::json!({ "data_bytes": bytes })))
                })
            })
            .collect();
        if let Some(column) = sort {
            self.sort_ids(&mut ids, column, desc, sizes);
        } else if desc {
            ids.reverse();
        }
        let matched = ids.len();
        let end = matched.min(offset.saturating_add(limit));
        let rows = ids[offset.min(end)..end]
            .iter()
            .map(|&i| {
                let mut row = self.rows[i as usize].clone();
                row.data_bytes = sizes.and_then(|s| s.get(i as usize).copied());
                row
            })
            .collect();
        Ok(IlmPolicyWindow {
            version: u64::try_from(self.taken_at).unwrap_or(0),
            taken_at: self.taken_at,
            total: self.rows.len() as u32,
            matched: matched as u32,
            offset: offset.min(u32::MAX as usize) as u32,
            rows,
            usage_note: None,
        })
    }

    /// Stable sort; policies without a version or date come last in both directions, ties keep
    /// the name order.
    fn sort_ids(&self, ids: &mut [u32], column: PolicyColumn, desc: bool, sizes: Option<&[u64]>) {
        let number = |i: u32, r: &IlmPolicyRow| -> Option<i64> {
            match column {
                PolicyColumn::Data => sizes
                    .and_then(|s| s.get(i as usize))
                    .map(|&b| i64::try_from(b).unwrap_or(i64::MAX)),
                PolicyColumn::Version => r.version.map(|v| v as i64),
                PolicyColumn::Modified => r.modified_ms,
                PolicyColumn::Phases => Some(r.phases.len() as i64),
                PolicyColumn::Indices => Some(i64::from(r.in_use_indices)),
                PolicyColumn::DataStreams => Some(i64::from(r.in_use_data_streams)),
                PolicyColumn::Templates => Some(i64::from(r.in_use_templates)),
                _ => retention_sort_key(&r.retention, column),
            }
        };
        ids.sort_by(|&a, &b| {
            let (ra, rb) = (&self.rows[a as usize], &self.rows[b as usize]);
            let o = if column == PolicyColumn::Name {
                cmp_ci(&ra.name, &rb.name)
            } else {
                match (number(a, ra), number(b, rb)) {
                    (Some(x), Some(y)) => x.cmp(&y),
                    (None, None) => Ordering::Equal,
                    (None, Some(_)) => return Ordering::Greater,
                    (Some(_), None) => return Ordering::Less,
                }
            };
            if desc { o.reverse() } else { o }
        });
    }
}

/// Runs [`PolicyTable::window`], on the blocking pool when the table is big.
pub async fn policy_window(
    table: Arc<PolicyTable>,
    query: IlmPolicyQuery,
) -> Result<IlmPolicyWindow, QueryError> {
    if table.len() <= INLINE_ROWS {
        return table.window(&query);
    }
    tokio::task::spawn_blocking(move || table.window(&query))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "ilm policy window task failed");
            bad("internal error while reading the policies")
        })?
}

/// Whether the request wants the sizes: `usage=true`, or the sort `data`.
pub fn wants_usage(query: &IlmPolicyQuery) -> bool {
    query.usage == Some(true) || query.sort.as_deref() == Some("data")
}

/// Why the sizes of a snapshot cannot be trusted, or `None` when they can: the account may not
/// list the indices (the table would be empty, not zero).
pub fn usage_problem(snap: &ClusterSnapshot) -> Option<String> {
    snap.limits
        .unavailable
        .iter()
        .find(|u| u.source == "indices")
        .map(|_| "The account may not list the indices, so their sizes are unknown.".to_owned())
}

/// The window with `data_bytes` (see [`PolicyTable::data_bytes`]) on the blocking pool. `snapshot`
/// is `None` when it could not be loaded; the rows then have no size and `usage_note` says why.
pub async fn policy_window_usage(
    table: Arc<PolicyTable>,
    query: IlmPolicyQuery,
    snapshot: Option<Arc<ClusterSnapshot>>,
) -> Result<IlmPolicyWindow, QueryError> {
    let Some(snap) = snapshot else {
        let mut w = policy_window(table, query).await?;
        w.usage_note =
            Some("The sizes need the cluster snapshot, which could not be loaded.".to_owned());
        return Ok(w);
    };
    if let Some(note) = usage_problem(&snap) {
        let mut w = policy_window(table, query).await?;
        w.usage_note = Some(note);
        return Ok(w);
    }
    tokio::task::spawn_blocking(move || {
        let sizes = table.data_bytes(&snap);
        table.window_with(&query, Some(sizes))
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "ilm policy usage task failed");
        bad("internal error while reading the policies")
    })?
}

// ---- one policy ----

#[derive(Deserialize)]
struct PolicyDetailItem {
    #[serde(default)]
    version: Option<u64>,
    #[serde(default)]
    modified_date: Option<Value>,
    #[serde(default)]
    policy: Value,
    #[serde(default)]
    in_use_by: InUseNames,
}

#[derive(Deserialize, Default)]
struct InUseNames {
    #[serde(default)]
    indices: Vec<String>,
    #[serde(default)]
    data_streams: Vec<String>,
    #[serde(default)]
    composable_templates: Vec<String>,
}

fn capped(mut names: Vec<String>) -> (Vec<String>, u32) {
    let total = names.len().min(u32::MAX as usize) as u32;
    names.sort_by(|a, b| cmp_ci(a, b));
    names.truncate(IN_USE_CAP);
    (names, total)
}

/// Builds the detail from the answer of `GET _ilm/policy/{name}`.
pub fn parse_policy_detail(name: &str, bytes: &[u8]) -> Result<IlmPolicyDetail, EsError> {
    let mut root: HashMap<String, PolicyDetailItem> =
        serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let item = root
        .remove(name)
        .or_else(|| root.into_values().next())
        .ok_or_else(|| EsError::Invalid("the answer holds no policy".to_owned()))?;
    let (indices, indices_total) = capped(item.in_use_by.indices);
    let (data_streams, data_streams_total) = capped(item.in_use_by.data_streams);
    let (templates, templates_total) = capped(item.in_use_by.composable_templates);
    let phases = item
        .policy
        .get("phases")
        .map(phase_summaries)
        .unwrap_or_default();
    Ok(IlmPolicyDetail {
        name: name.to_owned(),
        version: item.version,
        modified_ms: modified_ms(item.modified_date.as_ref()),
        policy: item.policy,
        phases,
        in_use_by: IlmInUse {
            indices,
            data_streams,
            templates,
            indices_total,
            data_streams_total,
            templates_total,
        },
    })
}

/// `GET _ilm/policy/{name}`: the policy in full with who uses it. A missing policy is the 404
/// of Elasticsearch.
pub async fn policy_detail(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<IlmPolicyDetail, EsError> {
    let bytes = client
        .get_bytes(auth, &format!("/_ilm/policy/{}", path_segment(name)))
        .await?;
    let name = name.to_owned();
    if bytes.len() <= INLINE_BYTES {
        return parse_policy_detail(&name, &bytes);
    }
    tokio::task::spawn_blocking(move || parse_policy_detail(&name, &bytes))
        .await
        .map_err(|e| blocking_failed("ilm policy detail", e))?
}

// ---- the explain table ----

/// What is asked of Elasticsearch: the part of the query it answers itself. Policy, phase,
/// search, sort, and paging run on the table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExplainFetch {
    pub pattern: String,
    pub only_managed: bool,
    pub only_errors: bool,
}

impl ExplainFetch {
    /// From the query of the endpoint; validates the name filter.
    pub fn from_query(query: &IlmIndexQuery) -> Result<Self, QueryError> {
        Ok(Self {
            // The text filter runs on the table, over every column; Elasticsearch is always asked
            // for all the indices, so one cached table serves every search text.
            pattern: {
                check_q(query.q.as_deref().unwrap_or(""))?;
                "*".to_owned()
            },
            // The unmanaged-only mode needs the unmanaged rows too; the window drops the others.
            only_managed: query.only_managed.unwrap_or(true)
                && !query.only_unmanaged.unwrap_or(false),
            only_errors: query.only_errors.unwrap_or(false),
        })
    }

    /// Part of the cache key that separates tables of one user.
    pub fn key(&self) -> String {
        format!(
            "{}|{}|{}",
            self.pattern, self.only_managed as u8, self.only_errors as u8
        )
    }

    /// The sizes of the same indices: three columns of `_cat/indices`, exact bytes.
    fn cat_path(&self) -> String {
        format!(
            "/_cat/indices/{}?format=json&bytes=b&expand_wildcards=open,hidden&h=index,docs.count,store.size,pri.store.size",
            path_segment(&self.pattern),
        )
    }

    fn path(&self) -> String {
        format!(
            "/{}/_ilm/explain?only_managed={}&only_errors={}&expand_wildcards=open,hidden&filter_path={}",
            path_segment(&self.pattern),
            self.only_managed,
            self.only_errors,
            EXPLAIN_FILTER,
        )
    }
}

/// The fields of the table, nothing else (no `phase_execution`, no stack traces).
const EXPLAIN_FILTER: &str = "indices.*.managed,indices.*.policy,indices.*.phase,indices.*.action,indices.*.step,indices.*.age,indices.*.lifecycle_date_millis,indices.*.phase_time_millis,indices.*.failed_step,indices.*.is_auto_retryable_error,indices.*.failed_step_retry_count,indices.*.step_info.reason,indices.*.step_info.message,indices.*.time_since_index_creation";

#[derive(Deserialize, Default)]
struct ExplainFile {
    #[serde(default)]
    indices: HashMap<String, ExplainEntry>,
}

#[derive(Deserialize, Default)]
struct ExplainEntry {
    #[serde(default)]
    managed: Option<bool>,
    #[serde(default)]
    policy: Option<String>,
    #[serde(default)]
    phase: Option<String>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    step: Option<String>,
    #[serde(default)]
    age: Option<String>,
    #[serde(default)]
    lifecycle_date_millis: Option<i64>,
    #[serde(default)]
    phase_time_millis: Option<i64>,
    #[serde(default)]
    failed_step: Option<String>,
    #[serde(default)]
    is_auto_retryable_error: Option<bool>,
    #[serde(default)]
    failed_step_retry_count: Option<u32>,
    #[serde(default)]
    step_info: Option<Value>,
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

impl ExplainEntry {
    fn into_row(self, index: String) -> IlmIndexRow {
        let managed = self.managed.unwrap_or(self.policy.is_some());
        if !managed {
            return IlmIndexRow {
                index,
                managed: false,
                policy: None,
                phase: None,
                action: None,
                step: None,
                age: None,
                lifecycle_ms: None,
                phase_time_ms: None,
                failed_step: None,
                failed: false,
                reason: None,
                retryable: None,
                retry_count: None,
                docs: None,
                pri_size_bytes: None,
                size_bytes: None,
            };
        }
        let failed = self.failed_step.is_some() || self.step.as_deref() == Some("ERROR");
        let reason = self.step_info.as_ref().and_then(|info| {
            info.get("reason")
                .or_else(|| info.get("message"))
                .and_then(Value::as_str)
                .map(|s| cut(s, REASON_CAP))
        });
        IlmIndexRow {
            index,
            managed: true,
            policy: self.policy,
            phase: self.phase,
            action: self.action,
            step: self.step,
            age: self.age,
            lifecycle_ms: self.lifecycle_date_millis,
            phase_time_ms: self.phase_time_millis,
            failed_step: self.failed_step,
            failed,
            reason,
            retryable: self.is_auto_retryable_error,
            retry_count: self.failed_step_retry_count,
            docs: None,
            pri_size_bytes: None,
            size_bytes: None,
        }
    }
}

/// The explain table of one fetch: rows by index name.
pub struct ExplainTable {
    rows: Vec<IlmIndexRow>,
    pub truncated: bool,
    pub taken_at: i64,
    search: SearchIndex,
}

impl std::fmt::Debug for ExplainTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExplainTable")
            .field("rows", &self.rows.len())
            .field("truncated", &self.truncated)
            .finish()
    }
}

/// One row of `_cat/indices` as the table needs it.
#[derive(Deserialize)]
struct CatSizeRow {
    index: String,
    #[serde(rename = "docs.count", default)]
    docs: Option<Value>,
    #[serde(rename = "store.size", default)]
    size: Option<Value>,
    #[serde(rename = "pri.store.size", default)]
    pri_size: Option<Value>,
}

/// `_cat/indices` prints numbers as strings (and null for a closed index).
fn cat_number(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Document count and sizes of one index.
#[derive(Clone, Copy)]
struct Sizes {
    docs: Option<u64>,
    pri_size: Option<u64>,
    size: Option<u64>,
}

fn parse_sizes(bytes: &[u8]) -> Result<HashMap<String, Sizes>, EsError> {
    let rows: Vec<CatSizeRow> =
        serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let sizes = Sizes {
                docs: cat_number(r.docs.as_ref()),
                pri_size: cat_number(r.pri_size.as_ref()),
                size: cat_number(r.size.as_ref()),
            };
            (r.index, sizes)
        })
        .collect())
}

/// Builds the table from the (filtered) answer. Pure CPU: run it on the blocking pool.
pub fn parse_explain(bytes: &[u8], taken_at: i64) -> Result<ExplainTable, EsError> {
    parse_explain_sized(bytes, None, taken_at)
}

/// Like [`parse_explain`], with the `_cat/indices` answer for the same name pattern that holds
/// the document counts and sizes. `None` leaves those columns empty.
pub fn parse_explain_sized(
    bytes: &[u8],
    cat: Option<&[u8]>,
    taken_at: i64,
) -> Result<ExplainTable, EsError> {
    let file: ExplainFile =
        serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let sizes = match cat {
        Some(cat) => parse_sizes(cat)?,
        None => HashMap::new(),
    };
    let truncated = file.indices.len() > MAX_ROWS;
    let mut rows: Vec<IlmIndexRow> = file
        .indices
        .into_iter()
        .map(|(index, entry)| {
            let found = sizes.get(&index).copied();
            let mut row = entry.into_row(index);
            if let Some(found) = found {
                row.docs = found.docs;
                row.pri_size_bytes = found.pri_size;
                row.size_bytes = found.size;
            }
            row
        })
        .collect();
    // The natural order, and the one the cap cuts at: by name.
    rows.sort_by(|a, b| cmp_ci(&a.index, &b.index).then_with(|| a.index.cmp(&b.index)));
    rows.truncate(MAX_ROWS);
    let table = ExplainTable {
        rows,
        truncated,
        taken_at,
        search: SearchIndex::default(),
    };
    table.search_text();
    Ok(table)
}

/// Fetches and parses the explain table of one fetch (no caching). The sizes come from a
/// second call, `_cat/indices` with three columns for the same pattern, made at the same time;
/// an account that may not read it gets the table without sizes.
pub async fn fetch_explain(
    client: &EsClient,
    auth: &BasicAuth,
    fetch: &ExplainFetch,
) -> Result<ExplainTable, EsError> {
    let (explain_path, cat_path) = (fetch.path(), fetch.cat_path());
    let (explain, cat) = tokio::join!(
        client.get_raw(auth, &explain_path),
        client.get_raw(auth, &cat_path)
    );
    let raw = explain?;
    let cat = match cat {
        Ok(raw) => Some(raw),
        Err(e) if e.refusal(0).is_some() => None,
        Err(e) => return Err(e),
    };
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || {
        let bytes = raw.decode(max)?;
        let cat = cat.map(|c| c.decode(max)).transpose()?;
        parse_explain_sized(&bytes, cat.as_deref(), taken_at)
    })
    .await
    .map_err(|e| blocking_failed("ilm explain parse", e))?
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexColumn {
    Index,
    Policy,
    Phase,
    Action,
    Step,
    Age,
    Failed,
    Docs,
    PriSize,
    Size,
    Reason,
}

impl IndexColumn {
    fn parse(name: &str) -> Result<Self, QueryError> {
        Ok(match name {
            "index" => Self::Index,
            "policy" => Self::Policy,
            "phase" => Self::Phase,
            "action" => Self::Action,
            "step" => Self::Step,
            "age" => Self::Age,
            "failed" => Self::Failed,
            "docs" => Self::Docs,
            "pri_size" => Self::PriSize,
            "size" => Self::Size,
            "reason" => Self::Reason,
            other => return Err(bad(format!("unknown sort column {other:?}"))),
        })
    }
}

/// Checks the filters of a query that run on the table, before anything is fetched.
pub fn validate_index_query(query: &IlmIndexQuery) -> Result<(), QueryError> {
    parse_dir(query.dir.as_deref())?;
    if query.only_unmanaged == Some(true) {
        if query.only_managed == Some(true) {
            return Err(bad("only_unmanaged conflicts with only_managed=true"));
        }
        if query.only_errors == Some(true) {
            return Err(bad(
                "only_unmanaged conflicts with only_errors: an unmanaged index has no lifecycle step",
            ));
        }
    }
    if let Some(name) = query.sort.as_deref().filter(|s| !s.is_empty()) {
        IndexColumn::parse(name)?;
    }
    if let Some(phase) = query.phase.as_deref().filter(|s| !s.is_empty()) {
        validate_phase("phase", phase)?;
    }
    if let Some(policy) = query.policy.as_deref().filter(|s| !s.is_empty()) {
        validate_policy_name(policy)?;
    }
    Ok(())
}

impl ExplainTable {
    /// The rows, sorted by index name.
    pub fn rows(&self) -> &[IlmIndexRow] {
        &self.rows
    }

    /// Names of the managed indices whose policy `matches`.
    pub fn indices_of_policies(
        &self,
        matches: impl Fn(&str) -> bool,
    ) -> std::collections::HashSet<String> {
        self.rows
            .iter()
            .filter(|r| r.managed && r.policy.as_deref().is_some_and(&matches))
            .map(|r| r.index.clone())
            .collect()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The text the free-text filter searches, one lowercase string per index: every column as
    /// the screen shows it. Built once per table.
    pub fn search_text(&self) -> &crate::search::RowText {
        self.search.of(&self.rows, Flags::Plain)
    }

    /// The rows that pass the text, phase, policy, and unmanaged filters of `query` (sort and
    /// paging are ignored), in name order. Pure CPU.
    pub fn matching(&self, query: &IlmIndexQuery) -> Result<Vec<&IlmIndexRow>, QueryError> {
        validate_index_query(query)?;
        let phase = query.phase.as_deref().filter(|s| !s.is_empty());
        let policy = query.policy.as_deref().filter(|s| !s.is_empty());
        let unmanaged = query.only_unmanaged == Some(true);
        let managed_only = query.only_managed.unwrap_or(true) && !unmanaged;
        let failed_only = query.only_errors == Some(true);
        let terms = Terms::new(query.q.as_deref());
        let text = self.search_text();
        Ok(self
            .rows
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                (!unmanaged || !r.managed)
                    && (!managed_only || r.managed)
                    && (!failed_only || r.failed)
                    && phase.is_none_or(|p| r.phase.as_deref() == Some(p))
                    && policy.is_none_or(|p| r.policy.as_deref() == Some(p))
                    && (terms.is_any() || terms.matches(text.get(*i)))
            })
            .map(|(_, r)| r)
            .collect())
    }

    /// Text, phase and policy filter, sort and cut one window. Pure CPU: see [`index_window`].
    pub fn window(&self, query: &IlmIndexQuery) -> Result<IlmIndexWindow, QueryError> {
        validate_index_query(query)?;
        let offset = query.offset.unwrap_or(0) as usize;
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let desc = parse_dir(query.dir.as_deref())?;
        let sort = match query.sort.as_deref().filter(|s| !s.is_empty()) {
            None => None,
            Some(name) => Some(IndexColumn::parse(name)?),
        };
        let phase = query.phase.as_deref().filter(|s| !s.is_empty());
        let policy = query.policy.as_deref().filter(|s| !s.is_empty());
        let unmanaged = query.only_unmanaged == Some(true);
        let terms = Terms::new(query.q.as_deref());
        let text = self.search_text();
        let mut ids: Vec<u32> = (0..self.rows.len() as u32)
            .filter(|&i| {
                let r = &self.rows[i as usize];
                (!unmanaged || !r.managed)
                    && phase.is_none_or(|p| r.phase.as_deref() == Some(p))
                    && policy.is_none_or(|p| r.policy.as_deref() == Some(p))
                    && (terms.is_any() || terms.matches(text.get(i as usize)))
            })
            .collect();
        if let Some(column) = sort {
            self.sort_ids(&mut ids, column, desc);
        } else if desc {
            ids.reverse();
        }
        let matched = ids.len();
        let end = matched.min(offset.saturating_add(limit));
        let rows = ids[offset.min(end)..end]
            .iter()
            .map(|&i| self.rows[i as usize].clone())
            .collect();
        Ok(IlmIndexWindow {
            version: u64::try_from(self.taken_at).unwrap_or(0),
            taken_at: self.taken_at,
            total: self.rows.len() as u32,
            matched: matched as u32,
            offset: offset.min(u32::MAX as usize) as u32,
            truncated: self.truncated,
            rows,
        })
    }

    /// Stable sort; rows without a value come last in both directions, ties keep the name
    /// order. `age` ascending is the youngest first (the latest lifecycle date), and `failed`
    /// ascending puts the failed ones first. The size and document columns sort by the number.
    fn sort_ids(&self, ids: &mut [u32], column: IndexColumn, desc: bool) {
        fn text(r: &IlmIndexRow, column: IndexColumn) -> Option<&str> {
            match column {
                IndexColumn::Policy => r.policy.as_deref(),
                IndexColumn::Action => r.action.as_deref(),
                IndexColumn::Step => r.step.as_deref(),
                IndexColumn::Reason => r.reason.as_deref(),
                _ => None,
            }
        }
        ids.sort_by(|&a, &b| {
            let (ra, rb) = (&self.rows[a as usize], &self.rows[b as usize]);
            let ordered: Ordering = match column {
                IndexColumn::Index => cmp_ci(&ra.index, &rb.index),
                IndexColumn::Policy
                | IndexColumn::Action
                | IndexColumn::Step
                | IndexColumn::Reason => match (text(ra, column), text(rb, column)) {
                    (Some(x), Some(y)) => cmp_ci(x, y),
                    (None, None) => Ordering::Equal,
                    (None, Some(_)) => return Ordering::Greater,
                    (Some(_), None) => return Ordering::Less,
                },
                IndexColumn::Phase => match (ra.phase.as_deref(), rb.phase.as_deref()) {
                    (Some(x), Some(y)) => phase_rank(x).cmp(&phase_rank(y)),
                    (None, None) => Ordering::Equal,
                    (None, Some(_)) => return Ordering::Greater,
                    (Some(_), None) => return Ordering::Less,
                },
                IndexColumn::Age => match (ra.lifecycle_ms, rb.lifecycle_ms) {
                    (Some(x), Some(y)) => y.cmp(&x),
                    (None, None) => Ordering::Equal,
                    (None, Some(_)) => return Ordering::Greater,
                    (Some(_), None) => return Ordering::Less,
                },
                IndexColumn::Failed => rb.failed.cmp(&ra.failed),
                IndexColumn::Docs | IndexColumn::PriSize | IndexColumn::Size => {
                    let value = |r: &IlmIndexRow| match column {
                        IndexColumn::Docs => r.docs,
                        IndexColumn::PriSize => r.pri_size_bytes,
                        _ => r.size_bytes,
                    };
                    match (value(ra), value(rb)) {
                        (Some(x), Some(y)) => x.cmp(&y),
                        (None, None) => Ordering::Equal,
                        (None, Some(_)) => return Ordering::Greater,
                        (Some(_), None) => return Ordering::Less,
                    }
                }
            };
            if desc { ordered.reverse() } else { ordered }
        });
    }
}

/// Runs [`ExplainTable::window`], on the blocking pool when the table is big.
pub async fn index_window(
    table: Arc<ExplainTable>,
    query: IlmIndexQuery,
) -> Result<IlmIndexWindow, QueryError> {
    if table.len() <= INLINE_ROWS {
        return table.window(&query);
    }
    tokio::task::spawn_blocking(move || table.window(&query))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "ilm explain window task failed");
            bad("internal error while reading the indices")
        })?
}

// ---- one index ----

/// Cuts a long `step_info.stack_trace` of an explain object.
fn trim_explain(explain: &mut Value) {
    if let Some(trace) = explain
        .get_mut("step_info")
        .and_then(|s| s.get_mut("stack_trace"))
        && let Some(text) = trace.as_str()
        && text.chars().count() > STACK_TRACE_CAP
    {
        *trace = Value::String(cut(text, STACK_TRACE_CAP));
    }
}

/// Builds the detail from the answer of `GET {index}/_ilm/explain`.
pub fn parse_index_detail(index: &str, bytes: &[u8]) -> Result<IlmIndexDetail, EsError> {
    let mut root: Value =
        serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut explain = root
        .get_mut("indices")
        .and_then(|i| i.get_mut(index))
        .map(Value::take)
        .ok_or_else(|| EsError::Invalid("the answer does not describe the index".to_owned()))?;
    trim_explain(&mut explain);
    let entry: ExplainEntry =
        serde_json::from_value(explain.clone()).map_err(|e| EsError::Invalid(e.to_string()))?;
    Ok(IlmIndexDetail {
        summary: entry.into_row(index.to_owned()),
        explain,
    })
}

/// `GET {index}/_ilm/explain`: the whole explain object of one concrete index.
pub async fn index_detail(
    client: &EsClient,
    auth: &BasicAuth,
    index: &str,
) -> Result<IlmIndexDetail, EsError> {
    let bytes = client
        .get_bytes(auth, &format!("/{}/_ilm/explain", path_segment(index)))
        .await?;
    parse_index_detail(index, &bytes)
}

// ---- status ----

/// `GET _ilm/status`.
pub async fn status(client: &EsClient, auth: &BasicAuth) -> Result<IlmStatus, EsError> {
    #[derive(Deserialize)]
    struct Raw {
        operation_mode: String,
    }
    let raw: Raw = client.get_json(auth, "/_ilm/status").await?;
    Ok(IlmStatus {
        operation_mode: raw.operation_mode,
    })
}

// ---- writes ----

/// What a write sends: a method, a path, and maybe a body. Built by the `*_call` functions
/// below after validation, so the review step of the UI can show the same thing.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteCall {
    pub method: WriteMethod,
    pub path: String,
    pub body: Option<Value>,
}

/// Sends a write and returns the answer of Elasticsearch as it is. Bodies are never logged.
pub async fn send(client: &EsClient, auth: &BasicAuth, call: &WriteCall) -> Result<Value, EsError> {
    let body = match &call.body {
        Some(v) => Some(Bytes::from(
            serde_json::to_vec(v).map_err(|e| EsError::Invalid(e.to_string()))?,
        )),
        None => None,
    };
    let out = client
        .send_write(auth, call.method, &call.path, body, WRITE_TIMEOUT)
        .await?;
    if out.is_empty() {
        return Ok(json!({"acknowledged": true}));
    }
    serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))
}

/// `POST _ilm/start` or `POST _ilm/stop`.
pub fn mode_call(start: bool) -> WriteCall {
    WriteCall {
        method: WriteMethod::Post,
        path: if start { "/_ilm/start" } else { "/_ilm/stop" }.to_owned(),
        body: None,
    }
}

/// Validates the body of a policy write: `{"policy": {"phases": {...}}}`.
pub fn validate_policy_body(body: &Value) -> Result<(), QueryError> {
    let Value::Object(root) = body else {
        return Err(bad("the body must be a JSON object"));
    };
    if let Some(other) = root.keys().find(|k| *k != "policy") {
        return Err(bad(format!(
            "unexpected field {other:?}; the body is {{\"policy\": {{\"phases\": {{...}}}}}}"
        )));
    }
    let Some(Value::Object(policy)) = root.get("policy") else {
        return Err(bad("\"policy\" must be an object"));
    };
    match policy.get("phases") {
        Some(Value::Object(_)) => Ok(()),
        _ => Err(bad("\"policy.phases\" must be an object")),
    }
}

/// `PUT _ilm/policy/{name}`.
pub fn put_policy_call(name: &str, body: Value) -> Result<WriteCall, QueryError> {
    validate_policy_name(name)?;
    validate_policy_body(&body)?;
    Ok(WriteCall {
        method: WriteMethod::Put,
        path: format!("/_ilm/policy/{}", path_segment(name)),
        body: Some(body),
    })
}

/// `DELETE _ilm/policy/{name}`. Elasticsearch refuses a policy that is in use and says why.
pub fn delete_policy_call(name: &str) -> Result<WriteCall, QueryError> {
    validate_policy_name(name)?;
    Ok(WriteCall {
        method: WriteMethod::Delete,
        path: format!("/_ilm/policy/{}", path_segment(name)),
        body: None,
    })
}

/// `POST {index}/_ilm/retry`.
pub fn retry_call(index: &str) -> Result<WriteCall, QueryError> {
    validate_index_name(index)?;
    Ok(WriteCall {
        method: WriteMethod::Post,
        path: format!("/{}/_ilm/retry", path_segment(index)),
        body: None,
    })
}

/// `POST {index}/_ilm/remove`.
pub fn remove_call(index: &str) -> Result<WriteCall, QueryError> {
    validate_index_name(index)?;
    Ok(WriteCall {
        method: WriteMethod::Post,
        path: format!("/{}/_ilm/remove", path_segment(index)),
        body: None,
    })
}

/// Parses and validates the body of the move endpoint.
pub fn parse_move(body: Value) -> Result<IlmMoveRequest, QueryError> {
    let request: IlmMoveRequest =
        serde_json::from_value(body).map_err(|e| bad(format!("invalid move request: {e}")))?;
    let cur = &request.current_step;
    validate_phase("current_step.phase", &cur.phase)?;
    validate_step_part("current_step.action", &cur.action)?;
    validate_step_part("current_step.name", &cur.name)?;
    let next = &request.next_step;
    validate_phase("next_step.phase", &next.phase)?;
    if let Some(action) = &next.action {
        validate_step_part("next_step.action", action)?;
    }
    if let Some(name) = &next.name {
        validate_step_part("next_step.name", name)?;
        if next.action.is_none() {
            return Err(bad("next_step.name needs next_step.action"));
        }
    }
    Ok(request)
}

/// `POST _ilm/move/{index}`.
pub fn move_call(index: &str, request: &IlmMoveRequest) -> Result<WriteCall, QueryError> {
    validate_index_name(index)?;
    Ok(WriteCall {
        method: WriteMethod::Post,
        path: format!("/_ilm/move/{}", path_segment(index)),
        body: Some(serde_json::to_value(request).map_err(|e| bad(e.to_string()))?),
    })
}

/// Parses and validates the body of the assign endpoint.
pub fn parse_assign(body: Value) -> Result<IlmAssignRequest, QueryError> {
    let request: IlmAssignRequest =
        serde_json::from_value(body).map_err(|e| bad(format!("invalid assign request: {e}")))?;
    validate_policy_name(&request.policy)?;
    if let Some(alias) = &request.rollover_alias {
        crate::aliases::validate_name("rollover alias", alias, false, false)?;
    }
    Ok(request)
}

/// `PUT {index}/_settings` with `index.lifecycle.name` and optionally the rollover alias.
pub fn assign_call(index: &str, request: &IlmAssignRequest) -> Result<WriteCall, QueryError> {
    validate_index_name(index)?;
    let mut settings = Map::new();
    settings.insert("index.lifecycle.name".to_owned(), json!(request.policy));
    if let Some(alias) = &request.rollover_alias {
        settings.insert("index.lifecycle.rollover_alias".to_owned(), json!(alias));
    }
    Ok(WriteCall {
        method: WriteMethod::Put,
        path: format!("/{}/_settings", path_segment(index)),
        body: Some(Value::Object(settings)),
    })
}

#[cfg(test)]
mod tests;
