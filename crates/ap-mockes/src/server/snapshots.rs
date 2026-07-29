//! Repositories and snapshots of the mock: `_snapshot` (list, create, delete repositories, verify,
//! cleanup), snapshots (list with `verbose`, `index_names`, `ignore_unavailable`, `filter_path`;
//! create; delete by name list or wildcard; restore; `_status`), and the recoveries of running
//! restores that show up in `_cat/recovery?active_only=true`.
//!
//! The seeded content is two repositories: `ap-fs` (type `fs`, 14 snapshots `nightly-001` to
//! `nightly-014`, number 4 FAILED, numbers 3 and 10 PARTIAL, numbers 5 and 10 with metadata) and `ap-s3` (type `s3` with secret-looking
//! settings, no snapshots). `--snapshots N` replaces the snapshots of `ap-fs` with `N` synthetic
//! ones. A snapshot created with `wait_for_completion=false` runs for 30 seconds (progress follows
//! the clock) and then becomes SUCCESS; a restore recovers for 30 seconds. Restored indices are
//! not added to the generated cluster, but a restore over an open index of the same name fails
//! like Elasticsearch's does. Indices of a snapshot are taken from the generated cluster (at most
//! 100 per snapshot).

use std::collections::BTreeMap;
use std::time::Instant;

use axum::routing::{get, post};
use serde_json::Map;

use super::cat_more::{CellFn, Spec};
use super::*;
use crate::filter::glob_match;
use crate::generator::{DAY_MS, iso_millis};

/// How long a snapshot or a restore runs.
const RUN_MS: u64 = 30_000;
/// Indices kept per snapshot.
const MAX_INDICES: usize = 100;
/// The only location `path.repo` allows in the mock.
pub const PATH_REPO: &str = "/usr/share/elasticsearch/backups";

#[derive(Clone)]
struct Snap {
    uuid: String,
    state: &'static str,
    start_ms: i64,
    duration_ms: u64,
    indices: Vec<String>,
    include_global_state: bool,
    metadata: Option<Value>,
    failures: Vec<Value>,
    shards_total: u32,
    shards_failed: u32,
    reason: Option<String>,
    /// Set while the snapshot runs.
    running: Option<Instant>,
}

struct Repo {
    kind: String,
    settings: Map<String, Value>,
    snaps: BTreeMap<String, Snap>,
    /// Bytes `_cleanup` would reclaim (grows with every deleted snapshot).
    orphan_bytes: u64,
}

struct Job {
    index: String,
    shard: u32,
    repo: String,
    snapshot: String,
    started: Instant,
    size: u64,
}

#[derive(Default)]
struct Store {
    repos: BTreeMap<String, Repo>,
    restores: Vec<Job>,
}

#[derive(Default)]
pub struct Snapshots {
    store: Mutex<Store>,
}

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn uuid_of(seed: u64) -> String {
    format!("{:016x}{:06x}", mix(seed), mix(seed ^ 0x55) & 0xff_ffff)
}

