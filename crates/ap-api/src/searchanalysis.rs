//! Types of the "Search analysis" screen: `GET /api/c/{c}/searchanalysis/shapes` (sampled running
//! searches grouped by normalized query shape), `GET .../searchanalysis/indices` (per-index and
//! per-node search counters), and `POST .../searchanalysis/profile` (the query inspector).
//! Types only, no logic.
//!
//! Only codes and numbers are returned; the wording of findings and caveats lives in the
//! frontend. Query text is always masked (literal values stripped) except in the inspector's own
//! echo of what the caller pasted, which is never returned.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::FindingSeverity;

/// One finding of the static anti-pattern check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "QueryFinding.ts")]
pub struct QueryFinding {
    /// For example `leading_wildcard`, `deep_pagination`, `big_terms_list`.
    pub code: String,
    pub severity: FindingSeverity,
    /// Where in the query body (`query.bool.must[0].wildcard`), when it has a place.
    pub path: Option<String>,
    /// The number behind the finding (a size, a count), when there is one.
    pub value: Option<f64>,
    /// The threshold that was crossed, when there is one.
    pub limit: Option<f64>,
}

/// Query string of `GET /api/c/{c}/searchanalysis/shapes`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SearchShapesQuery.ts")]
pub struct SearchShapesQuery {
    /// `count` (default), `total_ms`, or `max_ms`.
    pub sort: Option<String>,
    /// Defaults to 25, at most 100.
    pub limit: Option<u32>,
}

/// One normalized query shape and what was seen of it.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SearchShape.ts")]
pub struct SearchShape {
    /// Short stable hash of the normalized shape.
    pub id: String,
    /// Distinct running searches seen with this shape.
    #[ts(type = "number")]
    pub count: u64,
    /// Summed running time seen, in ms (a search seen again adds only the time since).
    #[ts(type = "number")]
    pub total_ms: u64,
    #[ts(type = "number")]
    pub max_ms: u64,
    /// Indices searched, most often first (at most 5).
    pub indices: Vec<String>,
    pub indices_total: u32,
    /// Node names the searches were coordinated on, most often first (at most 5).
    pub nodes: Vec<String>,
    /// `X-Opaque-Id` values of the callers, most often first (at most 3).
    pub clients: Vec<String>,
    #[ts(type = "number")]
    pub first_seen: i64,
    #[ts(type = "number")]
    pub last_seen: i64,
    /// The masked query: keys and field names kept, every literal value replaced by `"?"`.
    pub example: String,
    /// The request source was cut short (the shape is built from the part that was visible).
    pub truncated: bool,
    pub findings: Vec<QueryFinding>,
}

/// `GET /api/c/{c}/searchanalysis/shapes`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SearchShapesResponse.ts")]
pub struct SearchShapesResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Samples taken for this user and cluster since the shapes were last dropped.
    pub sample_count: u32,
    /// Seconds between the first and the latest sample.
    pub span_s: f64,
    /// Searches running at the latest sample.
    pub searches_in_last_sample: u32,
    /// Of those, searches whose request source was not available.
    pub without_source: u32,
    /// Shapes kept (before `limit`).
    pub total_shapes: u32,
    /// Always has `only_running_searches`; also `truncated_sources`, `no_source`, `tasks_truncated`,
    /// `few_samples`.
    pub caveats: Vec<String>,
    pub shapes: Vec<SearchShape>,
}

/// Query string of `GET /api/c/{c}/searchanalysis/indices`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SearchIndexStatsQuery.ts")]
pub struct SearchIndexStatsQuery {
    /// `avg_ms` (default), `index`, `queries`, `query_ms`, `fetches`, `fetch_ms`, `scrolls`, or
    /// `open_contexts`.
    pub sort: Option<String>,
    /// `asc` or `desc`; defaults to ascending for `index` and descending for the numbers. An
    /// index without a value (no queries yet) is last in both directions, ties go by name.
    pub dir: Option<String>,
    /// Defaults to 25, at most 100.
    pub limit: Option<u32>,
    /// Case-insensitive part of the index name.
    pub q: Option<String>,
}

