//! Types of the "Tasks and thread pools" page: thread pools with rates and findings, running
//! tasks (and cancel), the master queue, indexing pressure, and hot threads. Types only, no
//! logic. Rates and findings come from a small request-driven sample ring on the server, so
//! they are `null` until at least two samples exist.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// How serious a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "FindingSeverity.ts")]
pub enum FindingSeverity {
    Info,
    Warn,
    Crit,
}

/// One observation derived on the server. Only a code and numbers are returned; the wording
/// lives in the frontend.
///
/// Codes and the meaning of the numbers:
/// - `queue_growing` (thread pools): `value` is the queue now, `reference` the queue `window_s`
///   seconds ago.
/// - `queue_near_limit`: `value` is the queue, `reference` the queue size.
/// - `rejections_rising`: `value` is rejections per second over `window_s` seconds.
/// - `hot_node_queue` / `hot_node_rejections`: `value` is the node's queue (or rejections per
///   second), `reference` the cluster total of the pool, `share_percent` the node's share.
/// - `long_bulk` (tasks): `value` is the running time in ms, `reference` the threshold in ms.
/// - `indexing_pressure_high`: `value` is the percent of the limit in use, `reference` the limit
///   in bytes.
/// - `indexing_rejections`: `value` is rejections per second, `window_s` the window.
/// - `hot_node_indexing` (hot spots): `value` is the node's share of the cluster indexing rate in
///   percent, `reference` the average share of a node of its `tier`. Critical while the node's
///   write pool rejects requests.
/// - `hot_shard`: `value` is the shard's indexing rate per second, `reference` the average rate of
///   the sampled copies of the same kind (primary or replica) of `index`, `shard`, `node`.
/// - `shard_skew`: `value` is the largest primary over the average (`metric` is `docs` or
///   `size`), `reference` the average, `shard` and `node` the largest shard.
/// - `uneven_shard_count`: `value` is the shard count of `node`, `reference` the average of its
///   `tier`.
/// - `idle_nodes_for_write_index`: `value` is the number of primaries of `index`, `reference` the
///   number of data nodes of its `tier`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "OpsFinding.ts")]
pub struct OpsFinding {
    pub code: String,
    pub severity: FindingSeverity,
    pub node: Option<String>,
    pub pool: Option<String>,
    /// Index name (hot spots findings).
    pub index: Option<String>,
    /// Shard number (hot spots findings).
    pub shard: Option<u32>,
    /// Node tier (`data_hot`, `data_warm`, ..., or `data`; hot spots findings).
    pub tier: Option<String>,
    /// What a number measures (`docs` or `size`; skew findings).
    pub metric: Option<String>,
    pub value: f64,
    pub reference: Option<f64>,
    pub share_percent: Option<f64>,
    pub window_s: Option<f64>,
}

// ---------------------------------------------------------------- thread pools

/// Query string of `GET /api/c/{c}/threadpools`.
///
/// Sort columns: `queue` (default), `node`, `pool`,
/// `active`, `threads`, `queue_size`, `rejected`, `rejected_per_s`, `completed`,
/// `completed_per_s`, `largest`, `approx_wait_ms`. Rows without a value sort last.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ThreadPoolsQuery.ts")]
pub struct ThreadPoolsQuery {
    /// Exact pool name, or a comma-separated list of them.
    pub pool: Option<String>,
    /// Case-insensitive substring of the node name.
    pub node: Option<String>,
    pub sort: Option<String>,
    /// `asc` or `desc`; defaults to `asc` for `node` and `pool`, `desc` for the numbers.
    pub dir: Option<String>,
    pub offset: Option<u32>,
    /// Defaults to 100, capped at 500.
    pub limit: Option<u32>,
}

/// One thread pool of one node.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ThreadPoolRow.ts")]
pub struct ThreadPoolRow {
    pub node: String,
    pub pool: String,
    pub active: u32,
    pub threads: u32,
    pub queue: u32,
    /// Configured queue size (`-1` in ES means unbounded, reported here as null); null also when
    /// the account cannot read the node info.
    #[ts(type = "number | null")]
    pub queue_size: Option<u64>,
    /// Cumulative since the node started.
    #[ts(type = "number")]
    pub rejected: u64,
    pub rejected_per_s: Option<f64>,
    #[ts(type = "number")]
    pub completed: u64,
    pub completed_per_s: Option<f64>,
    /// Highest number of threads the pool ever had.
    pub largest: u32,
    /// APPROXIMATE time an item waits in the queue: queue length divided by the recent
    /// completion rate. Elasticsearch does not report real queue waits. Null when the rate is
    /// unknown or about zero while the queue is not empty.
    #[ts(type = "number | null")]
    pub approx_wait_ms: Option<u64>,
}

/// A node that leads a pool in queue or rejections.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ThreadPoolTopNode.ts")]
pub struct ThreadPoolTopNode {
    pub node: String,
    pub queue: u32,
    #[ts(type = "number")]
    pub rejected: u64,
    pub rejected_per_s: Option<f64>,
}

