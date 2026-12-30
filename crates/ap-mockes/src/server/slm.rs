//! Snapshot lifecycle management of the mock: policies (`GET`, `PUT`, `DELETE _slm/policy`),
//! `POST _slm/policy/{id}/_execute`, `GET _slm/status` with `POST _slm/start` and `_slm/stop`,
//! `GET _slm/stats`, and `POST _slm/_execute_retention`.
//!
//! Three policies exist at start: `nightly` (a failure a day ago; with `--broken` the last run
//! failed an hour ago), `hourly-logs`, and `weekly-archive`, which never ran. State changes the
//! way the real thing does for what a screen shows: a write bumps the version, an execute adds a
//! success (a new snapshot name, `last_success` now, one more taken), the retention run counts.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use axum::routing::{get, post};

use super::insight::wall_ms;
use super::*;
use crate::generator::iso_millis;

const HOUR: i64 = 3_600_000;

#[derive(Clone)]
struct Policy {
    version: u64,
    modified_ms: i64,
    /// `{name, schedule, repository, config?, retention?}` as stored.
    policy: Value,
    last_success: Option<(String, i64)>,
    last_failure: Option<(String, i64, String)>,
    next_ms: i64,
    taken: u64,
    failed: u64,
    deleted: u64,
    deletion_failures: u64,
}

pub struct Slm {
    policies: Mutex<BTreeMap<String, Policy>>,
    stopped: AtomicBool,
    retention_runs: AtomicU64,
    counter: AtomicU64,
}

impl Default for Slm {
    fn default() -> Self {
        let now = wall_ms();
        let mut map = BTreeMap::new();
        map.insert(
            "nightly".to_owned(),
            Policy {
                version: 3,
                modified_ms: now - 90 * 24 * HOUR,
                policy: json!({
                    "name": "<nightly-{now/d}>",
                    "schedule": "0 30 1 * * ?",
                    "repository": "ap-fs",
                    "config": {"indices": ["*"], "include_global_state": false},
                    "retention": {"expire_after": "30d", "min_count": 5, "max_count": 50},
                }),
                last_success: Some(("nightly-2026.10.28-ab12cd".to_owned(), now - 2 * HOUR)),
                last_failure: Some((
                    "nightly-2026.10.27-ef34gh".to_owned(),
                    now - 20 * HOUR,
                    "[ap-fs:nightly-2026.10.27-ef34gh] failed to create snapshot: repository is read-only"
                        .to_owned(),
                )),
                next_ms: now + 6 * HOUR,
                taken: 118,
                failed: 2,
                deleted: 88,
                deletion_failures: 0,
            },
        );
        map.insert(
            "hourly-logs".to_owned(),
            Policy {
                version: 1,
                modified_ms: now - 14 * 24 * HOUR,
                policy: json!({
                    "name": "<hourly-logs-{now/d}>",
                    "schedule": "0 0 * * * ?",
                    "repository": "ap-fs",
                    "config": {"indices": ["logs-*"], "include_global_state": false, "partial": true},
                    "retention": {"expire_after": "3d", "min_count": 3},
                }),
                last_success: Some(("hourly-logs-2026.11.30-zz99aa".to_owned(), now - 20 * 60_000)),
                last_failure: None,
                next_ms: now + 40 * 60_000,
                taken: 336,
                failed: 0,
                deleted: 264,
                deletion_failures: 1,
            },
        );
        map.insert(
            "weekly-archive".to_owned(),
            Policy {
                version: 1,
                modified_ms: now - 3 * HOUR,
                policy: json!({
                    "name": "<weekly-{now/d}>",
                    "schedule": "0 0 3 ? * SUN",
                    "repository": "ap-fs",
                }),
                last_success: None,
                last_failure: None,
                next_ms: now + 3 * 24 * HOUR,
                taken: 0,
                failed: 0,
                deleted: 0,
                deletion_failures: 0,
            },
        );
        Slm {
            policies: Mutex::new(map),
            stopped: AtomicBool::new(false),
            retention_runs: AtomicU64::new(4),
            counter: AtomicU64::new(0),
        }
    }
}

