//! Shard grid, shard listing, relocation, and allocation types (ARCHITECTURE 5.2 and 5.3).
//! Types only, no logic.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Query string of `GET /api/c/{c}/grid`.
///
/// Rows are the indices of the index list: the filter (`q`, `health`, `status`) and the sort
/// (`sort`, `dir`) are the ones of `GET indices`, so the grid matches the list row for row.
/// Columns are the nodes sorted by name (ascending, case-insensitive), followed by one pseudo
/// column for shards without a node.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "GridQuery.ts")]
pub struct GridQuery {
    pub q: Option<String>,
    /// Comma-separated list.
    pub health: Option<String>,
    /// Comma-separated list.
    pub status: Option<String>,
    /// Comma-separated shard states (unassigned, relocating, initializing, started): keep the
    /// indices with a shard in any of them, as in `GET indices`.
    pub shard_state: Option<String>,
    pub sort: Option<String>,
    pub dir: Option<String>,
    /// Slice mode: index of the first row. Aggregate mode: index of the first bucket.
    pub offset: Option<u32>,
    /// Slice mode: rows, default 100, capped at 200. Aggregate mode: buckets, default 200,
    /// capped at 500.
    pub limit: Option<u32>,
    /// Indices per tile row. Absent or 1 selects slice mode, 2 or more aggregate mode
    /// (at most 100000).
    pub bucket: Option<u32>,
    /// First column of the answered column window (after node bucketing).
    pub col_offset: Option<u32>,
    /// Number of columns, default all, capped at 1000.
    pub col_limit: Option<u32>,
    /// Consecutive nodes merged into one column, default 1 (at most 1000). The pseudo column
    /// for shards without a node is never merged.
    pub node_bucket: Option<u32>,
    /// Node role filter, same values and semantics as on `GET nodes`: the node columns are
    /// narrowed to the matching nodes (the pseudo column for unassigned shards always stays).
    pub role: Option<String>,
    /// `or` (default: any listed role) or `and` (all listed roles).
    pub role_mode: Option<String>,
    /// Node attribute filter, as on `GET nodes`: `name:value,...` (values of one name are
    /// alternatives, different names all have to match), for example `zone:dc1,zone:dc2`. Narrows
    /// the node columns like `role` does, with the same effect on the index rows.
    pub attr: Option<String>,
    /// Only meaningful with `role`: `false` (default) hides the index rows that have no shard on
    /// the shown nodes and none unassigned; `true` keeps every row. `matched` counts the rows
    /// that are kept.
    pub show_empty_rows: Option<bool>,
    /// What the cells and tiles are colored by: `state` (default, no extra data), `size` (store
    /// bytes of the shard copies in the cell or tile, from the snapshot) or `rate` (indexing
    /// docs/s, from the latest two samples of the Rates counters). A `size` or `rate` answer
    /// carries one number per cell or tile in `values`.
    pub metric: Option<String>,
}

/// The answered column window.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "GridCols.ts")]
pub struct GridCols {
    /// First column of `names` in the global column list.
    pub offset: u32,
    /// Size of the global column list: node groups plus the pseudo column for shards without
    /// a node (always the last column).
    pub total: u32,
    /// Echo of the effective `node_bucket`.
    pub node_bucket: u32,
    /// Names of the answered columns. With `node_bucket > 1` the name of the first node of the
    /// group. `null` marks the pseudo column for shards without a node.
    pub names: Vec<Option<String>>,
}

/// Row header of a slice.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "GridRow.ts")]
pub struct GridRow {
    pub name: String,
    /// Null for closed indices.
    pub health: Option<String>,
    /// `open` or `close`.
    pub status: String,
}

/// Row header of an aggregate: a run of consecutive rows of the filtered, sorted index list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "GridBucket.ts")]
pub struct GridBucket {
    /// Name of the first index of the bucket.
    pub first: String,
    /// Name of the last index of the bucket.
    pub last: String,
    /// Number of indices in the bucket (the last bucket may hold fewer than `bucket`).
    pub count: u32,
    /// Number of red indices.
    pub red: u32,
    /// Number of yellow indices.
    pub yellow: u32,
    /// Number of closed indices.
    pub closed: u32,
}

