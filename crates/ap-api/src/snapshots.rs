//! Types of the Snapshots screen (ARCHITECTURE 5.23): repositories, the paged snapshot list, the
//! detail of one snapshot, create, delete, restore (with its dry preview), and the running
//! snapshots and restores. Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

// ---- repositories ----

/// One registered repository. `settings` never holds a secret: every key that contains
/// `password`, `secret`, `key`, `token`, or `credentials` is masked.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RepositoryRow.ts")]
pub struct RepositoryRow {
    pub name: String,
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub kind: String,
    /// Where the data lives, in a few words: the location of an `fs` repository, the bucket and
    /// base path of `s3`, and so on. Empty when the type has no such setting.
    pub summary: String,
    #[ts(type = "Record<string, unknown>")]
    pub settings: Map<String, Value>,
}

/// `GET /api/c/{c}/repositories`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RepositoryList.ts")]
pub struct RepositoryList {
    pub repositories: Vec<RepositoryRow>,
}

/// Body of `PUT /api/c/{c}/repositories/{repo}`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RepositoryPut.ts")]
#[serde(deny_unknown_fields)]
pub struct RepositoryPut {
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub kind: String,
    #[ts(type = "Record<string, unknown>")]
    pub settings: Map<String, Value>,
    /// Ask Elasticsearch to verify the repository on every node (its default is true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verify: Option<bool>,
}

/// A node that verified a repository.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "VerifyNode.ts")]
pub struct VerifyNode {
    pub id: String,
    pub name: String,
}

/// `POST /api/c/{c}/repositories/{repo}/verify`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RepositoryVerify.ts")]
pub struct RepositoryVerify {
    pub nodes: Vec<VerifyNode>,
}

/// `POST /api/c/{c}/repositories/{repo}/cleanup`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RepositoryCleanup.ts")]
pub struct RepositoryCleanup {
    #[ts(type = "number")]
    pub deleted_bytes: u64,
    #[ts(type = "number")]
    pub deleted_blobs: u64,
}

// ---- the snapshot list ----

/// Query string of `GET /api/c/{c}/repositories/{repo}/snapshots`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotQuery.ts")]
pub struct SnapshotQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// `start` (default, newest first), `name`, `state`, `duration`, `indices`, or `shards`.
    pub sort: Option<String>,
    /// `asc` or `desc`; the default depends on the column (`start` and `duration` descend).
    pub dir: Option<String>,
    /// Case-insensitive substring, or a glob over the whole name when it contains `*`.
    pub q: Option<String>,
    /// Comma-separated states: `SUCCESS`, `PARTIAL`, `FAILED`, `IN_PROGRESS`, `INCOMPATIBLE`.
    pub state: Option<String>,
}

/// One snapshot of the list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotRow.ts")]
pub struct SnapshotRow {
    pub name: String,
    pub uuid: String,
    /// `SUCCESS`, `PARTIAL`, `FAILED`, `IN_PROGRESS`, `INCOMPATIBLE`, or another word of ES.
    pub state: String,
    /// Epoch milliseconds.
    #[ts(type = "number | null")]
    pub start_time: Option<i64>,
    #[ts(type = "number | null")]
    pub end_time: Option<i64>,
    #[ts(type = "number | null")]
    pub duration_ms: Option<u64>,
    /// Number of indices in the snapshot.
    pub indices: u32,
    pub shards_total: Option<u32>,
    pub shards_successful: Option<u32>,
    pub shards_failed: Option<u32>,
}

/// `GET .../snapshots`: a window of the sorted, searched list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotWindow.ts")]
pub struct SnapshotWindow {
    /// The fetch time in epoch milliseconds (also in the `ETag`).
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Snapshots kept (at most 20,000).
    pub total: u32,
    /// Rows after `q` and `state`.
    pub matched: u32,
    pub offset: u32,
    /// True when the repository has more snapshots than the 20,000 kept.
    pub truncated: bool,
    pub rows: Vec<SnapshotRow>,
}

// ---- the detail of one snapshot ----

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotShards.ts")]
pub struct SnapshotShards {
    pub total: Option<u32>,
    pub successful: Option<u32>,
    pub failed: Option<u32>,
}

/// A shard that could not be snapshotted.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotFailure.ts")]
pub struct SnapshotFailure {
    pub index: Option<String>,
    pub shard: Option<u32>,
    pub node_id: Option<String>,
    pub reason: Option<String>,
    pub status: Option<String>,
}

/// `GET .../snapshots/{snap}`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotDetail.ts")]
pub struct SnapshotDetail {
    pub name: String,
    pub uuid: String,
    pub repository: String,
    pub state: String,
    /// Why a snapshot failed, when Elasticsearch says.
    pub reason: Option<String>,
    /// The Elasticsearch version that took it.
    pub version: Option<String>,
    #[ts(type = "number | null")]
    pub start_time: Option<i64>,
    #[ts(type = "number | null")]
    pub end_time: Option<i64>,
    #[ts(type = "number | null")]
    pub duration_ms: Option<u64>,
    /// At most 1000 names, sorted.
    pub indices: Vec<String>,
    pub indices_total: u32,
    pub data_streams: Vec<String>,
    pub feature_states: Vec<String>,
    pub include_global_state: Option<bool>,
    #[ts(type = "Record<string, unknown> | null")]
    pub metadata: Option<Value>,
    pub shards: SnapshotShards,
    /// At most 100.
    pub failures: Vec<SnapshotFailure>,
    pub failures_total: u32,
}

// ---- create, delete, restore ----

/// A target list as Elasticsearch takes it: one comma-separated string or an array of names.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export, export_to = "IndexList.ts")]
pub enum IndexList {
    One(String),
    Many(Vec<String>),
}

