//! The "Rates" view: indexing, search, get, and delete rates of the cluster and its nodes
//! (`_nodes/stats/indices`, one call), and of the busiest indices and data streams
//! (`_cat/indices` with counter columns only).
//!
//! Both are REQUEST-DRIVEN like the rest of [`crate::sampling`]: a sample is stored when a client
//! asks, nothing runs in the background, and rates are `None` until a second sample exists.
//!
//! * Node and cluster rates use a [`crate::sampling::Ring`] (a few hundred names at most), with
//!   its reset handling: a counter that decreased (node restart) contributes nothing to that
//!   step, and a node that left or joined is missing from one side of a step and contributes
//!   nothing, so the cluster rate never drops or spikes because of membership changes.
//! * Index rates must not keep a ring for 50,000 names. A [`crate::sampling::PairStore`] keeps the
//!   latest and one reference sample per (cluster, user); a rate is the two-point difference
//!   over the elapsed time. Indices that are new in the latest sample, that decreased (deleted
//!   and recreated), or that have no counter (closed) get no rate; indices that disappeared are
//!   not summed into anything. The counters of `_cat/indices` are index totals: the split between
//!   primary and replica copies is not available from `_cat`.
//!
//! The browser never receives all rates: the server selects the top N. Parsing and the
//! two-sample difference run on the blocking pool.

use std::collections::HashMap;
use std::time::Duration;

use ap_api::{
    DataStreamRateRow, DataStreamRatesResponse, IndexRateResponse, IndexRateRow, IndexRatesQuery,
    IndexRatesResponse, IndexRatesTotals, NodeRateRow, RatesPoint, RatesResponse, RatesTotals,
};
use serde::{Deserialize, Deserializer};

use crate::client::{BasicAuth, EsClient};
use crate::detail::path_segment;
use crate::error::EsError;
use crate::opsinsight::{
    HISTORY_POINTS, OpsInsightCache, RATE_WINDOW_MS, bad, fetch_parse, json_err, len32, run_build,
    sum_opt,
};
use crate::query::QueryError;
use crate::sampling::{MIN_RATE_ELAPSED_MS, Ring, Stamped, rate_between};
use crate::snapshot::now_ms;

pub const RATES_TTL: Duration = Duration::from_secs(2);
pub const INDEX_COUNTERS_TTL: Duration = Duration::from_secs(2);
/// Series of the per-index pair store (one per user and cluster) and of the single-index one.
pub const MAX_INDEX_PAIRS: usize = 16;
pub const MAX_INDEX_ONE_PAIRS: usize = 64;
/// Index names kept per sample; further ones are ignored (the answer says so).
pub const MAX_INDEX_ROWS: usize = 100_000;
pub const DEFAULT_LIMIT: u32 = 25;
pub const MAX_LIMIT: u32 = 100;
const MAX_QUERY_BYTES: usize = 255;

const SERIES_RATES: &str = "rates";
const SEP: char = '\u{1f}';

const NODE_RATES_PATH: &str = "/_nodes/stats/indices?filter_path=nodes.*.name,nodes.*.indices.indexing.index_total,nodes.*.indices.indexing.delete_total,nodes.*.indices.search.query_total,nodes.*.indices.search.fetch_total,nodes.*.indices.get.total";
const CAT_COLUMNS: &str = "index,indexing.index_total,search.query_total,docs.count,store.size";

fn cat_indices_path(target: Option<&str>) -> String {
    let target = target
        .map(|t| format!("/{}", path_segment(t)))
        .unwrap_or_default();
    format!("/_cat/indices{target}?format=json&bytes=b&expand_wildcards=all&h={CAT_COLUMNS}")
}