/// Search counters of one index (totals since the shards started).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SearchIndexRow.ts")]
pub struct SearchIndexRow {
    pub index: String,
    #[ts(type = "number")]
    pub queries: u64,
    /// Total query time divided by queries; null with no queries.
    pub avg_query_ms: Option<f64>,
    #[ts(type = "number")]
    pub query_ms: u64,
    #[ts(type = "number")]
    pub fetches: u64,
    #[ts(type = "number")]
    pub fetch_ms: u64,
    pub avg_fetch_ms: Option<f64>,
    #[ts(type = "number")]
    pub scrolls: u64,
    #[ts(type = "number")]
    pub scroll_ms: u64,
    #[ts(type = "number")]
    pub open_contexts: u64,
}

/// Search related counters and caches of one node.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SearchNodeRow.ts")]
pub struct SearchNodeRow {
    pub node: String,
    #[ts(type = "number")]
    pub queries: u64,
    pub avg_query_ms: Option<f64>,
    #[ts(type = "number")]
    pub open_contexts: u64,
    #[ts(type = "number")]
    pub query_cache_hits: u64,
    #[ts(type = "number")]
    pub query_cache_misses: u64,
    #[ts(type = "number")]
    pub query_cache_evictions: u64,
    #[ts(type = "number")]
    pub query_cache_bytes: u64,
    pub query_cache_hit_percent: Option<f64>,
    #[ts(type = "number")]
    pub request_cache_hits: u64,
    #[ts(type = "number")]
    pub request_cache_misses: u64,
    #[ts(type = "number")]
    pub request_cache_evictions: u64,
    #[ts(type = "number")]
    pub request_cache_bytes: u64,
    pub request_cache_hit_percent: Option<f64>,
    #[ts(type = "number")]
    pub fielddata_bytes: u64,
    #[ts(type = "number")]
    pub fielddata_evictions: u64,
}

/// `GET /api/c/{c}/searchanalysis/indices`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SearchIndexStatsResponse.ts")]
pub struct SearchIndexStatsResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Indices with a name matching the filter.
    pub matching: u32,
    /// The cluster has more indices than the server keeps counters for.
    pub truncated: bool,
    pub rows: Vec<SearchIndexRow>,
    /// Null when the node statistics could not be read (the reason is in `nodes_error`).
    pub nodes: Option<Vec<SearchNodeRow>>,
    pub nodes_error: Option<String>,
}

/// Body of `POST /api/c/{c}/searchanalysis/profile`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ProfileRequest.ts")]
pub struct ProfileRequest {
    /// Comma-separated index names or patterns (`logs-*`).
    pub indices: String,
    /// The search body: only read-search keys are accepted.
    #[ts(type = "Record<string, unknown>")]
    pub query: serde_json::Value,
}