/// The mode-specific part of a grid answer.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[ts(export, export_to = "GridData.ts")]
pub enum GridData {
    /// One row per index. `cells` is a flat list of non-empty cells in row-major order, three
    /// numbers each: `row` (position in `rows`), `col` (position in `cols.names`), and the packed
    /// value `count << 3 | primary << 2 | state`. `count` is the number of shard copies of the
    /// index in that column, `primary` is 1 when at least one of them is a primary, and `state`
    /// is the worst state among them: 0 started, 1 relocating, 2 initializing, 3 unassigned.
    Slice { rows: Vec<GridRow>, cells: Vec<u32> },
    /// One row per bucket. `tiles` is a flat list of non-empty tiles in row-major order, seven
    /// numbers each: `row` (position in `buckets`), `col` (position in `cols.names`), `total`
    /// shard copies, and how many of them are `relocating`, `initializing`, `unassigned`, and
    /// unassigned primaries. Started shards are `total - relocating - initializing -
    /// unassigned`; unassigned primaries are included in `unassigned`.
    Aggregate {
        buckets: Vec<GridBucket>,
        tiles: Vec<u32>,
    },
}

/// Answer of `GET /api/c/{c}/grid`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "GridResponse.ts")]
pub struct GridResponse {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Indices in the snapshot.
    pub total: u32,
    /// Indices after the filter (the grid has `matched` rows, or `ceil(matched / bucket)`
    /// bucket rows).
    pub matched: u32,
    /// Echo of the effective `bucket` (1 in slice mode).
    pub bucket: u32,
    /// Echo of the effective `offset`.
    pub offset: u32,
    pub cols: GridCols,
    #[serde(flatten)]
    pub data: GridData,
    /// Echo of `metric` when it is `size` or `rate`; absent for `state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub metric: Option<String>,
    /// One number per cell (slice) or tile (aggregate), in the order of `cells` / `tiles`: bytes
    /// for `size`, docs per second for `rate`. Absent for `state` and while `rate_ready` is false.
    /// A `rate` is the indexing rate of the indices of the cell, summed; the index total is spread
    /// evenly over the assigned shard copies of the index (the counters come from
    /// index totals, so there is no primary/replica split).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub values: Option<Vec<f64>>,
    /// `rate` only: false until two fresh samples of the counters exist (no `values` then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rate_ready: Option<bool>,
    /// `rate` only: seconds the rates are averaged over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rate_window_s: Option<f64>,
    /// `rate` only: epoch ms of the newest counter sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub rate_taken_at: Option<i64>,
}

// ---- shards of one index ----