// ---------------------------------------------------------------- nodes: parse

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRateRaw {
    pub node_id: String,
    pub node: String,
    pub index_total: Option<u64>,
    pub delete_total: Option<u64>,
    pub query_total: Option<u64>,
    pub fetch_total: Option<u64>,
    pub get_total: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct RatesRaw {
    pub taken_at: i64,
    pub nodes: Vec<NodeRateRaw>,
}

#[derive(Deserialize)]
struct NodesBody {
    #[serde(default)]
    nodes: HashMap<String, RateNode>,
}

#[derive(Deserialize)]
struct RateNode {
    name: Option<String>,
    indices: Option<RateIndices>,
}

#[derive(Deserialize)]
struct RateIndices {
    indexing: Option<IndexingStats>,
    search: Option<SearchStats>,
    get: Option<GetStats>,
}

#[derive(Deserialize)]
struct IndexingStats {
    index_total: Option<u64>,
    delete_total: Option<u64>,
}

#[derive(Deserialize)]
struct SearchStats {
    query_total: Option<u64>,
    fetch_total: Option<u64>,
}

#[derive(Deserialize)]
struct GetStats {
    total: Option<u64>,
}

pub fn parse_rates(body: &[u8]) -> Result<RatesRaw, EsError> {
    let parsed: NodesBody =
        serde_json::from_slice(body).map_err(|e| json_err("node rate stats", e))?;
    let mut nodes: Vec<NodeRateRaw> = parsed
        .nodes
        .into_iter()
        .map(|(node_id, n)| {
            let (indexing, search, get) = match n.indices {
                Some(i) => (i.indexing, i.search, i.get),
                None => (None, None, None),
            };
            NodeRateRaw {
                node: n.name.unwrap_or_else(|| node_id.clone()),
                node_id,
                index_total: indexing.as_ref().and_then(|x| x.index_total),
                delete_total: indexing.and_then(|x| x.delete_total),
                query_total: search.as_ref().and_then(|x| x.query_total),
                fetch_total: search.and_then(|x| x.fetch_total),
                get_total: get.and_then(|x| x.total),
            }
        })
        .collect();
    nodes.sort_by(|a, b| (&a.node, &a.node_id).cmp(&(&b.node, &b.node_id)));
    Ok(RatesRaw {
        taken_at: now_ms(),
        nodes,
    })
}

// ---------------------------------------------------------------- nodes: build

/// Metrics of a node sample and their group number in the cluster sums.
const METRICS: [&str; 5] = ["i", "q", "f", "g", "d"];

fn node_key(node_id: &str, metric: &str) -> String {
    format!("{node_id}{SEP}{metric}")
}

fn metric_group(key: &str) -> Option<usize> {
    let metric = key.rsplit(SEP).next()?;
    METRICS.iter().position(|m| *m == metric)
}

fn node_sample(raw: &RatesRaw) -> Vec<(String, u64)> {
    let mut out = Vec::with_capacity(raw.nodes.len() * METRICS.len());
    for n in &raw.nodes {
        let values = [
            n.index_total,
            n.query_total,
            n.fetch_total,
            n.get_total,
            n.delete_total,
        ];
        for (metric, value) in METRICS.iter().zip(values) {
            if let Some(v) = value {
                out.push((node_key(&n.node_id, metric), v));
            }
        }
    }
    out
}

/// A node's share of the total and its deviation from the average, both in percent. Pure.
pub fn share_and_deviation(
    rate: Option<f64>,
    total: Option<f64>,
    nodes_with_rate: usize,
) -> (Option<f64>, Option<f64>) {
    let (Some(rate), Some(total)) = (rate, total) else {
        return (None, None);
    };
    if total.is_nan() || total <= 0.0 || nodes_with_rate == 0 {
        return (None, None);
    }
    let average = total / nodes_with_rate as f64;
    (
        Some(rate * 100.0 / total),
        Some((rate - average) * 100.0 / average),
    )
}

/// Builds the node and cluster answer from the latest raw stats and the ring. Pure.
pub fn build_rates(raw: &RatesRaw, ring: &Ring) -> RatesResponse {
    let rate = |id: &str, metric: &str| ring.counter_rate(&node_key(id, metric), RATE_WINDOW_MS);
    struct Row {
        node: String,
        indexing: Option<f64>,
        search: Option<f64>,
        fetch: Option<f64>,
        get: Option<f64>,
        delete: Option<f64>,
    }
    // Only nodes in the latest sample count: a node that left is never summed.
    let rows: Vec<Row> = raw
        .nodes
        .iter()
        .map(|n| Row {
            node: n.node.clone(),
            indexing: rate(&n.node_id, "i"),
            search: rate(&n.node_id, "q"),
            fetch: rate(&n.node_id, "f"),
            get: rate(&n.node_id, "g"),
            delete: rate(&n.node_id, "d"),
        })
        .collect();
    let totals = RatesTotals {
        indexing_per_s: sum_opt(rows.iter().map(|r| r.indexing)),
        search_per_s: sum_opt(rows.iter().map(|r| r.search)),
        fetch_per_s: sum_opt(rows.iter().map(|r| r.fetch)),
        get_per_s: sum_opt(rows.iter().map(|r| r.get)),
        delete_per_s: sum_opt(rows.iter().map(|r| r.delete)),
    };
    let with_rate = rows.iter().filter(|r| r.indexing.is_some()).count();
    let mut nodes: Vec<NodeRateRow> = rows
        .iter()
        .map(|r| {
            let (share, deviation) =
                share_and_deviation(r.indexing, totals.indexing_per_s, with_rate);
            NodeRateRow {
                node: r.node.clone(),
                indexing_per_s: r.indexing,
                search_per_s: r.search,
                indexing_share_percent: share,
                indexing_deviation_percent: deviation,
            }
        })
        .collect();
    nodes.sort_by(|a, b| {
        cmp_rate_desc(a.indexing_per_s, b.indexing_per_s).then_with(|| a.node.cmp(&b.node))
    });

    let times = ring.times(HISTORY_POINTS);
    let hist = ring.grouped_rate_sums(metric_group, METRICS.len(), HISTORY_POINTS);
    let at = |g: usize, p: usize| hist.get(g).and_then(|h| h.get(p)).copied().flatten();
    let history = times
        .iter()
        .enumerate()
        .map(|(p, t)| RatesPoint {
            t: *t,
            indexing_per_s: at(0, p),
            search_per_s: at(1, p),
            fetch_per_s: at(2, p),
            get_per_s: at(3, p),
            delete_per_s: at(4, p),
        })
        .collect();

    RatesResponse {
        taken_at: raw.taken_at,
        sample_count: len32(ring.len()),
        sample_span_s: ring.span_ms() as f64 / 1000.0,
        window_s: RATE_WINDOW_MS as f64 / 1000.0,
        totals,
        history,
        nodes,
    }
}

/// Larger first, a missing value last.
fn cmp_rate_desc(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(a), Some(b)) => b.total_cmp(&a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

// ---------------------------------------------------------------- indices: parse

/// The counters of one index from `_cat/indices`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexRow {
    pub name: String,
    pub indexing: Option<u64>,
    pub search: Option<u64>,
    pub docs: Option<u64>,
    pub size: Option<u64>,
}

/// All indices of one sample, sorted by name.
#[derive(Debug, Clone, Default)]
pub struct IndexCounters {
    pub rows: Vec<IndexRow>,
    /// More indices were listed than [`MAX_INDEX_ROWS`].
    pub truncated: bool,
}

/// `_cat` prints numbers as strings and null for a closed index.
pub(crate) fn lenient_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Num {
        Int(u64),
        Text(String),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Num::deserialize(d)? {
        Num::Int(n) => Some(n),
        Num::Text(s) => s.trim().parse().ok(),
        Num::Other(_) => None,
    })
}

