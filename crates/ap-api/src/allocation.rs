//! Types of the "Allocation" screen: why shards are not where they should be, or not allocated at
//! all (ARCHITECTURE 5.41), and of the advice catalog behind it (`ap_es::allocadvice`). Types only,
//! no logic.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ExplainNodeGroup;

/// How sure a diagnosis is. `U1` is the best; the wording of each level lives in the frontend.
///
/// - `U1` Confirmed: Elasticsearch itself names the cause of this shard as a whole, or lifting
///   this one cause opens at least one node according to the node-by-node verdicts.
/// - `U2` Very likely: the cause stops every node, but another cause stops them too, so it is
///   necessary and probably not sufficient.
/// - `U3` Likely: the cause stops some nodes only, or it comes from documentation and was never
///   seen on a live cluster.
/// - `U4` Possible: inferred from more than the decider text says (for example from the reason
///   code alone).
/// - `U5` Guess: not in the catalog; only the raw Elasticsearch text is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Uncertainty.ts")]
pub enum Uncertainty {
    U1,
    U2,
    U3,
    U4,
    U5,
}

/// Which question of the explain answer a finding answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "FindingPart.ts")]
pub enum FindingPart {
    /// Why an unassigned copy cannot be allocated.
    Allocate,
    /// Why a started copy may not stay where it is.
    Remain,
    /// Why the cluster does not rebalance it.
    Rebalance,
    /// Why a copy that has to leave cannot go to another node.
    Move,
    /// About the shard as a whole, not a decider (for example "the master waits for a node").
    Info,
}

/// Whether the controlling setting is a cluster setting or an index setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "SettingScope.ts")]
pub enum SettingScope {
    Cluster,
    Index,
}

/// The overall state of a shard copy, from the top-level answers of the explain API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "AdviceVerdict.ts")]
pub enum AdviceVerdict {
    /// Unassigned, and Elasticsearch says it can allocate it (it only has not yet).
    WillAllocate,
    /// Unassigned and no node may take it.
    Blocked,
    /// Unassigned and every possible node is busy with other recoveries.
    Throttled,
    /// Unassigned; the master waits on purpose (a node left, or information is outstanding).
    Delayed,
    /// Primary with no copy of its data left in the cluster.
    NoCopy,
    /// Started, but not allowed to stay, and it can move.
    CannotRemain,
    /// Started, not allowed to stay, and no node may take it.
    Stuck,
    /// Started and allowed to stay, but the cluster does not move it for a reason.
    WontRebalance,
    /// Started, allowed to stay, and as balanced as it can be.
    Balanced,
    /// The answer is in a shape the catalog does not cover.
    Unknown,
}

/// One named detail of a finding, for the wording (the filter text, the limit, the free space).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AdviceParam.ts")]
pub struct AdviceParam {
    pub name: String,
    pub value: String,
}

/// One cause found in an explain answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Finding.ts")]
pub struct Finding {
    /// Reason code the frontend words (`filter_require`, `disk_low`, `unknown`, ...).
    pub code: String,
    pub uncertainty: Uncertainty,
    /// The Elasticsearch decider, empty for a finding about the shard as a whole.
    pub decider: String,
    pub part: FindingPart,
    /// The setting that controls it, when there is one.
    pub setting: Option<String>,
    /// The value of that setting when the decider text names it.
    pub setting_value: Option<String>,
    pub setting_scope: Option<SettingScope>,
    pub params: Vec<AdviceParam>,
    /// Nodes this stops (0 for a finding about the shard as a whole).
    pub nodes: u32,
    /// Nodes where this is the only thing that stops the copy.
    pub nodes_sole: u32,
    /// Nodes Elasticsearch judged.
    pub nodes_total: u32,
    /// False when the entry comes from the documentation and was never seen on a live cluster.
    pub seen_live: bool,
    /// The Elasticsearch text, always for an unknown decider text, so nothing is hidden.
    pub raw: Option<String>,
}

/// What the catalog makes of one explain answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Advice.ts")]
pub struct Advice {
    pub verdict: AdviceVerdict,
    /// The most useful cause first. Empty when there is nothing to fix (`will_allocate`,
    /// `balanced`).
    pub findings: Vec<Finding>,
}

// ---- the screen ----

/// Why a shard is on the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "AllocationKind.ts")]
pub enum AllocationKind {
    /// The copy is unassigned.
    Unassigned,
    /// The copy is on a node that is not its desired one (the master plans to move it).
    Undesired,
    /// The user picked it.
    Picked,
}

