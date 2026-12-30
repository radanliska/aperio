//! ILM of the mock: policies (`GET`, `PUT`, `DELETE _ilm/policy`) with the "in use by" lists,
//! `GET {index}/_ilm/explain` (with `only_managed`, `only_errors`, and `filter_path`), the index
//! actions (`_ilm/retry`, `_ilm/move`, `_ilm/remove`, and the assignment through
//! `PUT {index}/_settings` with `index.lifecycle.name`), and `GET _ilm/status` with
//! `POST _ilm/start` and `_ilm/stop`.
//!
//! Which indices are managed is computed, not stored: with `--ilm-managed N` every
//! `total / N`-th index has a policy, in a phase picked from the policy, one in thirteen with a
//! failed step. Only what a request changes is kept (`explicit`, `removed`), so 20,000 managed
//! indices cost nothing at start. The built-in policies are in use by the synthetic indices;
//! deleting one that is in use is refused like Elasticsearch does.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use axum::routing::{get, post};

use super::*;
use crate::filter::resolve_indices;
use crate::generator::{Index, NOW_MS};

/// Managed indices without `--ilm-managed`.
const DEFAULT_MANAGED: usize = 120;
const POLICY_KEY: &str = "index.lifecycle.name";
const PHASES: &[&str] = &["hot", "warm", "cold", "frozen", "delete"];
/// The synthetic indices use these, in turn.
const SYNTHETIC_POLICIES: &[&str] = &[
    "ap-hot-warm-delete",
    "ap-rollover-only",
    "ap-delete-after-30d",
    "ap-cold-tier",
];
const ACTION_ORDER: &[&str] = &[
    "set_priority",
    "unfollow",
    "rollover",
    "readonly",
    "downsample",
    "shrink",
    "forcemerge",
    "searchable_snapshot",
    "allocate",
    "migrate",
    "freeze",
    "wait_for_snapshot",
    "delete",
];

