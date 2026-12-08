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
    IndexRatesResponse, IndexRatesTotals, NodeRateRow, RatesPoint, RatesQuery, RatesResponse,
    RatesTotals,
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
use crate::search::{Terms, values_lower};
use crate::snapshot::now_ms;
use crate::sort::SortDir;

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
/// `pri.indexing.index_total` is the counter of the primary shards only (a document indexed on
/// every copy counts once): it feeds the rate columns of the Indices table. The other users of
/// the sample (Rates, the grid, the data streams) keep the all-copies counter `indexing.index_total`.
const CAT_COLUMNS: &str =
    "index,indexing.index_total,pri.indexing.index_total,search.query_total,docs.count,store.size";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeSort {
    Name,
    Indexing,
    Search,
    Share,
    Deviation,
}

/// A validated request of the node rows: order and name filter.
pub struct RatesParsed {
    sort: NodeSort,
    dir: SortDir,
    terms: Terms,
}

impl RatesParsed {
    pub fn parse(q: &RatesQuery) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref().map(str::trim) {
            None | Some("") | Some("indexing") => NodeSort::Indexing,
            Some("name") => NodeSort::Name,
            Some("search") => NodeSort::Search,
            Some("share") => NodeSort::Share,
            Some("deviation") => NodeSort::Deviation,
            Some(other) => {
                return Err(bad(format!(
                    "unknown sort {other:?}: use name, indexing, search, share, or deviation"
                )));
            }
        };
        let dir = parse_dir(q.dir.as_deref(), sort == NodeSort::Name)?;
        let text = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if text.is_some_and(|s| s.len() > MAX_QUERY_BYTES) {
            return Err(bad("q is longer than 255 bytes"));
        }
        Ok(Self {
            sort,
            dir,
            terms: Terms::new(text),
        })
    }
}

impl Default for RatesParsed {
    /// Busiest indexing node first, no filter.
    fn default() -> Self {
        Self {
            sort: NodeSort::Indexing,
            dir: SortDir::Desc,
            terms: Terms::new(None),
        }
    }
}

/// `dir`, defaulting to ascending for text columns and descending for numbers.
fn parse_dir(dir: Option<&str>, text_column: bool) -> Result<SortDir, QueryError> {
    match dir.map(str::trim) {
        None | Some("") => Ok(if text_column {
            SortDir::Asc
        } else {
            SortDir::Desc
        }),
        other => SortDir::parse(other),
    }
}

/// Larger first (or smaller first for `Asc`), a missing value always last.
fn cmp_opt(a: Option<f64>, b: Option<f64>, dir: SortDir) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(a), Some(b)) => match dir {
            SortDir::Asc => a.total_cmp(&b),
            SortDir::Desc => b.total_cmp(&a),
        },
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Builds the node and cluster answer from the latest raw stats and the ring. Pure.
pub fn build_rates(raw: &RatesRaw, ring: &Ring, q: &RatesParsed) -> RatesResponse {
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
    let nodes_total = len32(nodes.len());
    if !q.terms.is_any() {
        // Every column of the row: the name, the rates, the share, and the deviation.
        nodes.retain(|n| q.terms.matches(&values_lower(n)));
    }
    nodes.sort_by(|a, b| {
        let primary = match q.sort {
            NodeSort::Name => {
                let o = a.node.cmp(&b.node);
                if q.dir == SortDir::Desc {
                    o.reverse()
                } else {
                    o
                }
            }
            NodeSort::Indexing => cmp_opt(a.indexing_per_s, b.indexing_per_s, q.dir),
            NodeSort::Search => cmp_opt(a.search_per_s, b.search_per_s, q.dir),
            NodeSort::Share => cmp_opt(a.indexing_share_percent, b.indexing_share_percent, q.dir),
            NodeSort::Deviation => cmp_opt(
                a.indexing_deviation_percent,
                b.indexing_deviation_percent,
                q.dir,
            ),
        };
        primary.then_with(|| a.node.cmp(&b.node))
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
        nodes_total,
    }
}

// ---------------------------------------------------------------- indices: parse

/// The counters of one index from `_cat/indices`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexRow {
    pub name: String,
    pub indexing: Option<u64>,
    /// Indexing counter of the primary shards only.
    pub pri_indexing: Option<u64>,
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
        rename = "pri.indexing.index_total",
        default,
        deserialize_with = "lenient_u64"
    )]
    pri_indexing: Option<u64>,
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
            pri_indexing: r.pri_indexing,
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
    Name,
    Docs,
    Size,
    /// Data streams only: the number of backing indices.
    Backing,
}