fn pick_indices(c: &Cluster, k: usize) -> Vec<String> {
    let n = c.indices.len();
    if n == 0 {
        return Vec::new();
    }
    let mut out: Vec<String> = (0..3 + k % 4)
        .map(|j| c.indices[(k * 131 + j * 7919 + 3) % n].name.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn synthetic(c: &Cluster, name: &str, k: usize, start_ms: i64) -> Snap {
    let state = if k % 11 == 4 {
        "FAILED"
    } else if k % 7 == 3 {
        "PARTIAL"
    } else {
        "SUCCESS"
    };
    let indices = pick_indices(c, k);
    let shards_total = (indices.len() as u32) * 2;
    let shards_failed = match state {
        "FAILED" => shards_total,
        "PARTIAL" => 2.min(shards_total),
        _ => 0,
    };
    let failures = (0..shards_failed.min(5))
        .map(|i| {
            json!({
                "index": indices.get(i as usize % indices.len().max(1)).cloned().unwrap_or_default(),
                "index_uuid": uuid_of(k as u64 + u64::from(i)),
                "shard_id": i,
                "reason": "IndexShardSnapshotFailedException[Aborted]; nested: IOException[disk read error]",
                "node_id": "mock-node-1",
                "status": "INTERNAL_SERVER_ERROR",
            })
        })
        .collect();
    Snap {
        uuid: uuid_of(mix(k as u64) ^ name.len() as u64),
        state,
        start_ms,
        duration_ms: 30_000 + (k as u64 % 40) * 7_000,
        indices,
        include_global_state: !k.is_multiple_of(3),
        metadata: k
            .is_multiple_of(5)
            .then(|| json!({"taken_by": "mock", "reason": "scheduled"})),
        failures,
        shards_total,
        shards_failed,
        reason: (state == "FAILED").then(|| "Indices don't have primary shards".to_owned()),
        running: None,
    }
}

impl Snapshots {
    /// The default content (two repositories, 14 snapshots).
    pub fn seed_default(&self, c: &Cluster) {
        let mut s = self.store.lock().unwrap_or_else(|e| e.into_inner());
        s.repos.clear();
        let snaps = (1..=14usize)
            .map(|i| {
                let start = NOW_MS - (15 - i as i64) * DAY_MS;
                (format!("nightly-{i:03}"), synthetic(c, "nightly", i, start))
            })
            .collect();
        s.repos.insert(
            "ap-fs".to_owned(),
            Repo {
                kind: "fs".to_owned(),
                settings: obj(json!({
                    "location": format!("{PATH_REPO}/ap-fs"),
                    "compress": "true",
                    "max_snapshot_bytes_per_sec": "40mb",
                })),
                snaps,
                orphan_bytes: 12 << 20,
            },
        );
        s.repos.insert(
            "ap-s3".to_owned(),
            Repo {
                kind: "s3".to_owned(),
                settings: obj(json!({
                    "bucket": "acme-es-backups",
                    "base_path": "prod/snapshots",
                    "client": "default",
                    "access_key": "AKIAMOCKACCESSKEY",
                    "secret_key": "mock-secret-value-9f3a",
                    "session_token": "mock-session-token-77",
                })),
                snaps: BTreeMap::new(),
                orphan_bytes: 0,
            },
        );
    }

    /// Replaces the snapshots of `ap-fs` with `n` synthetic ones, `snap-00000` onwards, one every
    /// 20 minutes backwards from the generated "now".
    pub fn seed_many(&self, c: &Cluster, n: usize) {
        let mut s = self.store.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(repo) = s.repos.get_mut("ap-fs") {
            repo.snaps = (0..n)
                .map(|k| {
                    let name = format!("snap-{k:05}");
                    let start = NOW_MS - (k as i64) * 20 * 60_000;
                    let snap = synthetic(c, &name, k, start);
                    (name, snap)
                })
                .collect();
        }
    }

    /// Finishes every running snapshot at once (tests).
    pub fn finish_all(&self) {
        let mut s = self.store.lock().unwrap_or_else(|e| e.into_inner());
        for repo in s.repos.values_mut() {
            for snap in repo.snaps.values_mut() {
                if snap.running.is_some() {
                    finish(snap);
                }
            }
        }
    }

    /// Restores that are still recovering (tests).
    pub fn running_restores(&self) -> usize {
        let s = self.store.lock().unwrap_or_else(|e| e.into_inner());
        s.restores
            .iter()
            .filter(|j| (j.started.elapsed().as_millis() as u64) < RUN_MS)
            .count()
    }

    pub fn snapshot_count(&self, repo: &str) -> usize {
        let s = self.store.lock().unwrap_or_else(|e| e.into_inner());
        s.repos.get(repo).map_or(0, |r| r.snaps.len())
    }
}

fn finish(snap: &mut Snap) {
    snap.running = None;
    snap.state = "SUCCESS";
    snap.duration_ms = RUN_MS;
}

/// Running snapshots that have run long enough become SUCCESS.
fn settle(s: &mut Store) {
    s.restores
        .retain(|j| (j.started.elapsed().as_millis() as u64) < RUN_MS);
    for repo in s.repos.values_mut() {
        for snap in repo.snaps.values_mut() {
            if snap
                .running
                .is_some_and(|t| t.elapsed().as_millis() as u64 >= RUN_MS)
            {
                finish(snap);
            }
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/_snapshot", get(get_repos))
        .route("/_snapshot/_status", get(status))
        .route(
            "/_snapshot/{repo}",
            get(get_repo).put(put_repo).delete(delete_repo),
        )
        .route("/_snapshot/{repo}/_verify", post(verify))
        .route("/_snapshot/{repo}/_cleanup", post(cleanup))
        .route(
            "/_snapshot/{repo}/{snap}",
            get(get_snaps).put(put_snap).delete(delete_snaps),
        )
        .route("/_snapshot/{repo}/{snap}/_restore", post(restore))
}

fn lock(st: &AppState) -> std::sync::MutexGuard<'_, Store> {
    st.snapshots.store.lock().unwrap_or_else(|e| e.into_inner())
}

fn repo_missing(name: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "repository_missing_exception",
        format!("[{name}] missing"),
    )
}

fn snap_missing(repo: &str, name: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "snapshot_missing_exception",
        format!("[{repo}:{name}] is missing"),
    )
}

fn repo_json(r: &Repo) -> Value {
    json!({"type": r.kind, "settings": r.settings})
}

fn body_json(body: &Bytes) -> Result<Value, ApiError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "x_content_parse_exception",
            format!("failed to parse the request body: {e}"),
        )
    })
}