#[derive(Deserialize)]
struct CatCounterRow {
    index: String,
    #[serde(
        rename = "indexing.index_total",
        default,
        deserialize_with = "lenient_u64"
    )]
    indexing: Option<u64>,
    #[serde(
        rename = "search.query_total",
        default,
        deserialize_with = "lenient_u64"
    )]
    search: Option<u64>,
    #[serde(rename = "docs.count", default, deserialize_with = "lenient_u64")]
    docs: Option<u64>,
    #[serde(rename = "store.size", default, deserialize_with = "lenient_u64")]
    size: Option<u64>,
}

pub fn parse_index_counters(body: &[u8]) -> Result<Stamped<IndexCounters>, EsError> {
    let parsed: Vec<CatCounterRow> =
        serde_json::from_slice(body).map_err(|e| json_err("the index counters", e))?;
    let mut rows: Vec<IndexRow> = parsed
        .into_iter()
        .map(|r| IndexRow {
            name: r.index,
            indexing: r.indexing,
            search: r.search,
            docs: r.docs,
            size: r.size,
        })
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows.dedup_by(|a, b| a.name == b.name);
    let truncated = rows.len() > MAX_INDEX_ROWS;
    rows.truncate(MAX_INDEX_ROWS);
    Ok(Stamped {
        at_ms: now_ms(),
        value: IndexCounters { rows, truncated },
    })
}