/// Body of `PUT .../snapshots/{snap}`. Everything is optional; no `indices` means all of them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotCreate.ts")]
#[serde(deny_unknown_fields)]
pub struct SnapshotCreate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub indices: Option<IndexList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ignore_unavailable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub include_global_state: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub partial: Option<bool>,
    /// A JSON object kept with the snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "Record<string, unknown>")]
    pub metadata: Option<Value>,
}

/// Body of `POST .../snapshots/_delete`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotDelete.ts")]
#[serde(deny_unknown_fields)]
pub struct SnapshotDelete {
    /// Concrete snapshot names (at most 1000). A name with `*`, or `_all`, is accepted only when
    /// `confirm_names` lists exactly the snapshots it matches.
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub confirm_names: Option<Vec<String>>,
}

/// A snapshot that could not be deleted.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotDeleteFailure.ts")]
pub struct SnapshotDeleteFailure {
    pub name: String,
    pub status: u16,
    pub reason: String,
}

/// Answer of `POST .../snapshots/_delete` when at least one snapshot was deleted.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotDeleteResult.ts")]
pub struct SnapshotDeleteResult {
    pub deleted: Vec<String>,
    pub failed: Vec<SnapshotDeleteFailure>,
}

/// Body of `POST .../snapshots/{snap}/restore`. Everything is optional.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotRestore.ts")]
#[serde(deny_unknown_fields)]
pub struct SnapshotRestore {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub indices: Option<IndexList>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rename_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rename_replacement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub include_global_state: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub include_aliases: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub partial: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ignore_unavailable: Option<bool>,
    /// Settings applied to the restored indices (a JSON object).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "Record<string, unknown>")]
    pub index_settings: Option<Value>,
    /// Settings of the snapshot that are not restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ignore_index_settings: Option<Vec<String>>,
}

/// Query string of `GET .../snapshots/{snap}/restore-preview`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RestorePreviewQuery.ts")]
pub struct RestorePreviewQuery {
    /// Comma-separated patterns as in the restore body; empty means every index.
    pub indices: Option<String>,
    pub rename_pattern: Option<String>,
    pub rename_replacement: Option<String>,
}

/// One index of the preview.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RestorePreviewRow.ts")]
pub struct RestorePreviewRow {
    pub source: String,
    /// The name after the rename; `null` when the rename could not be computed.
    pub target: Option<String>,
    /// An index of that name exists in the cluster.
    pub exists: bool,
    /// ... and it is open (Elasticsearch refuses to restore over an open index).
    pub open: bool,
}

/// `GET .../snapshots/{snap}/restore-preview`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RestorePreview.ts")]
pub struct RestorePreview {
    /// Indices in the snapshot.
    pub snapshot_indices: u32,
    /// Indices the patterns select.
    pub matched: u32,
    /// How many of those would collide with an open index.
    pub conflicts: u32,
    /// True when `rows` holds fewer than `matched` rows (the first 500).
    pub truncated: bool,
    /// Set when the rename pattern cannot be previewed (the preview uses Rust regular
    /// expressions; Elasticsearch has the last word).
    pub rename_error: Option<String>,
    pub rows: Vec<RestorePreviewRow>,
}

// ---- running snapshots and restores ----

/// Shard counts of a running snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotShardStats.ts")]
pub struct SnapshotShardStats {
    pub total: u32,
    pub done: u32,
    pub failed: u32,
    pub started: u32,
    pub initializing: u32,
    pub finalizing: u32,
}

/// A snapshot that is being taken.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RunningSnapshot.ts")]
pub struct RunningSnapshot {
    pub repository: String,
    pub snapshot: String,
    pub state: String,
    #[ts(type = "number | null")]
    pub start_time: Option<i64>,
    #[ts(type = "number | null")]
    pub elapsed_ms: Option<u64>,
    pub shards: SnapshotShardStats,
    #[ts(type = "number | null")]
    pub bytes_total: Option<u64>,
    #[ts(type = "number | null")]
    pub bytes_processed: Option<u64>,
    #[ts(type = "number | null")]
    pub files_total: Option<u64>,
    #[ts(type = "number | null")]
    pub files_processed: Option<u64>,
}

/// `GET /api/c/{c}/snapshot-status`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotStatusResponse.ts")]
pub struct SnapshotStatusResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    pub snapshots: Vec<RunningSnapshot>,
}

/// One shard being restored.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RestoreShard.ts")]
pub struct RestoreShard {
    pub shard: u32,
    pub stage: String,
    pub target_node: Option<String>,
    pub bytes_percent: Option<f64>,
    #[ts(type = "number | null")]
    pub bytes_recovered: Option<u64>,
    #[ts(type = "number | null")]
    pub bytes_total: Option<u64>,
    pub files_percent: Option<f64>,
    #[ts(type = "number | null")]
    pub time_ms: Option<u64>,
}

/// An index being restored: its shards that are still recovering from a snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RestoreIndex.ts")]
pub struct RestoreIndex {
    pub index: String,
    /// Shards of this index recovering from a snapshot right now (finished shards drop out of
    /// the active list).
    pub shards_active: u32,
    /// Over the active shards.
    pub bytes_percent: Option<f64>,
    #[ts(type = "number | null")]
    pub bytes_recovered: Option<u64>,
    #[ts(type = "number | null")]
    pub bytes_total: Option<u64>,
    /// At most 50 shards, in shard order.
    pub shards: Vec<RestoreShard>,
}

/// `GET /api/c/{c}/restores`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RestoresResponse.ts")]
pub struct RestoresResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// At most 200 indices, the least advanced first.
    pub indices: Vec<RestoreIndex>,
    /// Indices restoring in all (before the cut).
    pub indices_total: u32,
    pub shards_total: u32,
}