// ---- repositories ----

async fn get_repos(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    let mut s = lock(&st);
    settle(&mut s);
    let map: Map<String, Value> = s
        .repos
        .iter()
        .map(|(n, r)| (n.clone(), repo_json(r)))
        .collect();
    Ok(ok_json(Value::Object(map), &q))
}

async fn get_repo(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let s = lock(&st);
    if name == "_all" || name == "*" {
        let map: Map<String, Value> = s
            .repos
            .iter()
            .map(|(n, r)| (n.clone(), repo_json(r)))
            .collect();
        return Ok(ok_json(Value::Object(map), &q));
    }
    let r = s.repos.get(&name).ok_or_else(|| repo_missing(&name))?;
    Ok(ok_json(json!({ name: repo_json(r) }), &q))
}

fn repository_exception(name: &str, why: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "repository_exception",
        format!("[{name}] {why}"),
    )
}

async fn put_repo(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let body = body_json(&body)?;
    let kind = body
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("[type] is missing"))?
        .to_owned();
    let settings = body
        .get("settings")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if !["fs", "s3", "gcs", "azure", "url", "hdfs", "source"].contains(&kind.as_str()) {
        return Err(repository_exception(
            &name,
            format_args!("repository type [{kind}] does not exist"),
        ));
    }
    let text = |k: &str| settings.get(k).and_then(Value::as_str).unwrap_or("");
    match kind.as_str() {
        "fs" => {
            let location = text("location");
            if location.is_empty() {
                return Err(repository_exception(&name, "missing location"));
            }
            if !location.starts_with(PATH_REPO) {
                return Err(repository_exception(
                    &name,
                    format_args!(
                        "location [{location}] doesn't match any of the locations specified by path.repo [{PATH_REPO}]"
                    ),
                ));
            }
        }
        "s3" if text("bucket").is_empty() => {
            return Err(repository_exception(
                &name,
                "No bucket defined for s3 repository",
            ));
        }
        _ => {}
    }
    let _ = &q;
    let mut s = lock(&st);
    // Like Elasticsearch, an existing repository keeps its snapshots when its settings change.
    let snaps = s
        .repos
        .remove(&name)
        .map(|r| (r.snaps, r.orphan_bytes))
        .unwrap_or_default();
    s.repos.insert(
        name,
        Repo {
            kind,
            settings,
            snaps: snaps.0,
            orphan_bytes: snaps.1,
        },
    );
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