impl Slm {
    /// `--broken`: the last run of `nightly` failed an hour ago and its last success is old.
    pub(super) fn set_broken(&self) {
        let now = wall_ms();
        if let Some(p) = lock(&self.policies).get_mut("nightly") {
            p.last_success = Some(("nightly-2026.10.28-ab12cd".to_owned(), now - 30 * HOUR));
            p.last_failure = p.last_failure.take().map(|(n, _, m)| (n, now - HOUR, m));
        }
    }

    /// Policy ids (tests).
    pub fn policy_ids(&self) -> Vec<String> {
        lock(&self.policies).keys().cloned().collect()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().expect("slm lock poisoned")
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_slm/policy", get(get_policies))
        .route(
            "/_slm/policy/{name}",
            get(get_policy).put(put_policy).delete(delete_policy),
        )
        .route("/_slm/policy/{name}/_execute", post(execute))
        .route("/_slm/status", get(status))
        .route("/_slm/start", post(start))
        .route("/_slm/stop", post(stop))
        .route("/_slm/stats", get(stats))
        .route("/_slm/_execute_retention", post(execute_retention))
}

fn not_found(name: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "resource_not_found_exception",
        format!("snapshot lifecycle policy or policies [{name}] not found"),
    )
}

fn item(p: &Policy) -> Value {
    let mut v = json!({
        "version": p.version,
        "modified_date_millis": p.modified_ms,
        "policy": p.policy,
        "next_execution_millis": p.next_ms,
        "next_execution": iso_millis(p.next_ms),
        "stats": {
            "policy": "",
            "snapshots_taken": p.taken,
            "snapshots_failed": p.failed,
            "snapshots_deleted": p.deleted,
            "snapshot_deletion_failures": p.deletion_failures,
        },
    });
    if let Some((name, at)) = &p.last_success {
        v["last_success"] = json!({"snapshot_name": name, "start_time": at - 90_000, "time": at});
    }
    if let Some((name, at, details)) = &p.last_failure {
        v["last_failure"] = json!({
            "snapshot_name": name,
            "time": at,
            "details": json!({"type": "snapshot_exception", "reason": details}).to_string(),
        });
    }
    v
}

async fn get_policies(State(st): Shared, q: Params) -> Response {
    let map = lock(&st.slm.policies);
    let mut out = serde_json::Map::new();
    for (name, p) in map.iter() {
        let mut v = item(p);
        v["stats"]["policy"] = json!(name);
        out.insert(name.clone(), v);
    }
    ok_json(Value::Object(out), &q)
}

async fn get_policy(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let map = lock(&st.slm.policies);
    let p = map.get(&name).ok_or_else(|| not_found(&name))?;
    let mut v = item(p);
    v["stats"]["policy"] = json!(name);
    Ok(ok_json(json!({ name: v }), &q))
}

fn parse_error(reason: impl Into<String>) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "x_content_parse_exception",
        reason.into(),
    )
}

async fn put_policy(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let parsed: Value = serde_json::from_slice(&body)
        .map_err(|e| parse_error(format!("[1:1] failed to parse: {e}")))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| parse_error("the body must be an object"))?;
    for key in ["schedule", "name", "repository"] {
        if obj
            .get(key)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err(ApiError::bad_request(format!(
                "invalid policy [{name}]: [{key}] is required"
            )));
        }
    }
    if let Some(bad) = obj
        .keys()
        .find(|k| !["schedule", "name", "repository", "config", "retention"].contains(&k.as_str()))
    {
        return Err(parse_error(format!(
            "[snapshot_lifecycle_policy] unknown field [{bad}]"
        )));
    }
    let schedule = obj["schedule"].as_str().unwrap_or_default();
    if schedule.split_whitespace().count() < 6 {
        return Err(ApiError::bad_request(format!(
            "invalid schedule [{schedule}]: invalid cron expression"
        )));
    }
    let now = wall_ms();
    let mut map = lock(&st.slm.policies);
    let old = map.remove(&name);
    let version = old.as_ref().map_or(1, |o| o.version + 1);
    let mut next = old.unwrap_or(Policy {
        version,
        modified_ms: now,
        policy: Value::Null,
        last_success: None,
        last_failure: None,
        next_ms: now,
        taken: 0,
        failed: 0,
        deleted: 0,
        deletion_failures: 0,
    });
    next.version = version;
    next.modified_ms = now;
    next.policy = parsed;
    next.next_ms = now + HOUR;
    map.insert(name, next);
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