/// One point of a pool's history (cluster totals).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ThreadPoolPoint.ts")]
pub struct ThreadPoolPoint {
    /// Epoch milliseconds.
    #[ts(type = "number")]
    pub t: i64,
    #[ts(type = "number")]
    pub queue: u64,
    /// Rejections per second since the previous point, null for the first point or when no
    /// node had two comparable samples.
    pub rejected_per_s: Option<f64>,
}

/// The cluster view of one pool, over all nodes.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ThreadPoolSummary.ts")]
pub struct ThreadPoolSummary {
    pub pool: String,
    pub nodes: u32,
    #[ts(type = "number")]
    pub active: u64,
    #[ts(type = "number")]
    pub threads: u64,
    #[ts(type = "number")]
    pub queue: u64,
    #[ts(type = "number")]
    pub rejected: u64,
    pub rejected_per_s: Option<f64>,
    #[ts(type = "number")]
    pub completed: u64,
    pub completed_per_s: Option<f64>,
    /// Largest known per-node queue size.
    #[ts(type = "number | null")]
    pub queue_size: Option<u64>,
    /// Up to 3 nodes with the longest queues (only non-empty queues).
    pub top_by_queue: Vec<ThreadPoolTopNode>,
    /// Up to 3 nodes with the most rejections (only those with rejections).
    pub top_by_rejections: Vec<ThreadPoolTopNode>,
    /// At most 60 points, oldest first.
    pub history: Vec<ThreadPoolPoint>,
}

/// Answer of `GET /api/c/{c}/threadpools`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ThreadPoolsResponse.ts")]
pub struct ThreadPoolsResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Samples in the history ring of this user and cluster.
    pub sample_count: u32,
    /// Seconds between the oldest and the newest sample.
    pub sample_span_s: f64,
    /// Per-pool cluster view over all nodes, busiest first (not affected by the filters).
    pub pools: Vec<ThreadPoolSummary>,
    /// Every pool name seen, sorted, for the filter.
    pub pool_names: Vec<String>,
    /// Rows matching the filters.
    pub total: u32,
    pub offset: u32,
    pub limit: u32,
    pub rows: Vec<ThreadPoolRow>,
    /// Derived from all rows, not affected by the filters.
    pub findings: Vec<OpsFinding>,
}

// ---------------------------------------------------------------- running tasks

/// Query string of `GET /api/c/{c}/tasks`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TasksQuery.ts")]
pub struct TasksQuery {
    /// `all` (default), `bulk`, `search`, `reindex`, `snapshots`, `merge`, or `long` (running at
    /// least 30 s).
    pub preset: Option<String>,
    /// Case-insensitive substring of the node name or id.
    pub node: Option<String>,
    /// Case-insensitive substring of the action.
    pub action: Option<String>,
    #[ts(type = "number | null")]
    pub min_ms: Option<u64>,
    /// Exact parent task id (`nodeId:number`): the children of one task.
    pub parent: Option<String>,
    /// Exact `X-Opaque-Id`.
    pub opaque_id: Option<String>,
    /// `running` (default), `node`, `action`, `description`, `parent`, `opaque`, or `cancellable`.
    pub sort: Option<String>,
    /// `asc` or `desc`; defaults to descending for `running` and ascending for the others. A missing
    /// value is last in both directions and ties are broken by task id.
    pub dir: Option<String>,
    /// `offset + limit` stays within 2,000.
    pub offset: Option<u32>,
    /// Defaults to 100, capped at 500.
    pub limit: Option<u32>,
}

/// One running task.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TaskRow.ts")]
pub struct TaskRow {
    /// `nodeId:number`.
    pub id: String,
    /// Node name when known, else the node id.
    pub node: String,
    pub node_id: String,
    pub action: String,
    /// Cut to about 500 characters; for bulk it starts with the request count and indices.
    pub description: Option<String>,
    #[ts(type = "number")]
    pub running_ms: u64,
    pub parent_id: Option<String>,
    /// The `X-Opaque-Id` header of the request that started the task.
    pub opaque_id: Option<String>,
    pub cancellable: bool,
    /// Number of tasks in the whole task list that name this one as parent.
    pub children: u32,
}

/// Tasks of one node (matching tasks).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TaskNodeSummary.ts")]
pub struct TaskNodeSummary {
    pub node: String,
    pub tasks: u32,
    #[ts(type = "number")]
    pub max_running_ms: u64,
}

/// Tasks of one action (matching tasks).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TaskActionSummary.ts")]
pub struct TaskActionSummary {
    pub action: String,
    pub tasks: u32,
    #[ts(type = "number")]
    pub max_running_ms: u64,
}