/// One node of a profiled query, aggregation, or fetch tree.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ProfileNode.ts")]
pub struct ProfileNode {
    /// The Lucene query class or aggregation type.
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub kind: String,
    /// Trimmed.
    pub description: String,
    #[ts(type = "number")]
    pub time_ns: u64,
    /// The largest breakdown timings (without the `_count` items), name and ns.
    pub breakdown: Vec<ProfileTiming>,
    pub children: Vec<ProfileNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ProfileTiming.ts")]
pub struct ProfileTiming {
    pub name: String,
    #[ts(type = "number")]
    pub ns: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ProfileCollector.ts")]
pub struct ProfileCollector {
    pub name: String,
    pub reason: String,
    #[ts(type = "number")]
    pub time_ns: u64,
}

/// The profile of one shard.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ProfileShard.ts")]
pub struct ProfileShard {
    pub index: String,
    pub shard: Option<u32>,
    pub node: String,
    /// Query, rewrite, aggregations, and fetch together.
    #[ts(type = "number")]
    pub time_ns: u64,
    #[ts(type = "number")]
    pub rewrite_ns: u64,
    pub query: Vec<ProfileNode>,
    pub collectors: Vec<ProfileCollector>,
    pub aggregations: Vec<ProfileNode>,
    pub fetch: Option<ProfileNode>,
    /// Some nodes of the trees were left out (depth or count limit).
    pub trimmed: bool,
}

/// A shard in the slowest list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlowShard.ts")]
pub struct SlowShard {
    pub index: String,
    pub shard: Option<u32>,
    pub node: String,
    #[ts(type = "number")]
    pub time_ns: u64,
}

/// A node in the slowest list: the profiled time of its shards added up.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlowNode.ts")]
pub struct SlowNode {
    pub node: String,
    #[ts(type = "number")]
    pub time_ns: u64,
    pub shards: u32,
}

/// `POST /api/c/{c}/searchanalysis/profile`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ProfileResponse.ts")]
pub struct ProfileResponse {
    #[ts(type = "number")]
    pub took_ms: u64,
    pub timed_out: bool,
    /// Hits that matched (the count, not the documents; none are returned).
    #[ts(type = "number | null")]
    pub total_hits: Option<u64>,
    /// `eq` or `gte`.
    pub total_relation: Option<String>,
    pub shards_total: u32,
    pub shards_failed: u32,
    /// Slowest first, at most 10.
    pub slowest_shards: Vec<SlowShard>,
    pub slowest_nodes: Vec<SlowNode>,
    /// Profiles of the slowest shards (at most 25), slowest first.
    pub shards: Vec<ProfileShard>,
    /// Shards that had a profile (`shards` may hold fewer).
    pub profiled_shards: u32,
    pub findings: Vec<QueryFinding>,
}

/// Query string of `GET /api/c/{c}/searchanalysis/slowlog`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlowlogQuery.ts")]
pub struct SlowlogQuery {
    /// Window in hours, 1 to 720; defaults to 24.
    pub hours: Option<u32>,
    /// `count` (default), `total_ms`, or `max_ms`.
    pub sort: Option<String>,
    /// Defaults to 25, at most 100.
    pub limit: Option<u32>,
}

/// `GET /api/c/{c}/searchanalysis/slowlog`: the slow-log documents of a window, grouped by the
/// masked query shape. `SearchShape.count` is the number of slow-log documents, `total_ms` and
/// `max_ms` hold the logged took; `clients` is always empty.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlowlogResponse.ts")]
pub struct SlowlogResponse {
    /// False when the source is not configured or cannot be read (see `reason`); the rest is empty.
    pub available: bool,
    /// `not_configured`, `forbidden` (403), or `not_found` (404) when `available` is false.
    pub reason: Option<String>,
    /// The configured index pattern, when there is one.
    pub index_pattern: Option<String>,
    pub hours: u32,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Slow-log documents read.
    pub documents: u32,
    /// The window held more documents than were read: only the most recent `cap` were used.
    pub capped: bool,
    pub cap: u32,
    /// Documents whose request source or took could not be used (missing, not JSON, too big).
    pub unparsed: u32,
    /// Shapes found (before `limit`).
    pub total_shapes: u32,
    pub shapes: Vec<SearchShape>,
}

/// `GET /api/c/{c}/searchanalysis/slowlog-thresholds?index=`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlowlogThresholdsQuery.ts")]
pub struct SlowlogThresholdsQuery {
    /// An exact index name.
    pub index: Option<String>,
}

/// One search slow-log setting of an index.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlowlogThreshold.ts")]
pub struct SlowlogThreshold {
    /// The full key, for example `index.search.slowlog.threshold.query.warn`.
    pub key: String,
    /// The value, `-1` or `null` for off.
    pub value: Option<String>,
    /// True when the index sets it, false when it is the Elasticsearch default.
    pub explicit: bool,
}

/// `GET /api/c/{c}/searchanalysis/slowlog-thresholds`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlowlogThresholdsResponse.ts")]
pub struct SlowlogThresholdsResponse {
    pub index: String,
    /// The `index.search.slowlog.*` settings, sorted by key (explicit and default ones).
    pub settings: Vec<SlowlogThreshold>,
}
