//! Types of the ILM screen (ARCHITECTURE 5.20): the global status, the paged policy list, one
//! policy, the paged explain table of indices, the explain of one index, and the bodies of the
//! per-index actions. Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// `GET /api/c/{c}/ilm/status`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmStatus.ts")]
pub struct IlmStatus {
    /// `RUNNING`, `STOPPING`, or `STOPPED` (Elasticsearch's own words).
    pub operation_mode: String,
}

// ---- policies ----

/// Query string of `GET /api/c/{c}/ilm/policies`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmPolicyQuery.ts")]
pub struct IlmPolicyQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// `name` (default), `version`, `modified`, `phases`, `indices`, `data_streams`,
    /// `templates`, `retention` (total time until delete), `hot`, `warm`, `cold`, `frozen`,
    /// or `delete` (the duration in that tier; a policy that never deletes sorts as the
    /// longest), or `data` (the size of the indices that use the policy; implies `usage`);
    /// unknown is a 400.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Case-insensitive substring of the policy name, or a glob over the whole name when it
    /// contains `*`.
    pub q: Option<String>,
    /// Fill `data_bytes` of the rows (needs the cluster snapshot; off by default so that the
    /// retention view never waits for it).
    pub usage: Option<bool>,
}

/// One phase of a policy in the list: which phase, when it starts, and what it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmPhaseSummary.ts")]
pub struct IlmPhaseSummary {
    /// `hot`, `warm`, `cold`, `frozen`, or `delete`.
    pub name: String,
    /// The `min_age` of the phase; `0ms` when the policy does not set one.
    pub min_age: String,
    /// The names of the actions of the phase, in the order Elasticsearch runs them.
    pub actions: Vec<String>,
}

/// How long a policy keeps an index in one tier (hot, warm, cold, or frozen).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmTierSpan.ts")]
pub struct IlmTierSpan {
    /// `hot`, `warm`, `cold`, or `frozen`.
    pub name: String,
    /// Milliseconds from the start of this phase to the start of the next phase the policy
    /// has (the delete phase counts); never negative. Null when no later phase exists: the
    /// index stays in this tier for good.
    #[ts(type = "number | null")]
    pub duration_ms: Option<i64>,
}

/// What a policy keeps and for how long, worked out from the `min_age` of its phases. Ages
/// count from the rollover when the policy rolls over, from the creation of the index
/// otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmRetention.ts")]
pub struct IlmRetention {
    /// The tiers the policy has, in run order; a phase the policy lacks is absent.
    pub tiers: Vec<IlmTierSpan>,
    /// The total age of an index when the delete phase starts (its `min_age`); null when the
    /// policy never deletes.
    #[ts(type = "number | null")]
    pub delete_after_ms: Option<i64>,
}

/// One row of the policy list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmPolicyRow.ts")]
pub struct IlmPolicyRow {
    pub name: String,
    #[ts(type = "number | null")]
    pub version: Option<u64>,
    /// When the policy was last changed, epoch milliseconds.
    #[ts(type = "number | null")]
    pub modified_ms: Option<i64>,
    pub phases: Vec<IlmPhaseSummary>,
    pub retention: IlmRetention,
    /// Indices that use the policy.
    pub in_use_indices: u32,
    pub in_use_data_streams: u32,
    /// Composable index templates that name the policy.
    pub in_use_templates: u32,
    /// Total size (primaries and replicas) of the indices that use the policy, from the cluster
    /// snapshot. Only with `usage`; null otherwise, and null when the sizes are unavailable.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub data_bytes: Option<u64>,
}

/// `GET /api/c/{c}/ilm/policies`: a window of the sorted, searched list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmPolicyWindow.ts")]
pub struct IlmPolicyWindow {
    /// The fetch time in epoch milliseconds (also in the `ETag`).
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    pub total: u32,
    pub matched: u32,
    pub offset: u32,
    pub rows: Vec<IlmPolicyRow>,
    /// With `usage`: why the sizes are missing (the account may not list the indices, the
    /// snapshot could not be loaded); absent when they are there or were not asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub usage_note: Option<String>,
}

/// Who uses a policy. The lists are cut at 200 names each; the totals are exact.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmInUse.ts")]
pub struct IlmInUse {
    pub indices: Vec<String>,
    pub data_streams: Vec<String>,
    pub templates: Vec<String>,
    pub indices_total: u32,
    pub data_streams_total: u32,
    pub templates_total: u32,
}

/// `GET /api/c/{c}/ilm/policies/{name}`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmPolicyDetail.ts")]
pub struct IlmPolicyDetail {
    pub name: String,
    #[ts(type = "number | null")]
    pub version: Option<u64>,
    #[ts(type = "number | null")]
    pub modified_ms: Option<i64>,
    /// The policy as Elasticsearch stores it: `{"phases": {...}}`, possibly with `_meta`.
    #[ts(type = "Record<string, unknown>")]
    pub policy: Value,
    pub phases: Vec<IlmPhaseSummary>,
    pub in_use_by: IlmInUse,
}

