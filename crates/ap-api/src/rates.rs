//! Types of the "Rates" view: indexing, search, get, and delete rates of the cluster, of its
//! nodes, and of the busiest indices and data streams. Types only, no logic.
//!
//! Rates are computed on the server from counters of two samples taken while someone asks for
//! the data (there is no background sampling), so every rate is `null` until a second sample
//! exists, and after a counter reset (a node restart) or for an index that is new.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Cluster-wide rates, the sum over the nodes that have a rate.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RatesTotals.ts")]
pub struct RatesTotals {
    /// Documents indexed per second (primary and replica copies, as the node counters count).
    pub indexing_per_s: Option<f64>,
    /// Search queries per second (query phase, one per shard request).
    pub search_per_s: Option<f64>,
    /// Fetch phases per second.
    pub fetch_per_s: Option<f64>,
    /// Get requests per second.
    pub get_per_s: Option<f64>,
    /// Document deletes per second.
    pub delete_per_s: Option<f64>,
}

/// One point of the cluster history: the rates since the previous sample.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RatesPoint.ts")]
pub struct RatesPoint {
    /// Epoch milliseconds.
    #[ts(type = "number")]
    pub t: i64,
    pub indexing_per_s: Option<f64>,
    pub search_per_s: Option<f64>,
    pub fetch_per_s: Option<f64>,
    pub get_per_s: Option<f64>,
    pub delete_per_s: Option<f64>,
}

/// The rates of one node.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeRateRow.ts")]
pub struct NodeRateRow {
    pub node: String,
    pub indexing_per_s: Option<f64>,
    pub search_per_s: Option<f64>,
    /// The node's share of the cluster indexing rate, in percent; null while the total is zero
    /// or unknown.
    pub indexing_share_percent: Option<f64>,
    /// How far the node's indexing rate is from the average over the nodes with a rate, in
    /// percent of that average (positive: above). Null while the average is zero or unknown.
    pub indexing_deviation_percent: Option<f64>,
}

/// `GET /api/c/{c}/rates`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RatesResponse.ts")]
pub struct RatesResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Samples held for this user and cluster (at most 90).
    pub sample_count: u32,
    /// Seconds between the oldest and the newest sample.
    pub sample_span_s: f64,
    /// Seconds the current rates are averaged over (at most).
    pub window_s: f64,
    pub totals: RatesTotals,
    /// At most 60 points, oldest first, for sparklines.
    pub history: Vec<RatesPoint>,
    /// The nodes that match the filter, ordered as asked (busiest indexing node first by default).
    pub nodes: Vec<NodeRateRow>,
    /// Nodes in the latest sample, before the node filter.
    pub nodes_total: u32,
}

/// Query string of `GET /api/c/{c}/rates`: how the node rows are filtered and ordered. The
/// cluster totals and the history are never affected.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RatesQuery.ts")]
pub struct RatesQuery {
    /// `name`, `indexing` (default), `search`, `share`, or `deviation`.
    pub sort: Option<String>,
    /// `asc` or `desc`; defaults to ascending for `name` and descending for the numbers.
    pub dir: Option<String>,
    /// Node name filter: a case-insensitive substring, or a glob over the whole name when it
    /// contains `*`.
    pub q: Option<String>,
}

/// Query string of `GET /api/c/{c}/rates/indices` and `/rates/datastreams`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexRatesQuery.ts")]
pub struct IndexRatesQuery {
    /// `indexing` (default), `search`, `name`, `docs`, or `size`; `backing` too for data streams.
    pub sort: Option<String>,
    /// `asc` or `desc`; defaults to ascending for `name` and descending for the numbers.
    pub dir: Option<String>,
    /// Defaults to 25, at most 100.
    pub limit: Option<u32>,
    /// Case-insensitive substring of the name. Without it only names with a rate above zero are
    /// listed; with it every match that has a rate is.
    pub q: Option<String>,
}

/// Rates summed over the indices (or data streams) seen in both samples.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexRatesTotals.ts")]
pub struct IndexRatesTotals {
    pub indexing_per_s: Option<f64>,
    pub search_per_s: Option<f64>,
    /// Indices in the latest sample.
    pub indices: u32,
    /// Of them, those with a rate (not new, no counter reset).
    pub indices_with_rate: u32,
}

/// One index of the busiest list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexRateRow.ts")]
pub struct IndexRateRow {
    pub index: String,
    pub indexing_per_s: Option<f64>,
    pub search_per_s: Option<f64>,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
}

/// `GET /api/c/{c}/rates/indices`.
///
/// The counters come from `_cat/indices`, which reports index totals only: the split between
/// primary and replica copies is not available.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexRatesResponse.ts")]
pub struct IndexRatesResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// False until two samples at least a second apart exist; `rows` is then empty.
    pub ready: bool,
    /// Seconds the rates are averaged over.
    pub window_s: Option<f64>,
    pub sort: String,
    pub totals: IndexRatesTotals,
    /// Names that matched (before the limit).
    pub matching: u32,
    /// True when the cluster has more indices than the server keeps counters for.
    pub truncated: bool,
    pub rows: Vec<IndexRateRow>,
}

/// One data stream of the busiest list: the sum over its backing indices.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamRateRow.ts")]
pub struct DataStreamRateRow {
    pub data_stream: String,
    /// Backing indices in the latest sample.
    pub backing_indices: u32,
    pub indexing_per_s: Option<f64>,
    pub search_per_s: Option<f64>,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
}

/// `GET /api/c/{c}/rates/datastreams`. Backing indices are recognized by their default
/// `.ds-<stream>-<date>-<generation>` name.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamRatesResponse.ts")]
pub struct DataStreamRatesResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    pub ready: bool,
    pub window_s: Option<f64>,
    pub sort: String,
    pub matching: u32,
    pub truncated: bool,
    pub rows: Vec<DataStreamRateRow>,
}

/// `GET /api/c/{c}/rates/index/{name}`: the rates of one index.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexRateResponse.ts")]
pub struct IndexRateResponse {
    pub index: String,
    /// False when Elasticsearch listed no index of exactly this name (for example an alias).
    pub found: bool,
    pub ready: bool,
    pub window_s: Option<f64>,
    pub indexing_per_s: Option<f64>,
    pub search_per_s: Option<f64>,
}
