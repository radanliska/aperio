//! Types of the Data Streams screen: the paged list of data streams and one data stream with its
//! backing indices. Types only, no logic.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Query string of `GET /api/c/{c}/data-streams`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamQuery.ts")]
pub struct DataStreamQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// `name` (default), `status`, `generation`, `indices`, `size`, `docs`, `template`, `policy`,
    /// `retention`, `last_write`, `indexing`, or `search` (the last two need `rates=true`; a stream
    /// whose rate is unknown sorts last); unknown is a 400.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Case-insensitive substring over the name, the template, and the policy, or a glob when it
    /// contains `*`.
    pub q: Option<String>,
    /// Include hidden and system streams (names starting with a dot). Default false.
    pub hidden: Option<bool>,
    /// Also fetch the time of the last write (needs `_data_stream/_stats`, which can be slow on
    /// big clusters). Default false.
    pub last_write: Option<bool>,
    /// Also read the indexing and search rate of each stream (one cheap `_cat/indices` call, shared
    /// with Rates). Default false. A cluster that refuses it just leaves the columns empty.
    pub rates: Option<bool>,
}

/// Query string of `GET /api/c/{c}/data-streams/{name}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamDetailQuery.ts")]
pub struct DataStreamDetailQuery {
    /// Also read the indexing and search rate of the stream. Default false.
    pub rates: Option<bool>,
}

/// One row of the list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamRow.ts")]
pub struct DataStreamRow {
    pub name: String,
    /// `green`, `yellow`, or `red` as Elasticsearch reports it.
    pub status: String,
    #[ts(type = "number")]
    pub generation: u64,
    /// The number of backing indices.
    pub indices: u32,
    /// The index template that created the stream.
    pub template: Option<String>,
    /// The ILM policy of the stream, if it is managed by ILM.
    pub ilm_policy: Option<String>,
    /// `ilm`, `dsl` (the data stream lifecycle), or `none`.
    pub retention_kind: String,
    /// `dsl`: the `data_retention` of the lifecycle (e.g. `30d`) or `null` when unset; `ilm` and
    /// `none`: `null` (the screen shows the policy name instead).
    pub retention: Option<String>,
    pub hidden: bool,
    /// Total size of all backing indices including replicas, in bytes; `null` when a backing
    /// index is unknown to the snapshot (for example a restricted account).
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
    /// Documents in the backing indices; `null` when unknown.
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    /// Epoch milliseconds of the newest document; only filled when `last_write=true` was asked
    /// and Elasticsearch knows it.
    #[ts(type = "number | null")]
    pub last_write: Option<i64>,
    /// Documents indexed per second, summed over the backing indices that have the default name
    /// (`.ds-<stream>-<date>-<generation>`); `null` while unknown, and when `rates` was not asked.
    pub indexing_per_s: Option<f64>,
    /// Search queries per second over the same indices.
    pub search_per_s: Option<f64>,
}

/// `GET /api/c/{c}/data-streams`: a window of the sorted, searched list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamWindow.ts")]
pub struct DataStreamWindow {
    /// The fetch time in epoch milliseconds (also in the `ETag`).
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// All streams (after the hidden filter).
    pub total: u32,
    /// Rows after `q`.
    pub matched: u32,
    pub offset: u32,
    /// True when `last_write` was requested and the column is filled.
    pub last_write_loaded: bool,
    /// True when `rates` was requested and the counters could be read; false hides the columns.
    pub rates_loaded: bool,
    /// False until two samples of the counters exist (the rates are then all `null`).
    pub rates_ready: bool,
    pub rows: Vec<DataStreamRow>,
}

/// One backing index of a data stream.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamBacking.ts")]
pub struct DataStreamBacking {
    pub name: String,
    /// The ILM policy of the index, when it has one.
    pub ilm_policy: Option<String>,
    /// `hot`, `warm`, `cold`, ... from the index settings; `null` when unknown.
    pub tier: Option<String>,
    /// True for the newest index, the one that takes writes.
    pub write_index: bool,
    /// Health, size, and documents come from the cluster snapshot and are `null` when the index
    /// is not in it.
    pub health: Option<String>,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
}

/// `GET /api/c/{c}/data-streams/{name}`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamDetail.ts")]
pub struct DataStreamDetail {
    pub name: String,
    pub status: String,
    #[ts(type = "number")]
    pub generation: u64,
    pub template: Option<String>,
    pub timestamp_field: String,
    pub ilm_policy: Option<String>,
    pub retention_kind: String,
    pub retention: Option<String>,
    pub hidden: bool,
    pub system: bool,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    /// Oldest first; the last one is the write index.
    pub backing: Vec<DataStreamBacking>,
    /// True when `rates` was requested and the counters could be read.
    pub rates_loaded: bool,
    /// Documents indexed per second over the backing indices with the default name; `null` while unknown.
    pub indexing_per_s: Option<f64>,
    /// Search queries per second over the same indices.
    pub search_per_s: Option<f64>,
}