// ---------------------------------------------------------------- indices: query

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateSort {
    Indexing,
    Search,
}

/// A validated request of the busiest indices or data streams.
#[derive(Debug, Clone)]
pub struct IndexRatesParsed {
    sort: RateSort,
    limit: usize,
    /// Lower-cased: index and data stream names are lower-case in Elasticsearch.
    q: Option<String>,
}

impl IndexRatesParsed {
    pub fn parse(q: &IndexRatesQuery) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref() {
            None | Some("indexing") => RateSort::Indexing,
            Some("search") => RateSort::Search,
            Some(other) => {
                return Err(bad(format!(
                    "unknown sort {other:?}: use indexing or search"
                )));
            }
        };
        let limit = q.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
        if limit == 0 {
            return Err(bad("limit must be at least 1"));
        }
        let text = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if text.is_some_and(|s| s.len() > MAX_QUERY_BYTES) {
            return Err(bad("q is longer than 255 bytes"));
        }
        Ok(Self {
            sort,
            limit: limit as usize,
            q: text.map(str::to_lowercase),
        })
    }

    fn sort_name(&self) -> &'static str {
        match self.sort {
            RateSort::Indexing => "indexing",
            RateSort::Search => "search",
        }
    }
}

// ---------------------------------------------------------------- indices: difference

/// The rates of one row of the latest sample.
#[derive(Debug, Clone, Copy)]
struct Rated<'a> {
    name: &'a str,
    row: usize,
    indexing: Option<f64>,
    search: Option<f64>,
}

struct Diff<'a> {
    /// Elapsed seconds between the samples, when a rate could be computed at all.
    window_s: Option<f64>,
    rated: Vec<Rated<'a>>,
}

/// Rates of every index of `cur` against `base` (both sorted by name). Pure.
fn diff_counters<'a>(
    base: Option<&Stamped<IndexCounters>>,
    cur: &'a Stamped<IndexCounters>,
) -> Diff<'a> {
    let elapsed = base.map_or(0, |b| cur.at_ms - b.at_ms);
    let ready = base.is_some() && elapsed >= MIN_RATE_ELAPSED_MS;
    let mut rated = Vec::with_capacity(cur.value.rows.len());
    for (i, row) in cur.value.rows.iter().enumerate() {
        let before = base.filter(|_| ready).and_then(|b| {
            b.value
                .rows
                .binary_search_by(|r| r.name.as_str().cmp(row.name.as_str()))
                .ok()
                .map(|at| &b.value.rows[at])
        });
        let rate = |old: Option<u64>, new: Option<u64>| rate_between(old?, new?, elapsed);
        rated.push(match before {
            Some(b) => Rated {
                name: &row.name,
                row: i,
                indexing: rate(b.indexing, row.indexing),
                search: rate(b.search, row.search),
            },
            // New in the latest sample: no rate.
            None => Rated {
                name: &row.name,
                row: i,
                indexing: None,
                search: None,
            },
        });
    }
    Diff {
        window_s: ready.then(|| elapsed as f64 / 1000.0),
        rated,
    }
}

