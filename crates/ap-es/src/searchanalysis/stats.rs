//! Search counters per index (`_cat/indices` with the search columns only) and per node
//! (`_nodes/stats/indices/search,query_cache,request_cache,fielddata`). Both are totals since
//! the shards or nodes started, so the averages are lifetime averages. Only the top rows of the
//! requested sort ever leave the server.

use std::collections::HashMap;

use ap_api::{SearchIndexRow, SearchIndexStatsQuery, SearchNodeRow};
use serde::Deserialize;

use crate::error::EsError;
use crate::opsinsight::{bad, json_err, len32};
use crate::query::QueryError;
use crate::rates::lenient_u64;

/// Indices kept from one `_cat/indices` call.
pub const MAX_INDEX_ROWS: usize = 100_000;
const MAX_NODE_ROWS: usize = 500;
const MAX_QUERY_BYTES: usize = 255;

pub const INDEX_PATH: &str = "/_cat/indices?format=json&bytes=b&time=ms&expand_wildcards=all&h=index,search.query_total,search.query_time,search.fetch_total,search.fetch_time,search.scroll_total,search.scroll_time,search.open_contexts";
pub const NODE_PATH: &str = "/_nodes/stats/indices/search,query_cache,request_cache,fielddata?filter_path=nodes.*.name,nodes.*.indices.search.open_contexts,nodes.*.indices.search.query_total,nodes.*.indices.search.query_time_in_millis,nodes.*.indices.query_cache,nodes.*.indices.request_cache,nodes.*.indices.fielddata";

// ---------------------------------------------------------------- indices

#[derive(Debug, Clone, Default)]
pub struct IndexSearchRaw {
    pub taken_at: i64,
    pub truncated: bool,
    pub rows: Vec<SearchIndexRow>,
}

#[derive(Deserialize)]
struct CatRow {
    index: String,
    #[serde(
        rename = "search.query_total",
        default,
        deserialize_with = "lenient_u64"
    )]
    query_total: Option<u64>,
    #[serde(
        rename = "search.query_time",
        default,
        deserialize_with = "lenient_u64"
    )]
    query_time: Option<u64>,
    #[serde(
        rename = "search.fetch_total",
        default,
        deserialize_with = "lenient_u64"
    )]
    fetch_total: Option<u64>,
    #[serde(
        rename = "search.fetch_time",
        default,
        deserialize_with = "lenient_u64"
    )]
    fetch_time: Option<u64>,
    #[serde(
        rename = "search.scroll_total",
        default,
        deserialize_with = "lenient_u64"
    )]
    scroll_total: Option<u64>,
    #[serde(
        rename = "search.scroll_time",
        default,
        deserialize_with = "lenient_u64"
    )]
    scroll_time: Option<u64>,
    #[serde(
        rename = "search.open_contexts",
        default,
        deserialize_with = "lenient_u64"
    )]
    open_contexts: Option<u64>,
}

/// Average in ms; None without events (no division by zero).
pub fn average_ms(total_ms: u64, events: u64) -> Option<f64> {
    (events > 0).then(|| total_ms as f64 / events as f64)
}