#[derive(Clone)]
struct PolicyDef {
    version: u64,
    modified_ms: i64,
    policy: Value,
    data_streams: Vec<String>,
    templates: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Failure {
    failed_step: String,
    reason: String,
    retryable: bool,
    retries: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct IdxState {
    policy: String,
    phase: String,
    action: String,
    step: String,
    phase_time_ms: i64,
    lifecycle_ms: i64,
    failed: Option<Failure>,
}

#[derive(Clone, Copy)]
enum Mode {
    Running,
    Stopping(std::time::Instant),
    Stopped,
}

pub struct Ilm {
    policies: Mutex<BTreeMap<String, PolicyDef>>,
    managed: AtomicUsize,
    /// Phase of the synthetic managed indices follows their age (`--ilm-by-age`).
    by_age: AtomicBool,
    mode: Mutex<Mode>,
    stop_delay_ms: AtomicU64,
    /// States changed by a request (a retry, a move, an assignment), by index name.
    explicit: Mutex<HashMap<String, IdxState>>,
    /// Indices whose policy was removed, so the synthetic one does not come back.
    removed: Mutex<HashSet<String>>,
}

impl Default for Ilm {
    fn default() -> Self {
        let mut map = BTreeMap::new();
        let ago = |days: i64| NOW_MS - days * 86_400_000;
        let mut put =
            |name: &str, days: i64, version: u64, policy: Value, ds: &[&str], tpl: &[&str]| {
                map.insert(
                    name.to_owned(),
                    PolicyDef {
                        version,
                        modified_ms: ago(days),
                        policy,
                        data_streams: ds.iter().map(|s| (*s).to_owned()).collect(),
                        templates: tpl.iter().map(|s| (*s).to_owned()).collect(),
                    },
                );
            };
        put(
            "ap-hot-warm-delete",
            40,
            3,
            json!({"phases": {
                "hot": {"min_age": "0ms", "actions": {
                    "rollover": {"max_age": "7d", "max_primary_shard_size": "50gb"},
                    "set_priority": {"priority": 100}}},
                "warm": {"min_age": "7d", "actions": {
                    "set_priority": {"priority": 50},
                    "forcemerge": {"max_num_segments": 1}}},
                "delete": {"min_age": "30d", "actions": {"delete": {"delete_searchable_snapshot": true}}}
            }}),
            &["logs-ds-a", "logs-ds-b"],
            &["ap-logs-template"],
        );
        put(
            "ap-rollover-only",
            12,
            1,
            json!({"phases": {"hot": {"min_age": "0ms", "actions": {"rollover": {"max_age": "1d"}}}}}),
            &[],
            &[],
        );
        put(
            "ap-delete-after-30d",
            90,
            2,
            json!({"phases": {"delete": {"min_age": "30d", "actions": {"delete": {}}}}}),
            &[],
            &["ap-short-lived"],
        );
        put(
            "ap-cold-tier",
            5,
            1,
            json!({"phases": {
                "hot": {"min_age": "0ms", "actions": {"rollover": {"max_age": "3d"}}},
                "cold": {"min_age": "14d", "actions": {"set_priority": {"priority": 0}, "allocate": {"number_of_replicas": 0}}},
                "delete": {"min_age": "90d", "actions": {"delete": {}}}
            }}),
            &[],
            &[],
        );
        // All five phases with mixed units (36h is 1.5d): the retention columns of the policy table.
        put(
            "ap-full-retention",
            20,
            1,
            json!({"phases": {
                "hot": {"min_age": "0ms", "actions": {"rollover": {"max_age": "1d"}}},
                "warm": {"min_age": "36h", "actions": {"set_priority": {"priority": 50}}},
                "cold": {"min_age": "14d", "actions": {"set_priority": {"priority": 0}}},
                "frozen": {"min_age": "90d", "actions": {"set_priority": {"priority": 0}}},
                "delete": {"min_age": "365d", "actions": {"delete": {}}}
            }}),
            &[],
            &[],
        );
        put(
            "ap-unused",
            200,
            1,
            json!({"phases": {"hot": {"min_age": "0ms", "actions": {"set_priority": {"priority": 10}}}}}),
            &[],
            &[],
        );
        put(
            "logs",
            365,
            1,
            json!({"phases": {"hot": {"min_age": "0ms", "actions": {"rollover": {"max_age": "30d", "max_primary_shard_size": "50gb"}}}}}),
            &[],
            &[],
        );
        Ilm {
            policies: Mutex::new(map),
            managed: AtomicUsize::new(DEFAULT_MANAGED),
            by_age: AtomicBool::new(false),
            mode: Mutex::new(Mode::Running),
            stop_delay_ms: AtomicU64::new(0),
            explicit: Mutex::new(HashMap::new()),
            removed: Mutex::new(HashSet::new()),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Ilm {
    /// How many indices are managed (spread evenly over the cluster).
    pub fn set_managed(&self, n: usize) {
        self.managed.store(n, Ordering::Relaxed);
    }

    /// After `_ilm/stop` the mode is `STOPPING` for this long.
    pub fn set_stop_delay_ms(&self, ms: u64) {
        self.stop_delay_ms.store(ms, Ordering::Relaxed);
    }

    /// `RUNNING`, `STOPPING`, or `STOPPED` (a stop that has waited long enough is stopped).
    pub fn mode(&self) -> &'static str {
        let mut mode = lock(&self.mode);
        if let Mode::Stopping(since) = *mode
            && since.elapsed().as_millis() as u64 >= self.stop_delay_ms.load(Ordering::Relaxed)
        {
            *mode = Mode::Stopped;
        }
        match *mode {
            Mode::Running => "RUNNING",
            Mode::Stopping(_) => "STOPPING",
            Mode::Stopped => "STOPPED",
        }
    }

    /// Make the phase of the synthetic managed indices follow their age: the latest phase of
    /// the policy whose `min_age` has passed (never `delete`: that step has not run yet), and a
    /// lifecycle date later than the creation for every fifth index (it was rolled over).
    pub fn set_by_age(&self, on: bool) {
        self.by_age.store(on, Ordering::Relaxed);
    }

    /// Names of the policies (tests).
    pub fn policy_names(&self) -> Vec<String> {
        lock(&self.policies).keys().cloned().collect()
    }

    /// `(index, policy)` of the synthetic managed index at `pos`, when it is one.
    fn synthetic(&self, pos: usize, total: usize) -> Option<usize> {
        let n = self.managed.load(Ordering::Relaxed);
        if n == 0 || total == 0 {
            return None;
        }
        let stride = (total / n).max(1);
        (pos.is_multiple_of(stride) && pos / stride < n).then_some(pos / stride)
    }
}

fn first_action(policy: &PolicyDef, phase: &str) -> Option<String> {
    let actions = policy
        .policy
        .get("phases")?
        .get(phase)?
        .get("actions")?
        .as_object()?;
    actions
        .keys()
        .min_by_key(|a| {
            ACTION_ORDER
                .iter()
                .position(|x| x == &a.as_str())
                .unwrap_or(ACTION_ORDER.len())
        })
        .cloned()
}

fn first_step(action: &str) -> String {
    match action {
        "rollover" => "check-rollover-ready",
        "migrate" => "check-migration",
        "set_priority" => "set-priority",
        "searchable_snapshot" => "check-not-write-index",
        "wait_for_snapshot" => "wait-for-snapshot",
        "shrink" => "check-shrink-allow-write",
        "complete" => "complete",
        other => return other.replace('_', "-"),
    }
    .to_owned()
}

fn phase_present(policy: &PolicyDef, phase: &str) -> bool {
    policy
        .policy
        .get("phases")
        .and_then(|p| p.get(phase))
        .is_some()
}

/// The state of a synthetic managed index: a phase of its policy, the first step of the first
/// action there, and every thirteenth a failure.
fn synthetic_state(
    policies: &BTreeMap<String, PolicyDef>,
    idx: &Index,
    k: usize,
    by_age: bool,
) -> Option<IdxState> {
    let name = SYNTHETIC_POLICIES[k % SYNTHETIC_POLICIES.len()];
    let policy = policies.get(name)?;
    let present: Vec<&str> = PHASES
        .iter()
        .copied()
        .filter(|p| phase_present(policy, p))
        .collect();
    let (phase, lifecycle_ms) = if by_age {
        // Every fifth index was rolled over a few days after its creation.
        let lifecycle = if k.is_multiple_of(5) {
            idx.created_ms + (1 + (mix(k as u64 + 31) % 5) as i64) * 86_400_000
        } else {
            idx.created_ms
        };
        let age = NOW_MS - lifecycle;
        let start = |p: &str| -> i64 {
            policy
                .policy
                .get("phases")
                .and_then(|ph| ph.get(p))
                .and_then(|ph| ph.get("min_age"))
                .and_then(Value::as_str)
                .map_or(0, age_ms)
        };
        let phase = present
            .iter()
            .rfind(|p| **p != "delete" && start(p) <= age)
            .copied()
            .unwrap_or("hot");
        (phase, lifecycle)
    } else {
        let phase = present.get((mix(k as u64 + 17) % present.len().max(1) as u64) as usize)?;
        (*phase, idx.created_ms)
    };
    let action = first_action(policy, phase).unwrap_or_else(|| "complete".to_owned());
    let step = first_step(&action);
    let failed = (k % 13 == 5).then(|| {
        if k % 26 == 5 {
            Failure {
                failed_step: step.clone(),
                reason: format!(
                    "index.lifecycle.rollover_alias [logs-write] does not point to index [{}]",
                    idx.name
                ),
                retryable: false,
                retries: 0,
            }
        } else {
            Failure {
                failed_step: step.clone(),
                reason: "timeout waiting for the cluster state to be applied".to_owned(),
                retryable: true,
                retries: 3,
            }
        }
    });
    Some(IdxState {
        policy: name.to_owned(),
        phase: phase.to_owned(),
        action,
        step,
        phase_time_ms: lifecycle_ms + 3_600_000,
        lifecycle_ms,
        failed,
    })
}

/// A policy name that exists nowhere: Elasticsearch accepts the setting and fails the first step.
fn unknown_policy_state(policy: &str, idx: &Index) -> IdxState {
    IdxState {
        policy: policy.to_owned(),
        phase: "new".to_owned(),
        action: "complete".to_owned(),
        step: "complete".to_owned(),
        phase_time_ms: NOW_MS,
        lifecycle_ms: idx.created_ms,
        failed: Some(Failure {
            failed_step: "complete".to_owned(),
            reason: format!("unable to parse steps for policy [{policy}] as it doesn't exist"),
            retryable: false,
            retries: 0,
        }),
    }
}

fn fresh_state(policy: &str, idx: &Index, known: bool) -> IdxState {
    if !known {
        return unknown_policy_state(policy, idx);
    }
    IdxState {
        policy: policy.to_owned(),
        phase: "new".to_owned(),
        action: "complete".to_owned(),
        step: "complete".to_owned(),
        phase_time_ms: NOW_MS,
        lifecycle_ms: idx.created_ms,
        failed: None,
    }
}

/// Everything needed to resolve the state of indices, locked once for a whole request.
struct Locked<'a> {
    ilm: &'a Ilm,
    policies: std::sync::MutexGuard<'a, BTreeMap<String, PolicyDef>>,
    explicit: std::sync::MutexGuard<'a, HashMap<String, IdxState>>,
    removed: std::sync::MutexGuard<'a, HashSet<String>>,
    overrides: HashMap<String, String>,
    total: usize,
}

impl Ilm {
    fn locked<'a>(&'a self, st: &AppState, c: &Cluster) -> Locked<'a> {
        Locked {
            ilm: self,
            policies: lock(&self.policies),
            explicit: lock(&self.explicit),
            removed: lock(&self.removed),
            overrides: st.extra.lifecycle_overrides(),
            total: c.indices.len(),
        }
    }
}

impl Locked<'_> {
    /// The state of the index at `pos`, `None` when it has no policy. An assignment through the
    /// index settings starts a fresh `new / complete / complete` state, kept from then on.
    fn state(&mut self, c: &Cluster, pos: usize) -> Option<IdxState> {
        let idx = &c.indices[pos];
        if let Some(policy) = self.overrides.get(&idx.name) {
            let policy = policy.clone();
            match self.explicit.get(&idx.name) {
                Some(s) if s.policy == policy => return Some(s.clone()),
                _ => {
                    let known = self.policies.contains_key(&policy);
                    let s = fresh_state(&policy, idx, known);
                    self.explicit.insert(idx.name.clone(), s.clone());
                    self.removed.remove(&idx.name);
                    return Some(s);
                }
            }
        }
        if self.removed.contains(&idx.name) {
            return None;
        }
        if let Some(s) = self.explicit.get(&idx.name) {
            return Some(s.clone());
        }
        let k = self.ilm.synthetic(pos, self.total)?;
        synthetic_state(
            &self.policies,
            idx,
            k,
            self.ilm.by_age.load(Ordering::Relaxed),
        )
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_ilm/status", get(get_status))
        .route("/_ilm/start", post(start))
        .route("/_ilm/stop", post(stop))
        .route("/_ilm/policy", get(get_policies))
        .route(
            "/_ilm/policy/{name}",
            get(get_policy).put(put_policy).delete(delete_policy),
        )
        .route("/_ilm/move/{index}", post(move_step))
        .route("/{index}/_ilm/explain", get(explain))
        .route("/{index}/_ilm/retry", post(retry))
        .route("/{index}/_ilm/remove", post(remove))
}

// ---- helpers ----

fn not_found_policy(name: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "resource_not_found_exception",
        format!("Lifecycle policy not found: {name}"),
    )
}

