//! Types of the "Relocating" tab: active shard moves, planned moves, the throttling context,
//! and the allocation explain (ARCHITECTURE 5.16). Types only, no logic.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Query string of `GET /api/c/{c}/relocations` (active moves).
///
/// Sort fields: `index` (default), `shard`, `reason`, `type`, `stage`, `source`, `target`,
/// `progress` (bytes percent), `bytes` (bytes to copy), `files` (files percent), `time`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocationQuery.ts")]
pub struct RelocationQuery {
    pub offset: Option<u32>,
    /// Defaults to 100, capped at 500.
    pub limit: Option<u32>,
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Case-insensitive substring over index, node names, reason, type, and stage; a glob over
    /// each of the index and node names when it contains `*`.
    pub q: Option<String>,
}

/// One active recovery from `_cat/recovery?active_only=true`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocationRow.ts")]
pub struct RelocationRow {
    pub index: String,
    pub shard: u32,
    /// Whether the recovering copy is a primary, when that is known: from the snapshot for a
    /// relocation, by the kind of recovery for the others (null for a snapshot restore).
    pub primary: Option<bool>,
    /// Why the copy is being recovered: `relocation` (a shard moving between nodes, confirmed by
    /// the cluster snapshot), `replica_recovery` (a peer recovery that is not a known relocation,
    /// usually a new or rebuilt replica), `primary_recovery` (from the local store),
    /// `snapshot_restore`, `new_shard` (empty store), or `other`.
    pub reason: String,
    /// The ES recovery type: `peer`, `snapshot`, `existing_store`, `empty_store`, ...
    pub recovery_type: String,
    /// `init`, `index`, `verify_index`, `translog`, `finalize`, `done`, as ES reports it.
    pub stage: String,
    /// Null when the recovery has no source node (ES prints `n/a`).
    pub source_node: Option<String>,
    pub target_node: Option<String>,
    /// Percent of the bytes to copy that are done (0-100), null when ES reports none.
    pub bytes_percent: Option<f64>,
    #[ts(type = "number | null")]
    pub bytes_recovered: Option<u64>,
    /// Bytes this recovery has to copy (ES column `bytes`).
    #[ts(type = "number | null")]
    pub bytes_to_copy: Option<u64>,
    pub files_percent: Option<f64>,
    #[ts(type = "number | null")]
    pub files_recovered: Option<u64>,
    /// Files this recovery has to copy (ES column `files`).
    #[ts(type = "number | null")]
    pub files_to_copy: Option<u64>,
    pub translog_percent: Option<f64>,
    /// Elapsed time of the recovery.
    #[ts(type = "number | null")]
    pub time_ms: Option<u64>,
}

/// Totals over all active recoveries (not only the filtered ones).
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocationSummary.ts")]
pub struct RelocationSummary {
    /// Recoveries confirmed as relocations.
    pub relocating: u32,
    /// All other active recoveries (initializing replicas, restores, ...).
    pub other: u32,
    #[ts(type = "number")]
    pub bytes_recovered: u64,
    #[ts(type = "number")]
    pub bytes_to_copy: u64,
    /// `bytes_to_copy - bytes_recovered`, never negative.
    #[ts(type = "number")]
    pub bytes_remaining: u64,
}

/// Moves into and out of one node.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocationNode.ts")]
pub struct RelocationNode {
    pub name: String,
    /// Active recoveries with this node as the target.
    pub incoming: u32,
    /// Active recoveries with this node as the source.
    pub outgoing: u32,
}

/// Answer of `GET /api/c/{c}/relocations`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocationsResponse.ts")]
pub struct RelocationsResponse {
    /// Fetch time of the (briefly cached) recovery table, epoch ms.
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Active recoveries kept (at most 20,000).
    pub total: u32,
    /// After the `q` filter.
    pub matched: u32,
    pub offset: u32,
    /// True when ES listed more than the 20,000 rows kept.
    pub truncated: bool,
    pub summary: RelocationSummary,
    /// Nodes with at least one move, busiest first, at most 100.
    pub nodes: Vec<RelocationNode>,
    /// Nodes with at least one move, before the cap of `nodes`.
    pub nodes_total: u32,
    pub rows: Vec<RelocationRow>,
}

// ---- planned moves ----