fn sort_value(r: &Rated<'_>, sort: RateSort) -> Option<f64> {
    match sort {
        RateSort::Indexing => r.indexing,
        RateSort::Search => r.search,
    }
}

/// Keeps the best `limit` of `items` by `key` (larger first, missing last, then by name).
fn top_n<T>(
    items: &mut Vec<T>,
    limit: usize,
    key: impl Fn(&T) -> Option<f64>,
    name: impl Fn(&T) -> &str,
) {
    let order = |a: &T, b: &T| cmp_rate_desc(key(a), key(b)).then_with(|| name(a).cmp(name(b)));
    if items.len() > limit {
        items.select_nth_unstable_by(limit, order);
        items.truncate(limit);
    }
    items.sort_by(order);
}

fn row_of(cur: &IndexCounters, r: &Rated<'_>) -> IndexRateRow {
    let row = &cur.rows[r.row];
    IndexRateRow {
        index: row.name.clone(),
        indexing_per_s: r.indexing,
        search_per_s: r.search,
        docs: row.docs,
        size_bytes: row.size,
    }
}

/// The busiest indices. Pure.
pub fn build_index_rates(
    base: Option<&Stamped<IndexCounters>>,
    cur: &Stamped<IndexCounters>,
    q: &IndexRatesParsed,
) -> IndexRatesResponse {
    let diff = diff_counters(base, cur);
    let mut totals = IndexRatesTotals {
        indices: len32(cur.value.rows.len()),
        ..IndexRatesTotals::default()
    };
    totals.indexing_per_s = sum_opt(diff.rated.iter().map(|r| r.indexing));
    totals.search_per_s = sum_opt(diff.rated.iter().map(|r| r.search));
    totals.indices_with_rate = len32(
        diff.rated
            .iter()
            .filter(|r| r.indexing.is_some() || r.search.is_some())
            .count(),
    );
    let mut matching: Vec<Rated<'_>> = Vec::new();
    if diff.window_s.is_some() {
        matching = diff
            .rated
            .iter()
            .filter(|r| match &q.q {
                Some(text) => cur.value.rows[r.row].name.contains(text.as_str()),
                // Without a name filter only indices that are doing something are interesting.
                None => sort_value(r, q.sort).is_some_and(|v| v > 0.0),
            })
            .copied()
            .collect();
    }
    let count = len32(matching.len());
    top_n(
        &mut matching,
        q.limit,
        |r| sort_value(r, q.sort),
        |r| r.name,
    );
    IndexRatesResponse {
        taken_at: cur.at_ms,
        ready: diff.window_s.is_some(),
        window_s: diff.window_s,
        sort: q.sort_name().to_owned(),
        totals,
        matching: count,
        truncated: cur.value.truncated,
        rows: matching.iter().map(|r| row_of(&cur.value, r)).collect(),
    }
}

/// The stream a default-named backing index (`.ds-<stream>-yyyy.MM.dd-NNNNNN`) belongs to.
/// Streams whose backing indices were renamed or restored under another name are not found.
pub fn data_stream_of(index: &str) -> Option<&str> {
    let rest = index.strip_prefix(".ds-")?;
    let (head, generation) = rest.rsplit_once('-')?;
    if generation.len() < 6 || !generation.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (stream, date) = head.rsplit_once('-')?;
    let d = date.as_bytes();
    let date_ok = d.len() == 10
        && d.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'.',
            _ => b.is_ascii_digit(),
        });
    (date_ok && !stream.is_empty()).then_some(stream)
}