/// ES's `TimeValue` text: `3.2d`, `13.7h`, `5.1m`, `12s`, `40ms`.
/// Milliseconds of a `min_age` such as `7d`, `36h`, or `0ms`; 0 for anything else.
fn age_ms(text: &str) -> i64 {
    let split = text
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let n: f64 = number.parse().unwrap_or(0.0);
    let per = match unit {
        "d" => 86_400_000.0,
        "h" => 3_600_000.0,
        "m" => 60_000.0,
        "s" => 1_000.0,
        _ => 1.0,
    };
    (n * per) as i64
}

fn age_text(ms: i64) -> String {
    let ms = ms.max(0) as f64;
    let (value, unit) = if ms >= 86_400_000.0 {
        (ms / 86_400_000.0, "d")
    } else if ms >= 3_600_000.0 {
        (ms / 3_600_000.0, "h")
    } else if ms >= 60_000.0 {
        (ms / 60_000.0, "m")
    } else if ms >= 1000.0 {
        (ms / 1000.0, "s")
    } else {
        return format!("{}ms", ms as i64);
    };
    format!("{value:.1}{unit}")
}

/// ISO 8601 text of epoch milliseconds (the form of `modified_date`).
fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil from days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn entry_json(
    idx: &Index,
    state: Option<&IdxState>,
    policies: &BTreeMap<String, PolicyDef>,
    full: bool,
) -> Value {
    let Some(s) = state else {
        return json!({"index": idx.name, "managed": false});
    };
    let failed = s.failed.as_ref();
    let step = if failed.is_some() {
        "ERROR"
    } else {
        s.step.as_str()
    };
    let mut o = serde_json::Map::new();
    o.insert("index".into(), json!(idx.name));
    o.insert("managed".into(), json!(true));
    o.insert("policy".into(), json!(s.policy));
    o.insert("index_creation_date_millis".into(), json!(idx.created_ms));
    o.insert(
        "time_since_index_creation".into(),
        json!(age_text(NOW_MS - idx.created_ms)),
    );
    o.insert("lifecycle_date_millis".into(), json!(s.lifecycle_ms));
    o.insert("age".into(), json!(age_text(NOW_MS - s.lifecycle_ms)));
    o.insert("phase".into(), json!(s.phase));
    o.insert("phase_time_millis".into(), json!(s.phase_time_ms));
    o.insert("action".into(), json!(s.action));
    o.insert("action_time_millis".into(), json!(s.phase_time_ms));
    o.insert("step".into(), json!(step));
    o.insert("step_time_millis".into(), json!(s.phase_time_ms));
    if let Some(f) = failed {
        o.insert("failed_step".into(), json!(f.failed_step));
        o.insert("is_auto_retryable_error".into(), json!(f.retryable));
        o.insert("failed_step_retry_count".into(), json!(f.retries));
        let mut info = json!({"type": "illegal_argument_exception", "reason": f.reason});
        if full {
            info["stack_trace"] = json!(format!(
                "java.lang.IllegalArgumentException: {}\n\tat org.elasticsearch.xpack.core.ilm.WaitForRolloverReadyStep.evaluateCondition(WaitForRolloverReadyStep.java:100)",
                f.reason
            ));
        }
        o.insert("step_info".into(), info);
    } else if s.step.starts_with("check-") {
        o.insert(
            "step_info".into(),
            json!({"message": "Waiting for all shard copies to be active", "shards_left_to_allocate": -1, "all_shards_active": false, "number_of_replicas": idx.rep}),
        );
    }
    if full && let Some(p) = policies.get(&s.policy) {
        o.insert(
            "phase_execution".into(),
            json!({
                "policy": s.policy,
                "phase_definition": p.policy.get("phases").and_then(|ph| ph.get(&s.phase)).cloned().unwrap_or(json!({})),
                "version": p.version,
                "modified_date_in_millis": p.modified_ms,
            }),
        );
    }
    Value::Object(o)
}