pub fn parse_index_search(body: &[u8]) -> Result<IndexSearchRaw, EsError> {
    let parsed: Vec<CatRow> =
        serde_json::from_slice(body).map_err(|e| json_err("the index search counters", e))?;
    let truncated = parsed.len() > MAX_INDEX_ROWS;
    let rows = parsed
        .into_iter()
        .take(MAX_INDEX_ROWS)
        .map(|r| {
            let queries = r.query_total.unwrap_or(0);
            let query_ms = r.query_time.unwrap_or(0);
            let fetches = r.fetch_total.unwrap_or(0);
            let fetch_ms = r.fetch_time.unwrap_or(0);
            SearchIndexRow {
                index: r.index,
                queries,
                avg_query_ms: average_ms(query_ms, queries),
                query_ms,
                fetches,
                fetch_ms,
                avg_fetch_ms: average_ms(fetch_ms, fetches),
                scrolls: r.scroll_total.unwrap_or(0),
                scroll_ms: r.scroll_time.unwrap_or(0),
                open_contexts: r.open_contexts.unwrap_or(0),
            }
        })
        .collect();
    Ok(IndexSearchRaw {
        taken_at: crate::snapshot::now_ms(),
        truncated,
        rows,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexSort {
    AvgMs,
    Index,
    Queries,
    QueryMs,
    Fetches,
    FetchMs,
    Scrolls,
    OpenContexts,
}

/// A validated request of the index list.
#[derive(Debug, Clone)]
pub struct IndexStatsParsed {
    pub sort: IndexSort,
    pub desc: bool,
    pub limit: usize,
    /// Lower-cased.
    pub q: String,
    /// The words of `q`: every one has to match some column of the row.
    pub terms: crate::search::Terms,
}

impl IndexStatsParsed {
    pub fn parse(q: &SearchIndexStatsQuery) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref() {
            None | Some("") | Some("avg_ms") => IndexSort::AvgMs,
            Some("index") => IndexSort::Index,
            Some("queries") => IndexSort::Queries,
            Some("query_ms") => IndexSort::QueryMs,
            Some("fetches") => IndexSort::Fetches,
            Some("fetch_ms") => IndexSort::FetchMs,
            Some("scrolls") => IndexSort::Scrolls,
            Some("open_contexts") => IndexSort::OpenContexts,
            Some(other) => {
                return Err(bad(format!(
                    "unknown sort {other:?}: use avg_ms, index, queries, query_ms, fetches, fetch_ms, scrolls, or open_contexts"
                )));
            }
        };
        let desc = match q.dir.as_deref().map(str::trim) {
            None | Some("") => sort != IndexSort::Index,
            Some("asc") => false,
            Some("desc") => true,
            Some(other) => return Err(bad(format!("unknown dir {other:?}: use asc or desc"))),
        };
        let text = q.q.as_deref().unwrap_or("").trim();
        if text.len() > MAX_QUERY_BYTES {
            return Err(bad("q is too long"));
        }
        Ok(Self {
            sort,
            desc,
            limit: super::shapes::parse_limit(q.limit)?,
            q: text.to_lowercase(),
            terms: crate::search::Terms::new(Some(text)),
        })
    }
}

/// The top rows of the requested sort among the indices matching the name filter, and how many
/// matched.
pub fn top_indices(raw: &IndexSearchRaw, p: &IndexStatsParsed) -> (Vec<SearchIndexRow>, u32) {
    let mut rows: Vec<&SearchIndexRow> = raw
        .rows
        .iter()
        .filter(|r| {
            p.terms.is_any()
                // The name first; every column of the row for a word the name does not contain.
                || p.terms.matches_with(&r.index.to_lowercase(), || {
                    Some(crate::search::values_lower(*r))
                })
        })
        .collect();
    let matching = len32(rows.len());
    // `None` is an index with no value yet (no queries, so no average): last in both directions.
    let key = |r: &SearchIndexRow| -> Option<f64> {
        match p.sort {
            IndexSort::AvgMs => r.avg_query_ms,
            IndexSort::Index => None,
            IndexSort::Queries => Some(r.queries as f64),
            IndexSort::QueryMs => Some(r.query_ms as f64),
            IndexSort::Fetches => Some(r.fetches as f64),
            IndexSort::FetchMs => Some(r.fetch_ms as f64),
            IndexSort::Scrolls => Some(r.scrolls as f64),
            IndexSort::OpenContexts => Some(r.open_contexts as f64),
        }
    };
    rows.sort_by(|a, b| {
        use std::cmp::Ordering;
        let primary = if p.sort == IndexSort::Index {
            let o = a.index.cmp(&b.index);
            if p.desc { o.reverse() } else { o }
        } else {
            match (key(a), key(b)) {
                (Some(x), Some(y)) => {
                    let o = x.total_cmp(&y);
                    if p.desc { o.reverse() } else { o }
                }
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
        };
        primary
            .then_with(|| b.queries.cmp(&a.queries))
            .then_with(|| a.index.cmp(&b.index))
    });
    (rows.into_iter().take(p.limit).cloned().collect(), matching)
}

// ---------------------------------------------------------------- nodes

#[derive(Deserialize, Default)]
struct Search {
    #[serde(default)]
    open_contexts: u64,
    #[serde(default)]
    query_total: u64,
    #[serde(default)]
    query_time_in_millis: u64,
}

#[derive(Deserialize, Default)]
struct Cache {
    #[serde(default)]
    memory_size_in_bytes: u64,
    #[serde(default)]
    hit_count: u64,
    #[serde(default)]
    miss_count: u64,
    #[serde(default)]
    evictions: u64,
}

#[derive(Deserialize, Default)]
struct Fielddata {
    #[serde(default)]
    memory_size_in_bytes: u64,
    #[serde(default)]
    evictions: u64,
}

#[derive(Deserialize, Default)]
struct NodeIndices {
    #[serde(default)]
    search: Search,
    #[serde(default)]
    query_cache: Cache,
    #[serde(default)]
    request_cache: Cache,
    #[serde(default)]
    fielddata: Fielddata,
}

#[derive(Deserialize)]
struct NodeEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    indices: NodeIndices,
}

#[derive(Deserialize)]
struct NodesBody {
    #[serde(default)]
    nodes: HashMap<String, NodeEntry>,
}

/// Hits as a percentage of hits and misses; None with neither.
pub fn hit_percent(hits: u64, misses: u64) -> Option<f64> {
    let total = hits.saturating_add(misses);
    (total > 0).then(|| hits as f64 * 100.0 / total as f64)
}

#[derive(Debug, Clone, Default)]
pub struct NodeSearchRaw {
    pub rows: Vec<SearchNodeRow>,
}

pub fn parse_node_search(body: &[u8]) -> Result<NodeSearchRaw, EsError> {
    let parsed: NodesBody =
        serde_json::from_slice(body).map_err(|e| json_err("the node search statistics", e))?;
    let mut rows: Vec<SearchNodeRow> = parsed
        .nodes
        .into_iter()
        .map(|(id, n)| {
            let i = n.indices;
            SearchNodeRow {
                node: if n.name.is_empty() { id } else { n.name },
                queries: i.search.query_total,
                avg_query_ms: average_ms(i.search.query_time_in_millis, i.search.query_total),
                open_contexts: i.search.open_contexts,
                query_cache_hits: i.query_cache.hit_count,
                query_cache_misses: i.query_cache.miss_count,
                query_cache_evictions: i.query_cache.evictions,
                query_cache_bytes: i.query_cache.memory_size_in_bytes,
                query_cache_hit_percent: hit_percent(
                    i.query_cache.hit_count,
                    i.query_cache.miss_count,
                ),
                request_cache_hits: i.request_cache.hit_count,
                request_cache_misses: i.request_cache.miss_count,
                request_cache_evictions: i.request_cache.evictions,
                request_cache_bytes: i.request_cache.memory_size_in_bytes,
                request_cache_hit_percent: hit_percent(
                    i.request_cache.hit_count,
                    i.request_cache.miss_count,
                ),
                fielddata_bytes: i.fielddata.memory_size_in_bytes,
                fielddata_evictions: i.fielddata.evictions,
            }
        })
        .collect();
    rows.sort_by(|a, b| a.node.cmp(&b.node));
    rows.truncate(MAX_NODE_ROWS);
    Ok(NodeSearchRaw { rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(index: &str, queries: u64, query_ms: u64, open: u64) -> SearchIndexRow {
        SearchIndexRow {
            index: index.to_owned(),
            queries,
            avg_query_ms: average_ms(query_ms, queries),
            query_ms,
            fetches: queries,
            fetch_ms: query_ms / 2,
            avg_fetch_ms: None,
            scrolls: open,
            scroll_ms: 0,
            open_contexts: open,
        }
    }

    fn order(sort: &str, dir: Option<&str>) -> Vec<String> {
        let raw = IndexSearchRaw {
            taken_at: 0,
            truncated: false,
            rows: vec![row("b", 10, 100, 3), row("a", 0, 0, 0), row("c", 40, 80, 1)],
        };
        let p = IndexStatsParsed::parse(&SearchIndexStatsQuery {
            sort: Some(sort.to_owned()),
            dir: dir.map(str::to_owned),
            ..SearchIndexStatsQuery::default()
        })
        .unwrap();
        top_indices(&raw, &p)
            .0
            .into_iter()
            .map(|r| r.index)
            .collect()
    }

    #[test]
    fn indices_sort_by_every_column_in_both_directions() {
        // avg: c 2 ms, b 10 ms, a has no queries (no average): last in both directions.
        assert_eq!(order("avg_ms", None), ["b", "c", "a"]);
        assert_eq!(order("avg_ms", Some("asc")), ["c", "b", "a"]);
        assert_eq!(order("index", None), ["a", "b", "c"]);
        assert_eq!(order("index", Some("desc")), ["c", "b", "a"]);
        assert_eq!(order("queries", None), ["c", "b", "a"]);
        assert_eq!(order("queries", Some("asc")), ["a", "b", "c"]);
        assert_eq!(order("query_ms", None), ["b", "c", "a"]);
        assert_eq!(order("fetches", None), ["c", "b", "a"]);
        assert_eq!(order("fetch_ms", Some("asc")), ["a", "c", "b"]);
        assert_eq!(order("scrolls", None), ["b", "c", "a"]);
        assert_eq!(order("open_contexts", None), ["b", "c", "a"]);
    }

    #[test]
    fn free_text_searches_every_column() {
        let raw = IndexSearchRaw {
            taken_at: 0,
            truncated: false,
            rows: vec![row("b", 10, 100, 3), row("a", 0, 0, 0), row("c", 40, 80, 1)],
        };
        let run = |text: &str| -> Vec<String> {
            let p = IndexStatsParsed::parse(&SearchIndexStatsQuery {
                sort: Some("index".to_owned()),
                q: Some(text.to_owned()),
                ..SearchIndexStatsQuery::default()
            })
            .unwrap();
            let (rows, matching) = top_indices(&raw, &p);
            assert_eq!(matching as usize, rows.len());
            rows.into_iter().map(|r| r.index).collect()
        };
        // The name, and the counters of the row (queries 10 / 0 / 40, average 10 ms / 2 ms).
        assert_eq!(run("B"), ["b"]);
        assert_eq!(run("40"), ["c"]);
        assert_eq!(run("c 2"), ["c"]);
        assert_eq!(run("a 0"), ["a"]);
        assert!(run("b 40").is_empty());
        assert!(run("zzz").is_empty());
        assert_eq!(run("").len(), 3);
    }

    #[test]
    fn sort_and_dir_are_validated() {
        let parse = |sort: &str, dir: &str| {
            IndexStatsParsed::parse(&SearchIndexStatsQuery {
                sort: Some(sort.to_owned()),
                dir: Some(dir.to_owned()),
                ..SearchIndexStatsQuery::default()
            })
        };
        assert!(parse("nope", "asc").is_err());
        assert!(parse("index", "up").is_err());
        assert!(parse("scrolls", "desc").is_ok());
    }
}