/// Query string of `GET /api/c/{c}/shards`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ShardsQuery.ts")]
pub struct ShardsQuery {
    /// Exact index name.
    pub index: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ShardRow.ts")]
pub struct ShardRow {
    pub shard: u32,
    pub primary: bool,
    /// `STARTED`, `INITIALIZING`, `RELOCATING`, `UNASSIGNED`, or `UNKNOWN`.
    pub state: String,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub store_bytes: Option<u64>,
    /// Name of the node holding the shard (the source while relocating); null when unassigned.
    pub node: Option<String>,
    /// Target node name while relocating.
    pub relocating_to: Option<String>,
    pub unassigned_reason: Option<String>,
}

/// Answer of `GET /api/c/{c}/shards`: shards ordered by shard number, primary first.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ShardsResponse.ts")]
pub struct ShardsResponse {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    pub index: String,
    pub shards: Vec<ShardRow>,
}

// ---- relocation and allocation ----

/// Body of `POST /api/c/{c}/shards/relocate` (`_cluster/reroute` command `move`).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocateRequest.ts")]
pub struct RelocateRequest {
    pub index: String,
    pub shard: u32,
    /// Node name, id, or IP, as Elasticsearch accepts it.
    pub from_node: String,
    pub to_node: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocateResponse.ts")]
pub struct RelocateResponse {
    pub acknowledged: bool,
}

/// Value of `cluster.routing.allocation.enable`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AllocationState.ts")]
pub struct AllocationState {
    /// Persistent setting, null when unset.
    pub persistent: Option<String>,
    /// Transient setting (deprecated), null when unset. Wins over `persistent`.
    pub transient: Option<String>,
    /// Elasticsearch default (`all`), null when ES did not report one.
    pub default: Option<String>,
    /// What is in force: `transient`, else `persistent`, else `default`, else `all`.
    pub effective: String,
}

/// Body of `PUT /api/c/{c}/allocation`. The `enable` key is mandatory: `null` resets the
/// persistent setting to the default, a missing key is a 400.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AllocationRequest.ts")]
pub struct AllocationRequest {
    /// `all`, `primaries`, `new_primaries`, `none`, or null.
    pub enable: Option<String>,
}

// ---- Cerebro-style paged overview ----

/// Query string of `GET /api/c/{c}/overview`: a page of the index list (same filter, sort, and
/// validation as `GET indices`) with the shards of exactly those indices.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "OverviewQuery.ts")]
pub struct OverviewQuery {
    pub offset: Option<u32>,
    /// Indices per page: default 20, capped at 60.
    pub limit: Option<u32>,
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Case-insensitive substring, or a glob over the whole name when it contains `*`.
    pub q: Option<String>,
    /// Comma-separated list.
    pub health: Option<String>,
    /// Comma-separated list.
    pub status: Option<String>,
    /// Comma-separated shard states (unassigned, relocating, initializing, started): keep the
    /// indices with a shard in any of them; they are shown with all their shards.
    pub shard_state: Option<String>,
    /// Narrows the node rows only (not the indices): case-insensitive substring, or a glob over
    /// the whole name when it contains `*`. Shards on hidden nodes are dropped from the answer
    /// and counted in `hidden_node_shards`; unassigned shards always stay.
    pub node: Option<String>,
    /// Node role filter, as on `GET nodes`: narrows the node rows.
    pub role: Option<String>,
    /// `or` (default) or `and`.
    pub role_mode: Option<String>,
    /// Node attribute filter, as on `GET nodes`: `name:value,...` (for example `zone:dc1`).
    pub attr: Option<String>,
}

/// A node card of the overview: every node of the cluster, sorted by name. A shard refers to a
/// node by its position in `OverviewResponse::nodes`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "OverviewNode.ts")]
pub struct OverviewNode {
    pub name: String,
    pub ip: String,
    /// Role letters as ES reports them (`dim`, `hs`, ...).
    pub roles: String,
    /// True for the elected master.
    pub master: bool,
    pub heap_pct: Option<f64>,
    pub cpu_pct: Option<f64>,
    pub disk_pct: Option<f64>,
}

/// An index column of the overview.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "OverviewIndex.ts")]
pub struct OverviewIndex {
    pub name: String,
    /// Null for closed indices.
    pub health: Option<String>,
    /// `open` or `close`.
    pub status: String,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub store_bytes: Option<u64>,
    pub pri: u32,
    pub rep: u32,
    pub closed: bool,
}

/// One shard copy, as a compact array:
/// `[index_pos, shard_number, primary, state, node_pos, docs, store_bytes, relocating_to_pos]`.
/// `index_pos` is the position in `indices`; `state` is 0 started, 1 relocating, 2 initializing,
/// 3 unassigned; `node_pos` is the position in `nodes` (while relocating, the source) and null for
/// an unassigned shard or one on a node that is not in the node table; `docs` and `store_bytes`
/// are null when ES reports none; `relocating_to_pos` is the target while relocating, else null.
#[allow(clippy::type_complexity)]
pub type OverviewShard = (
    u32,
    u32,
    bool,
    u8,
    Option<u32>,
    Option<u64>,
    Option<u64>,
    Option<u32>,
);

/// Answer of `GET /api/c/{c}/overview`. `shards` are ordered by `index_pos`, shard number, primary
/// first.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "OverviewResponse.ts")]
pub struct OverviewResponse {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Indices in the snapshot.
    pub total: u32,
    /// Indices after the filter.
    pub matched: u32,
    /// Echo of the effective `offset` (the position of `indices[0]` in the filtered list).
    pub offset: u32,
    /// The node rows left after `node` / `role` (all nodes without those parameters).
    pub nodes: Vec<OverviewNode>,
    /// Shards of this page that sit on nodes hidden by the node filter (not in `shards`).
    pub hidden_node_shards: u32,
    pub indices: Vec<OverviewIndex>,
    #[ts(
        type = "Array<[number, number, boolean, number, number | null, number | null, number | null, number | null]>"
    )]
    pub shards: Vec<OverviewShard>,
    /// See [`crate::Limits`]; omitted when nothing is restricted. With `nodes` listed in
    /// `derived` the node cards carry names only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limits: Option<crate::Limits>,
}

// ---- Snapshot build progress ----

/// Answer of `GET /api/c/{c}/snapshot/progress`: what the cluster snapshot build of the calling
/// account is doing right now. It reads server memory only (no Elasticsearch call) and holds no
/// names or data. `phase` is `fetching` (reading the four required sources), `details` (the
/// optional extras), or `assembling`; `null` when no build is running. There is no percentage:
/// the build cannot know how long a source will take.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SnapshotProgress.ts")]
pub struct SnapshotProgress {
    pub phase: Option<String>,
    /// Milliseconds since the build started (0 when none runs).
    #[ts(type = "number")]
    pub elapsed_ms: u64,
    /// Required sources that have answered: `indices`, `shards`, `nodes`, `health`.
    pub done: Vec<String>,
    /// Required sources still awaited.
    pub pending: Vec<String>,
}