async fn delete_policy(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    lock(&st.slm.policies)
        .remove(&name)
        .ok_or_else(|| not_found(&name))?;
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

/// `<nightly-{now/d}>` as Elasticsearch resolves it, plus the random suffix it appends.
fn resolve_name(pattern: &str, now: i64, n: u64) -> String {
    let date = iso_millis(now)[..10].replace('-', ".");
    let base = pattern
        .trim_start_matches('<')
        .trim_end_matches('>')
        .replace("{now/d}", &date);
    format!("{base}-{n:06x}")
}

async fn execute(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let now = wall_ms();
    let n = st.slm.counter.fetch_add(1, Ordering::Relaxed) + 0xab_c000;
    let mut map = lock(&st.slm.policies);
    let p = map.get_mut(&name).ok_or_else(|| not_found(&name))?;
    let pattern = p.policy["name"].as_str().unwrap_or("snap").to_owned();
    let snapshot = resolve_name(&pattern, now, n);
    p.last_success = Some((snapshot.clone(), now));
    p.taken += 1;
    Ok(ok_json(json!({"snapshot_name": snapshot}), &q))
}

async fn status(State(st): Shared, q: Params) -> Response {
    let mode = if st.slm.stopped.load(Ordering::Relaxed) {
        "STOPPED"
    } else {
        "RUNNING"
    };
    ok_json(json!({"operation_mode": mode}), &q)
}

async fn start(State(st): Shared, q: Params) -> Response {
    st.slm.stopped.store(false, Ordering::Relaxed);
    ok_json(json!({"acknowledged": true}), &q)
}

async fn stop(State(st): Shared, q: Params) -> Response {
    st.slm.stopped.store(true, Ordering::Relaxed);
    ok_json(json!({"acknowledged": true}), &q)
}

async fn stats(State(st): Shared, q: Params) -> Response {
    let map = lock(&st.slm.policies);
    let sum = |f: fn(&Policy) -> u64| map.values().map(f).sum::<u64>();
    let per: Vec<Value> = map
        .iter()
        .map(|(name, p)| {
            json!({
                "policy": name,
                "snapshots_taken": p.taken,
                "snapshots_failed": p.failed,
                "snapshots_deleted": p.deleted,
                "snapshot_deletion_failures": p.deletion_failures,
            })
        })
        .collect();
    ok_json(
        json!({
            "retention_runs": st.slm.retention_runs.load(Ordering::Relaxed),
            "retention_failed": 0,
            "retention_timed_out": 0,
            "retention_deletion_time": "1.2s",
            "retention_deletion_time_millis": 1200,
            "total_snapshots_taken": sum(|p| p.taken),
            "total_snapshots_failed": sum(|p| p.failed),
            "total_snapshots_deleted": sum(|p| p.deleted),
            "total_snapshot_deletion_failures": sum(|p| p.deletion_failures),
            "policy_stats": per,
        }),
        &q,
    )
}

async fn execute_retention(State(st): Shared, q: Params) -> Response {
    st.slm.retention_runs.fetch_add(1, Ordering::Relaxed);
    ok_json(json!({"acknowledged": true}), &q)
}