async fn delete_repo(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let mut s = lock(&st);
    s.repos.remove(&name).ok_or_else(|| repo_missing(&name))?;
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

async fn verify(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    {
        let s = lock(&st);
        s.repos.get(&name).ok_or_else(|| repo_missing(&name))?;
    }
    let c = st.snapshot_full();
    let nodes: Map<String, Value> = c
        .nodes
        .iter()
        .take(3)
        .enumerate()
        .map(|(i, n)| (format!("node-id-{i}"), json!({"name": n.name})))
        .collect();
    Ok(ok_json(json!({ "nodes": nodes }), &q))
}

async fn cleanup(
    State(st): Shared,
    Path(name): Path<String>,
    q: Params,
) -> Result<Response, ApiError> {
    let mut s = lock(&st);
    let r = s.repos.get_mut(&name).ok_or_else(|| repo_missing(&name))?;
    let bytes = std::mem::take(&mut r.orphan_bytes);
    Ok(ok_json(
        json!({"results": {"deleted_bytes": bytes, "deleted_blobs": bytes / (256 << 10)}}),
        &q,
    ))
}

// ---- snapshots ----

fn snap_json(repo: &str, name: &str, s: &Snap, verbose: bool, index_names: bool) -> Value {
    let mut o = Map::new();
    o.insert("snapshot".into(), json!(name));
    o.insert("uuid".into(), json!(s.uuid));
    o.insert("repository".into(), json!(repo));
    if verbose {
        o.insert("version_id".into(), json!(8_150_099));
        o.insert("version".into(), json!("8.15.0"));
    }
    o.insert(
        "indices".into(),
        if index_names {
            json!(s.indices)
        } else {
            json!([])
        },
    );
    o.insert("data_streams".into(), json!([]));
    o.insert("feature_states".into(), json!([]));
    if verbose {
        o.insert("include_global_state".into(), json!(s.include_global_state));
        if let Some(m) = &s.metadata {
            o.insert("metadata".into(), m.clone());
        }
    }
    o.insert("state".into(), json!(s.state));
    if verbose {
        if let Some(r) = &s.reason {
            o.insert("reason".into(), json!(r));
        }
        o.insert("start_time".into(), json!(iso_millis(s.start_ms)));
        o.insert("start_time_in_millis".into(), json!(s.start_ms));
        if s.running.is_none() {
            let end = s.start_ms + s.duration_ms as i64;
            o.insert("end_time".into(), json!(iso_millis(end)));
            o.insert("end_time_in_millis".into(), json!(end));
            o.insert("duration_in_millis".into(), json!(s.duration_ms));
        }
        o.insert("failures".into(), json!(s.failures));
        o.insert(
            "shards".into(),
            json!({
                "total": s.shards_total,
                "failed": s.shards_failed,
                "successful": s.shards_total - s.shards_failed,
            }),
        );
    }
    Value::Object(o)
}

/// The snapshots a name list selects: `_all`, wildcards, and concrete names (a concrete name
/// that does not exist is a 404 unless `ignore_unavailable`).
fn select<'a>(
    repo: &'a Repo,
    repo_name: &str,
    list: &str,
    ignore_unavailable: bool,
) -> Result<Vec<&'a String>, ApiError> {
    let mut out: Vec<&String> = Vec::new();
    for token in list.split(',').filter(|t| !t.is_empty()) {
        if token == "_all" || token.contains('*') {
            for name in repo.snaps.keys() {
                if (token == "_all" || glob_match(token, name)) && !out.contains(&name) {
                    out.push(name);
                }
            }
        } else if let Some((name, _)) = repo.snaps.get_key_value(token) {
            if !out.contains(&name) {
                out.push(name);
            }
        } else if !ignore_unavailable {
            return Err(snap_missing(repo_name, token));
        }
    }
    Ok(out)
}