/// Query string of `GET /api/c/{c}/relocations/planned`. Sort fields: `index` (default),
/// `shard`, `from`, `to`, `bytes` (estimated size of the copy; unknown sizes sort last).
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlannedQuery.ts")]
pub struct PlannedQuery {
    pub offset: Option<u32>,
    /// Defaults to 100, capped at 500.
    pub limit: Option<u32>,
    pub sort: Option<String>,
    pub dir: Option<String>,
    /// Case-insensitive substring over index, from, and to; a glob when it contains `*`.
    pub q: Option<String>,
}

/// One shard copy the master plans to move (current node differs from the desired one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlannedMove.ts")]
pub struct PlannedMove {
    pub index: String,
    pub shard: u32,
    /// Whether the moving copy is a primary; null when ES does not say.
    pub primary: Option<bool>,
    /// Node name (the node id when the name is unknown).
    pub from: Option<String>,
    pub to: Option<String>,
    /// Estimated bytes the move transfers: the store size of the copy on the source node in the
    /// last cluster snapshot. Null when that copy cannot be found there (counted in
    /// `moves_unknown_size`). A replica may reuse data already on the target, so this is an
    /// upper estimate.
    #[ts(type = "number | null")]
    pub bytes: Option<u64>,
}

/// What the planned moves send to one target node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlannedTargetNode.ts")]
pub struct PlannedTargetNode {
    pub name: String,
    /// Planned moves with this node as the target (all moves, not only the capped list).
    #[ts(type = "number")]
    pub moves: u64,
    /// Estimated bytes due to arrive (moves with an unknown size count as 0).
    #[ts(type = "number")]
    pub bytes: u64,
}

/// What the planned moves take from one source node (the input of the time estimate).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlannedSourceNode.ts")]
pub struct PlannedSourceNode {
    pub name: String,
    /// Planned moves with this node as the source (all moves, not only the capped list).
    #[ts(type = "number")]
    pub moves: u64,
    /// Estimated bytes due to leave (moves with an unknown size count as 0).
    #[ts(type = "number")]
    pub bytes: u64,
}

/// The `stats` of the desired balance, as ES reports them (every field optional).
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlannedStats.ts")]
pub struct PlannedStats {
    /// True while a desired-balance computation is running.
    pub computation_active: Option<bool>,
    /// `computation_active` is false and every submitted computation was executed.
    pub converged: Option<bool>,
    #[ts(type = "number | null")]
    pub computation_submitted: Option<u64>,
    #[ts(type = "number | null")]
    pub computation_executed: Option<u64>,
    #[ts(type = "number | null")]
    pub computation_iterations: Option<u64>,
    #[ts(type = "number | null")]
    pub computed_shard_movements: Option<u64>,
    #[ts(type = "number | null")]
    pub computation_time_in_millis: Option<u64>,
    #[ts(type = "number | null")]
    pub reconciliation_time_in_millis: Option<u64>,
    #[ts(type = "number | null")]
    pub unassigned_shards: Option<u64>,
    #[ts(type = "number | null")]
    pub total_allocations: Option<u64>,
    #[ts(type = "number | null")]
    pub undesired_allocations: Option<u64>,
    pub undesired_allocations_ratio: Option<f64>,
}

/// Answer of `GET /api/c/{c}/relocations/planned`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlannedResponse.ts")]
pub struct PlannedResponse {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// False when the internal API is missing, refused, or answers with a shape this version of
    /// aperio does not understand; `reason` says which.
    pub available: bool,
    pub reason: Option<String>,
    /// The HTTP status ES answered with, when `available` is false because of one.
    pub es_status: Option<u16>,
    pub stats: Option<PlannedStats>,
    /// Planned moves found in the whole answer, before the cap.
    #[ts(type = "number")]
    pub total_moves: u64,
    /// True when `total_moves` exceeds the 5,000 moves kept; the kept ones are a sample.
    pub truncated: bool,
    /// Moves kept (at most 5,000).
    pub total: u32,
    /// After the `q` filter.
    pub matched: u32,
    pub offset: u32,
    /// Estimated bytes of ALL planned moves (`total_moves`), not only of the kept ones: the sum
    /// of the store sizes of the copies being moved, from the last cluster snapshot. An
    /// estimate: a replica may reuse data already on the target.
    #[ts(type = "number")]
    pub moves_bytes_total: u64,
    /// Planned moves (of all `total_moves`) whose copy was not found in the snapshot; they add 0
    /// to `moves_bytes_total`.
    #[ts(type = "number")]
    pub moves_unknown_size: u64,
    /// The target nodes with the most estimated bytes first (at most 100), over all moves.
    pub target_nodes: Vec<PlannedTargetNode>,
    /// Target nodes beyond the 100 in `target_nodes`.
    pub target_nodes_more: u32,
    /// The source nodes with the most estimated bytes first (at most 300), over all moves. The
    /// browser's time estimate needs them: recoveries from one node share its speed limit.
    pub source_nodes: Vec<PlannedSourceNode>,
    /// Source nodes beyond the 300 in `source_nodes`.
    pub source_nodes_more: u32,
    pub rows: Vec<PlannedMove>,
}