/// The busiest data streams: sums over the backing indices. Pure.
pub fn build_data_stream_rates(
    base: Option<&Stamped<IndexCounters>>,
    cur: &Stamped<IndexCounters>,
    q: &IndexRatesParsed,
) -> DataStreamRatesResponse {
    struct Sum {
        backing: u32,
        indexing: Option<f64>,
        search: Option<f64>,
        docs: Option<u64>,
        size: Option<u64>,
    }
    fn add(a: Option<f64>, b: Option<f64>) -> Option<f64> {
        match (a, b) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        }
    }
    fn add_u(a: Option<u64>, b: Option<u64>) -> Option<u64> {
        match (a, b) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (a, b) => a.or(b),
        }
    }
    let diff = diff_counters(base, cur);
    let mut by_stream: HashMap<&str, Sum> = HashMap::new();
    for r in &diff.rated {
        let row = &cur.value.rows[r.row];
        let Some(stream) = data_stream_of(&row.name) else {
            continue;
        };
        let s = by_stream.entry(stream).or_insert(Sum {
            backing: 0,
            indexing: None,
            search: None,
            docs: None,
            size: None,
        });
        s.backing += 1;
        s.indexing = add(s.indexing, r.indexing);
        s.search = add(s.search, r.search);
        s.docs = add_u(s.docs, row.docs);
        s.size = add_u(s.size, row.size);
    }
    let mut rows: Vec<DataStreamRateRow> = Vec::new();
    if diff.window_s.is_some() {
        rows = by_stream
            .into_iter()
            .filter(|(name, s)| match &q.q {
                Some(text) => name.contains(text.as_str()),
                None => match q.sort {
                    RateSort::Indexing => s.indexing,
                    RateSort::Search => s.search,
                }
                .is_some_and(|v| v > 0.0),
            })
            .map(|(name, s)| DataStreamRateRow {
                data_stream: name.to_owned(),
                backing_indices: s.backing,
                indexing_per_s: s.indexing,
                search_per_s: s.search,
                docs: s.docs,
                size_bytes: s.size,
            })
            .collect();
    }
    let matching = len32(rows.len());
    top_n(
        &mut rows,
        q.limit,
        |r| match q.sort {
            RateSort::Indexing => r.indexing_per_s,
            RateSort::Search => r.search_per_s,
        },
        |r| r.data_stream.as_str(),
    );
    DataStreamRatesResponse {
        taken_at: cur.at_ms,
        ready: diff.window_s.is_some(),
        window_s: diff.window_s,
        sort: q.sort_name().to_owned(),
        matching,
        truncated: cur.value.truncated,
        rows,
    }
}

/// The rates of the index named `name`. Pure.
pub fn build_index_rate(
    base: Option<&Stamped<IndexCounters>>,
    cur: &Stamped<IndexCounters>,
    name: &str,
) -> IndexRateResponse {
    let diff = diff_counters(base, cur);
    let found = diff
        .rated
        .iter()
        .find(|r| cur.value.rows[r.row].name == name);
    IndexRateResponse {
        index: name.to_owned(),
        found: found.is_some(),
        ready: diff.window_s.is_some(),
        window_s: diff.window_s,
        indexing_per_s: found.and_then(|r| r.indexing),
        search_per_s: found.and_then(|r| r.search),
    }
}

/// Indices whose indexing counter increased between the samples, with their rate per second,
/// busiest first. Pure.
pub fn changed_indices(
    base: Option<&Stamped<IndexCounters>>,
    cur: &Stamped<IndexCounters>,
) -> ActiveIndices {
    let diff = diff_counters(base, cur);
    let mut rows: Vec<(String, f64)> = diff
        .rated
        .iter()
        .filter_map(|r| {
            r.indexing
                .filter(|v| *v > 0.0)
                .map(|v| (r.name.to_owned(), v))
        })
        .collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ActiveIndices {
        ready: diff.window_s.is_some(),
        window_s: diff.window_s,
        rows,
    }
}

/// What the two samples say about the use of the indices, for the force merge advisor.
#[derive(Debug, Clone, Default)]
pub struct IndexActivity {
    /// False until two samples exist (`indexing` is then empty and means nothing).
    pub ready: bool,
    /// Indices that were indexing between the samples.
    pub indexing: std::collections::HashSet<String>,
    /// Indices with documents whose search counter is still zero (since their shards started).
    pub never_searched: std::collections::HashSet<String>,
}