/// A validated request of the busiest indices or data streams.
#[derive(Debug, Clone)]
pub struct IndexRatesParsed {
    sort: RateSort,
    dir: SortDir,
    limit: usize,
    /// Lower-cased: index and data stream names are lower-case in Elasticsearch.
    q: Option<String>,
    /// The words of `q`: every one has to match some column of the row.
    terms: Terms,
}

impl IndexRatesParsed {
    /// The query of the busiest indices.
    pub fn parse(q: &IndexRatesQuery) -> Result<Self, QueryError> {
        Self::parse_for(q, false)
    }

    /// The query of the busiest data streams (`backing` is a sort key too).
    pub fn parse_data_streams(q: &IndexRatesQuery) -> Result<Self, QueryError> {
        Self::parse_for(q, true)
    }

    fn parse_for(q: &IndexRatesQuery, data_streams: bool) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref().map(str::trim) {
            None | Some("") | Some("indexing") => RateSort::Indexing,
            Some("search") => RateSort::Search,
            Some("name") => RateSort::Name,
            Some("docs") => RateSort::Docs,
            Some("size") => RateSort::Size,
            Some("backing") if data_streams => RateSort::Backing,
            Some(other) => {
                return Err(bad(format!(
                    "unknown sort {other:?}: use name, indexing, search, docs, size{}",
                    if data_streams { ", or backing" } else { "" }
                )));
            }
        };
        let dir = parse_dir(q.dir.as_deref(), sort == RateSort::Name)?;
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
            dir,
            limit: limit as usize,
            q: text.map(str::to_lowercase),
            terms: Terms::new(text),
        })
    }

    fn sort_name(&self) -> &'static str {
        match self.sort {
            RateSort::Indexing => "indexing",
            RateSort::Search => "search",
            RateSort::Name => "name",
            RateSort::Docs => "docs",
            RateSort::Size => "size",
            RateSort::Backing => "backing",
        }
    }

    /// Without a name filter only rows that are doing something are listed: the ones with a
    /// rate above zero in the sorted metric, or in either metric when the sort is not a rate.
    fn is_active(&self, indexing: Option<f64>, search: Option<f64>) -> bool {
        let above = |v: Option<f64>| v.is_some_and(|v| v > 0.0);
        match self.sort {
            RateSort::Indexing => above(indexing),
            RateSort::Search => above(search),
            _ => above(indexing) || above(search),
        }
    }

    /// Orders `items` and keeps the first `limit`, see [`order_rows`].
    fn order<T>(
        &self,
        items: &mut Vec<T>,
        num: impl Fn(&T, RateSort) -> Option<f64>,
        name: impl Fn(&T) -> &str,
    ) {
        order_rows(items, self.limit, self.sort, self.dir, num, name);
    }
}

// ---------------------------------------------------------------- indices: difference

/// The rates of one row of the latest sample.
#[derive(Debug, Clone, Copy)]
struct Rated<'a> {
    name: &'a str,
    row: usize,
    indexing: Option<f64>,
    /// Primary shards only.
    pri_indexing: Option<f64>,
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
                pri_indexing: rate(b.pri_indexing, row.pri_indexing),
                search: rate(b.search, row.search),
            },
            // New in the latest sample: no rate.
            None => Rated {
                name: &row.name,
                row: i,
                indexing: None,
                pri_indexing: None,
                search: None,
            },
        });
    }
    Diff {
        window_s: ready.then(|| elapsed as f64 / 1000.0),
        rated,
    }
}

