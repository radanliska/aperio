//! `GET /api/c/{c}/nodes/{name}/shards`: the shards held by one node (ARCHITECTURE 5.11).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Query string of the node shard listing.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeShardsQuery.ts")]
pub struct NodeShardsQuery {
    /// `shards` (default: one row per shard copy) or `indices` (one row per index).
    pub view: Option<String>,
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// Shards view: `index` (default), `shard`, `copy`, `state`, `docs`, `size`.
    /// Indices view: `index` (default), `shards`, `primaries`, `replicas`, `size`.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Case-insensitive substring of the index name, or a glob over the whole name with `*`.
    pub q: Option<String>,
    /// Shards view: comma-separated states (started, initializing, relocating).
    pub state: Option<String>,
    /// Shards view: `primary` or `replica`.
    pub copy: Option<String>,
}

/// One shard copy on the node.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeShardRow.ts")]
pub struct NodeShardRow {
    pub index: String,
    pub shard: u32,
    pub primary: bool,
    /// `STARTED`, `INITIALIZING`, `RELOCATING`, or `UNKNOWN`.
    pub state: String,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub store_bytes: Option<u64>,
    /// Target node name while the shard is relocating away from this node.
    pub relocating_to: Option<String>,
}

/// The shard copies of one index on the node.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeIndexRow.ts")]
pub struct NodeIndexRow {
    pub index: String,
    pub shards: u32,
    pub primaries: u32,
    pub replicas: u32,
    /// Sum of the shard sizes that are known.
    #[ts(type = "number")]
    pub store_bytes: u64,
}

/// A window of the shards (or the indices) of one node. `total` is the number of shard copies on
/// the node, `matched` the rows of this view after the filters.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeShardsWindow.ts")]
pub struct NodeShardsWindow<T: TS> {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    pub node: String,
    /// `shards` or `indices`.
    pub view: String,
    pub total: u32,
    pub matched: u32,
    pub offset: u32,
    pub rows: Vec<T>,
}