// ---- status ----

async fn get_status(State(st): Shared, q: Params) -> Response {
    ok_json(json!({"operation_mode": st.ilm.mode()}), &q)
}

async fn start(State(st): Shared, q: Params) -> Response {
    *lock(&st.ilm.mode) = Mode::Running;
    ok_json(json!({"acknowledged": true}), &q)
}

async fn stop(State(st): Shared, q: Params) -> Response {
    *lock(&st.ilm.mode) = Mode::Stopping(std::time::Instant::now());
    ok_json(json!({"acknowledged": true}), &q)
}

// ---- policies ----

/// `{name: {version, modified_date, policy, in_use_by}}` for `names` (all when `None`).
fn policies_json(st: &AppState, only: Option<&str>) -> Result<Value, ApiError> {
    let c = st.snapshot_full();
    let mut locked = st.ilm.locked(st, &c);
    let mut users: HashMap<String, Vec<String>> = HashMap::new();
    for pos in 0..c.indices.len() {
        if let Some(s) = locked.state(&c, pos) {
            users
                .entry(s.policy)
                .or_default()
                .push(c.indices[pos].name.clone());
        }
    }
    let mut out = serde_json::Map::new();
    for (name, def) in locked.policies.iter() {
        if only.is_some_and(|o| o != name) {
            continue;
        }
        let mut indices = users.get(name).cloned().unwrap_or_default();
        indices.sort();
        out.insert(
            name.clone(),
            json!({
                "version": def.version,
                "modified_date": iso(def.modified_ms),
                "policy": def.policy,
                "in_use_by": {
                    "indices": indices,
                    "data_streams": def.data_streams,
                    "composable_templates": def.templates,
                },
            }),
        );
    }
    if let Some(name) = only
        && out.is_empty()
    {
        return Err(not_found_policy(name));
    }
    Ok(Value::Object(out))
}

