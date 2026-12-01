//! Types of the force merge advisor: `GET /api/c/{c}/forcemerge/advice` (per index) and
//! `GET /api/c/{c}/forcemerge/ilm` (per ILM policy). Types only, no logic.
//!
//! Only codes and numbers are returned; the wording of verdicts and reasons lives in the
//! frontend.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What the advisor says about one index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "ForceMergeVerdict.ts")]
pub enum ForceMergeVerdict {
    Recommended,
    Optional,
    NotUseful,
    /// Still written to (write index of a data stream or alias, or an index that is indexing now).
    DoNotWriteIndex,
    /// Left out without reading its segments (closed, frozen, system, too small, too young, ...).
    Skipped,
}

/// Query string of `GET /api/c/{c}/forcemerge/advice`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ForceMergeQuery.ts")]
pub struct ForceMergeQuery {
    pub offset: Option<u32>,
    /// Defaults to 50, capped at 200.
    pub limit: Option<u32>,
    /// One verdict (snake_case); empty or absent lists every index.
    pub verdict: Option<String>,
    /// Case-insensitive part of the index name.
    pub q: Option<String>,
}

/// One index with its verdict and the numbers behind it. Fields that need the segments are null
/// for an index whose segments were not read (verdict `skipped` and `do_not_write_index`).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ForceMergeRow.ts")]
pub struct ForceMergeRow {
    pub index: String,
    pub verdict: ForceMergeVerdict,
    /// Reason codes, most important first (for example `many_segments`, `high_deleted`,
    /// `few_segments`, `disk_low`, `write_index`, `recent_indexing`, `closed`, `short_lifetime`).
    pub reasons: Vec<String>,
    pub primaries: u32,
    pub replicas: u32,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub pri_size_bytes: Option<u64>,
    /// The largest primary shard.
    #[ts(type = "number | null")]
    pub shard_bytes: Option<u64>,
    /// Average and largest number of segments of a primary shard.
    pub segments_avg: Option<f64>,
    pub segments_max: Option<u32>,
    /// Segments per shard after the merge (always 1).
    pub segments_target: u32,
    /// Deleted documents in the primary segments and their share of all documents there.
    #[ts(type = "number | null")]
    pub deleted_docs: Option<u64>,
    pub deleted_percent: Option<f64>,
    /// Estimated bytes a merge frees (deleted share of every primary segment), all copies.
    #[ts(type = "number | null")]
    pub reclaim_bytes: Option<u64>,
    /// Free disk space a merge may need at the same time on one node (the largest shard of the
    /// index on that node).
    #[ts(type = "number | null")]
    pub transient_bytes: Option<u64>,
    /// Free space of the node with the least room among the nodes that hold a copy.
    #[ts(type = "number | null")]
    pub node_free_bytes: Option<u64>,
    pub node: Option<String>,
    /// Days since rollover (ILM) or creation.
    pub age_days: Option<f64>,
    /// Days until ILM or the data stream retention deletes the index.
    pub remaining_days: Option<f64>,
    pub policy: Option<String>,
    pub phase: Option<String>,
}

/// A remark about the whole cluster or about the quality of the answer.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ForceMergeNote.ts")]
pub struct ForceMergeNote {
    /// `busy_merging`, `rates_unknown`, `ilm_unknown`, `capped`.
    pub code: String,
    /// `info` or `warning`.
    pub level: String,
    pub value: Option<f64>,
}

/// The thresholds in effect (from the `[force_merge]` section).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ForceMergeThresholds.ts")]
pub struct ForceMergeThresholds {
    pub min_segments_per_shard: u32,
    pub min_deleted_percent: u32,
    pub min_age_days: u32,
    pub min_remaining_lifetime_days: u32,
    pub min_shard_gb: u32,
    pub max_candidates: u32,
}

/// Answer of `GET /api/c/{c}/forcemerge/advice`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ForceMergeResponse.ts")]
pub struct ForceMergeResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Open indices that can be listed (closed ones are counted as skipped).
    pub total: u32,
    pub matched: u32,
    pub offset: u32,
    pub rows: Vec<ForceMergeRow>,
    /// Indices that passed the pre-filter and may be analyzed.
    pub candidates: u32,
    /// How many of them had their segments read for this answer.
    pub analyzed: u32,
    /// More candidates than `max_candidates`: only the largest ones are analyzed for a verdict filter.
    pub capped: bool,
    pub notes: Vec<ForceMergeNote>,
    pub thresholds: ForceMergeThresholds,
}

/// A policy that has a forcemerge action.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ForceMergeIlmPolicy.ts")]
pub struct ForceMergeIlmPolicy {
    pub name: String,
    /// Phases that have a forcemerge action.
    pub phases: Vec<String>,
    pub in_use_indices: u32,
    pub in_use_data_streams: u32,
}

/// One finding about a policy.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ForceMergeIlmFinding.ts")]
pub struct ForceMergeIlmFinding {
    pub policy: String,
    /// `forcemerge_in_hot`, `forcemerge_before_delete`, or `segments_pile_up` (a policy without a
    /// forcemerge action whose warm or cold indices pile up segments).
    pub code: String,
    /// `warning` or `info`.
    pub severity: String,
    /// The phase that has the forcemerge action.
    pub phase: String,
    /// `min_age` of that phase and of the warm phase (for the snippet), as the policy states them.
    pub phase_min_age: String,
    pub warm_min_age: Option<String>,
    pub has_warm_phase: bool,
    /// Days between the start of the phase and the delete phase.
    pub days_to_delete: Option<f64>,
    pub in_use_indices: u32,
    pub in_use_data_streams: u32,
    /// `segments_pile_up` only: sampled indices at or above the segment threshold. For this code
    /// `phase` is the phase (warm or cold) with the most of them.
    pub indices_counted: Option<u32>,
    /// `segments_pile_up` only: their average segments per primary shard.
    pub segments_avg: Option<f64>,
    /// `segments_pile_up` only: the numbers come from the sampled candidates, not every index.
    pub sampled: Option<bool>,
}

/// Answer of `GET /api/c/{c}/forcemerge/ilm`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ForceMergeIlmResponse.ts")]
pub struct ForceMergeIlmResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    pub policies_total: u32,
    pub policies: Vec<ForceMergeIlmPolicy>,
    pub findings: Vec<ForceMergeIlmFinding>,
    /// `min_remaining_lifetime_days` in effect.
    pub min_remaining_lifetime_days: u32,
    /// `min_age_days` in effect (a suggested `min_age` of a new warm phase).
    pub min_age_days: u32,
}
