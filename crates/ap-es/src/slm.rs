//! The SLM screen (ARCHITECTURE 5.45): the snapshot lifecycle policies as a table kept in memory
//! for a few seconds and served in sorted, searched windows, one policy for the editor, the
//! operation mode, the statistics, and the validation of every write (policy put and delete,
//! execute now, start, stop, run retention).
//!
//! Policies are few (tens at most), so the whole answer of `GET _slm/policy` is parsed at once.
//! Bodies and snapshot names are never logged.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use ap_api::{SlmPolicyDetail, SlmPolicyQuery, SlmPolicyRow, SlmPolicyWindow, SlmStats, SlmStatus};
use serde_json::{Map, Value};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::path_segment;
use crate::error::EsError;
use crate::ilm::{WriteCall, age_to_ms, validate_policy_name};
use crate::query::{DEFAULT_LIMIT, MAX_LIMIT, QueryError};
use crate::search::{Flags, SearchIndex, Terms};
use crate::snapshot::now_ms;
use crate::snapshots::{validate_repository_name, validate_snapshot_name};

/// Characters of the reason of a failure kept in the table.
pub const MESSAGE_CAP: usize = 300;
/// Policies kept; more are dropped (a cluster has a handful).
pub const MAX_ROWS: usize = 5_000;
/// How long the policy table stays in memory.
pub use crate::ilm::TTL;

/// The `config` keys of a policy body (the snapshot request options of SLM).
const CONFIG_KEYS: [&str; 7] = [
    "indices",
    "ignore_unavailable",
    "include_global_state",
    "partial",
    "feature_states",
    "metadata",
    "expand_wildcards",
];

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

fn cmp_ci(a: &str, b: &str) -> Ordering {
    a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())
}

// ------------------------------------------------------------------ parsing

fn clip(text: &str) -> String {
    if text.chars().count() <= MESSAGE_CAP {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(MESSAGE_CAP).collect();
    out.push('…');
    out
}

/// The reason of a failure: `details` of Elasticsearch is a JSON text with a `reason`, or plain.
fn failure_message(details: &str) -> String {
    match serde_json::from_str::<Value>(details) {
        Ok(v) => v
            .get("reason")
            .and_then(Value::as_str)
            .map_or_else(|| clip(details), clip),
        Err(_) => clip(details),
    }
}

/// `config.indices` in a few words: a string or a list; `*` when the policy names none (all
/// indices, as Elasticsearch does).
fn indices_text(config: &Value) -> String {
    match config.get("indices") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Array(items)) => {
            let names: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            if names.is_empty() {
                "*".to_owned()
            } else {
                names.join(", ")
            }
        }
        _ => "*".to_owned(),
    }
}

/// The retention rule in a few words: `30d, 5 to 50 snapshots`.
pub fn retention_text(
    expire_after: Option<&str>,
    min_count: Option<u32>,
    max_count: Option<u32>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(e) = expire_after {
        parts.push(e.to_owned());
    }
    match (min_count, max_count) {
        (Some(a), Some(b)) => parts.push(format!("{a} to {b} snapshots")),
        (Some(a), None) => parts.push(format!("at least {a} snapshots")),
        (None, Some(b)) => parts.push(format!("at most {b} snapshots")),
        (None, None) => {}
    }
    parts.join(", ")
}

fn u64_of(v: Option<&Value>) -> Option<u64> {
    v.and_then(Value::as_u64)
}