async fn get_policies(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    let value = blocking(move || policies_json(&st, None)).await??;
    Ok(ok_json(value, &q))
}

async fn get_policy(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let value = blocking(move || policies_json(&st, Some(&name))).await??;
    Ok(ok_json(value, &q))
}

async fn put_policy(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let parsed: Value = serde_json::from_slice(&body).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "x_content_parse_exception",
            format!("[1:1] failed to parse: {e}"),
        )
    })?;
    let policy = parsed
        .get("policy")
        .filter(|p| p.is_object())
        .ok_or_else(|| ApiError::bad_request("[policy] is required"))?;
    let phases = policy
        .get("phases")
        .and_then(Value::as_object)
        .ok_or_else(|| ApiError::bad_request("[phases] is required"))?;
    if let Some(bad) = phases.keys().find(|p| !PHASES.contains(&p.as_str())) {
        return Err(ApiError::bad_request(format!(
            "[1:1] [lifecycle_policy] unknown field [{bad}]"
        )));
    }
    let mut map = lock(&st.ilm.policies);
    let (version, ds, tpl) = match map.get(&name) {
        Some(old) => (
            old.version + 1,
            old.data_streams.clone(),
            old.templates.clone(),
        ),
        None => (1, Vec::new(), Vec::new()),
    };
    map.insert(
        name,
        PolicyDef {
            version,
            modified_ms: NOW_MS,
            policy: policy.clone(),
            data_streams: ds,
            templates: tpl,
        },
    );
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