/// Query string of `GET /api/c/{c}/data-streams/{name}/candidates`: the indices that can be added
/// to the stream as backing indices.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamCandidatesQuery.ts")]
pub struct DataStreamCandidatesQuery {
    pub offset: Option<u32>,
    /// Defaults to 20, capped at 100.
    pub limit: Option<u32>,
    /// Case-insensitive substring of the index name, or a glob over the whole name with `*`.
    pub q: Option<String>,
}

/// Body of `POST /api/c/{c}/data-streams/{name}/assign`: existing indices become backing indices
/// of the stream (`POST _data_stream/_modify`, one `add_backing_index` action per index).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamAssignRequest.ts")]
#[serde(deny_unknown_fields)]
pub struct DataStreamAssignRequest {
    /// 1 to 100 index names; hidden indices (dot prefix) and indices that already back a stream
    /// are refused.
    pub indices: Vec<String>,
    /// Also write the stream's ILM policy to `index.lifecycle.name` of each added index. Refused
    /// when the stream has no ILM policy.
    #[serde(default)]
    pub apply_policy: bool,
}

/// What went wrong for one index.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamAssignError.ts")]
pub struct DataStreamAssignError {
    pub status: u16,
    pub reason: String,
}

/// The outcome for one index of an assign request.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamAssignResult.ts")]
pub struct DataStreamAssignResult {
    pub index: String,
    /// True when the index is now a backing index of the stream.
    pub added: bool,
    /// Why the index was not added.
    pub add_error: Option<DataStreamAssignError>,
    /// True when the stream's policy was written to the index.
    pub policy_applied: bool,
    /// Why the policy was not written to an index that was added.
    pub policy_error: Option<DataStreamAssignError>,
}

/// Answer of the assign request. Each index is its own request to Elasticsearch, so one failure
/// never undoes the others: `results` says exactly what happened to each.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamAssignResponse.ts")]
pub struct DataStreamAssignResponse {
    pub stream: String,
    /// The policy that was asked to be applied, if any.
    pub policy: Option<String>,
    pub added: u32,
    pub failed: u32,
    /// Indices that were added but did not get the policy.
    pub policy_failed: u32,
    pub results: Vec<DataStreamAssignResult>,
}

/// Optional conditions of a rollover: the stream rolls over only when at least one is met.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamRolloverConditions.ts")]
#[serde(deny_unknown_fields)]
pub struct DataStreamRolloverConditions {
    /// Elasticsearch time value such as `7d` or `12h`.
    #[serde(default)]
    pub max_age: Option<String>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub max_docs: Option<u64>,
    /// Elasticsearch byte value such as `50gb`.
    #[serde(default)]
    pub max_primary_shard_size: Option<String>,
}

/// Body of `POST /api/c/{c}/data-streams/{name}/rollover` (`POST {stream}/_rollover`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamRolloverRequest.ts")]
#[serde(deny_unknown_fields)]
pub struct DataStreamRolloverRequest {
    /// Ask Elasticsearch what would happen (`?dry_run=true`); nothing is changed.
    #[serde(default)]
    pub dry_run: bool,
    /// Without conditions the stream rolls over unconditionally.
    #[serde(default)]
    pub conditions: Option<DataStreamRolloverConditions>,
}

/// One condition of the answer and whether it is met.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamRolloverCondition.ts")]
pub struct DataStreamRolloverCondition {
    /// Elasticsearch's text, such as `max_age: 7d`.
    pub condition: String,
    pub met: bool,
}

/// What Elasticsearch answered to a rollover.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamRolloverResponse.ts")]
pub struct DataStreamRolloverResponse {
    pub stream: String,
    pub dry_run: bool,
    /// False for a dry run and when no condition was met.
    pub rolled_over: bool,
    pub acknowledged: bool,
    pub old_index: Option<String>,
    pub new_index: Option<String>,
    pub conditions: Vec<DataStreamRolloverCondition>,
}

/// Answer of `DELETE /api/c/{c}/data-streams/{name}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DataStreamDeleteResponse.ts")]
pub struct DataStreamDeleteResponse {
    pub stream: String,
    pub acknowledged: bool,
}