fn row_of(name: &str, item: &Value) -> SlmPolicyRow {
    let policy = item.get("policy").cloned().unwrap_or(Value::Null);
    let config = policy.get("config").cloned().unwrap_or(Value::Null);
    let retention = policy.get("retention");
    let expire_after = retention
        .and_then(|r| r.get("expire_after"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let min_count = retention
        .and_then(|r| u64_of(r.get("min_count")))
        .and_then(|n| u32::try_from(n).ok());
    let max_count = retention
        .and_then(|r| u64_of(r.get("max_count")))
        .and_then(|n| u32::try_from(n).ok());
    let success = item.get("last_success");
    let failure = item.get("last_failure");
    let text = |v: Option<&Value>, key: &str| {
        v.and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let time = |v: Option<&Value>| {
        v.and_then(|o| o.get("time").or_else(|| o.get("start_time")))
            .and_then(Value::as_i64)
    };
    let in_progress = item
        .get("in_progress")
        .or_else(|| item.get("snapshot_in_progress"))
        .filter(|v| v.is_object())
        .and_then(|v| v.get("name").and_then(Value::as_str))
        .map(str::to_owned);
    let stats = item.get("stats");
    SlmPolicyRow {
        name: name.to_owned(),
        version: u64_of(item.get("version")),
        modified_ms: item.get("modified_date_millis").and_then(Value::as_i64),
        schedule: policy
            .get("schedule")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        snapshot_name: policy
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        repository: policy
            .get("repository")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        indices: indices_text(&config),
        include_global_state: config.get("include_global_state").and_then(Value::as_bool),
        partial: config.get("partial").and_then(Value::as_bool),
        retention: retention_text(expire_after.as_deref(), min_count, max_count),
        expire_after_ms: expire_after.as_deref().and_then(age_to_ms),
        expire_after,
        min_count,
        max_count,
        last_success_time_ms: time(success),
        last_success_snapshot: text(success, "snapshot_name"),
        last_failure_time_ms: time(failure),
        last_failure_snapshot: text(failure, "snapshot_name"),
        last_failure_message: text(failure, "details").map(|d| failure_message(&d)),
        next_run_time_ms: item.get("next_execution_millis").and_then(Value::as_i64),
        in_progress,
        snapshots_taken: u64_of(stats.and_then(|s| s.get("snapshots_taken"))),
        snapshots_failed: u64_of(stats.and_then(|s| s.get("snapshots_failed"))),
        snapshots_deleted: u64_of(stats.and_then(|s| s.get("snapshots_deleted"))),
        deletion_failures: u64_of(stats.and_then(|s| s.get("snapshot_deletion_failures"))),
    }
}

/// The policy list as an immutable table.
pub struct SlmTable {
    rows: Vec<SlmPolicyRow>,
    pub taken_at: i64,
    search: SearchIndex,
}

impl std::fmt::Debug for SlmTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlmTable")
            .field("rows", &self.rows.len())
            .finish()
    }
}

/// Builds the table from the answer of `GET _slm/policy`, sorted by name.
pub fn parse_policies(bytes: &[u8], taken_at: i64) -> Result<SlmTable, EsError> {
    let items: BTreeMap<String, Value> =
        serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut rows: Vec<SlmPolicyRow> = items
        .iter()
        .take(MAX_ROWS)
        .map(|(name, item)| row_of(name, item))
        .collect();
    rows.sort_by(|a, b| cmp_ci(&a.name, &b.name).then_with(|| a.name.cmp(&b.name)));
    Ok(SlmTable {
        rows,
        taken_at,
        search: SearchIndex::default(),
    })
}

/// Fetches and parses the policy list (no caching). An answer without policies is an empty
/// table.
pub async fn fetch_policies(client: &EsClient, auth: &BasicAuth) -> Result<SlmTable, EsError> {
    let bytes = client.get_bytes(auth, "/_slm/policy").await?;
    parse_policies(&bytes, now_ms())
}

// ------------------------------------------------------------------ the window

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    Schedule,
    Repository,
    Indices,
    LastSuccess,
    LastFailure,
    NextRun,
    Retention,
    Taken,
    Failed,
    Modified,
    Version,
}

impl Column {
    fn parse(name: &str) -> Result<Self, QueryError> {
        Ok(match name {
            "name" => Self::Name,
            "schedule" => Self::Schedule,
            "repository" => Self::Repository,
            "indices" => Self::Indices,
            "last_success" => Self::LastSuccess,
            "last_failure" => Self::LastFailure,
            "next_run" => Self::NextRun,
            "retention" => Self::Retention,
            "taken" => Self::Taken,
            "failed" => Self::Failed,
            "modified" => Self::Modified,
            "version" => Self::Version,
            other => return Err(bad(format!("unknown sort column {other:?}"))),
        })
    }
}