async fn delete_policy(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let value = blocking(move || -> Result<Value, ApiError> {
        let c = st.snapshot_full();
        let mut locked = st.ilm.locked(&st, &c);
        let def = locked
            .policies
            .get(&name)
            .cloned()
            .ok_or_else(|| not_found_policy(&name))?;
        let mut users = Vec::new();
        for pos in 0..c.indices.len() {
            if locked.state(&c, pos).is_some_and(|s| s.policy == name) {
                users.push(c.indices[pos].name.clone());
            }
        }
        if !users.is_empty() {
            users.sort();
            users.truncate(50);
            return Err(ApiError::bad_request(format!(
                "Cannot delete policy [{name}]. It is in use by one or more indices: [{}]",
                users.join(", ")
            )));
        }
        if !def.templates.is_empty() {
            return Err(ApiError::bad_request(format!(
                "Cannot delete policy [{name}]. It is used by index templates: [{}]",
                def.templates.join(", ")
            )));
        }
        locked.policies.remove(&name);
        Ok(json!({"acknowledged": true}))
    })
    .await??;
    Ok(ok_json(value, &q))
}

// ---- explain ----

async fn explain(
    State(st): Shared,
    Path(expr): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let only_managed = flag(&q, "only_managed");
    let only_errors = flag(&q, "only_errors");
    let full = !q.contains_key("filter_path");
    let value = blocking(move || -> Result<Value, ApiError> {
        let c = st.snapshot_full();
        let mut mask = resolve_indices(&c, &expr).map_err(|n| ApiError::index_not_found(&n))?;
        st.restrict.narrow_mask(&c, &mut mask);
        let mut locked = st.ilm.locked(&st, &c);
        let mut out = serde_json::Map::new();
        for (pos, selected) in mask.iter().enumerate() {
            if !selected {
                continue;
            }
            let state = locked.state(&c, pos);
            if (only_managed || only_errors) && state.is_none() {
                continue;
            }
            if only_errors && state.as_ref().is_none_or(|s| s.failed.is_none()) {
                continue;
            }
            let idx = &c.indices[pos];
            out.insert(
                idx.name.clone(),
                entry_json(idx, state.as_ref(), &locked.policies, full),
            );
        }
        Ok(json!({ "indices": out }))
    })
    .await??;
    Ok(ok_json(value, &q))
}

// ---- actions ----

fn single_index(c: &Cluster, name: &str) -> Result<usize, ApiError> {
    c.indices
        .iter()
        .position(|i| i.name == name)
        .ok_or_else(|| ApiError::index_not_found(name))
}