/// See [`IndexActivity`]. Pure.
pub fn index_activity(
    base: Option<&Stamped<IndexCounters>>,
    cur: &Stamped<IndexCounters>,
) -> IndexActivity {
    let active = changed_indices(base, cur);
    IndexActivity {
        ready: active.ready,
        indexing: active.rows.into_iter().map(|r| r.0).collect(),
        never_searched: cur
            .value
            .rows
            .iter()
            .filter(|r| r.search == Some(0) && r.docs.unwrap_or(0) > 0)
            .map(|r| r.name.clone())
            .collect(),
    }
}

/// See [`changed_indices`].
#[derive(Debug, Clone, Default)]
pub struct ActiveIndices {
    /// False until two samples exist.
    pub ready: bool,
    pub window_s: Option<f64>,
    pub rows: Vec<(String, f64)>,
}

// ---------------------------------------------------------------- cache methods

impl OpsInsightCache {
    /// Cluster and node rates: one `_nodes/stats/indices` call (single-flight, 2 s), a sample
    /// stored for this request, and the rates from the ring.
    pub async fn rates(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<RatesResponse, EsError> {
        let raw = self
            .rates
            .get(cluster, user_key, || {
                fetch_parse(client, auth, NODE_RATES_PATH, parse_rates)
            })
            .await?;
        let ring = self
            .sampler
            .record(cluster, user_key, SERIES_RATES, raw.taken_at, || {
                node_sample(&raw)
            });
        run_build(move || ring.read(|ring| build_rates(&raw, ring))).await
    }

    /// The counters of all indices (single-flight, 2 s) paired with the reference sample.
    async fn index_pair(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<crate::sampling::Pair<IndexCounters>, EsError> {
        let path = cat_indices_path(None);
        let cur = self
            .index_counters
            .get(cluster, user_key, || {
                fetch_parse(client, auth, &path, parse_index_counters)
            })
            .await?;
        Ok(self.index_pairs.advance(cluster, user_key, "indices", cur))
    }

    /// The indices that were indexing between the two samples kept for the busiest list (one
    /// `_cat/indices` call, single-flight and shared with that list).
    pub async fn active_indices(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<ActiveIndices, EsError> {
        let pair = self.index_pair(client, auth, cluster, user_key).await?;
        run_build(move || changed_indices(pair.base.as_deref(), &pair.cur)).await
    }

    /// Which indices are indexing now and which were never searched (the same shared
    /// `_cat/indices` call as [`Self::active_indices`]).
    pub async fn index_activity(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<IndexActivity, EsError> {
        let pair = self.index_pair(client, auth, cluster, user_key).await?;
        run_build(move || index_activity(pair.base.as_deref(), &pair.cur)).await
    }

    /// The busiest indices.
    pub async fn index_rates(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        q: IndexRatesParsed,
    ) -> Result<IndexRatesResponse, EsError> {
        let pair = self.index_pair(client, auth, cluster, user_key).await?;
        run_build(move || build_index_rates(pair.base.as_deref(), &pair.cur, &q)).await
    }

    /// The busiest data streams (sums over backing indices of the same counters).
    pub async fn data_stream_rates(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        q: IndexRatesParsed,
    ) -> Result<DataStreamRatesResponse, EsError> {
        let pair = self.index_pair(client, auth, cluster, user_key).await?;
        run_build(move || build_data_stream_rates(pair.base.as_deref(), &pair.cur, &q)).await
    }

    /// The rates of one index (the caller validates `name`): asks Elasticsearch for that index only, so the index detail
    /// screen never pays for the whole list.
    pub async fn index_rate(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        name: &str,
    ) -> Result<IndexRateResponse, EsError> {
        let path = cat_indices_path(Some(name));
        let cur = fetch_parse(client, auth, &path, parse_index_counters).await?;
        let series = format!("index{SEP}{name}");
        let pair =
            self.index_one_pairs
                .advance(cluster, user_key, &series, std::sync::Arc::new(cur));
        Ok(build_index_rate(pair.base.as_deref(), &pair.cur, name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_and_deviation_cases() {
        assert_eq!(share_and_deviation(None, Some(10.0), 2), (None, None));
        assert_eq!(share_and_deviation(Some(1.0), None, 2), (None, None));
        assert_eq!(share_and_deviation(Some(1.0), Some(0.0), 2), (None, None));
        assert_eq!(share_and_deviation(Some(1.0), Some(-3.0), 2), (None, None));
        assert_eq!(
            share_and_deviation(Some(1.0), Some(f64::NAN), 2),
            (None, None)
        );
        assert_eq!(share_and_deviation(Some(1.0), Some(10.0), 0), (None, None));
        // 4 of 10 with 2 nodes: share 40 %, average 5 -> -20 %.
        let (s, d) = share_and_deviation(Some(4.0), Some(10.0), 2);
        assert!((s.unwrap() - 40.0).abs() < 1e-9);
        assert!((d.unwrap() + 20.0).abs() < 1e-9);
        // The average node deviates by zero.
        assert_eq!(share_and_deviation(Some(5.0), Some(10.0), 2).1, Some(0.0));
    }

    #[test]
    fn data_stream_of_backing_indices() {
        assert_eq!(
            data_stream_of(".ds-logs-app-2024.05.01-000001"),
            Some("logs-app")
        );
        assert_eq!(data_stream_of(".ds-a-2024.05.01-123456"), Some("a"));
        assert_eq!(data_stream_of("logs-app"), None);
        assert_eq!(data_stream_of(".ds-logs-2024.05.01-1"), None);
        assert_eq!(data_stream_of(".ds-logs-2024-05-01-000001"), None);
        assert_eq!(data_stream_of(".ds--2024.05.01-000001"), None);
        assert_eq!(data_stream_of(".ds-2024.05.01-000001"), None);
        assert_eq!(data_stream_of(".ds-x-2024.05.01-00000a"), None);
    }

    #[test]
    fn metric_keys_round_trip() {
        let k = node_key("node1", "q");
        assert_eq!(metric_group(&k), Some(1));
        assert_eq!(metric_group(&node_key("n", "d")), Some(4));
        assert_eq!(metric_group(&node_key("n", "zzz")), None);
    }

    #[test]
    fn cmp_rate_desc_puts_missing_last() {
        let mut v = vec![None, Some(1.0), Some(5.0), None, Some(3.0)];
        v.sort_by(|a, b| cmp_rate_desc(*a, *b));
        assert_eq!(v, [Some(5.0), Some(3.0), Some(1.0), None, None]);
    }

    fn query(f: impl FnOnce(&mut IndexRatesQuery)) -> Result<IndexRatesParsed, QueryError> {
        let mut q = IndexRatesQuery {
            sort: None,
            limit: None,
            q: None,
        };
        f(&mut q);
        IndexRatesParsed::parse(&q)
    }

    #[test]
    fn index_rates_query_parsing() {
        let p = query(|_| {}).unwrap();
        assert_eq!(p.sort_name(), "indexing");
        assert_eq!(p.limit, DEFAULT_LIMIT as usize);
        assert!(p.q.is_none());
        assert_eq!(
            query(|q| q.sort = Some("search".into()))
                .unwrap()
                .sort_name(),
            "search"
        );
        assert!(query(|q| q.sort = Some("nope".into())).is_err());
        assert!(query(|q| q.limit = Some(0)).is_err());
        assert_eq!(
            query(|q| q.limit = Some(5_000)).unwrap().limit,
            MAX_LIMIT as usize
        );
        assert_eq!(
            query(|q| q.q = Some("  FOO ".into())).unwrap().q.as_deref(),
            Some("foo")
        );
        assert!(query(|q| q.q = Some("   ".into())).unwrap().q.is_none());
        assert!(query(|q| q.q = Some("a".repeat(256))).is_err());
        assert!(query(|q| q.q = Some("a".repeat(255))).is_ok());
    }
}