impl SlmTable {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The text the free-text filter searches, one lowercase string per policy: every column as
    /// the screen shows it. Built once per table.
    pub fn search_text(&self) -> &crate::search::RowText {
        self.search.of(&self.rows, Flags::Plain)
    }

    /// Search, sort, and cut one window.
    pub fn window(&self, query: &SlmPolicyQuery) -> Result<SlmPolicyWindow, QueryError> {
        let offset = query.offset.unwrap_or(0) as usize;
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let desc = match query.dir.as_deref() {
            None | Some("") | Some("asc") => false,
            Some("desc") => true,
            Some(other) => return Err(bad(format!("invalid dir {other:?} (use asc or desc)"))),
        };
        let column = match query.sort.as_deref().filter(|s| !s.is_empty()) {
            None => Column::Name,
            Some(name) => Column::parse(name)?,
        };
        let q = query.q.as_deref().unwrap_or("");
        if q.bytes().any(|b| b.is_ascii_control()) {
            return Err(bad("q must not contain control characters"));
        }
        let terms = Terms::new(Some(q));
        let text = self.search_text();
        let mut ids: Vec<u32> = (0..self.rows.len() as u32)
            .filter(|&i| terms.is_any() || terms.matches(text.get(i as usize)))
            .collect();
        self.sort_ids(&mut ids, column, desc);
        let matched = ids.len();
        let end = matched.min(offset.saturating_add(limit));
        let rows = ids[offset.min(end)..end]
            .iter()
            .map(|&i| self.rows[i as usize].clone())
            .collect();
        Ok(SlmPolicyWindow {
            version: u64::try_from(self.taken_at).unwrap_or(0),
            taken_at: self.taken_at,
            total: self.rows.len() as u32,
            matched: matched as u32,
            offset: offset.min(u32::MAX as usize) as u32,
            rows,
        })
    }

    /// Stable sort; a policy without a value comes last in both directions, ties go by name.
    fn sort_ids(&self, ids: &mut [u32], column: Column, desc: bool) {
        fn number(r: &SlmPolicyRow, column: Column) -> Option<i64> {
            match column {
                Column::LastSuccess => r.last_success_time_ms,
                Column::LastFailure => r.last_failure_time_ms,
                Column::NextRun => r.next_run_time_ms,
                Column::Retention => r.expire_after_ms,
                Column::Taken => r
                    .snapshots_taken
                    .map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
                Column::Failed => r
                    .snapshots_failed
                    .map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
                Column::Modified => r.modified_ms,
                Column::Version => r.version.map(|n| i64::try_from(n).unwrap_or(i64::MAX)),
                _ => None,
            }
        }
        ids.sort_by(|&a, &b| {
            let (ra, rb) = (&self.rows[a as usize], &self.rows[b as usize]);
            let by_name = || cmp_ci(&ra.name, &rb.name);
            let text = |r: &SlmPolicyRow| -> Option<String> {
                match column {
                    Column::Schedule => Some(r.schedule.clone()),
                    Column::Repository => Some(r.repository.clone()),
                    Column::Indices => Some(r.indices.clone()),
                    _ => None,
                }
            };
            let ordered = match column {
                Column::Name => by_name(),
                Column::Schedule | Column::Repository | Column::Indices => {
                    cmp_ci(&text(ra).unwrap_or_default(), &text(rb).unwrap_or_default())
                        .then_with(by_name)
                }
                _ => match (number(ra, column), number(rb, column)) {
                    (Some(x), Some(y)) => x.cmp(&y).then_with(by_name),
                    (None, None) => by_name(),
                    (None, Some(_)) => return Ordering::Greater,
                    (Some(_), None) => return Ordering::Less,
                },
            };
            if desc { ordered.reverse() } else { ordered }
        });
    }
}

// ------------------------------------------------------------------ one policy, status, stats

