//! Types of the cluster health check page: `GET /api/c/{c}/healthcheck`. Types only, no logic.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "HealthCheckStatus.ts")]
pub enum HealthCheckStatus {
    Ok,
    Warning,
    Critical,
    /// The check could not run (no privilege, or the call failed); never a false OK.
    NotChecked,
    /// The feature the check is about is not in use on this cluster.
    NotUsed,
}

/// Where the UI can send the user to fix the problem: a tab id of the cluster view and an
/// optional route argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HealthCheckLink.ts")]
pub struct HealthCheckLink {
    pub tab: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub arg: Option<String>,
}

/// The offenders of one check: a small table (at most 10 rows).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HealthCheckDetail.ts")]
pub struct HealthCheckDetail {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// An optional explanation per row (same order), shown as a tooltip; empty when no row has
    /// one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tips: Option<Vec<String>>,
    /// How many offenders there are in all (the rows are only the worst ones).
    pub total: u32,
}

/// One Elasticsearch call a check needs and what grants it. Set on a check that was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HealthCheckNeed.ts")]
pub struct HealthCheckNeed {
    /// The call, for example `GET _slm/policy`.
    pub call: String,
    /// What grants it with Elasticsearch security, for example `the cluster privilege "read_slm"`.
    pub privilege: String,
    /// The action (pattern) that a ReadonlyREST ACL block has to allow, for example
    /// `cluster:admin/slm/get`.
    pub action: String,
}

/// One check and its result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HealthCheckItem.ts")]
pub struct HealthCheckItem {
    /// Stable id, for example `disk_watermarks`.
    pub id: String,
    pub title: String,
    pub status: HealthCheckStatus,
    /// One line with the numbers (or the reason a check was not run).
    pub summary: String,
    /// Extra remark, for example that a counter is cumulative since the node started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<HealthCheckDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub link: Option<HealthCheckLink>,
    /// The calls of a check that was refused, each with the privilege and the ReadonlyREST
    /// action that would grant it (the UI shows both variants).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub needs: Option<Vec<HealthCheckNeed>>,
}

/// How many checks ended in each status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HealthCheckCounts.ts")]
pub struct HealthCheckCounts {
    pub ok: u32,
    pub warning: u32,
    pub critical: u32,
    pub not_checked: u32,
    pub not_used: u32,
}

/// Answer of `GET /api/c/{c}/healthcheck`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HealthCheckResponse.ts")]
pub struct HealthCheckResponse {
    /// When the run finished (epoch milliseconds); a cached run keeps its time for 15 seconds.
    #[ts(type = "number")]
    pub taken_at: i64,
    pub counts: HealthCheckCounts,
    pub checks: Vec<HealthCheckItem>,
    /// Ids of the checks that the configuration switched off (`[health_check] disabled`); they
    /// were not run and are in neither `checks` nor `counts`.
    #[serde(default)]
    pub disabled: Vec<String>,
}
