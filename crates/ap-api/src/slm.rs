//! Types of the SLM screen (ARCHITECTURE 5.45): the snapshot lifecycle policies, the operation
//! mode, and the statistics. Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// `GET /api/c/{c}/slm/status`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlmStatus.ts")]
pub struct SlmStatus {
    /// `RUNNING`, `STOPPING`, or `STOPPED` (Elasticsearch's own words).
    pub operation_mode: String,
}

/// `GET /api/c/{c}/slm/stats`: the totals of `GET _slm/stats`; a figure Elasticsearch does not
/// report is null.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlmStats.ts")]
pub struct SlmStats {
    #[ts(type = "number | null")]
    pub retention_runs: Option<u64>,
    #[ts(type = "number | null")]
    pub retention_failed: Option<u64>,
    #[ts(type = "number | null")]
    pub retention_timed_out: Option<u64>,
    #[ts(type = "number | null")]
    pub retention_deletion_time_ms: Option<u64>,
    #[ts(type = "number | null")]
    pub total_snapshots_taken: Option<u64>,
    #[ts(type = "number | null")]
    pub total_snapshots_failed: Option<u64>,
    #[ts(type = "number | null")]
    pub total_snapshots_deleted: Option<u64>,
    #[ts(type = "number | null")]
    pub total_snapshot_deletion_failures: Option<u64>,
}

/// Query string of `GET /api/c/{c}/slm/policies`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlmPolicyQuery.ts")]
pub struct SlmPolicyQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// `name` (default), `schedule`, `repository`, `indices`, `last_success`, `last_failure`,
    /// `next_run`, `retention` (the `expire_after` age), `taken`, `failed`, `modified`, or
    /// `version`; unknown is a 400.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Free text over every column, or a glob over whole values when it contains `*`.
    pub q: Option<String>,
}

/// One policy of the list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlmPolicyRow.ts")]
pub struct SlmPolicyRow {
    pub name: String,
    #[ts(type = "number | null")]
    pub version: Option<u64>,
    /// Epoch milliseconds.
    #[ts(type = "number | null")]
    pub modified_ms: Option<i64>,
    /// The cron expression as stored.
    pub schedule: String,
    /// The pattern of the snapshot names (date math allowed), `policy.name` of Elasticsearch.
    pub snapshot_name: String,
    pub repository: String,
    /// The `config.indices` of the policy in a few words (`*` when it is not set).
    pub indices: String,
    pub include_global_state: Option<bool>,
    pub partial: Option<bool>,
    /// The retention rule in a few words, empty when the policy has none.
    pub retention: String,
    pub expire_after: Option<String>,
    #[ts(type = "number | null")]
    pub expire_after_ms: Option<i64>,
    pub min_count: Option<u32>,
    pub max_count: Option<u32>,
    #[ts(type = "number | null")]
    pub last_success_time_ms: Option<i64>,
    pub last_success_snapshot: Option<String>,
    #[ts(type = "number | null")]
    pub last_failure_time_ms: Option<i64>,
    pub last_failure_snapshot: Option<String>,
    /// The reason of the last failure, cut to 300 characters.
    pub last_failure_message: Option<String>,
    #[ts(type = "number | null")]
    pub next_run_time_ms: Option<i64>,
    /// The snapshot that is being taken right now, when Elasticsearch says so.
    pub in_progress: Option<String>,
    #[ts(type = "number | null")]
    pub snapshots_taken: Option<u64>,
    #[ts(type = "number | null")]
    pub snapshots_failed: Option<u64>,
    #[ts(type = "number | null")]
    pub snapshots_deleted: Option<u64>,
    #[ts(type = "number | null")]
    pub deletion_failures: Option<u64>,
}

/// `GET /api/c/{c}/slm/policies`: a window of the sorted, searched list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlmPolicyWindow.ts")]
pub struct SlmPolicyWindow {
    /// The fetch time in epoch milliseconds (also in the `ETag`).
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    pub total: u32,
    pub matched: u32,
    pub offset: u32,
    pub rows: Vec<SlmPolicyRow>,
}

/// `GET /api/c/{c}/slm/policies/{name}`: the policy as Elasticsearch stores it, for the editor.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SlmPolicyDetail.ts")]
pub struct SlmPolicyDetail {
    pub name: String,
    #[ts(type = "number | null")]
    pub version: Option<u64>,
    /// `{name, schedule, repository, config?, retention?}`: the body of `PUT _slm/policy/{id}`
    /// takes exactly this.
    #[ts(type = "Record<string, unknown>")]
    pub policy: Value,
}