async fn get_snaps(
    State(st): Shared,
    Path((repo, list)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    let verbose = !q.get("verbose").is_some_and(|v| v == "false");
    let index_names = !q.get("index_names").is_some_and(|v| v == "false");
    let ignore = flag(&q, "ignore_unavailable");
    let value = blocking(move || -> Result<Value, ApiError> {
        let mut s = lock(&st);
        settle(&mut s);
        let r = s.repos.get(&repo).ok_or_else(|| repo_missing(&repo))?;
        let picked = select(r, &repo, &list, ignore)?;
        let snaps: Vec<Value> = picked
            .iter()
            .map(|n| snap_json(&repo, n, &r.snaps[*n], verbose, index_names))
            .collect();
        let total = snaps.len();
        Ok(json!({"snapshots": snaps, "total": total, "remaining": 0}))
    })
    .await??;
    Ok(ok_json(value, &q))
}

/// `<name-{now/d}>` with the date of the mock's "now" in every `{...}`.
fn resolve_date_math(name: &str) -> String {
    if !(name.len() > 2 && name.starts_with('<') && name.ends_with('>')) {
        return name.to_owned();
    }
    let inner = &name[1..name.len() - 1];
    let mut out = String::new();
    let mut depth = 0;
    for ch in inner.chars() {
        match ch {
            '{' => {
                if depth == 0 {
                    out.push_str("2026.11.05");
                }
                depth += 1;
            }
            '}' if depth > 0 => depth -= 1,
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

fn invalid_name(repo: &str, name: &str, why: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_snapshot_name_exception",
        format!("[{repo}:{name}] Invalid snapshot name [{name}], {why}"),
    )
}

/// Index names of a body field: a comma-separated string or an array.
fn patterns_of(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => s.split(',').map(|t| t.trim().to_owned()).collect(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

async fn put_snap(
    State(st): Shared,
    Path((repo, raw)): Path<(String, String)>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let body = body_json(&body)?;
    let name = resolve_date_math(&raw);
    if name.is_empty() {
        return Err(invalid_name(&repo, &name, "cannot be empty"));
    }
    if name.starts_with('_') {
        return Err(invalid_name(&repo, &name, "must not start with '_'"));
    }
    if name.chars().any(char::is_uppercase) {
        return Err(invalid_name(&repo, &name, "must be lowercase"));
    }
    if name.chars().any(|c| " \"\\/*?<>|,#".contains(c)) {
        return Err(invalid_name(
            &repo,
            &name,
            "must not contain the following characters [ , \", *, \\, <, |, ,, >, /, ?]",
        ));
    }
    let cluster = st.snapshot_full();
    let ignore = body
        .get("ignore_unavailable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut wanted = patterns_of(body.get("indices"));
    if wanted.is_empty() {
        wanted.push("*".to_owned());
    }
    let mut indices: Vec<String> = Vec::new();
    for p in &wanted {
        let (add, pattern) = match p.strip_prefix('-') {
            Some(rest) => (false, rest),
            None => (true, p.as_str()),
        };
        if !add {
            indices.retain(|n| !(pattern == "_all" || glob_match(pattern, n)));
            continue;
        }
        if p == "*" || p == "_all" {
            indices.extend(
                cluster
                    .indices
                    .iter()
                    .take(MAX_INDICES)
                    .map(|i| i.name.clone()),
            );
        } else if p.contains('*') {
            indices.extend(
                cluster
                    .indices
                    .iter()
                    .filter(|i| glob_match(p, &i.name))
                    .take(MAX_INDICES)
                    .map(|i| i.name.clone()),
            );
        } else if cluster.indices.iter().any(|i| &i.name == p) {
            indices.push(p.clone());
        } else if !ignore {
            return Err(ApiError::index_not_found(p));
        }
    }
    indices.sort();
    indices.dedup();
    indices.truncate(MAX_INDICES);
    let wait = flag(&q, "wait_for_completion")
        || q.get("wait_for_completion").is_some_and(|v| v == "true");
    let mut s = lock(&st);
    settle(&mut s);
    let r = s.repos.get_mut(&repo).ok_or_else(|| repo_missing(&repo))?;
    if r.snaps.contains_key(&name) {
        return Err(invalid_name(
            &repo,
            &name,
            "snapshot with the same name already exists",
        ));
    }
    let shards_total = indices.len() as u32 * 2;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let mut snap = Snap {
        uuid: uuid_of(now as u64 ^ name.len() as u64),
        state: "IN_PROGRESS",
        start_ms: now,
        duration_ms: 0,
        indices,
        include_global_state: body
            .get("include_global_state")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        metadata: body.get("metadata").filter(|m| m.is_object()).cloned(),
        failures: Vec::new(),
        shards_total,
        shards_failed: 0,
        reason: None,
        running: Some(Instant::now()),
    };
    if wait {
        finish(&mut snap);
        let out = snap_json(&repo, &name, &snap, true, true);
        r.snaps.insert(name, snap);
        return Ok(ok_json(json!({ "snapshot": out }), &q));
    }
    r.snaps.insert(name, snap);
    Ok(ok_json(json!({"accepted": true}), &q))
}

async fn delete_snaps(
    State(st): Shared,
    Path((repo, list)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    let mut s = lock(&st);
    settle(&mut s);
    let r = s.repos.get_mut(&repo).ok_or_else(|| repo_missing(&repo))?;
    let doomed: Vec<String> = select(r, &repo, &list, false)?
        .into_iter()
        .cloned()
        .collect();
    for name in &doomed {
        r.snaps.remove(name);
        r.orphan_bytes += 4 << 20;
    }
    Ok(ok_json(json!({"acknowledged": true}), &q))
}

// ---- status ----

async fn status(State(st): Shared, q: Params) -> Result<Response, ApiError> {
    let mut s = lock(&st);
    settle(&mut s);
    let mut out = Vec::new();
    for (repo_name, repo) in &s.repos {
        for (name, snap) in &repo.snaps {
            let Some(t) = snap.running else { continue };
            let elapsed = t.elapsed().as_millis() as u64;
            let frac = (elapsed as f64 / RUN_MS as f64).min(1.0);
            let total = snap.shards_total;
            let done = (f64::from(total) * frac) as u32;
            let started = total - done;
            let bytes: u64 = 800 << 20;
            out.push(json!({
                "snapshot": name,
                "repository": repo_name,
                "uuid": snap.uuid,
                "state": "STARTED",
                "include_global_state": snap.include_global_state,
                "shards_stats": {
                    "initializing": 0, "started": started, "finalizing": 0,
                    "done": done, "failed": 0, "total": total,
                },
                "stats": {
                    "incremental": {"file_count": 100, "size_in_bytes": bytes},
                    "processed": {"file_count": (100.0 * frac) as u64, "size_in_bytes": (bytes as f64 * frac) as u64},
                    "total": {"file_count": 120, "size_in_bytes": bytes + (bytes / 4)},
                    "start_time_in_millis": snap.start_ms,
                    "time_in_millis": elapsed,
                },
                "indices": {},
            }));
        }
    }
    Ok(ok_json(json!({ "snapshots": out }), &q))
}

// ---- restore ----

/// Java-style `$1` in a replacement, evaluated for every match of the pattern.
fn rename(pattern: &str, replacement: &str, name: &str) -> Result<String, ApiError> {
    let re = regex_automata::meta::Regex::new(pattern).map_err(|e| {
        ApiError::bad_request(format!(
            "rename_pattern [{pattern}] is not a valid regular expression: {e}"
        ))
    })?;
    let mut out = String::new();
    let mut last = 0;
    for caps in re.captures_iter(name) {
        let Some(whole) = caps.get_group(0) else {
            continue;
        };
        out.push_str(&name[last..whole.start]);
        let r: Vec<char> = replacement.chars().collect();
        let mut i = 0;
        while i < r.len() {
            if r[i] == '$' && i + 1 < r.len() && r[i + 1].is_ascii_digit() {
                let n = r[i + 1].to_digit(10).unwrap_or(0) as usize;
                if let Some(span) = caps.get_group(n) {
                    out.push_str(&name[span.start..span.end]);
                }
                i += 2;
            } else {
                out.push(r[i]);
                i += 1;
            }
        }
        last = whole.end;
    }
    out.push_str(&name[last..]);
    Ok(out)
}

async fn restore(
    State(st): Shared,
    Path((repo, name)): Path<(String, String)>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    let body = body_json(&body)?;
    let cluster = st.snapshot_full();
    let mut s = lock(&st);
    settle(&mut s);
    let r = s.repos.get(&repo).ok_or_else(|| repo_missing(&repo))?;
    let snap = r
        .snaps
        .get(&name)
        .ok_or_else(|| snap_missing(&repo, &name))?;
    let exception = |why: String| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "snapshot_restore_exception",
            format!("[{repo}:{name}/{}] {why}", snap.uuid),
        )
    };
    if snap.state == "FAILED" || snap.state == "IN_PROGRESS" {
        return Err(exception(format!(
            "cannot restore a snapshot in state [{}]",
            snap.state
        )));
    }
    let partial = body
        .get("partial")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Select the snapshot's indices with the restore rules (a leading exclusion starts from all).
    let tokens = patterns_of(body.get("indices"));
    let mut selected: Vec<&String> = if tokens.is_empty() || tokens == ["*"] || tokens == ["_all"] {
        snap.indices.iter().collect()
    } else {
        let mut sel: Vec<bool> = vec![tokens[0].starts_with('-'); snap.indices.len()];
        for t in &tokens {
            let (add, pat) = match t.strip_prefix('-') {
                Some(rest) => (false, rest),
                None => (true, t.as_str()),
            };
            for (i, n) in snap.indices.iter().enumerate() {
                if pat == "_all" || glob_match(pat, n) {
                    sel[i] = add;
                }
            }
        }
        snap.indices
            .iter()
            .zip(sel)
            .filter(|(_, k)| *k)
            .map(|(n, _)| n)
            .collect()
    };
    selected.sort();
    if snap.state == "PARTIAL"
        && !partial
        && let Some(first) = selected.first()
    {
        return Err(exception(format!(
            "index [{first}] wasn't fully snapshotted - cannot restore"
        )));
    }
    let pattern = body.get("rename_pattern").and_then(Value::as_str);
    let replacement = body.get("rename_replacement").and_then(Value::as_str);
    let mut targets = Vec::new();
    for source in &selected {
        let target = match (pattern, replacement) {
            (Some(p), Some(r)) => rename(p, r, source)?,
            _ => (*source).clone(),
        };
        if cluster
            .indices
            .iter()
            .any(|i| i.name == target && !i.closed)
        {
            return Err(exception(format!(
                "cannot restore index [{target}] because an open index with same name already exists in the cluster. Either close or delete the existing index or restore the index under a different name by providing a rename pattern and replacement name"
            )));
        }
        targets.push(target);
    }
    if selected.is_empty()
        && !body
            .get("ignore_unavailable")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        && !tokens.is_empty()
    {
        return Err(ApiError::index_not_found(&tokens[0]));
    }
    let now = Instant::now();
    for target in targets {
        let h = mix(target.len() as u64 ^ target.bytes().map(u64::from).sum::<u64>());
        for shard in 0..(1 + (h % 3) as u32) {
            s.restores.push(Job {
                index: target.clone(),
                shard,
                repo: repo.clone(),
                snapshot: name.clone(),
                started: now,
                size: 20_000_000 + h % 80_000_000,
            });
        }
    }
    Ok(ok_json(json!({"accepted": true}), &q))
}

/// `_cat/recovery?active_only=true` plus one row per shard of every running restore (type
/// `snapshot`, stage `index`, progress by the clock).
pub(super) fn with_restores(st: &AppState, base: Spec, plain_ms: bool) -> Spec {
    let c = st.snapshot();
    let rows: Vec<(String, u32, String, String, u64, u64)> = {
        let mut s = lock(st);
        settle(&mut s);
        s.restores
            .iter()
            .map(|j| {
                (
                    j.index.clone(),
                    j.shard,
                    j.repo.clone(),
                    j.snapshot.clone(),
                    j.started.elapsed().as_millis() as u64,
                    j.size,
                )
            })
            .collect()
    };
    if rows.is_empty() {
        return base;
    }
    let base_rows = base.rows;
    let restore_rows = rows.len();
    let base_cell = base.cell;
    let node_count = c.nodes.len().max(1);
    let cell: CellFn = Box::new(move |r, col, out| {
        use std::fmt::Write as _;
        if r < base_rows {
            return base_cell(r, col, out);
        }
        let (index, shard, repo, snapshot, elapsed, size) = &rows[r - base_rows];
        let pct = (*elapsed as f64 / RUN_MS as f64 * 100.0).min(99.9);
        let node = &c.nodes[(mix(*size) as usize + *shard as usize) % node_count];
        let recovered = (*size as f64 * pct / 100.0) as u64;
        match col {
            0 => out.push_str(index),
            1 => {
                let _ = write!(out, "{shard}");
            }
            2 => {
                if plain_ms {
                    let _ = write!(out, "{elapsed}");
                } else {
                    let _ = write!(out, "{:.1}s", *elapsed as f64 / 1000.0);
                }
            }
            3 => out.push_str("snapshot"),
            4 => out.push_str("index"),
            5 | 6 => out.push_str("n/a"),
            7 => out.push_str(&node.ip),
            8 => out.push_str(&node.name),
            9 => out.push_str(repo),
            10 => out.push_str(snapshot),
            11 | 14 => out.push_str("12"),
            12 => {
                let _ = write!(out, "{}", (12.0 * pct / 100.0) as u64);
            }
            13 | 17 => {
                let _ = write!(out, "{pct:.1}%");
            }
            15 | 18 => {
                let _ = write!(out, "{size}");
            }
            16 => {
                let _ = write!(out, "{recovered}");
            }
            19 | 20 => out.push('0'),
            _ => out.push_str("0.0%"),
        }
    });
    Spec {
        cols: base.cols,
        rows: base_rows + restore_rows,
        cell,
    }
}
