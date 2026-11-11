//! Types of the Capacity planner (analysis only, nothing is changed in the cluster): the
//! estimate of a move of indices between data tiers, and the "what if" of an edited ILM policy.
//! Types only, no logic. Sizes are bytes of the whole index including replicas unless a field
//! says "primary".

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A name matcher. `kind` is `exact`, `prefix`, `glob` (`*` and `?`), or `regex` (the whole name
/// must match; linear-time engine, an invalid or too large expression is a 400).
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityName.ts")]
pub struct CapacityName {
    pub kind: String,
    pub value: String,
}

/// Body of `POST /api/c/{c}/capacity/move`: which indices, to which tier, and the parameters of
/// the time estimate. Every filter is optional; the filters combine with AND.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityMoveRequest.ts")]
pub struct CapacityMoveRequest {
    /// Index names (data stream backing indices included).
    pub names: Option<CapacityName>,
    /// Indices that back a matching data stream.
    pub data_stream: Option<CapacityName>,
    /// Indices managed by a matching ILM policy (needs `_ilm/explain`; only fetched when used).
    pub ilm_policy: Option<CapacityName>,
    /// Only shards that sit now on this tier move: `hot`, `warm`, `cold`, or `frozen`. Unset:
    /// every shard that is not on the target tier.
    pub from_tier: Option<String>,
    /// `hot`, `warm`, `cold`, or `frozen`.
    pub to_tier: String,
    /// Index age from the creation date, in days.
    pub min_age_days: Option<f64>,
    pub max_age_days: Option<f64>,
    /// Smallest total size of an index to take into account.
    #[ts(type = "number | null")]
    pub min_size_bytes: Option<u64>,
    /// Include indices whose name starts with a dot (system and hidden). Default false.
    pub include_hidden: Option<bool>,
    pub params: Option<CapacityParams>,
}

/// Parameters of the estimate; every field overrides what the server worked out.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityParams.ts")]
pub struct CapacityParams {
    /// Recovery speed of one shard copy, bytes per second. Unset: the speed seen in the running
    /// recoveries, else the configured limit (a weaker estimate).
    #[ts(type = "number | null")]
    pub recovery_bytes_per_sec: Option<u64>,
    /// Recoveries that run at the same time on one node. Unset: the cluster setting.
    pub concurrent_per_node: Option<u32>,
    /// Size of an index after a force merge, as a fraction of today's size (0.1 to 1.0).
    /// Applies to the moved data only; unset or 1.0 means no change.
    pub forcemerge_factor: Option<f64>,
}

/// How many copies, and how much data.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityCount.ts")]
pub struct CapacityCount {
    pub primary: u32,
    pub replica: u32,
    pub total: u32,
    #[ts(type = "number")]
    pub primary_bytes: u64,
    #[ts(type = "number")]
    pub replica_bytes: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
}

/// One tier's disk capacity before and after the move (from the node table: `disk.total` and
/// `disk.used` of the nodes that carry the tier's role; a node with several tier roles counts
/// in each of them, `shared_nodes` says how many).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityTier.ts")]
pub struct CapacityTier {
    /// `hot`, `warm`, `cold`, or `frozen`.
    pub tier: String,
    pub nodes: u32,
    pub shared_nodes: u32,
    #[ts(type = "number")]
    pub disk_total: u64,
    #[ts(type = "number")]
    pub used_before: u64,
    /// Used space after the move, never below 0.
    #[ts(type = "number")]
    pub used_after: u64,
    /// Change in bytes (negative frees space).
    #[ts(type = "number")]
    pub delta: i64,
    pub used_pct_before: f64,
    pub used_pct_after: f64,
    /// After the move the tier is over the low, high, or flood stage disk watermark of the
    /// cluster (see `CapacityMoveResult::watermarks`): the tier's use passes the sum of the
    /// used bytes at which each of its nodes reaches the mark. Always false when the watermarks
    /// are switched off.
    pub over_low_after: bool,
    pub over_high_after: bool,
    #[serde(default)]
    pub over_flood_after: bool,
}

/// The estimated duration, an order of magnitude.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityDuration.ts")]
pub struct CapacityDuration {
    /// `observed` (speed of the recoveries running now), `settings` (the configured limit, a
    /// weaker estimate), `manual` (set in the request), or `unknown`.
    pub basis: String,
    /// Speed of one recovery.
    #[ts(type = "number | null")]
    pub per_recovery_bytes_per_sec: Option<u64>,
    /// Number of recoveries that can run at the same time: target nodes x concurrency, capped by
    /// the source nodes x concurrency and by the number of shard copies.
    pub parallel: u32,
    pub active_recoveries: u32,
    /// Seconds: the estimate and a range (half and double of the speed). `null` when unknown.
    #[ts(type = "number | null")]
    pub seconds: Option<u64>,
    #[ts(type = "number | null")]
    pub seconds_low: Option<u64>,
    #[ts(type = "number | null")]
    pub seconds_high: Option<u64>,
    pub note: String,
}

/// An index whose copies cannot all be placed on the target tier (two copies of a shard never
/// share a node).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityUnplaceable.ts")]
pub struct CapacityUnplaceable {
    pub index: String,
    /// Primary plus replicas of one shard.
    pub copies: u32,
    pub target_nodes: u32,
}

/// One source tier of the moving data.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacitySource.ts")]
pub struct CapacitySource {
    /// `hot`, `warm`, `cold`, `frozen`, or `other` (nodes without a tier role).
    pub tier: String,
    pub shards: u32,
    #[ts(type = "number")]
    pub bytes: u64,
}

/// One of the biggest indices of the selection.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityIndex.ts")]
pub struct CapacityIndex {
    pub name: String,
    #[ts(type = "number")]
    pub total_bytes: u64,
    #[ts(type = "number")]
    pub primary_bytes: u64,
    /// Shard copies that move.
    pub shards_moving: u32,
    /// The tier of the copies now (`mixed` when they differ).
    pub tier: String,
    pub age_days: Option<f64>,
}

/// Result of `POST /api/c/{c}/capacity/move`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityMoveResult.ts")]
pub struct CapacityMoveResult {
    /// Epoch ms of the snapshot the numbers come from.
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Indices that passed the filters.
    pub matched_indices: u32,
    /// Of those, indices with at least one copy that must move.
    pub moving_indices: u32,
    pub moving: CapacityCount,
    /// Copies of the matched indices that already sit on the target tier.
    pub already_on_target: CapacityCount,
    /// Where the moving copies come from now.
    pub sources: Vec<CapacitySource>,
    pub tiers: Vec<CapacityTier>,
    pub duration: CapacityDuration,
    pub unplaceable_count: u32,
    /// At most 20.
    pub unplaceable: Vec<CapacityUnplaceable>,
    /// The 25 biggest indices of the selection by moving bytes.
    pub top: Vec<CapacityIndex>,
    pub warnings: Vec<String>,
    /// The disk watermarks the tier figures use, and where they come from (`source`).
    pub watermarks: crate::Watermarks,
}

/// One phase of the edited policy; `null` leaves the phase as it is in the stored policy.
/// Ages are in days (fractions allowed). A phase that the stored policy does not have can be
/// added by giving it an age; `remove` drops a phase.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityPhaseEdit.ts")]
pub struct CapacityPhaseEdit {
    pub min_age_days: Option<f64>,
    pub remove: Option<bool>,
}

/// Body of `POST /api/c/{c}/capacity/ilm`: an edited copy of a stored policy (nothing is saved).
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityIlmRequest.ts")]
pub struct CapacityIlmRequest {
    /// Policy name, exact (the matcher form is used so that several policies can be checked).
    pub policy: CapacityName,
    pub warm: Option<CapacityPhaseEdit>,
    pub cold: Option<CapacityPhaseEdit>,
    pub frozen: Option<CapacityPhaseEdit>,
    pub delete: Option<CapacityPhaseEdit>,
    /// Force merge assumed in the warm phase: size after it as a fraction of today's size
    /// (0.1 to 1.0); unset or 1.0 means none. Applied to the edited policy only.
    pub forcemerge_factor: Option<f64>,
}

/// What a policy does to one tier.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityIlmTier.ts")]
pub struct CapacityIlmTier {
    /// `hot`, `warm`, `cold`, `frozen`, or `delete` (data that is gone).
    pub tier: String,
    /// Indices and bytes that the stored policy puts (or keeps) there now, and after the edit.
    pub indices_before: u32,
    pub indices_after: u32,
    #[ts(type = "number")]
    pub bytes_before: u64,
    #[ts(type = "number")]
    pub bytes_after: u64,
    /// `bytes_after - bytes_before`, negative frees space.
    #[ts(type = "number")]
    pub delta: i64,
    /// Time in the tier, days, per policy (`null` for the open-ended last phase).
    pub days_before: Option<f64>,
    pub days_after: Option<f64>,
    /// Steady state: the disk the tier needs when data keeps coming in at the daily rate below,
    /// before and after the edit; `null` when the rate is unknown.
    #[ts(type = "number | null")]
    pub steady_before: Option<u64>,
    #[ts(type = "number | null")]
    pub steady_after: Option<u64>,
}

/// Result of `POST /api/c/{c}/capacity/ilm`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityIlmResult.ts")]
pub struct CapacityIlmResult {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Policies that matched the request name.
    pub policies: Vec<String>,
    /// Managed indices of those policies.
    pub indices: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    /// Indices that stay where they are because ILM never moves an index back to an earlier
    /// phase (the edit would otherwise place them earlier), and their bytes.
    pub kept_count: u32,
    #[ts(type = "number")]
    pub kept_bytes: u64,
    /// Indices without a usable age (not started, errors); left out of the numbers.
    pub skipped: u32,
    pub tiers: Vec<CapacityIlmTier>,
    /// Daily ingest in bytes (whole index size by creation date over the last 14 days or the
    /// span of the data, whichever is shorter); `null` when there is not enough data.
    #[ts(type = "number | null")]
    pub daily_ingest_bytes: Option<u64>,
    pub warnings: Vec<String>,
}

/// An ad-hoc policy for the policy switch: the phases as ages in days, optionally starting from a
/// stored policy (`base`); a phase of the base can be changed or removed like in the what-if.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacityAdhocPolicy.ts")]
pub struct CapacityAdhocPolicy {
    /// Exact name of a stored policy to start from; unset: only the phases given below.
    pub base: Option<String>,
    pub warm: Option<CapacityPhaseEdit>,
    pub cold: Option<CapacityPhaseEdit>,
    pub frozen: Option<CapacityPhaseEdit>,
    pub delete: Option<CapacityPhaseEdit>,
}

/// Body of `POST /api/c/{c}/capacity/switch`: which indices, and the policy they would get.
/// Exactly one of `policy` (a stored policy, exact name) and `adhoc` must be set, else a 400.
/// The filters combine with AND; at least one of `names`, `data_stream`, `current_policy` is
/// required.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacitySwitchRequest.ts")]
pub struct CapacitySwitchRequest {
    pub names: Option<CapacityName>,
    pub data_stream: Option<CapacityName>,
    /// Indices managed now by a matching policy (unmanaged indices never match this filter).
    pub current_policy: Option<CapacityName>,
    /// Include indices whose name starts with a dot, except `.ds-` backing indices. Default false.
    pub include_hidden: Option<bool>,
    pub policy: Option<CapacityName>,
    pub adhoc: Option<CapacityAdhocPolicy>,
    /// As in the what-if: size after a force merge, applied to data that changes tier.
    pub forcemerge_factor: Option<f64>,
}

/// The indices of the selection that come from one current policy.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacitySwitchSource.ts")]
pub struct CapacitySwitchSource {
    /// The policy name, or `(none)` for the indices that have no ILM policy.
    pub policy: String,
    pub indices: u32,
    #[ts(type = "number")]
    pub bytes: u64,
}

/// Result of `POST /api/c/{c}/capacity/switch`. `tiers` has the same meaning as in the what-if
/// result: before = every selected index under its own current policy (an unmanaged index stays
/// on the tier of its nodes), after = all of them under the new policy.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CapacitySwitchResult.ts")]
pub struct CapacitySwitchResult {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// The stored policy name, or `(ad hoc)`.
    pub new_policy: String,
    /// Indices of the selection that were used in the numbers.
    pub selected: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    /// Selected indices without an ILM policy (flagged, included in the numbers), and their bytes.
    pub unmanaged: u32,
    #[ts(type = "number")]
    pub unmanaged_bytes: u64,
    pub by_policy: Vec<CapacitySwitchSource>,
    /// Indices that stay where they are because ILM never moves an index back to an earlier tier.
    pub kept_count: u32,
    #[ts(type = "number")]
    pub kept_bytes: u64,
    /// Managed indices without a usable lifecycle date, in an error step, or without a size.
    pub skipped: u32,
    pub tiers: Vec<CapacityIlmTier>,
    #[ts(type = "number | null")]
    pub daily_ingest_bytes: Option<u64>,
    pub warnings: Vec<String>,
}