// ---- context: throttling settings ----

/// One throttling or rebalancing setting with its effective value.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocationSetting.ts")]
pub struct RelocationSetting {
    /// The full setting key, for example `cluster.routing.allocation.node_concurrent_recoveries`.
    pub key: String,
    /// The effective value as ES reports it (a string), null when no value is known.
    pub value: Option<String>,
    /// `transient`, `persistent`, `default`, or `unset`.
    pub source: String,
}

/// Answer of `GET /api/c/{c}/relocations/settings`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "RelocationSettings.ts")]
pub struct RelocationSettings {
    pub settings: Vec<RelocationSetting>,
    /// Whether the account may change cluster settings: `true` or `false` from
    /// `POST _security/user/_has_privileges` for the cluster privilege `manage`, `null` when
    /// that cannot be known (no `_security` API, a refusal, or a failure). `null` means the UI
    /// stays editable and a refused write names the missing privilege.
    pub can_edit: Option<bool>,
}

// ---- allocation explain ----

/// Query string of `GET /api/c/{c}/relocations/explain`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ExplainQuery.ts")]
pub struct ExplainQuery {
    pub index: Option<String>,
    pub shard: Option<u32>,
    /// Defaults to true.
    pub primary: Option<bool>,
}

/// One decider verdict.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ExplainDecider.ts")]
pub struct ExplainDecider {
    pub decider: String,
    pub decision: String,
    pub explanation: String,
}

/// A decision about the shard as a whole: allocate, remain, rebalance.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ExplainFact.ts")]
pub struct ExplainFact {
    /// `can_allocate`, `can_remain_on_current_node`, `can_rebalance_cluster`,
    /// `can_rebalance_to_other_node`, `move`.
    pub label: String,
    pub decision: Option<String>,
    pub explanation: Option<String>,
    pub deciders: Vec<ExplainDecider>,
}

/// The verdict for one candidate node.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ExplainNode.ts")]
pub struct ExplainNode {
    pub name: String,
    pub decision: String,
    pub weight_ranking: Option<u32>,
    pub deciders: Vec<ExplainDecider>,
}

/// Answer of `GET /api/c/{c}/relocations/explain`, a bounded digest of `_cluster/allocation/explain`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ExplainResponse.ts")]
pub struct ExplainResponse {
    pub index: String,
    pub shard: u32,
    pub primary: bool,
    /// `unassigned`, `started`, `initializing`, `relocating`.
    pub current_state: Option<String>,
    pub current_node: Option<String>,
    pub unassigned_reason: Option<String>,
    /// `unassigned_info.details`: what went wrong when the copy was last refused or failed.
    #[serde(default)]
    pub unassigned_details: Option<String>,
    pub last_allocation_status: Option<String>,
    pub facts: Vec<ExplainFact>,
    /// Verdicts per candidate node (at most 50, the best ranked first as ES lists them).
    pub nodes: Vec<ExplainNode>,
    /// Candidate nodes ES judged, all of them (`nodes` keeps at most 50).
    #[serde(default)]
    pub nodes_total: u32,
    /// The same verdicts for ALL nodes, with the nodes that got the same verdict and the same
    /// deciders collapsed into one group (at most 12 groups): the exact counts the advice needs
    /// on a cluster of 200 nodes.
    #[serde(default)]
    pub node_groups: Vec<ExplainNodeGroup>,
    /// True when there were more than 12 distinct groups; the rest are not listed.
    #[serde(default)]
    pub groups_truncated: bool,
    /// True when nodes or deciders were left out to keep the answer small.
    pub truncated: bool,
}

/// Nodes that received the same verdict from the same deciders.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ExplainNodeGroup.ts")]
pub struct ExplainNodeGroup {
    /// `yes`, `no`, `throttled`, `worse_balance`, ...
    pub decision: String,
    /// Nodes in the group (all of them).
    pub node_count: u32,
    /// The first nodes of the group, in ES's order (at most 8).
    pub names: Vec<String>,
    /// The deciders that said something other than yes, with the explanation of the first node
    /// of the group (the others differ only in numbers, such as the free space).
    pub deciders: Vec<ExplainDecider>,
}