/// `GET _slm/policy/{name}`: the stored policy, for the editor.
pub async fn policy_detail(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<SlmPolicyDetail, EsError> {
    let bytes = client
        .get_bytes(auth, &format!("/_slm/policy/{}", path_segment(name)))
        .await?;
    parse_policy_detail(name, &bytes)
}

pub fn parse_policy_detail(name: &str, bytes: &[u8]) -> Result<SlmPolicyDetail, EsError> {
    let map: Map<String, Value> =
        serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let item = map
        .get(name)
        .or_else(|| map.values().next())
        .ok_or_else(|| EsError::Invalid("the answer holds no policy".to_owned()))?;
    Ok(SlmPolicyDetail {
        name: name.to_owned(),
        version: u64_of(item.get("version")),
        policy: item.get("policy").cloned().unwrap_or(Value::Null),
    })
}

/// `GET _slm/status`.
pub async fn status(client: &EsClient, auth: &BasicAuth) -> Result<SlmStatus, EsError> {
    let v: Value = client.get_json(auth, "/_slm/status").await?;
    let mode = v
        .get("operation_mode")
        .and_then(Value::as_str)
        .ok_or_else(|| EsError::Invalid("no operation_mode in the SLM status".to_owned()))?;
    Ok(SlmStatus {
        operation_mode: mode.to_owned(),
    })
}

/// The totals of the answer of `GET _slm/stats`.
pub fn parse_stats(v: &Value) -> SlmStats {
    let n = |k: &str| u64_of(v.get(k));
    SlmStats {
        retention_runs: n("retention_runs"),
        retention_failed: n("retention_failed"),
        retention_timed_out: n("retention_timed_out"),
        retention_deletion_time_ms: n("retention_deletion_time_millis"),
        total_snapshots_taken: n("total_snapshots_taken"),
        total_snapshots_failed: n("total_snapshots_failed"),
        total_snapshots_deleted: n("total_snapshots_deleted"),
        total_snapshot_deletion_failures: n("total_snapshot_deletion_failures"),
    }
}

/// `GET _slm/stats`.
pub async fn stats(client: &EsClient, auth: &BasicAuth) -> Result<SlmStats, EsError> {
    let v: Value = client.get_json(auth, "/_slm/stats").await?;
    Ok(parse_stats(&v))
}

// ------------------------------------------------------------------ writes

/// A cron expression of Elasticsearch: six or seven fields separated by blanks (seconds,
/// minutes, hours, day of month, month, day of week, optional year). Elasticsearch has the last
/// word (it also enforces the minimum interval); this keeps an obvious typo off the wire.
pub fn validate_schedule(schedule: &str) -> Result<(), QueryError> {
    if schedule.chars().any(char::is_control) {
        return Err(bad("the schedule must not contain control characters"));
    }
    let fields = schedule.split_whitespace().count();
    if schedule.len() > 255 || !(6..=7).contains(&fields) {
        return Err(bad(
            "the schedule must be a cron expression of 6 or 7 fields (seconds minutes hours day-of-month month day-of-week [year])",
        ));
    }
    Ok(())
}

fn duration_ok(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty() && text.len() <= 32 && age_to_ms(text).is_some_and(|ms| ms > 0)
}

fn count_of(v: &Value, what: &str) -> Result<u64, QueryError> {
    v.as_u64()
        .filter(|n| (1..=1_000_000).contains(n))
        .ok_or_else(|| bad(format!("{what} must be a whole number of at least 1")))
}

/// Validates the body of `PUT _slm/policy/{id}`: `schedule`, `name`, and `repository` are
/// required; `config` and `retention` are objects with the fields SLM knows.
pub fn validate_policy_body(body: &Value) -> Result<(), QueryError> {
    let Value::Object(root) = body else {
        return Err(bad("the body must be a JSON object"));
    };
    if let Some(other) = root
        .keys()
        .find(|k| !["schedule", "name", "repository", "config", "retention"].contains(&k.as_str()))
    {
        return Err(bad(format!(
            "unexpected field {other:?}; a policy has schedule, name, repository, config, and retention"
        )));
    }
    let text = |key: &str| root.get(key).and_then(Value::as_str).map(str::trim);
    validate_schedule(text("schedule").unwrap_or(""))?;
    let name = text("name").filter(|n| !n.is_empty());
    validate_snapshot_name(
        name.ok_or_else(|| bad("\"name\" (the snapshot name pattern) is required"))?,
        true,
    )?;
    let repository = text("repository").filter(|n| !n.is_empty());
    validate_repository_name(repository.ok_or_else(|| bad("\"repository\" is required"))?)?;
    match root.get("config") {
        None | Some(Value::Null) => {}
        Some(Value::Object(config)) => {
            if let Some(other) = config.keys().find(|k| !CONFIG_KEYS.contains(&k.as_str())) {
                return Err(bad(format!("unknown config field {other:?}")));
            }
            if let Some(v) = config.get("indices")
                && !(v.is_string() || v.as_array().is_some_and(|a| a.iter().all(Value::is_string)))
            {
                return Err(bad("config.indices must be a string or a list of strings"));
            }
            for key in ["ignore_unavailable", "include_global_state", "partial"] {
                if config.get(key).is_some_and(|v| !v.is_boolean()) {
                    return Err(bad(format!("config.{key} must be true or false")));
                }
            }
        }
        Some(_) => return Err(bad("\"config\" must be an object")),
    }
    match root.get("retention") {
        None | Some(Value::Null) => {}
        Some(Value::Object(retention)) => {
            if let Some(other) = retention
                .keys()
                .find(|k| !["expire_after", "min_count", "max_count"].contains(&k.as_str()))
            {
                return Err(bad(format!("unknown retention field {other:?}")));
            }
            if let Some(v) = retention.get("expire_after")
                && !v.as_str().is_some_and(duration_ok)
            {
                return Err(bad(
                    "retention.expire_after must be a time value such as 30d, 12h, or 90m",
                ));
            }
            let min = retention
                .get("min_count")
                .map(|v| count_of(v, "retention.min_count"))
                .transpose()?;
            let max = retention
                .get("max_count")
                .map(|v| count_of(v, "retention.max_count"))
                .transpose()?;
            if let (Some(min), Some(max)) = (min, max)
                && min > max
            {
                return Err(bad("retention.min_count must not exceed max_count"));
            }
        }
        Some(_) => return Err(bad("\"retention\" must be an object")),
    }
    Ok(())
}

/// `PUT _slm/policy/{name}`.
pub fn put_policy_call(name: &str, body: Value) -> Result<WriteCall, QueryError> {
    validate_policy_name(name)?;
    validate_policy_body(&body)?;
    Ok(WriteCall {
        method: WriteMethod::Put,
        path: format!("/_slm/policy/{}", path_segment(name)),
        body: Some(body),
    })
}

/// `DELETE _slm/policy/{name}`.
pub fn delete_policy_call(name: &str) -> Result<WriteCall, QueryError> {
    validate_policy_name(name)?;
    Ok(WriteCall {
        method: WriteMethod::Delete,
        path: format!("/_slm/policy/{}", path_segment(name)),
        body: None,
    })
}

/// `POST _slm/policy/{name}/_execute`: takes a snapshot now, as the policy says.
pub fn execute_call(name: &str) -> Result<WriteCall, QueryError> {
    validate_policy_name(name)?;
    Ok(WriteCall {
        method: WriteMethod::Post,
        path: format!("/_slm/policy/{}/_execute", path_segment(name)),
        body: None,
    })
}

/// `POST _slm/start` or `POST _slm/stop`.
pub fn mode_call(start: bool) -> WriteCall {
    WriteCall {
        method: WriteMethod::Post,
        path: if start { "/_slm/start" } else { "/_slm/stop" }.to_owned(),
        body: None,
    }
}

/// `POST _slm/_execute_retention`: runs the retention of every policy now.
pub fn retention_call() -> WriteCall {
    WriteCall {
        method: WriteMethod::Post,
        path: "/_slm/_execute_retention".to_owned(),
        body: None,
    }
}

#[cfg(test)]
mod tests;