/// Orders `items` by `sort` in `dir` and keeps the first `limit`: a missing value is last in
/// both directions, ties go by name (ascending), so a page never shuffles between refreshes.
fn order_rows<T>(
    items: &mut Vec<T>,
    limit: usize,
    sort: RateSort,
    dir: SortDir,
    num: impl Fn(&T, RateSort) -> Option<f64>,
    name: impl Fn(&T) -> &str,
) {
    let order = |a: &T, b: &T| {
        let primary = if sort == RateSort::Name {
            let o = name(a).cmp(name(b));
            if dir == SortDir::Desc { o.reverse() } else { o }
        } else {
            cmp_opt(num(a, sort), num(b, sort), dir)
        };
        primary.then_with(|| name(a).cmp(name(b)))
    };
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
                Some(_) => {
                    let row = &cur.value.rows[r.row];
                    // The name first; the other columns only for a row it did not satisfy.
                    q.terms.matches_with(&row.name, || {
                        Some(values_lower(&IndexRateRow {
                            index: row.name.clone(),
                            indexing_per_s: r.indexing,
                            search_per_s: r.search,
                            docs: row.docs,
                            size_bytes: row.size,
                        }))
                    })
                }
                // Without a name filter only indices that are doing something are interesting.
                None => q.is_active(r.indexing, r.search),
            })
            .copied()
            .collect();
    }
    let count = len32(matching.len());
    q.order(
        &mut matching,
        |r, sort| match sort {
            RateSort::Indexing => r.indexing,
            RateSort::Search => r.search,
            RateSort::Docs => cur.value.rows[r.row].docs.map(|v| v as f64),
            RateSort::Size => cur.value.rows[r.row].size.map(|v| v as f64),
            RateSort::Name | RateSort::Backing => None,
        },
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

// ---------------------------------------------------------------- indices: table columns

/// The rate columns of the Indices table: per index the documents indexed per second into the
/// primary shards and the search queries per second over all copies, by name. Built from the same
/// counter pair as the busiest list of Rates. A counter that decreased between the samples (a
/// shard was relocated or restarted, the index was deleted and recreated) gives no rate for that
/// step, never a negative one; an index that is new in the latest sample has none either.
#[derive(Debug, Clone)]
pub struct IndexRates {
    /// Epoch milliseconds of the latest sample (part of the version of an answer that uses it).
    pub at_ms: i64,
    /// False until two samples at least a second apart exist: every rate is then unknown.
    pub ready: bool,
    /// Seconds the rates are averaged over.
    pub window_s: Option<f64>,
    cur: std::sync::Arc<Stamped<IndexCounters>>,
    /// `(indexing, search)` per row of `cur`.
    rates: Vec<(Option<f64>, Option<f64>)>,
}

impl IndexRates {
    /// `(indexing per s, search per s)` of the index `name`; `None` for an index the sample does not list.
    pub fn get(&self, name: &str) -> Option<(Option<f64>, Option<f64>)> {
        let at = self
            .cur
            .value
            .rows
            .binary_search_by(|r| r.name.as_str().cmp(name))
            .ok()?;
        self.rates.get(at).copied()
    }

    /// True when the index indexed documents between the samples.
    pub fn is_writing(&self, name: &str) -> bool {
        self.get(name)
            .is_some_and(|(indexing, _)| indexing.is_some_and(|v| v > 0.0))
    }

    /// Rates given directly (tests and fixtures): `(name, indexing, search)`.
    pub fn from_rates(
        at_ms: i64,
        window_s: Option<f64>,
        rows: impl IntoIterator<Item = (String, Option<f64>, Option<f64>)>,
    ) -> Self {
        let mut rows: Vec<(String, Option<f64>, Option<f64>)> = rows.into_iter().collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        let rates = rows.iter().map(|r| (r.1, r.2)).collect();
        let counters = IndexCounters {
            rows: rows
                .into_iter()
                .map(|(name, _, _)| IndexRow {
                    name,
                    indexing: None,
                    pri_indexing: None,
                    search: None,
                    docs: None,
                    size: None,
                })
                .collect(),
            truncated: false,
        };
        Self {
            at_ms,
            ready: window_s.is_some(),
            window_s,
            cur: std::sync::Arc::new(Stamped {
                at_ms,
                value: counters,
            }),
            rates,
        }
    }
}

/// The rates of every index of `cur` against `base`. Pure.
pub fn build_index_table_rates(
    base: Option<&Stamped<IndexCounters>>,
    cur: std::sync::Arc<Stamped<IndexCounters>>,
) -> IndexRates {
    let diff = diff_counters(base, &cur);
    let rates = diff
        .rated
        .iter()
        .map(|r| (r.pri_indexing, r.search))
        .collect();
    IndexRates {
        at_ms: cur.at_ms,
        ready: diff.window_s.is_some(),
        window_s: diff.window_s,
        rates,
        cur,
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

/// Sums of the default-named backing indices of one data stream.
struct StreamSum {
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

/// Groups the rated indices of the latest sample by data stream (default backing index names only).
fn sum_by_stream<'a>(
    diff: &Diff<'a>,
    cur: &'a Stamped<IndexCounters>,
) -> HashMap<&'a str, StreamSum> {
    let mut by_stream: HashMap<&str, StreamSum> = HashMap::new();
    for r in &diff.rated {
        let row = &cur.value.rows[r.row];
        let Some(stream) = data_stream_of(&row.name) else {
            continue;
        };
        let s = by_stream.entry(stream).or_insert(StreamSum {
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
    by_stream
}

/// The indexing and search rate of every data stream, by name: the source of the rate columns of
/// the data stream list and of the chips of its detail. Built from the same counter pair as the
/// busiest list of Rates (5.32).
#[derive(Debug, Clone, Default)]
pub struct StreamRates {
    /// Epoch milliseconds of the latest sample (part of the version of an answer that uses it).
    pub at_ms: i64,
    /// False until two samples at least a second apart exist: every rate is then unknown.
    pub ready: bool,
    pub by_stream: HashMap<String, (Option<f64>, Option<f64>)>,
}

impl StreamRates {
    /// The indexing and search rate of one stream (`None` for a stream with no backing index
    /// of the default name).
    pub fn get(&self, name: &str) -> Option<(Option<f64>, Option<f64>)> {
        self.by_stream.get(name).copied()
    }
}

/// Rates of all data streams. Pure.
pub fn build_stream_rates(
    base: Option<&Stamped<IndexCounters>>,
    cur: &Stamped<IndexCounters>,
) -> StreamRates {
    let diff = diff_counters(base, cur);
    let ready = diff.window_s.is_some();
    let by_stream = sum_by_stream(&diff, cur)
        .into_iter()
        .map(|(name, s)| (name.to_owned(), (s.indexing, s.search)))
        .collect();
    StreamRates {
        at_ms: cur.at_ms,
        ready,
        by_stream,
    }
}

/// The busiest data streams: sums over the backing indices. Pure.
pub fn build_data_stream_rates(
    base: Option<&Stamped<IndexCounters>>,
    cur: &Stamped<IndexCounters>,
    q: &IndexRatesParsed,
) -> DataStreamRatesResponse {
    let diff = diff_counters(base, cur);
    let by_stream = sum_by_stream(&diff, cur);
    let mut rows: Vec<DataStreamRateRow> = Vec::new();
    if diff.window_s.is_some() {
        rows = by_stream
            .into_iter()
            .filter(|(name, s)| match &q.q {
                Some(_) => q.terms.matches_with(name, || {
                    Some(values_lower(&DataStreamRateRow {
                        data_stream: (*name).to_owned(),
                        backing_indices: s.backing,
                        indexing_per_s: s.indexing,
                        search_per_s: s.search,
                        docs: s.docs,
                        size_bytes: s.size,
                    }))
                }),
                None => q.is_active(s.indexing, s.search),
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
    q.order(
        &mut rows,
        |r, sort| match sort {
            RateSort::Indexing => r.indexing_per_s,
            RateSort::Search => r.search_per_s,
            RateSort::Docs => r.docs.map(|v| v as f64),
            RateSort::Size => r.size_bytes.map(|v| v as f64),
            RateSort::Backing => Some(f64::from(r.backing_indices)),
            RateSort::Name => None,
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
        self.rates_ordered(client, auth, cluster, user_key, RatesParsed::default())
            .await
    }

    /// [`Self::rates`] with the node rows filtered and ordered as asked.
    pub async fn rates_ordered(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        q: RatesParsed,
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
        run_build(move || ring.read(|ring| build_rates(&raw, ring, &q))).await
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

    /// The rate columns of the Indices table (the same shared `_cat/indices` call and counter
    /// pair as the busiest list; a failure is the caller's to ignore, the table never depends on it).
    pub async fn index_table_rates(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<IndexRates, EsError> {
        let pair = self.index_pair(client, auth, cluster, user_key).await?;
        run_build(move || build_index_table_rates(pair.base.as_deref(), pair.cur)).await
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

    /// The rate of every data stream by name (the same shared counters as the busiest list).
    pub async fn stream_rates(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<StreamRates, EsError> {
        let pair = self.index_pair(client, auth, cluster, user_key).await?;
        run_build(move || build_stream_rates(pair.base.as_deref(), &pair.cur)).await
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

    fn query(f: impl FnOnce(&mut IndexRatesQuery)) -> Result<IndexRatesParsed, QueryError> {
        let mut q = IndexRatesQuery {
            sort: None,
            dir: None,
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

    // ---- node rows and busiest lists: ordering, filter, validation

    fn node_raw(id: &str, name: &str, index: u64, query: u64) -> NodeRateRaw {
        NodeRateRaw {
            node_id: id.to_owned(),
            node: name.to_owned(),
            index_total: Some(index),
            delete_total: Some(0),
            query_total: Some(query),
            fetch_total: Some(0),
            get_total: Some(0),
        }
    }

    /// Four nodes sampled 10 s apart: indexing/s 1, 4, 4, 0 and search/s 8, 0, 2, 5.
    fn node_fixture() -> (RatesRaw, Ring) {
        let mut ring = Ring::default();
        let mut last = RatesRaw::default();
        for (t, k) in [(0_i64, 1_u64), (10_000, 2)] {
            let raw = RatesRaw {
                taken_at: t,
                nodes: vec![
                    node_raw("a", "Hot-1", 10 * k, 80 * k),
                    node_raw("b", "hot-2", 40 * k, 0),
                    node_raw("c", "warm-1", 40 * k, 20 * k),
                    node_raw("d", "cold-1", 0, 50 * k),
                ],
            };
            ring.push(t, node_sample(&raw));
            last = raw;
        }
        (last, ring)
    }

    fn node_query(sort: Option<&str>, dir: Option<&str>, q: Option<&str>) -> RatesParsed {
        RatesParsed::parse(&RatesQuery {
            sort: sort.map(str::to_owned),
            dir: dir.map(str::to_owned),
            q: q.map(str::to_owned),
        })
        .unwrap()
    }

    fn node_names(q: &RatesParsed) -> Vec<String> {
        let (raw, ring) = node_fixture();
        build_rates(&raw, &ring, q)
            .nodes
            .into_iter()
            .map(|n| n.node)
            .collect()
    }

    #[test]
    fn node_rows_free_text_searches_every_column() {
        // Search per second is 8, 0, 2, 5 for Hot-1, hot-2, warm-1, cold-1.
        assert_eq!(
            node_names(&node_query(Some("name"), None, Some("hot 11.11"))),
            ["Hot-1"]
        );
        assert_eq!(
            node_names(&node_query(Some("name"), None, Some("WARM-1 2"))),
            ["warm-1"]
        );
        assert_eq!(
            node_names(&node_query(Some("name"), None, Some("cold 5"))),
            ["cold-1"]
        );
        assert!(node_names(&node_query(None, None, Some("cold 8"))).is_empty());
        assert_eq!(
            node_names(&node_query(Some("name"), None, Some("hot-*"))),
            ["Hot-1", "hot-2"]
        );
    }

    #[test]
    fn node_rows_sort_by_every_key_with_name_ties() {
        // Default: indexing descending, ties by name.
        assert_eq!(
            node_names(&RatesParsed::default()),
            ["hot-2", "warm-1", "Hot-1", "cold-1"]
        );
        assert_eq!(
            node_names(&node_query(Some("indexing"), Some("asc"), None)),
            ["cold-1", "Hot-1", "hot-2", "warm-1"]
        );
        // Names ascend by default, in plain byte order.
        assert_eq!(
            node_names(&node_query(Some("name"), None, None)),
            ["Hot-1", "cold-1", "hot-2", "warm-1"]
        );
        assert_eq!(
            node_names(&node_query(Some("name"), Some("desc"), None)),
            ["warm-1", "hot-2", "cold-1", "Hot-1"]
        );
        assert_eq!(
            node_names(&node_query(Some("search"), None, None)),
            ["Hot-1", "cold-1", "warm-1", "hot-2"]
        );
        assert_eq!(
            node_names(&node_query(Some("share"), Some("asc"), None)),
            ["cold-1", "Hot-1", "hot-2", "warm-1"]
        );
        assert_eq!(
            node_names(&node_query(Some("deviation"), None, None)),
            ["hot-2", "warm-1", "Hot-1", "cold-1"]
        );
    }

    #[test]
    fn node_filter_is_substring_or_glob_and_keeps_totals() {
        assert_eq!(
            node_names(&node_query(None, None, Some("HOT"))),
            ["hot-2", "Hot-1"]
        );
        assert_eq!(
            node_names(&node_query(None, None, Some("*-1"))),
            ["warm-1", "Hot-1", "cold-1"]
        );
        assert_eq!(
            node_names(&node_query(None, None, Some("warm*"))),
            ["warm-1"]
        );
        assert!(node_names(&node_query(None, None, Some("nope"))).is_empty());
        let (raw, ring) = node_fixture();
        let all = build_rates(&raw, &ring, &RatesParsed::default());
        let some = build_rates(&raw, &ring, &node_query(None, None, Some("warm")));
        assert_eq!(some.nodes.len(), 1);
        assert_eq!(some.nodes_total, 4);
        assert_eq!(some.totals.indexing_per_s, all.totals.indexing_per_s);
    }

    #[test]
    fn node_query_validation() {
        let bad_query = |sort: Option<&str>, dir: Option<&str>| {
            RatesParsed::parse(&RatesQuery {
                sort: sort.map(str::to_owned),
                dir: dir.map(str::to_owned),
                q: None,
            })
            .is_err()
        };
        assert!(bad_query(Some("nope"), None));
        assert!(bad_query(None, Some("sideways")));
        assert!(!bad_query(Some("share"), Some("DESC")));
        assert!(
            RatesParsed::parse(&RatesQuery {
                q: Some("a".repeat(256)),
                ..RatesQuery::default()
            })
            .is_err()
        );
    }

    fn counters(rows: &[(&str, u64, u64, u64, u64)]) -> IndexCounters {
        IndexCounters {
            rows: rows
                .iter()
                .map(|(n, i, s, d, z)| IndexRow {
                    name: (*n).to_owned(),
                    indexing: Some(*i),
                    pri_indexing: Some(*i),
                    search: Some(*s),
                    docs: Some(*d),
                    size: Some(*z),
                })
                .collect(),
            truncated: false,
        }
    }

    /// Ten seconds apart: b indexes 5/s, c indexes 5/s and searches 1/s, a searches 3/s, d is idle.
    fn index_fixture() -> (Stamped<IndexCounters>, Stamped<IndexCounters>) {
        let base = Stamped {
            at_ms: 0,
            value: counters(&[
                ("a", 0, 0, 10, 100),
                ("b", 0, 0, 20, 50),
                ("c", 0, 0, 5, 900),
                ("d", 0, 0, 7, 10),
            ]),
        };
        let cur = Stamped {
            at_ms: 10_000,
            value: counters(&[
                ("a", 0, 30, 10, 100),
                ("b", 50, 0, 20, 50),
                ("c", 50, 10, 5, 900),
                ("d", 0, 0, 7, 10),
            ]),
        };
        (base, cur)
    }

    fn index_rows(sort: &str, dir: Option<&str>, limit: Option<u32>) -> Vec<String> {
        let (base, cur) = index_fixture();
        let parsed = IndexRatesParsed::parse(&IndexRatesQuery {
            sort: Some(sort.to_owned()),
            dir: dir.map(str::to_owned),
            limit,
            q: None,
        })
        .unwrap();
        build_index_rates(Some(&base), &cur, &parsed)
            .rows
            .into_iter()
            .map(|r| r.index)
            .collect()
    }

    #[test]
    fn busiest_indices_sort_by_every_column() {
        // The listed rows are the ones with a rate in the sorted metric (either metric for a
        // column that is not a rate); ties go by name.
        assert_eq!(index_rows("indexing", None, None), ["b", "c"]);
        assert_eq!(index_rows("indexing", Some("asc"), None), ["b", "c"]);
        assert_eq!(index_rows("search", None, None), ["a", "c"]);
        assert_eq!(index_rows("search", Some("asc"), None), ["c", "a"]);
        assert_eq!(index_rows("name", None, None), ["a", "b", "c"]);
        assert_eq!(index_rows("name", Some("desc"), None), ["c", "b", "a"]);
        assert_eq!(index_rows("docs", None, None), ["b", "a", "c"]);
        assert_eq!(index_rows("docs", Some("asc"), None), ["c", "a", "b"]);
        assert_eq!(index_rows("size", None, None), ["c", "a", "b"]);
        // The cap keeps the best rows of the chosen order.
        assert_eq!(index_rows("size", None, Some(2)), ["c", "a"]);
        assert_eq!(index_rows("size", Some("asc"), Some(1)), ["b"]);
    }

    #[test]
    fn busiest_indices_free_text_searches_every_column() {
        let (base, cur) = index_fixture();
        let run = |text: &str| -> Vec<String> {
            let parsed = IndexRatesParsed::parse(&IndexRatesQuery {
                sort: Some("name".to_owned()),
                q: Some(text.to_owned()),
                ..IndexRatesQuery::default()
            })
            .unwrap();
            build_index_rates(Some(&base), &cur, &parsed)
                .rows
                .into_iter()
                .map(|r| r.index)
                .collect()
        };
        // The name, and the figures of the row: documents, size, and the rates.
        assert_eq!(run("c"), ["c"]);
        assert_eq!(run("900"), ["c"]);
        assert_eq!(run("a 3"), ["a"]);
        assert_eq!(run("b 5 20"), ["b"]);
        assert!(run("c 3").is_empty());
        assert!(run("zzz").is_empty());
    }

    #[test]
    fn busiest_query_validation() {
        let parse = |sort: &str, dir: Option<&str>, streams: bool| {
            let q = IndexRatesQuery {
                sort: Some(sort.to_owned()),
                dir: dir.map(str::to_owned),
                ..IndexRatesQuery::default()
            };
            if streams {
                IndexRatesParsed::parse_data_streams(&q)
            } else {
                IndexRatesParsed::parse(&q)
            }
        };
        assert!(parse("backing", None, false).is_err());
        assert!(parse("backing", None, true).is_ok());
        assert!(parse("name", Some("up"), false).is_err());
        assert!(parse("shards", None, true).is_err());
        assert_eq!(parse("name", None, false).unwrap().dir, SortDir::Asc);
        assert_eq!(parse("docs", None, false).unwrap().dir, SortDir::Desc);
    }

    #[test]
    fn busiest_data_streams_sort_by_backing_indices() {
        let base = Stamped {
            at_ms: 0,
            value: counters(&[
                (".ds-big-2024.05.01-000001", 0, 0, 1, 1),
                (".ds-big-2024.05.02-000002", 0, 0, 1, 1),
                (".ds-big-2024.05.03-000003", 0, 0, 1, 1),
                (".ds-small-2024.05.01-000001", 0, 0, 1, 1),
            ]),
        };
        let cur = Stamped {
            at_ms: 10_000,
            value: counters(&[
                (".ds-big-2024.05.01-000001", 10, 0, 100, 5),
                (".ds-big-2024.05.02-000002", 10, 0, 100, 5),
                (".ds-big-2024.05.03-000003", 10, 0, 100, 5),
                (".ds-small-2024.05.01-000001", 90, 0, 500, 1),
            ]),
        };
        let names = |sort: &str, dir: &str| -> Vec<String> {
            let parsed = IndexRatesParsed::parse_data_streams(&IndexRatesQuery {
                sort: Some(sort.to_owned()),
                dir: Some(dir.to_owned()),
                ..IndexRatesQuery::default()
            })
            .unwrap();
            build_data_stream_rates(Some(&base), &cur, &parsed)
                .rows
                .into_iter()
                .map(|r| r.data_stream)
                .collect()
        };
        assert_eq!(names("backing", "desc"), ["big", "small"]);
        assert_eq!(names("backing", "asc"), ["small", "big"]);
        assert_eq!(names("indexing", "desc"), ["small", "big"]);
        assert_eq!(names("docs", "desc"), ["small", "big"]);
        assert_eq!(names("size", "desc"), ["big", "small"]);
        assert_eq!(names("name", "desc"), ["small", "big"]);
    }

    #[test]
    fn stream_rates_sum_default_named_backing_indices_only() {
        let base = Stamped {
            at_ms: 0,
            value: counters(&[
                (".ds-big-2024.05.01-000001", 0, 0, 1, 1),
                (".ds-big-2024.05.02-000002", 0, 0, 1, 1),
                ("restored-big-copy", 0, 0, 1, 1),
            ]),
        };
        let cur = Stamped {
            at_ms: 10_000,
            value: counters(&[
                (".ds-big-2024.05.01-000001", 10, 20, 1, 1),
                (".ds-big-2024.05.02-000002", 30, 0, 1, 1),
                ("restored-big-copy", 500, 500, 1, 1),
            ]),
        };
        let r = build_stream_rates(Some(&base), &cur);
        assert!(r.ready);
        assert_eq!(r.at_ms, 10_000);
        assert_eq!(r.get("big"), Some((Some(4.0), Some(2.0))));
        // The renamed index is not attributed to any stream.
        assert_eq!(r.by_stream.len(), 1);
        assert_eq!(r.get("missing"), None);
        // One sample only: the stream is known, its rates are not.
        let first = build_stream_rates(None, &cur);
        assert!(!first.ready);
        assert_eq!(first.get("big"), Some((None, None)));
    }

    /// Captured-style `_cat/indices` answer: numbers are strings, a closed index has nulls.
    const CAT_BODY: &str = r#"[
        {"index":"logs-a","indexing.index_total":"2000","pri.indexing.index_total":"1000","search.query_total":"90","docs.count":"10","store.size":"512"},
        {"index":"closed-1","indexing.index_total":null,"pri.indexing.index_total":null,"search.query_total":null,"docs.count":null,"store.size":null}
    ]"#;

    #[test]
    fn cat_counters_keep_primary_and_total_separately() {
        let parsed = parse_index_counters(CAT_BODY.as_bytes()).expect("parse");
        let rows = &parsed.value.rows;
        let logs = rows.iter().find(|r| r.name == "logs-a").expect("row");
        assert_eq!(logs.indexing, Some(2000));
        assert_eq!(logs.pri_indexing, Some(1000));
        assert_eq!(logs.search, Some(90));
        let closed = rows.iter().find(|r| r.name == "closed-1").expect("row");
        assert_eq!(
            (closed.indexing, closed.pri_indexing, closed.search),
            (None, None, None)
        );
        assert!(CAT_COLUMNS.contains("pri.indexing.index_total"));
    }

    /// Primary counters of `a` (steady 5/s), `b` (reset), `c` (new), `d` (closed).
    fn table_pair() -> (
        Stamped<IndexCounters>,
        std::sync::Arc<Stamped<IndexCounters>>,
    ) {
        let row = |n: &str, total: Option<u64>, pri: Option<u64>, q: Option<u64>| IndexRow {
            name: n.to_owned(),
            indexing: total,
            pri_indexing: pri,
            search: q,
            docs: None,
            size: None,
        };
        let base = Stamped {
            at_ms: 0,
            value: IndexCounters {
                rows: vec![
                    row("a", Some(200), Some(100), Some(0)),
                    row("b", Some(9_000), Some(5_000), Some(50)),
                    row("d", None, None, None),
                ],
                truncated: false,
            },
        };
        let cur = std::sync::Arc::new(Stamped {
            at_ms: 10_000,
            value: IndexCounters {
                rows: vec![
                    row("a", Some(400), Some(150), Some(30)),
                    // The shard moved: the counter started over.
                    row("b", Some(80), Some(40), Some(10)),
                    row("c", Some(10), Some(10), Some(10)),
                    row("d", None, None, None),
                ],
                truncated: false,
            },
        });
        (base, cur)
    }

    #[test]
    fn table_rates_use_primaries_and_survive_resets() {
        let (base, cur) = table_pair();
        let r = build_index_table_rates(Some(&base), cur);
        assert!(r.ready);
        assert_eq!(r.at_ms, 10_000);
        assert_eq!(r.window_s, Some(10.0));
        // Primaries 100 -> 150 in 10 s is 5/s (the all-copies counter would say 20/s); queries 3/s.
        assert_eq!(r.get("a"), Some((Some(5.0), Some(3.0))));
        // A decrease is a reset: no rate for that step, never a negative or a huge one.
        assert_eq!(r.get("b"), Some((None, None)));
        // New in the latest sample, closed, and unknown indices have no rate.
        assert_eq!(r.get("c"), Some((None, None)));
        assert_eq!(r.get("d"), Some((None, None)));
        assert_eq!(r.get("missing"), None);
        assert!(r.is_writing("a"));
        assert!(!r.is_writing("b"));
        assert!(!r.is_writing("missing"));
    }

    #[test]
    fn table_rates_are_not_ready_with_one_sample_or_a_short_span() {
        let (base, cur) = table_pair();
        let one = build_index_table_rates(None, std::sync::Arc::clone(&cur));
        assert!(!one.ready);
        assert_eq!(one.window_s, None);
        assert_eq!(one.get("a"), Some((None, None)));
        let close = Stamped {
            at_ms: 9_500,
            ..base
        };
        let short = build_index_table_rates(Some(&close), cur);
        assert!(!short.ready);
        assert_eq!(short.get("a"), Some((None, None)));
    }

    #[test]
    fn from_rates_looks_up_by_name() {
        let r = IndexRates::from_rates(
            5,
            Some(10.0),
            [
                ("z".to_owned(), Some(1.0), None),
                ("m".to_owned(), None, Some(2.0)),
            ],
        );
        assert!(r.ready);
        assert_eq!(r.get("z"), Some((Some(1.0), None)));
        assert_eq!(r.get("m"), Some((None, Some(2.0))));
        assert_eq!(r.get("q"), None);
    }
}