/// Answer of `GET /api/c/{c}/tasks`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TasksResponse.ts")]
pub struct TasksResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Tasks Elasticsearch listed (before the preset and filters).
    pub total_all: u32,
    /// Tasks matching the preset and filters.
    pub total: u32,
    pub offset: u32,
    pub limit: u32,
    /// True when the list was cut: more than 50,000 tasks, or a page beyond the 2,000 row cap.
    pub truncated: bool,
    pub rows: Vec<TaskRow>,
    /// Over the matching tasks, the most tasks first (at most 50).
    pub by_node: Vec<TaskNodeSummary>,
    /// Over the matching tasks, the most tasks first (at most 50).
    pub by_action: Vec<TaskActionSummary>,
    pub findings: Vec<OpsFinding>,
}

/// Answer of `POST /api/c/{c}/tasks/{task_id}/cancel`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CancelTaskResponse.ts")]
pub struct CancelTaskResponse {
    pub task_id: String,
    /// Tasks Elasticsearch reports as asked to cancel (the task and its children).
    pub cancelled: u32,
    /// At most 5 failure reasons, cut to 200 characters.
    pub failures: Vec<String>,
}

// ---------------------------------------------------------------- master queue

/// Query string of `GET /api/c/{c}/pending-tasks`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PendingTasksQuery.ts")]
pub struct PendingTasksQuery {
    /// Defaults to 100, capped at 500.
    pub limit: Option<u32>,
}

/// Pending master tasks of one priority.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PendingPriorityCount.ts")]
pub struct PendingPriorityCount {
    pub priority: String,
    pub count: u32,
}

/// One task in the master's queue.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PendingTaskRow.ts")]
pub struct PendingTaskRow {
    #[ts(type = "number")]
    pub insert_order: u64,
    pub priority: String,
    /// Cut to 300 characters.
    pub source: String,
    #[ts(type = "number")]
    pub time_in_queue_ms: u64,
    pub executing: bool,
}

/// Answer of `GET /api/c/{c}/pending-tasks` (`_cluster/pending_tasks`).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PendingTasksResponse.ts")]
pub struct PendingTasksResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    pub count: u32,
    /// Highest priority first (`immediate`, `urgent`, `high`, `normal`, `low`, `languid`).
    pub by_priority: Vec<PendingPriorityCount>,
    pub executing: u32,
    /// The longest time any task has been in the queue.
    #[ts(type = "number")]
    pub max_time_in_queue_ms: u64,
    /// The longest waiting first, at most `limit` rows.
    pub rows: Vec<PendingTaskRow>,
    pub truncated: bool,
}

// ---------------------------------------------------------------- indexing pressure

/// One node's indexing pressure.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexingPressureRow.ts")]
pub struct IndexingPressureRow {
    pub node: String,
    #[ts(type = "number")]
    pub coordinating_bytes: u64,
    #[ts(type = "number")]
    pub primary_bytes: u64,
    #[ts(type = "number")]
    pub replica_bytes: u64,
    /// Coordinating plus primary, the figure the limit applies to.
    #[ts(type = "number")]
    pub combined_bytes: u64,
    /// `indexing_pressure.memory.limit` of the node (null when unknown).
    #[ts(type = "number | null")]
    pub limit_bytes: Option<u64>,
    /// Replicas may use 1.5 times the limit.
    #[ts(type = "number | null")]
    pub replica_limit_bytes: Option<u64>,
    /// `combined_bytes` as a percent of the limit.
    pub combined_percent: Option<f64>,
    pub replica_percent: Option<f64>,
    /// Cumulative bytes since the node started.
    #[ts(type = "number")]
    pub coordinating_total_bytes: u64,
    #[ts(type = "number")]
    pub primary_total_bytes: u64,
    #[ts(type = "number")]
    pub replica_total_bytes: u64,
    /// Cumulative rejections since the node started.
    #[ts(type = "number")]
    pub coordinating_rejections: u64,
    #[ts(type = "number")]
    pub primary_rejections: u64,
    #[ts(type = "number")]
    pub replica_rejections: u64,
    /// All three kinds together, per second over the recent samples.
    pub rejections_per_s: Option<f64>,
}

/// Answer of `GET /api/c/{c}/indexing-pressure`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexingPressureResponse.ts")]
pub struct IndexingPressureResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    pub sample_count: u32,
    pub sample_span_s: f64,
    /// Highest combined percent first, then by node name.
    pub rows: Vec<IndexingPressureRow>,
    #[ts(type = "number")]
    pub total_rejections: u64,
    pub rejections_per_s: Option<f64>,
    pub findings: Vec<OpsFinding>,
}

// ---------------------------------------------------------------- hot threads

/// Query string of `GET /api/c/{c}/hot-threads`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HotThreadsQuery.ts")]
pub struct HotThreadsQuery {
    /// Exact node name or id (no wildcards or lists).
    pub node: Option<String>,
}

/// Answer of `GET /api/c/{c}/hot-threads`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HotThreadsResponse.ts")]
pub struct HotThreadsResponse {
    pub node: String,
    /// The plain text of Elasticsearch, cut to about 200 KB.
    pub text: String,
    pub truncated: bool,
}