async fn retry(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    blocking(move || -> Result<(), ApiError> {
        let c = st.snapshot_full();
        let pos = single_index(&c, &name)?;
        let mut locked = st.ilm.locked(&st, &c);
        let state = locked.state(&c, pos);
        let Some(mut s) = state.filter(|s| s.failed.is_some()) else {
            return Err(ApiError::bad_request(format!(
                "cannot retry an action for an index [{name}] that has not encountered an error when running a Lifecycle Policy"
            )));
        };
        if let Some(f) = s.failed.take() {
            s.step = f.failed_step;
        }
        s.phase_time_ms = NOW_MS;
        locked.explicit.insert(name, s);
        Ok(())
    })
    .await??;
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

/// `POST {names}/_ilm/remove`: the policy of every listed index (a comma list of names) is taken
/// away; an unknown name fails the whole request, as in Elasticsearch.
async fn remove(
    State(st): Shared,
    Path(names): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    blocking(move || -> Result<(), ApiError> {
        let c = st.snapshot_full();
        let list: Vec<&str> = names.split(',').filter(|n| !n.is_empty()).collect();
        for name in &list {
            single_index(&c, name)?;
        }
        for name in list {
            lock(&st.ilm.explicit).remove(name);
            lock(&st.ilm.removed).insert(name.to_owned());
            st.extra.remove_override(name, POLICY_KEY);
        }
        Ok(())
    })
    .await??;
    Ok(ok_json(
        json!({"has_failures": false, "failed_indexes": []}),
        &q,
    ))
}

fn step_json(phase: &str, action: &str, name: &str) -> String {
    format!(r#"{{"phase":"{phase}","action":"{action}","name":"{name}"}}"#)
}

async fn move_step(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let parsed: Value = serde_json::from_slice(&body).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "x_content_parse_exception",
            format!("[1:1] failed to parse: {e}"),
        )
    })?;
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let cur = parsed.get("current_step").ok_or_else(|| {
        ApiError::bad_request("the move to step request must contain a current_step")
    })?;
    let next = parsed.get("next_step").ok_or_else(|| {
        ApiError::bad_request("the move to step request must contain a next_step")
    })?;
    let (cur_phase, cur_action, cur_name) = (
        text(cur, "phase").unwrap_or_default(),
        text(cur, "action").unwrap_or_default(),
        text(cur, "name").unwrap_or_default(),
    );
    let next_phase = text(next, "phase")
        .ok_or_else(|| ApiError::bad_request("the next_step must contain a phase"))?;
    let (next_action, next_name) = (text(next, "action"), text(next, "name"));
    blocking(move || -> Result<(), ApiError> {
        let c = st.snapshot_full();
        let pos = single_index(&c, &name)?;
        let mut locked = st.ilm.locked(&st, &c);
        let Some(mut s) = locked.state(&c, pos) else {
            return Err(ApiError::bad_request(format!(
                "index [{name}] is not associated with an Index Lifecycle Policy"
            )));
        };
        let shown_step = if s.failed.is_some() {
            "ERROR"
        } else {
            s.step.as_str()
        };
        if (cur_phase.as_str(), cur_action.as_str(), cur_name.as_str())
            != (s.phase.as_str(), s.action.as_str(), shown_step)
        {
            return Err(ApiError::bad_request(format!(
                "index [{name}] is not on current step [{}], currently: [{}]",
                step_json(&cur_phase, &cur_action, &cur_name),
                step_json(&s.phase, &s.action, shown_step)
            )));
        }
        let Some(def) = locked.policies.get(&s.policy).cloned() else {
            return Err(ApiError::bad_request(format!(
                "policy [{}] does not exist",
                s.policy
            )));
        };
        let (action, step) = if next_phase == "completed" {
            ("completed".to_owned(), "completed".to_owned())
        } else {
            if !phase_present(&def, &next_phase) {
                let mut key = format!(r#"{{"phase":"{next_phase}""#);
                if let Some(a) = &next_action {
                    key.push_str(&format!(r#","action":"{a}""#));
                }
                if let Some(n) = &next_name {
                    key.push_str(&format!(r#","name":"{n}""#));
                }
                key.push('}');
                return Err(ApiError::bad_request(format!(
                    "cannot move index [{name}] with policy [{}]: unable to determine concrete step key from target next step key: {key}",
                    s.policy
                )));
            }
            let action = next_action
                .clone()
                .or_else(|| first_action(&def, &next_phase))
                .unwrap_or_else(|| "complete".to_owned());
            let step = next_name.clone().unwrap_or_else(|| first_step(&action));
            (action, step)
        };
        s.phase = next_phase;
        s.action = action;
        s.step = step;
        s.phase_time_ms = NOW_MS;
        s.failed = None;
        locked.explicit.insert(name, s);
        Ok(())
    })
    .await??;
    Ok(ok_json(json!({"acknowledged": true}), &q))
}