/// Query string of `GET /api/c/{c}/allocation-problems`.
///
/// Sort fields: `kind` (default: unassigned first, then index and shard), `index`, `shard`,
/// `copy`, `state`, `node`, `desired`. The reason, certainty, and setting columns exist only
/// for the shards of the page that was explained, so the browser orders those.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AllocationQuery.ts")]
pub struct AllocationQuery {
    pub offset: Option<u32>,
    /// Defaults to 25, at most 30: every row of the page is explained.
    pub limit: Option<u32>,
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Index name filter: a case-insensitive substring, or a glob when it contains `*`.
    pub index: Option<String>,
    /// Node name filter, the same way. An unassigned shard is blocked from every node, so it
    /// always matches; a started copy matches when it is on a matching node or the master wants
    /// it on one.
    pub node: Option<String>,
    /// One shard to explain whatever its state: the index, the shard number, and the copy.
    pub pick_index: Option<String>,
    pub pick_shard: Option<u32>,
    /// Defaults to true (the primary).
    pub pick_primary: Option<bool>,
}

/// One shard copy of the list with what Elasticsearch said about it.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AllocationRow.ts")]
pub struct AllocationRow {
    pub index: String,
    pub shard: u32,
    pub primary: bool,
    /// `UNASSIGNED`, `STARTED`, `INITIALIZING`, `RELOCATING`.
    pub state: String,
    pub kind: AllocationKind,
    /// The node it is on now.
    pub node: Option<String>,
    /// The node the master wants it on (the desired balance), when known.
    pub desired: Option<String>,
    /// Why the copy became unassigned (`unassigned.reason` of the snapshot), for unassigned ones.
    pub unassigned_reason: Option<String>,
    /// False when the explanation is missing: see `explain_error`.
    pub explained: bool,
    /// Short English text when Elasticsearch refused or failed to explain this shard.
    pub explain_error: Option<String>,
    /// `unassigned_info.details` of the explain answer.
    pub unassigned_details: Option<String>,
    /// `unassigned_info.last_allocation_status` of the explain answer.
    pub last_allocation_status: Option<String>,
    pub advice: Option<Advice>,
    /// Nodes Elasticsearch judged for this shard.
    pub nodes_total: u32,
    /// The verdicts per node, collapsed into groups (see `ExplainNodeGroup`).
    pub node_groups: Vec<ExplainNodeGroup>,
    pub groups_truncated: bool,
}

/// What is known about the master's desired balance, the source of the "wants to be elsewhere"
/// shards.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AllocationDesired.ts")]
pub struct AllocationDesired {
    /// False when the internal desired-balance API did not answer for this account; then only
    /// unassigned shards and the picked one are listed.
    pub available: bool,
    pub reason: Option<String>,
    /// The HTTP status ES answered with, when `available` is false because of one.
    pub es_status: Option<u16>,
    /// Shards the master wants elsewhere, before the filters (all of them, also beyond the cap).
    #[ts(type = "number")]
    pub undesired: u64,
    /// True when the list of those is a sample (the cap is 5,000).
    pub truncated: bool,
}

/// What happened to the explain calls of the page.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AllocationExplainStatus.ts")]
pub struct AllocationExplainStatus {
    /// False when Elasticsearch refused the explain API to this account (every call was a 403).
    pub available: bool,
    pub reason: Option<String>,
    /// Shards of this answer that were explained.
    pub explained: u32,
    /// Shards of this answer whose explanation failed (each row says why).
    pub failed: u32,
    /// Explanations served from the cache of the last few seconds.
    pub cached: u32,
}

/// Answer of `GET /api/c/{c}/allocation-problems`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AllocationResponse.ts")]
pub struct AllocationResponse {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Shards on the list before the filters (unassigned plus the ones the master wants moved).
    pub total: u32,
    /// After the index and node filters.
    pub matched: u32,
    pub offset: u32,
    /// Unassigned shards among `total`.
    pub unassigned: u32,
    pub desired: AllocationDesired,
    pub explain: AllocationExplainStatus,
    /// The shard the user picked, explained, when there was one.
    pub picked: Option<AllocationRow>,
    pub rows: Vec<AllocationRow>,
}

/// Query string of `GET /api/c/{c}/relocations/planned-reasons`.
#[derive(Debug, Clone, Default, Deserialize, TS)]
#[ts(export, export_to = "PlannedReasonsQuery.ts")]
pub struct PlannedReasonsQuery {
    /// The planned moves to explain, at most 30: `index:shard:p` (primary) or `index:shard:r`
    /// (replica), separated by commas. Index names cannot contain `:` or `,`.
    pub moves: Option<String>,
}

/// Answer of `GET /api/c/{c}/relocations/planned-reasons`: why the planned moves of the visible
/// window of the Planned tab have not started, in the shape of the Allocation screen's rows.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlannedReasonsResponse.ts")]
pub struct PlannedReasonsResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    pub explain: AllocationExplainStatus,
    /// One row per requested move, in the order of the request (`kind` is `undesired`).
    pub rows: Vec<AllocationRow>,
}
