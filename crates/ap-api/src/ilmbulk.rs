//! Types of the bulk ILM policy change (ARCHITECTURE 5.22): the request that names the indices
//! and the change, the impact preview that comes before anything is written, and the plan of a
//! template update for the data streams involved. Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::{CapacityIlmTier, CapacitySwitchSource, IlmIndexQuery, IlmPhaseSummary, IndexFilter};

/// Which indices a bulk ILM change is about.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export, export_to = "IlmBulkTarget.ts")]
pub enum IlmBulkTarget {
    /// Concrete index names (at most 1000).
    Names { names: Vec<String> },
    /// Every backing index of one data stream (hidden `.ds-` indices included).
    DataStream { data_stream: String },
    /// Every index that is managed by this policy now ("move all from A to B").
    Policy { policy: String },
    /// The rows of the ILM indices table that match these filters (paging is ignored).
    IlmFilter { ilm_filter: IlmIndexQuery },
    /// The indices of the Indices table that match this filter.
    Filter { filter: IndexFilter },
}

/// What happens to the policy of the indices.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[ts(export, export_to = "IlmBulkChange.ts")]
pub enum IlmBulkChange {
    /// Assign or change: write `index.lifecycle.name`.
    Set { policy: String },
    /// Take the policy away (`_ilm/remove`): the lifecycle stops and the data stays where it is.
    Remove,
}

/// Body of `POST /api/c/{c}/ilm/bulk/preview` and `.../ilm/bulk/apply`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export, export_to = "IlmBulkRequest.ts")]
pub struct IlmBulkRequest {
    pub target: IlmBulkTarget,
    pub change: IlmBulkChange,
    /// `apply` only, mandatory there: the `to_change` the preview showed. The server answers 409
    /// when the selection now resolves to another number; nothing is written then.
    #[serde(default)]
    pub expected_count: Option<u32>,
    /// `apply` only: the user confirmed a change of more than `wide_threshold` indices.
    #[serde(default)]
    pub confirm_wide: bool,
}

/// Indices left out of the change, grouped by the reason.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmBulkSkip.ts")]
pub struct IlmBulkSkip {
    pub reason: String,
    pub indices: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    /// The first names (at most 5).
    pub examples: Vec<String>,
}

/// One index of the change (the preview lists the biggest ones).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmBulkIndex.ts")]
pub struct IlmBulkIndex {
    pub index: String,
    /// The policy now; `null` for an index without one.
    pub policy: Option<String>,
    pub phase: Option<String>,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
    /// The data stream the index backs, if any.
    pub data_stream: Option<String>,
}

/// A data stream that has backing indices in the change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmBulkStream.ts")]
pub struct IlmBulkStream {
    pub name: String,
    /// The composable index template of the stream.
    pub template: Option<String>,
    /// Backing indices of the stream that are in the change.
    pub indices: u32,
}

/// Bytes and indices that stay on one tier (a removed policy never moves them again).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmBulkTierStay.ts")]
pub struct IlmBulkTierStay {
    /// `hot`, `warm`, `cold`, or `frozen`.
    pub tier: String,
    pub indices: u32,
    #[ts(type = "number")]
    pub bytes: u64,
}

/// The impact of a bulk change, before anything is written.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmBulkPreview.ts")]
pub struct IlmBulkPreview {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// `set` or `remove`.
    pub mode: String,
    pub new_policy: Option<String>,
    /// Indices the target resolved to, before the skips.
    pub matched: u32,
    /// Indices that would be written; this is the `expected_count` of the apply.
    pub to_change: u32,
    #[ts(type = "number")]
    pub to_change_bytes: u64,
    pub skipped: Vec<IlmBulkSkip>,
    /// The current policies of the indices to change (`(none)` for unmanaged ones).
    pub by_policy: Vec<CapacitySwitchSource>,
    /// `set`: the Capacity planner's switch model, per tier (hot, warm, cold, frozen, and
    /// `delete` for data that is gone). Empty for `remove`.
    pub tiers: Vec<CapacityIlmTier>,
    /// `remove`: where the data stays for good. Empty for `set`.
    pub stays: Vec<IlmBulkTierStay>,
    /// `set`: the phases of the new policy.
    pub new_policy_phases: Vec<IlmPhaseSummary>,
    /// The biggest indices of the change (at most 25).
    pub sample: Vec<IlmBulkIndex>,
    pub warnings: Vec<String>,
    /// Data streams with backing indices in the change (at most 50); their templates keep
    /// handing the old policy to new backing indices.
    pub streams: Vec<IlmBulkStream>,
    pub streams_total: u32,
    /// True when `to_change` is above `wide_threshold`: the apply needs `confirm_wide`.
    pub wide: bool,
    pub wide_threshold: u32,
    /// The most indices one request may change.
    pub max_indices: u32,
}

/// Body of `POST /api/c/{c}/ilm/bulk/template-plan`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export, export_to = "IlmTemplatePlanRequest.ts")]
pub struct IlmTemplatePlanRequest {
    pub data_stream: String,
    pub policy: String,
}

/// Where the policy of a data stream comes from, and the edit that points it to another policy.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IlmTemplatePlan.ts")]
pub struct IlmTemplatePlan {
    pub data_stream: String,
    /// The composable index template of the stream.
    pub template: Option<String>,
    /// The policy a new backing index gets now (simulated), if any.
    pub current_policy: Option<String>,
    /// `composable` or `component`: the template that sets `index.lifecycle.name` and would be
    /// edited. `null` when `unsupported` says why not.
    pub source_kind: Option<String>,
    pub source_name: Option<String>,
    /// True when no template sets a policy now (the edit adds the setting to the stream's own
    /// template).
    pub adds_setting: bool,
    /// The body of the template as it is, and as it would be; send `after` back with
    /// `PUT templates/{kind}/{name}` (the same route and privilege as every template write).
    #[ts(type = "Record<string, unknown> | null")]
    pub before: Option<Value>,
    #[ts(type = "Record<string, unknown> | null")]
    pub after: Option<Value>,
    /// Data streams whose new backing indices take the policy from the same template (the
    /// requested one included), at most 50.
    pub shared_with: Vec<String>,
    pub shared_total: u32,
    /// Why the template cannot be edited here (the manual link still works).
    pub unsupported: Option<String>,
}