// ---- indices ----

/// Query string of `GET /api/c/{c}/ilm/indices`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmIndexQuery.ts")]
pub struct IlmIndexQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// `index` (default), `policy`, `phase`, `action`, `step`, `age`, `failed`, `docs`,
    /// `pri_size`, `size`, or `reason`; unknown is a 400.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Free text over every column of the table: whitespace separated words that all have to be
    /// found (case-insensitive substrings), or `*` patterns that match one value whole. Runs on
    /// the cached table; Elasticsearch is always asked for all the indices.
    pub q: Option<String>,
    /// Only indices that have a policy; defaults to true.
    pub only_managed: Option<bool>,
    /// Only indices that have no policy. Conflicts with `only_managed=true` and `only_errors`
    /// (both are 400).
    pub only_unmanaged: Option<bool>,
    /// Only indices whose lifecycle step failed.
    pub only_errors: Option<bool>,
    /// Only this phase: `new`, `hot`, `warm`, `cold`, `frozen`, `delete`, or `completed`.
    pub phase: Option<String>,
    /// Only indices of this policy (exact name).
    pub policy: Option<String>,
}

/// The lifecycle state of one index, as far as the table and the summary need it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmIndexRow.ts")]
pub struct IlmIndexRow {
    pub index: String,
    /// False for an index that has no policy (the other fields are then null).
    pub managed: bool,
    pub policy: Option<String>,
    pub phase: Option<String>,
    pub action: Option<String>,
    pub step: Option<String>,
    /// Elasticsearch's own text for the age, such as `13.7h`.
    pub age: Option<String>,
    /// The date the age counts from, epoch milliseconds.
    #[ts(type = "number | null")]
    pub lifecycle_ms: Option<i64>,
    /// When the index entered the current phase, epoch milliseconds.
    #[ts(type = "number | null")]
    pub phase_time_ms: Option<i64>,
    /// The step that failed, when one did.
    pub failed_step: Option<String>,
    /// True when the step is `ERROR` or a failed step is recorded.
    pub failed: bool,
    /// The reason of the failure, or the waiting message of the step (at most 300 characters).
    pub reason: Option<String>,
    /// Whether Elasticsearch retries the failed step by itself.
    pub retryable: Option<bool>,
    pub retry_count: Option<u32>,
    /// Documents in the primary shards (`docs.count` of `_cat/indices`); null for a closed
    /// index or when the account may not read `_cat/indices`.
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    /// Bytes on disk of the primary shards only (`pri.store.size`).
    #[ts(type = "number | null")]
    pub pri_size_bytes: Option<u64>,
    /// Bytes on disk of the primaries and the replicas (`store.size`).
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
}

/// `GET /api/c/{c}/ilm/indices`: a window of the filtered, sorted table.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmIndexWindow.ts")]
pub struct IlmIndexWindow {
    /// The fetch time in epoch milliseconds (also in the `ETag`).
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Indices Elasticsearch returned for `only_managed` and `only_errors` (at most 50000 are
    /// kept); the free-text filter `q` runs on this table and shows in `matched`.
    pub total: u32,
    /// Rows after the phase and policy filters.
    pub matched: u32,
    pub offset: u32,
    /// True when Elasticsearch returned more indices than the 50000 kept.
    pub truncated: bool,
    pub rows: Vec<IlmIndexRow>,
}

/// `GET /api/c/{c}/indices/{name}/ilm`: the summary and the whole explain object of one index.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmIndexDetail.ts")]
pub struct IlmIndexDetail {
    pub summary: IlmIndexRow,
    /// The explain object of Elasticsearch for the index, with a long `stack_trace` cut.
    #[ts(type = "Record<string, unknown>")]
    pub explain: Value,
}

// ---- actions ----

/// A step an index is on: all three parts are required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmStepKey.ts")]
#[serde(deny_unknown_fields)]
pub struct IlmStepKey {
    pub phase: String,
    pub action: String,
    pub name: String,
}

/// The step to move to: the phase is required, the action and the name narrow it down (a name
/// needs an action).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmNextStep.ts")]
#[serde(deny_unknown_fields)]
pub struct IlmNextStep {
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
}

/// Body of `POST /api/c/{c}/ilm/indices/{name}/move`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmMoveRequest.ts")]
#[serde(deny_unknown_fields)]
pub struct IlmMoveRequest {
    pub current_step: IlmStepKey,
    pub next_step: IlmNextStep,
}

/// Body of `POST /api/c/{c}/ilm/indices/{name}/assign`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmAssignRequest.ts")]
#[serde(deny_unknown_fields)]
pub struct IlmAssignRequest {
    pub policy: String,
    /// Sets `index.lifecycle.rollover_alias` too (policies with a rollover action on an index
    /// that is not part of a data stream).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rollover_alias: Option<String>,
}
