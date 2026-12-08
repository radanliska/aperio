//! The Snapshots screen (ARCHITECTURE 5.23): repositories (list, create, verify, clean up,
//! delete), the snapshot list of one repository kept in memory for a few seconds and served in
//! sorted, searched, filtered windows, the detail of one snapshot, create, delete (with the
//! guard against wildcards), restore with its dry preview, and the running snapshots and
//! restores.
//!
//! Secrets: every setting key that contains `password`, `secret`, `key`, `token`, or
//! `credentials` is masked in everything this module returns, and a request that carries the
//! mask back as a value is refused. Bodies and settings are never logged.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ap_api::{
    IndexList, RepositoryCleanup, RepositoryList, RepositoryPut, RepositoryRow, RepositoryVerify,
    RestoreIndex, RestorePreview, RestorePreviewQuery, RestorePreviewRow, RestoreShard,
    RestoresResponse, RunningSnapshot, SnapshotCreate, SnapshotDelete, SnapshotDeleteFailure,
    SnapshotDetail, SnapshotFailure, SnapshotQuery, SnapshotRestore, SnapshotRow,
    SnapshotShardStats, SnapshotShards, SnapshotStatusResponse, SnapshotWindow, VerifyNode,
};
use bytes::Bytes;
use serde::Deserialize;
use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde_json::{Map, Value};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::path_segment;
use crate::error::EsError;
use crate::query::{DEFAULT_LIMIT, MAX_LIMIT, QueryError};
use crate::relocating::ActiveRaw;
use crate::search::{Flags, SearchIndex, Terms};
use crate::snapshot::now_ms;

/// Snapshots kept per repository; more are dropped and the window says `truncated`.
pub const MAX_ROWS: usize = 20_000;
/// Indices listed in the detail of one snapshot.
pub const MAX_DETAIL_INDICES: usize = 1000;
/// Failures listed in the detail of one snapshot.
pub const MAX_DETAIL_FAILURES: usize = 100;
/// Names in one delete request.
pub const MAX_DELETE_NAMES: usize = 1000;
/// Rows of a restore preview.
pub const MAX_PREVIEW_ROWS: usize = 500;
/// Running snapshots listed.
const MAX_RUNNING: usize = 200;
/// Indices listed among the restores.
pub const MAX_RESTORE_INDICES: usize = 200;
/// Shards listed per restoring index.
const MAX_RESTORE_SHARDS: usize = 50;
/// Names per delete request to Elasticsearch.
const DELETE_CHUNK: usize = 20;
/// Tables with fewer rows are searched and sorted inline.
const INLINE_ROWS: usize = 2_000;
/// Targets in one `indices` list of a create or restore body.
const MAX_TARGETS: usize = 1000;
/// Settings of one repository.
const MAX_SETTINGS: usize = 200;
/// Longest rename pattern or replacement.
const MAX_RENAME_LEN: usize = 1024;
/// The mask that stands in for a secret value.
pub const MASK: &str = "********";

/// A big repository can take a while to list.
const LIST_TIMEOUT: Duration = Duration::from_secs(120);
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
/// Verify and cleanup read every blob or write a test blob on every node.
const SLOW_TIMEOUT: Duration = Duration::from_secs(300);

/// What the snapshot list needs and nothing else.
const LIST_FILTER: &str = "snapshots.snapshot,snapshots.uuid,snapshots.state,snapshots.start_time_in_millis,snapshots.end_time_in_millis,snapshots.duration_in_millis,snapshots.indices,snapshots.shards";
const DETAIL_FILTER: &str = "snapshots.snapshot,snapshots.uuid,snapshots.repository,snapshots.state,snapshots.reason,snapshots.version,snapshots.start_time_in_millis,snapshots.end_time_in_millis,snapshots.duration_in_millis,snapshots.indices,snapshots.data_streams,snapshots.feature_states.feature_name,snapshots.include_global_state,snapshots.metadata,snapshots.shards,snapshots.failures";
const STATUS_FILTER: &str = "snapshots.snapshot,snapshots.repository,snapshots.state,snapshots.shards_stats,snapshots.stats.start_time_in_millis,snapshots.stats.time_in_millis,snapshots.stats.incremental,snapshots.stats.processed";

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

fn join_error(what: &'static str, e: tokio::task::JoinError) -> EsError {
    tracing::error!(error = %e, "{what} task failed");
    EsError::Invalid("internal parse task failed".to_owned())
}

// ------------------------------------------------------------------ secrets

/// True for a setting key that may hold a secret: it contains `password`, `secret`, `key`,
/// `token`, or `credentials` (any case).
pub fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    ["password", "secret", "key", "token", "credentials"]
        .iter()
        .any(|word| lower.contains(word))
}

/// Replaces the value of every secret-looking key (at any depth) with [`MASK`].
pub fn mask_settings(map: &mut Map<String, Value>) {
    for (key, value) in map.iter_mut() {
        if is_secret_key(key) {
            *value = Value::String(MASK.to_owned());
        } else if let Value::Object(inner) = value {
            mask_settings(inner);
        }
    }
}

/// A body that carries the mask back as a value would overwrite a secret with it.
fn reject_masked(map: &Map<String, Value>) -> Result<(), QueryError> {
    for (key, value) in map {
        match value {
            Value::String(s) if s == MASK => {
                return Err(bad(format!(
                    "the setting {key:?} holds the mask that stands in for a secret; give its real value or remove it"
                )));
            }
            Value::Object(inner) => reject_masked(inner)?,
            _ => {}
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ names

const NAME_FORBIDDEN: &str = " \"\\/*?<>|,#";

fn name_problem(what: &str, name: &str) -> Option<String> {
    if name.is_empty() {
        return Some(format!("{what} must not be empty"));
    }
    if name.len() > 255 {
        return Some(format!("{what} is longer than 255 bytes"));
    }
    if name == "." || name == ".." {
        return Some(format!("{what} must not be . or .."));
    }
    if name.starts_with('_') {
        return Some(format!("{what} must not start with _"));
    }
    if name
        .chars()
        .any(|c| c.is_control() || NAME_FORBIDDEN.contains(c))
    {
        return Some(format!(
            "{what} must not contain spaces, commas, wildcards, or any of \\ / ? \" < > | #"
        ));
    }
    None
}

/// A repository name: what Elasticsearch accepts for a file-like name. It is used in URLs, so
/// the early check keeps odd characters out; Elasticsearch has the last word.
pub fn validate_repository_name(name: &str) -> Result<(), QueryError> {
    match name_problem("repository name", name) {
        Some(m) => Err(bad(m)),
        None => Ok(()),
    }
}

fn is_date_math(name: &str) -> bool {
    name.len() > 2 && name.starts_with('<') && name.ends_with('>')
}

/// A snapshot name. With `date_math` a name like `<nightly-{now/d}>` is allowed for creating
/// (Elasticsearch resolves it); otherwise a concrete lowercase name.
pub fn validate_snapshot_name(name: &str, date_math: bool) -> Result<(), QueryError> {
    if date_math && is_date_math(name) {
        if name.len() > 255 {
            return Err(bad("snapshot name is longer than 255 bytes"));
        }
        if name.chars().any(char::is_control) {
            return Err(bad("snapshot name must not contain control characters"));
        }
        return Ok(());
    }
    if let Some(m) = name_problem("snapshot name", name) {
        return Err(bad(m));
    }
    if name.chars().any(char::is_uppercase) {
        return Err(bad("snapshot name must be lowercase"));
    }
    Ok(())
}

// ------------------------------------------------------------------ repositories

#[derive(Deserialize)]
struct RepoEntry {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    settings: Map<String, Value>,
}

fn text<'a>(settings: &'a Map<String, Value>, key: &str) -> &'a str {
    settings.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Where a repository keeps its data, in a few words.
pub fn summarize_repository(kind: &str, settings: &Map<String, Value>) -> String {
    let joined = |main: &str, extra: &str| {
        let base = text(settings, extra).trim_matches('/');
        match (text(settings, main), base) {
            ("", _) => String::new(),
            (m, "") => m.to_owned(),
            (m, b) => format!("{m}/{b}"),
        }
    };
    match kind {
        "fs" => text(settings, "location").to_owned(),
        "s3" | "gcs" => joined("bucket", "base_path"),
        "azure" => joined("container", "base_path"),
        "url" => text(settings, "url").to_owned(),
        "hdfs" => joined("uri", "path"),
        "source" => match text(settings, "delegate_type") {
            "" => String::new(),
            d => format!("source of {d}"),
        },
        _ => ["location", "bucket", "container", "url", "uri", "path"]
            .iter()
            .map(|k| text(settings, k))
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_owned(),
    }
}

/// Parses `GET _snapshot` into rows without secrets, sorted by name.
pub fn parse_repositories(body: &[u8]) -> Result<RepositoryList, EsError> {
    let map: BTreeMap<String, RepoEntry> =
        serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let repositories = map
        .into_iter()
        .map(|(name, mut e)| {
            mask_settings(&mut e.settings);
            RepositoryRow {
                summary: summarize_repository(&e.kind, &e.settings),
                name,
                kind: e.kind,
                settings: e.settings,
            }
        })
        .collect();
    Ok(RepositoryList { repositories })
}

pub async fn fetch_repositories(
    client: &EsClient,
    auth: &BasicAuth,
) -> Result<RepositoryList, EsError> {
    let bytes = client.get_bytes(auth, "/_snapshot").await?;
    parse_repositories(&bytes)
}

/// Validates the body of `PUT repositories/{repo}`.
pub fn parse_repository_put(body: Value) -> Result<RepositoryPut, QueryError> {
    let put: RepositoryPut = serde_json::from_value(body).map_err(|_| {
        bad("the body must be {\"type\": string, \"settings\": object, \"verify\"?: bool}")
    })?;
    let kind = put.kind.as_str();
    if kind.is_empty()
        || kind.len() > 64
        || !kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(bad(
            "the repository type must be 1 to 64 lowercase letters, digits, - or _",
        ));
    }
    if put.settings.len() > MAX_SETTINGS {
        return Err(bad(format!("at most {MAX_SETTINGS} settings")));
    }
    if put
        .settings
        .keys()
        .any(|k| k.is_empty() || k.len() > 256 || k.chars().any(char::is_control))
    {
        return Err(bad(
            "setting keys must be 1 to 256 characters without control characters",
        ));
    }
    reject_masked(&put.settings)?;
    Ok(put)
}

pub async fn put_repository(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
    put: &RepositoryPut,
) -> Result<Value, EsError> {
    let verify = put.verify.unwrap_or(true);
    let body = serde_json::to_vec(&serde_json::json!({
        "type": put.kind,
        "settings": put.settings,
    }))
    .map_err(|e| EsError::Invalid(e.to_string()))?;
    let out = client
        .send_write(
            auth,
            WriteMethod::Put,
            &format!("/_snapshot/{}?verify={verify}", path_segment(name)),
            Some(Bytes::from(body)),
            SLOW_TIMEOUT,
        )
        .await?;
    serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))
}

pub async fn delete_repository(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<Value, EsError> {
    let out = client
        .send_write(
            auth,
            WriteMethod::Delete,
            &format!("/_snapshot/{}", path_segment(name)),
            None,
            WRITE_TIMEOUT,
        )
        .await?;
    serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))
}

/// `POST _snapshot/{repo}/_verify`: the nodes that verified, sorted by name.
pub async fn verify_repository(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<RepositoryVerify, EsError> {
    let out = client
        .send_write(
            auth,
            WriteMethod::Post,
            &format!("/_snapshot/{}/_verify", path_segment(name)),
            None,
            SLOW_TIMEOUT,
        )
        .await?;
    parse_verify(&out)
}

pub fn parse_verify(body: &[u8]) -> Result<RepositoryVerify, EsError> {
    #[derive(Deserialize)]
    struct Node {
        #[serde(default)]
        name: String,
    }
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        nodes: BTreeMap<String, Node>,
    }
    let a: Answer = serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut nodes: Vec<VerifyNode> = a
        .nodes
        .into_iter()
        .map(|(id, n)| VerifyNode { id, name: n.name })
        .collect();
    nodes.sort_by(|a, b| cmp_ci(&a.name, &b.name).then_with(|| a.id.cmp(&b.id)));
    Ok(RepositoryVerify { nodes })
}

/// `POST _snapshot/{repo}/_cleanup`: how much was reclaimed.
pub async fn cleanup_repository(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<RepositoryCleanup, EsError> {
    let out = client
        .send_write(
            auth,
            WriteMethod::Post,
            &format!("/_snapshot/{}/_cleanup", path_segment(name)),
            None,
            SLOW_TIMEOUT,
        )
        .await?;
    #[derive(Deserialize)]
    struct Results {
        #[serde(default)]
        deleted_bytes: u64,
        #[serde(default)]
        deleted_blobs: u64,
    }
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        results: Option<Results>,
    }
    let a: Answer = serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))?;
    let r = a.results.unwrap_or(Results {
        deleted_bytes: 0,
        deleted_blobs: 0,
    });
    Ok(RepositoryCleanup {
        deleted_bytes: r.deleted_bytes,
        deleted_blobs: r.deleted_blobs,
    })
}

// ------------------------------------------------------------------ the snapshot list

struct Rec {
    name: String,
    uuid: String,
    state: String,
    start: Option<i64>,
    end: Option<i64>,
    duration: Option<u64>,
    indices: u32,
    shards_total: Option<u32>,
    shards_successful: Option<u32>,
    shards_failed: Option<u32>,
}

/// An immutable snapshot list of one repository.
pub struct SnapshotTable {
    rows: Vec<Rec>,
    pub truncated: bool,
    pub taken_at: i64,
    search: SearchIndex,
}

impl fmt::Debug for SnapshotTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotTable")
            .field("rows", &self.rows.len())
            .field("truncated", &self.truncated)
            .finish()
    }
}

/// Counts the elements of an array without keeping them.
#[derive(Default)]
struct Count(u32);

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Count;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Count, A::Error> {
                let mut n = 0u32;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    n = n.saturating_add(1);
                }
                Ok(Count(n))
            }
        }
        d.deserialize_seq(V)
    }
}

#[derive(Deserialize, Default)]
struct ShardsAnswer {
    #[serde(default)]
    total: Option<u32>,
    #[serde(default)]
    successful: Option<u32>,
    #[serde(default)]
    failed: Option<u32>,
}

#[derive(Deserialize)]
struct ListItem {
    #[serde(default)]
    snapshot: String,
    #[serde(default)]
    uuid: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    start_time_in_millis: Option<i64>,
    #[serde(default)]
    end_time_in_millis: Option<i64>,
    #[serde(default)]
    duration_in_millis: Option<u64>,
    #[serde(default)]
    indices: Count,
    #[serde(default)]
    shards: Option<ShardsAnswer>,
}

#[derive(Deserialize)]
struct ListAnswer {
    #[serde(default)]
    snapshots: Vec<ListItem>,
}

/// Builds the table from the answer of `GET _snapshot/{repo}/_all`. Pure CPU: run it on the
/// blocking pool. The default order is newest first.
pub fn parse_table(body: &[u8], taken_at: i64) -> Result<SnapshotTable, EsError> {
    let answer: ListAnswer =
        serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let truncated = answer.snapshots.len() > MAX_ROWS;
    let mut rows: Vec<Rec> = answer
        .snapshots
        .into_iter()
        .take(MAX_ROWS)
        .map(|i| {
            let shards = i.shards.unwrap_or_default();
            Rec {
                name: i.snapshot,
                uuid: i.uuid,
                state: if i.state.is_empty() {
                    "UNKNOWN".to_owned()
                } else {
                    i.state
                },
                start: i.start_time_in_millis,
                end: i.end_time_in_millis,
                duration: i.duration_in_millis,
                indices: i.indices.0,
                shards_total: shards.total,
                shards_successful: shards.successful,
                shards_failed: shards.failed,
            }
        })
        .collect();
    rows.sort_by(|a, b| cmp_start(a, b, true));
    let table = SnapshotTable {
        rows,
        truncated,
        taken_at,
        search: SearchIndex::default(),
    };
    table.search_text();
    Ok(table)
}

/// Fetches and parses the snapshot list of `repo` (no caching).
pub async fn fetch_table(
    client: &EsClient,
    auth: &BasicAuth,
    repo: &str,
) -> Result<SnapshotTable, EsError> {
    let path = format!(
        "/_snapshot/{}/_all?ignore_unavailable=true&filter_path={LIST_FILTER}",
        path_segment(repo)
    );
    let raw = client.get_raw_timeout(auth, &path, LIST_TIMEOUT).await?;
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || {
        let body = raw.decode(max)?;
        parse_table(&body, taken_at)
    })
    .await
    .map_err(|e| join_error("snapshot list parse", e))?
}

fn cmp_ci(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    for (x, y) in a.iter().zip(b) {
        let o = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if o.is_ne() {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// Start time, newest first when `newest`; rows without a start go last; name breaks ties.
fn cmp_start(a: &Rec, b: &Rec, newest: bool) -> Ordering {
    let o = match (a.start, b.start) {
        (Some(x), Some(y)) => {
            if newest {
                y.cmp(&x)
            } else {
                x.cmp(&y)
            }
        }
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
    };
    o.then_with(|| cmp_ci(&a.name, &b.name))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Start,
    Name,
    State,
    Duration,
    Indices,
    Shards,
}

impl Column {
    fn parse(name: &str) -> Result<Self, QueryError> {
        Ok(match name {
            "start" => Self::Start,
            "name" => Self::Name,
            "state" => Self::State,
            "duration" => Self::Duration,
            "indices" => Self::Indices,
            "shards" => Self::Shards,
            other => return Err(bad(format!("unknown sort column {other:?}"))),
        })
    }

    /// The direction when the request gives none.
    fn default_desc(self) -> bool {
        matches!(self, Self::Start | Self::Duration)
    }
}

/// The states Elasticsearch reports for a snapshot.
pub const STATES: [&str; 5] = [
    "SUCCESS",
    "PARTIAL",
    "FAILED",
    "IN_PROGRESS",
    "INCOMPATIBLE",
];

fn parse_states(list: Option<&str>) -> Result<Vec<String>, QueryError> {
    let Some(list) = list.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    list.split(',')
        .map(|s| {
            let s = s.trim().to_ascii_uppercase();
            if STATES.contains(&s.as_str()) {
                Ok(s)
            } else {
                Err(bad(format!(
                    "unknown state {s:?} (use {})",
                    STATES.join(", ")
                )))
            }
        })
        .collect()
}

impl Rec {
    fn row(&self) -> SnapshotRow {
        SnapshotRow {
            name: self.name.clone(),
            uuid: self.uuid.clone(),
            state: self.state.clone(),
            start_time: self.start,
            end_time: self.end,
            duration_ms: self.duration,
            indices: self.indices,
            shards_total: self.shards_total,
            shards_successful: self.shards_successful,
            shards_failed: self.shards_failed,
        }
    }
}

impl SnapshotTable {
    /// The text the free-text filter searches, one lowercase string per snapshot: every column as
    /// the screen shows it. Built once per table.
    pub fn search_text(&self) -> &crate::search::RowText {
        self.search.build(self.rows.len(), |i| {
            crate::search::row_values_as(&self.rows[i].row(), Flags::Plain)
        })
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Search, filter, sort, and cut one window. Pure CPU: see [`snapshot_window`].
    pub fn window(&self, query: &SnapshotQuery) -> Result<SnapshotWindow, QueryError> {
        let offset = query.offset.unwrap_or(0) as usize;
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let column = match query.sort.as_deref().filter(|s| !s.is_empty()) {
            None => Column::Start,
            Some(name) => Column::parse(name)?,
        };
        let desc = match query.dir.as_deref() {
            None | Some("") => column.default_desc(),
            Some("asc") => false,
            Some("desc") => true,
            Some(other) => return Err(bad(format!("invalid dir {other:?} (use asc or desc)"))),
        };
        let states = parse_states(query.state.as_deref())?;
        let q = query.q.as_deref().unwrap_or("");
        if q.bytes().any(|b| b.is_ascii_control()) {
            return Err(bad("q must not contain control characters"));
        }
        let terms = Terms::new(Some(q));
        let text = self.search_text();
        let mut ids: Vec<u32> = (0..self.rows.len() as u32)
            .filter(|&i| {
                let r = &self.rows[i as usize];
                (states.is_empty() || states.contains(&r.state))
                    && (terms.is_any() || terms.matches(text.get(i as usize)))
            })
            .collect();
        self.sort_ids(&mut ids, column, desc);
        let matched = ids.len();
        let end = matched.min(offset.saturating_add(limit));
        let rows = ids[offset.min(end)..end]
            .iter()
            .map(|&i| {
                let r = &self.rows[i as usize];
                r.row()
            })
            .collect();
        Ok(SnapshotWindow {
            version: u64::try_from(self.taken_at).unwrap_or(0),
            taken_at: self.taken_at,
            total: self.rows.len() as u32,
            matched: matched as u32,
            offset: offset.min(u32::MAX as usize) as u32,
            truncated: self.truncated,
            rows,
        })
    }

    /// Stable sort; rows without a value come last in both directions, ties go by name.
    fn sort_ids(&self, ids: &mut [u32], column: Column, desc: bool) {
        fn number(r: &Rec, column: Column) -> Option<i64> {
            match column {
                Column::Duration => r.duration.map(|d| i64::try_from(d).unwrap_or(i64::MAX)),
                Column::Indices => Some(i64::from(r.indices)),
                Column::Shards => r.shards_failed.map(i64::from),
                _ => r.start,
            }
        }
        ids.sort_by(|&a, &b| {
            let (ra, rb) = (&self.rows[a as usize], &self.rows[b as usize]);
            let ordered = match column {
                Column::Name => cmp_ci(&ra.name, &rb.name),
                Column::State => ra
                    .state
                    .cmp(&rb.state)
                    .then_with(|| cmp_ci(&ra.name, &rb.name)),
                _ => match (number(ra, column), number(rb, column)) {
                    (Some(x), Some(y)) => x.cmp(&y).then_with(|| cmp_ci(&ra.name, &rb.name)),
                    (None, None) => cmp_ci(&ra.name, &rb.name),
                    (None, Some(_)) => return Ordering::Greater,
                    (Some(_), None) => return Ordering::Less,
                },
            };
            if desc { ordered.reverse() } else { ordered }
        });
    }
}

/// Runs [`SnapshotTable::window`], on the blocking pool when the table is big.
pub async fn snapshot_window(
    table: Arc<SnapshotTable>,
    query: SnapshotQuery,
) -> Result<SnapshotWindow, QueryError> {
    if table.len() <= INLINE_ROWS {
        return table.window(&query);
    }
    tokio::task::spawn_blocking(move || table.window(&query))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "snapshot window task failed");
            bad("internal error while reading the snapshots")
        })?
}

// ------------------------------------------------------------------ the detail of one snapshot

fn opt_u32(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| u32::try_from(n).ok())
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Parses the answer of `GET _snapshot/{repo}/{snap}` (filtered).
pub fn parse_detail(body: &[u8], repo: &str) -> Result<SnapshotDetail, EsError> {
    let root: Value = serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let Some(s) = root
        .get("snapshots")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    else {
        return Err(EsError::Invalid("the answer holds no snapshot".to_owned()));
    };
    let mut indices = strings(s.get("indices"));
    indices.sort_by(|a, b| cmp_ci(a, b));
    let indices_total = u32::try_from(indices.len()).unwrap_or(u32::MAX);
    indices.truncate(MAX_DETAIL_INDICES);
    let failures_all = s.get("failures").and_then(Value::as_array);
    let failures_total = failures_all.map_or(0, |a| u32::try_from(a.len()).unwrap_or(u32::MAX));
    let failures = failures_all
        .map(|a| {
            a.iter()
                .take(MAX_DETAIL_FAILURES)
                .map(|f| SnapshotFailure {
                    index: f.get("index").and_then(Value::as_str).map(str::to_owned),
                    shard: f.get("shard_id").and_then(opt_u32),
                    node_id: f.get("node_id").and_then(Value::as_str).map(str::to_owned),
                    reason: f.get("reason").and_then(Value::as_str).map(str::to_owned),
                    status: f.get("status").and_then(Value::as_str).map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default();
    let feature_states = s
        .get("feature_states")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|f| f.get("feature_name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let shards = s.get("shards");
    let shard = |key: &str| shards.and_then(|v| v.get(key)).and_then(opt_u32);
    let str_of = |key: &str| s.get(key).and_then(Value::as_str).map(str::to_owned);
    Ok(SnapshotDetail {
        name: str_of("snapshot").unwrap_or_default(),
        uuid: str_of("uuid").unwrap_or_default(),
        repository: str_of("repository").unwrap_or_else(|| repo.to_owned()),
        state: str_of("state").unwrap_or_else(|| "UNKNOWN".to_owned()),
        reason: str_of("reason"),
        version: str_of("version"),
        start_time: s.get("start_time_in_millis").and_then(Value::as_i64),
        end_time: s.get("end_time_in_millis").and_then(Value::as_i64),
        duration_ms: s.get("duration_in_millis").and_then(Value::as_u64),
        indices,
        indices_total,
        data_streams: strings(s.get("data_streams")),
        feature_states,
        include_global_state: s.get("include_global_state").and_then(Value::as_bool),
        metadata: s.get("metadata").filter(|m| !m.is_null()).cloned(),
        shards: SnapshotShards {
            total: shard("total"),
            successful: shard("successful"),
            failed: shard("failed"),
        },
        failures,
        failures_total,
    })
}

pub async fn fetch_detail(
    client: &EsClient,
    auth: &BasicAuth,
    repo: &str,
    snapshot: &str,
) -> Result<SnapshotDetail, EsError> {
    let path = format!(
        "/_snapshot/{}/{}?filter_path={DETAIL_FILTER}",
        path_segment(repo),
        path_segment(snapshot)
    );
    let bytes = client.get_bytes(auth, &path).await?;
    parse_detail(&bytes, repo)
}

// ------------------------------------------------------------------ create

fn targets(what: &str, list: &IndexList) -> Result<(), QueryError> {
    let names: Vec<&str> = match list {
        IndexList::One(s) => s.split(',').collect(),
        IndexList::Many(v) => v.iter().map(String::as_str).collect(),
    };
    if names.is_empty() {
        return Err(bad(format!("{what} must not be an empty list")));
    }
    if names.len() > MAX_TARGETS {
        return Err(bad(format!("{what} has more than {MAX_TARGETS} entries")));
    }
    for n in names {
        let n = n.trim();
        if n.is_empty() || n.len() > 255 || n.chars().any(char::is_control) {
            return Err(bad(format!(
                "{what} entries must be 1 to 255 characters without control characters"
            )));
        }
    }
    Ok(())
}

fn json_object(what: &str, v: &Value, max_bytes: usize) -> Result<(), QueryError> {
    if !v.is_object() {
        return Err(bad(format!("{what} must be a JSON object")));
    }
    if v.to_string().len() > max_bytes {
        return Err(bad(format!("{what} is longer than {max_bytes} bytes")));
    }
    Ok(())
}

/// Validates the body of `PUT .../snapshots/{snap}`.
pub fn parse_create(body: Value) -> Result<SnapshotCreate, QueryError> {
    let create: SnapshotCreate = serde_json::from_value(body)
        .map_err(|_| bad("invalid snapshot options: unknown field or wrong type"))?;
    if let Some(i) = &create.indices {
        targets("indices", i)?;
    }
    if let Some(m) = &create.metadata {
        json_object("metadata", m, 64 * 1024)?;
    }
    Ok(create)
}

/// `PUT _snapshot/{repo}/{snap}?wait_for_completion=false`.
pub async fn put_snapshot(
    client: &EsClient,
    auth: &BasicAuth,
    repo: &str,
    snapshot: &str,
    body: &SnapshotCreate,
) -> Result<Value, EsError> {
    let body = serde_json::to_vec(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let out = client
        .send_write(
            auth,
            WriteMethod::Put,
            &format!(
                "/_snapshot/{}/{}?wait_for_completion=false",
                path_segment(repo),
                path_segment(snapshot)
            ),
            Some(Bytes::from(body)),
            WRITE_TIMEOUT,
        )
        .await?;
    serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))
}

// ------------------------------------------------------------------ delete

/// What a delete request asks for, after the guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeletePlan {
    /// Concrete names, sorted and without duplicates: delete exactly these.
    Names(Vec<String>),
    /// Patterns (`*`, `logs-*`, `_all`) next to maybe some names: the server resolves them and
    /// compares the result with `confirm`; only on an exact match are the resolved names
    /// deleted (never the pattern itself).
    Patterns {
        patterns: Vec<String>,
        names: Vec<String>,
        confirm: Vec<String>,
    },
}

fn sorted_unique(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

/// The guard of every deletion: refuses an empty list, invalid names, and names that are not
/// concrete unless `confirm_names` is given; with a concrete list `confirm_names` must equal
/// it. The server enforces this whatever the UI does.
pub fn plan_delete(request: &SnapshotDelete) -> Result<DeletePlan, QueryError> {
    if request.names.is_empty() {
        return Err(bad("name the snapshots to delete"));
    }
    if request.names.len() > MAX_DELETE_NAMES {
        return Err(bad(format!("at most {MAX_DELETE_NAMES} names per request")));
    }
    let mut patterns = Vec::new();
    let mut names = Vec::new();
    for name in &request.names {
        let name = name.as_str();
        if name == "_all" || name.contains('*') {
            if name.len() > 255
                || name
                    .chars()
                    .any(|c| c.is_control() || (c != '*' && NAME_FORBIDDEN.contains(c)))
            {
                return Err(bad(format!("invalid snapshot pattern {name:?}")));
            }
            patterns.push(name.to_owned());
        } else {
            if is_date_math(name) {
                return Err(bad(format!(
                    "{name:?} is a date-math name: give the name of an existing snapshot"
                )));
            }
            validate_snapshot_name(name, false)?;
            names.push(name.to_owned());
        }
    }
    let names = sorted_unique(names);
    let patterns = sorted_unique(patterns);
    let confirm = request
        .confirm_names
        .as_ref()
        .map(|c| sorted_unique(c.iter().map(|s| s.trim().to_owned()).collect()));
    if patterns.is_empty() {
        return match confirm {
            Some(c) if c != names => Err(bad(
                "confirm_names does not match the names to delete: nothing was deleted",
            )),
            _ => Ok(DeletePlan::Names(names)),
        };
    }
    match confirm {
        Some(c) if !c.is_empty() && c.len() <= MAX_DELETE_NAMES => Ok(DeletePlan::Patterns {
            patterns,
            names,
            confirm: c,
        }),
        _ => Err(bad(
            "a wildcard or _all names no snapshot: send confirm_names with the exact snapshots it should delete",
        )),
    }
}

/// Compares what the patterns resolved to with what the user confirmed. `Ok` holds the names to
/// delete; `Err` the message of the conflict (nothing was deleted).
pub fn check_confirmation(resolved: &[String], confirm: &[String]) -> Result<Vec<String>, String> {
    let resolved = sorted_unique(resolved.to_vec());
    if resolved.len() > MAX_DELETE_NAMES {
        return Err(format!(
            "the patterns match {} snapshots; at most {MAX_DELETE_NAMES} can be deleted in one request",
            resolved.len()
        ));
    }
    if resolved != confirm {
        return Err(format!(
            "the patterns match {} snapshots now but confirm_names lists {}: nothing was deleted",
            resolved.len(),
            confirm.len()
        ));
    }
    Ok(resolved)
}

/// The concrete snapshots a list of patterns and names selects right now.
pub async fn resolve_names(
    client: &EsClient,
    auth: &BasicAuth,
    repo: &str,
    patterns: &[String],
    names: &[String],
) -> Result<Vec<String>, EsError> {
    let list = patterns
        .iter()
        .map(|p| path_segment(p))
        .collect::<Vec<_>>()
        .join(",");
    let path = format!(
        "/_snapshot/{}/{list}?verbose=false&index_names=false&ignore_unavailable=true&filter_path=snapshots.snapshot",
        path_segment(repo)
    );
    let bytes = client.get_bytes(auth, &path).await?;
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        snapshot: String,
    }
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        snapshots: Vec<Item>,
    }
    let a: Answer = serde_json::from_slice(&bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut out: Vec<String> = a.snapshots.into_iter().map(|i| i.snapshot).collect();
    out.extend(names.iter().cloned());
    Ok(sorted_unique(out))
}

/// The result of deleting a list of snapshots.
#[derive(Debug, Default)]
pub struct DeleteOutcome {
    pub deleted: Vec<String>,
    pub failed: Vec<(String, EsError)>,
}

impl DeleteOutcome {
    pub fn to_failures(&self) -> Vec<SnapshotDeleteFailure> {
        self.failed
            .iter()
            .map(|(name, e)| {
                let (status, api) = e.to_api();
                let reason = api
                    .es
                    .as_ref()
                    .and_then(|i| i.reason.clone())
                    .unwrap_or(api.message);
                SnapshotDeleteFailure {
                    name: name.clone(),
                    status,
                    reason,
                }
            })
            .collect()
    }
}

async fn delete_chunk(
    client: &EsClient,
    auth: &BasicAuth,
    repo: &str,
    chunk: &[String],
) -> Result<(), EsError> {
    let list = chunk
        .iter()
        .map(|n| path_segment(n))
        .collect::<Vec<_>>()
        .join(",");
    client
        .send_write(
            auth,
            WriteMethod::Delete,
            &format!("/_snapshot/{}/{list}", path_segment(repo)),
            None,
            SLOW_TIMEOUT,
        )
        .await
        .map(|_| ())
}

/// Deletes concrete snapshots, [`DELETE_CHUNK`] names per request. A failing chunk is retried
/// name by name so the failures are named. A 401 stops everything and is returned as the error.
pub async fn delete_snapshots(
    client: &EsClient,
    auth: &BasicAuth,
    repo: &str,
    names: &[String],
) -> Result<DeleteOutcome, EsError> {
    let mut out = DeleteOutcome::default();
    for chunk in names.chunks(DELETE_CHUNK) {
        match delete_chunk(client, auth, repo, chunk).await {
            Ok(()) => out.deleted.extend(chunk.iter().cloned()),
            Err(e @ EsError::Unauthorized(_)) => return Err(e),
            Err(e) if chunk.len() == 1 => out.failed.push((chunk[0].clone(), e)),
            Err(_) => {
                for name in chunk {
                    match delete_chunk(client, auth, repo, std::slice::from_ref(name)).await {
                        Ok(()) => out.deleted.push(name.clone()),
                        Err(e @ EsError::Unauthorized(_)) => return Err(e),
                        Err(e) => out.failed.push((name.clone(), e)),
                    }
                }
            }
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ restore

/// Validates the body of `POST .../snapshots/{snap}/restore`.
pub fn parse_restore(body: Value) -> Result<SnapshotRestore, QueryError> {
    let restore: SnapshotRestore = serde_json::from_value(body)
        .map_err(|_| bad("invalid restore options: unknown field or wrong type"))?;
    if let Some(i) = &restore.indices {
        targets("indices", i)?;
    }
    match (&restore.rename_pattern, &restore.rename_replacement) {
        (Some(_), None) | (None, Some(_)) => {
            return Err(bad(
                "rename_pattern and rename_replacement go together: give both or neither",
            ));
        }
        (Some(p), Some(r)) => {
            for (what, v) in [("rename_pattern", p), ("rename_replacement", r)] {
                if v.len() > MAX_RENAME_LEN || v.chars().any(char::is_control) {
                    return Err(bad(format!(
                        "{what} must be at most {MAX_RENAME_LEN} characters without control characters"
                    )));
                }
            }
            if p.is_empty() {
                return Err(bad("rename_pattern must not be empty"));
            }
        }
        (None, None) => {}
    }
    if let Some(s) = &restore.index_settings {
        json_object("index_settings", s, 64 * 1024)?;
    }
    if let Some(list) = &restore.ignore_index_settings
        && (list.len() > 200
            || list
                .iter()
                .any(|k| k.is_empty() || k.len() > 256 || k.chars().any(char::is_control)))
    {
        return Err(bad(
            "ignore_index_settings holds at most 200 keys of 1 to 256 characters",
        ));
    }
    Ok(restore)
}

/// `POST _snapshot/{repo}/{snap}/_restore?wait_for_completion=false`.
pub async fn post_restore(
    client: &EsClient,
    auth: &BasicAuth,
    repo: &str,
    snapshot: &str,
    body: &SnapshotRestore,
) -> Result<Value, EsError> {
    let body = serde_json::to_vec(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let out = client
        .send_write(
            auth,
            WriteMethod::Post,
            &format!(
                "/_snapshot/{}/{}/_restore?wait_for_completion=false",
                path_segment(repo),
                path_segment(snapshot)
            ),
            Some(Bytes::from(body)),
            WRITE_TIMEOUT,
        )
        .await?;
    serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))
}

/// The index names inside a snapshot (`GET _snapshot/{repo}/{snap}` without the details).
pub async fn fetch_snapshot_indices(
    client: &EsClient,
    auth: &BasicAuth,
    repo: &str,
    snapshot: &str,
) -> Result<Vec<String>, EsError> {
    let path = format!(
        "/_snapshot/{}/{}?verbose=false&filter_path=snapshots.indices",
        path_segment(repo),
        path_segment(snapshot)
    );
    let bytes = client.get_bytes(auth, &path).await?;
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        indices: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Answer {
        #[serde(default)]
        snapshots: Vec<Item>,
    }
    let a: Answer = serde_json::from_slice(&bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut indices = a
        .snapshots
        .into_iter()
        .next()
        .map(|i| i.indices)
        .unwrap_or_default();
    indices.sort_by(|a, b| cmp_ci(a, b));
    Ok(indices)
}

/// Glob over `*` only (the names are not lowercased: index names are lowercase already).
fn glob(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !name.starts_with(first) || name.len() < first.len() + last.len() || !name.ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// Selects index names the way a restore does: comma-separated patterns, `*` wildcards, `_all`,
/// a `-pattern` removes what is selected so far (and a leading one starts from every index), an
/// empty list selects everything.
pub fn select_indices<'a>(available: &'a [String], list: &str) -> Vec<&'a str> {
    let tokens: Vec<&str> = list
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() || (tokens.len() == 1 && (tokens[0] == "_all" || tokens[0] == "*")) {
        return available.iter().map(String::as_str).collect();
    }
    let mut selected: Vec<bool> = vec![false; available.len()];
    for (i, token) in tokens.iter().enumerate() {
        let (include, pattern) = match token.strip_prefix('-') {
            Some(rest) => {
                if i == 0 {
                    selected.iter_mut().for_each(|s| *s = true);
                }
                (false, rest)
            }
            None => (true, token.strip_prefix('+').unwrap_or(token)),
        };
        for (n, name) in available.iter().enumerate() {
            if pattern == "_all" || glob(pattern, name) {
                selected[n] = include;
            }
        }
    }
    available
        .iter()
        .zip(selected)
        .filter(|(_, s)| *s)
        .map(|(n, _)| n.as_str())
        .collect()
}

/// A compiled rename. The preview evaluates the pattern with Rust's regular expressions, which
/// agree with Java's on everything a rename normally uses; look-around, back-references, and
/// possessive quantifiers cannot be evaluated here.
pub struct Rename {
    regex: regex_automata::meta::Regex,
    replacement: String,
}

impl Rename {
    pub fn new(pattern: &str, replacement: &str) -> Result<Self, String> {
        let config = regex_automata::meta::Config::new()
            .nfa_size_limit(Some(1 << 20))
            .hybrid_cache_capacity(1 << 20);
        let regex = regex_automata::meta::Regex::builder()
            .configure(config)
            .build(pattern)
            .map_err(|e| {
                format!("this pattern cannot be previewed (Elasticsearch may still accept it): {e}")
            })?;
        Ok(Self {
            regex,
            replacement: replacement.to_owned(),
        })
    }

    /// Replaces every match, with Java's `$n`, `${name}`, and `\x` in the replacement.
    pub fn apply(&self, name: &str) -> String {
        let mut out = String::with_capacity(name.len());
        let mut last = 0;
        for caps in self.regex.captures_iter(name) {
            let Some(whole) = caps.get_group(0) else {
                continue;
            };
            out.push_str(&name[last..whole.start]);
            self.expand(&caps, name, &mut out);
            last = whole.end;
        }
        out.push_str(&name[last..]);
        out
    }

    fn expand(&self, caps: &regex_automata::util::captures::Captures, hay: &str, out: &mut String) {
        let groups = self.regex.captures_len();
        let r: Vec<char> = self.replacement.chars().collect();
        let mut i = 0;
        let push_group = |n: usize, out: &mut String| {
            if let Some(span) = caps.get_group(n) {
                out.push_str(&hay[span.start..span.end]);
            }
        };
        while i < r.len() {
            match r[i] {
                '\\' if i + 1 < r.len() => {
                    out.push(r[i + 1]);
                    i += 2;
                }
                '$' if i + 1 < r.len() && r[i + 1].is_ascii_digit() => {
                    // Java takes digits while the group number still exists.
                    let mut n = r[i + 1].to_digit(10).unwrap_or(0) as usize;
                    i += 2;
                    while i < r.len() {
                        let Some(d) = r[i].to_digit(10) else { break };
                        let next = n * 10 + d as usize;
                        if next >= groups {
                            break;
                        }
                        n = next;
                        i += 1;
                    }
                    if n < groups {
                        push_group(n, out);
                    }
                }
                '$' if i + 1 < r.len() && r[i + 1] == '{' => {
                    let close = r[i + 2..].iter().position(|&c| c == '}');
                    if let Some(close) = close {
                        let name: String = r[i + 2..i + 2 + close].iter().collect();
                        if let Some(idx) = self
                            .regex
                            .group_info()
                            .to_index(regex_automata::PatternID::ZERO, &name)
                        {
                            push_group(idx, out);
                        }
                        i += close + 3;
                    } else {
                        out.push('$');
                        i += 1;
                    }
                }
                c => {
                    out.push(c);
                    i += 1;
                }
            }
        }
    }
}

/// Checks the query of the restore preview (lengths and control characters only: the pattern
/// itself is judged when it is compiled).
pub fn validate_preview_query(query: &RestorePreviewQuery) -> Result<(), QueryError> {
    let fields = [
        ("indices", query.indices.as_deref(), 4096),
        (
            "rename_pattern",
            query.rename_pattern.as_deref(),
            MAX_RENAME_LEN,
        ),
        (
            "rename_replacement",
            query.rename_replacement.as_deref(),
            MAX_RENAME_LEN,
        ),
    ];
    for (what, value, max) in fields {
        if let Some(v) = value
            && (v.len() > max || v.chars().any(char::is_control))
        {
            return Err(bad(format!(
                "{what} must be at most {max} characters without control characters"
            )));
        }
    }
    Ok(())
}

/// The dry preview of a restore: which indices of the snapshot the patterns select, what each
/// would be called after the rename, and which names already exist in the cluster.
/// `lookup(name)` says whether an index of that name exists and, if so, whether it is closed.
/// Pure CPU: run it on the blocking pool when `snapshot_indices` is long.
pub fn preview_restore(
    snapshot_indices: &[String],
    query: &RestorePreviewQuery,
    lookup: impl Fn(&str) -> Option<bool>,
) -> RestorePreview {
    let selected = select_indices(snapshot_indices, query.indices.as_deref().unwrap_or(""));
    let pattern = query.rename_pattern.as_deref().filter(|p| !p.is_empty());
    let (rename, rename_error) = match pattern {
        Some(p) => match Rename::new(p, query.rename_replacement.as_deref().unwrap_or("")) {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e)),
        },
        None => (None, None),
    };
    let renaming = pattern.is_some();
    let mut conflicts = 0u32;
    let mut rows = Vec::new();
    for source in &selected {
        let target = match (&rename, renaming) {
            (Some(r), _) => Some(r.apply(source)),
            (None, false) => Some((*source).to_owned()),
            (None, true) => None,
        };
        let state = target.as_deref().and_then(&lookup);
        let open = state == Some(false);
        if open {
            conflicts += 1;
        }
        if rows.len() < MAX_PREVIEW_ROWS {
            rows.push(RestorePreviewRow {
                source: (*source).to_owned(),
                target,
                exists: state.is_some(),
                open,
            });
        }
    }
    RestorePreview {
        snapshot_indices: u32::try_from(snapshot_indices.len()).unwrap_or(u32::MAX),
        matched: u32::try_from(selected.len()).unwrap_or(u32::MAX),
        conflicts,
        truncated: selected.len() > rows.len(),
        rename_error,
        rows,
    }
}

// ------------------------------------------------------------------ running snapshots and restores

/// Parses `GET _snapshot/_status`.
pub fn parse_status(body: &[u8], taken_at: i64) -> Result<SnapshotStatusResponse, EsError> {
    let root: Value = serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let n = |v: Option<&Value>, key: &str| v.and_then(|v| v.get(key)).and_then(Value::as_u64);
    let snapshots = root
        .get("snapshots")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .take(MAX_RUNNING)
                .map(|s| {
                    let sh = s.get("shards_stats");
                    let shard = |k: &str| n(sh, k).and_then(|x| u32::try_from(x).ok()).unwrap_or(0);
                    let stats = s.get("stats");
                    let size = |k: &str| {
                        stats
                            .and_then(|v| v.get(k))
                            .and_then(|v| v.get("size_in_bytes"))
                            .and_then(Value::as_u64)
                    };
                    let files = |k: &str| {
                        stats
                            .and_then(|v| v.get(k))
                            .and_then(|v| v.get("file_count"))
                            .and_then(Value::as_u64)
                    };
                    RunningSnapshot {
                        repository: s
                            .get("repository")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        snapshot: s
                            .get("snapshot")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        state: s
                            .get("state")
                            .and_then(Value::as_str)
                            .unwrap_or("UNKNOWN")
                            .to_owned(),
                        start_time: stats
                            .and_then(|v| v.get("start_time_in_millis"))
                            .and_then(Value::as_i64),
                        elapsed_ms: n(stats, "time_in_millis"),
                        shards: SnapshotShardStats {
                            total: shard("total"),
                            done: shard("done"),
                            failed: shard("failed"),
                            started: shard("started"),
                            initializing: shard("initializing"),
                            finalizing: shard("finalizing"),
                        },
                        bytes_total: size("incremental"),
                        bytes_processed: size("processed"),
                        files_total: files("incremental"),
                        files_processed: files("processed"),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(SnapshotStatusResponse {
        taken_at,
        snapshots,
    })
}

/// `GET _snapshot/_status`: the snapshots running right now, in every repository.
pub async fn fetch_status(
    client: &EsClient,
    auth: &BasicAuth,
) -> Result<SnapshotStatusResponse, EsError> {
    let bytes = client
        .get_bytes(
            auth,
            &format!("/_snapshot/_status?filter_path={STATUS_FILTER}"),
        )
        .await?;
    parse_status(&bytes, now_ms())
}

/// The shards that recover from a snapshot right now, grouped by index (the least advanced
/// index first). `_cat/recovery?active_only` only lists unfinished shards, so the progress is
/// over those.
pub fn restores_from(active: &ActiveRaw) -> RestoresResponse {
    let mut by_index: HashMap<&str, Vec<&crate::relocating::RawMove>> = HashMap::new();
    let mut shards_total = 0u32;
    for m in active.rows.iter().filter(|m| m.recovery_type == "snapshot") {
        by_index.entry(m.index.as_str()).or_default().push(m);
        shards_total = shards_total.saturating_add(1);
    }
    let indices_total = u32::try_from(by_index.len()).unwrap_or(u32::MAX);
    let mut indices: Vec<RestoreIndex> = by_index
        .into_iter()
        .map(|(index, mut moves)| {
            moves.sort_by_key(|m| m.shard);
            let sum = |f: fn(&crate::relocating::RawMove) -> Option<u64>| {
                moves
                    .iter()
                    .try_fold(0u64, |a, m| f(m).map(|v| a.saturating_add(v)))
            };
            let recovered = sum(|m| m.bytes_recovered);
            let total = sum(|m| m.bytes_to_copy);
            let percent = match (recovered, total) {
                (Some(r), Some(t)) if t > 0 => Some((r as f64 / t as f64 * 100.0).min(100.0)),
                (Some(_), Some(_)) => Some(100.0),
                _ => None,
            };
            RestoreIndex {
                index: index.to_owned(),
                shards_active: u32::try_from(moves.len()).unwrap_or(u32::MAX),
                bytes_percent: percent,
                bytes_recovered: recovered,
                bytes_total: total,
                shards: moves
                    .iter()
                    .take(MAX_RESTORE_SHARDS)
                    .map(|m| RestoreShard {
                        shard: m.shard,
                        stage: m.stage.clone(),
                        target_node: m.target.clone(),
                        bytes_percent: m.bytes_percent,
                        bytes_recovered: m.bytes_recovered,
                        bytes_total: m.bytes_to_copy,
                        files_percent: m.files_percent,
                        time_ms: m.time_ms,
                    })
                    .collect(),
            }
        })
        .collect();
    indices.sort_by(|a, b| {
        let key = |i: &RestoreIndex| i.bytes_percent.unwrap_or(0.0);
        key(a)
            .partial_cmp(&key(b))
            .unwrap_or(Ordering::Equal)
            .then_with(|| cmp_ci(&a.index, &b.index))
    });
    indices.truncate(MAX_RESTORE_INDICES);
    RestoresResponse {
        taken_at: active.taken_at,
        indices,
        indices_total,
        shards_total,
    }
}

/// Existing index names of a cluster snapshot as `name -> closed`, for [`preview_restore`].
pub fn existing_indices(table: &crate::tables::IndexTable) -> HashMap<&str, bool> {
    (0..table.len())
        .map(|i| (table.name(i), table.closed.get(i).copied().unwrap_or(false)))
        .collect()
}

/// Names of a list as a set, for tests and the handlers.
pub fn name_set(names: &[String]) -> HashSet<&str> {
    names.iter().map(String::as_str).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => panic!("object"),
        }
    }

    #[test]
    fn masks_every_key_family_at_any_depth() {
        let mut m = obj(json!({
            "location": "/backups",
            "password": "p", "PASSWORD": "p", "s3.client.secret_key": "k",
            "access_key": "a", "Secret": "s", "session_token": "t", "credentials_file": "f",
            "my_Token_value": "t", "encryption_key": "e",
            "nested": {"api_key": "x", "plain": "ok", "deeper": {"password": "y"}},
            "chunk_size": "1gb", "compress": true,
        }));
        mask_settings(&mut m);
        let text = m.get("location").and_then(Value::as_str);
        assert_eq!(text, Some("/backups"));
        for k in [
            "password",
            "PASSWORD",
            "s3.client.secret_key",
            "access_key",
            "Secret",
            "session_token",
            "credentials_file",
            "my_Token_value",
            "encryption_key",
        ] {
            assert_eq!(m[k], MASK, "{k}");
        }
        assert_eq!(m["nested"]["api_key"], MASK);
        assert_eq!(m["nested"]["plain"], "ok");
        assert_eq!(m["nested"]["deeper"]["password"], MASK);
        assert_eq!(m["chunk_size"], "1gb");
        assert_eq!(m["compress"], true);
        let all = serde_json::to_string(&m).unwrap();
        for secret in [
            "\"p\"", "\"k\"", "\"a\"", "\"s\"", "\"t\"", "\"e\"", "\"x\"", "\"y\"",
        ] {
            assert!(!all.contains(secret), "{secret} leaked in {all}");
        }
    }

    #[test]
    fn a_masked_value_cannot_be_sent_back() {
        let e = parse_repository_put(
            json!({"type": "s3", "settings": {"bucket": "b", "access_key": MASK}}),
        )
        .expect_err("refused");
        let QueryError::BadRequest(m) = e;
        assert!(m.contains("access_key"), "{m}");
        let nested = parse_repository_put(json!({"type": "x", "settings": {"a": {"b": MASK}}}));
        assert!(nested.is_err());
    }

    #[test]
    fn repository_bodies_are_validated() {
        assert!(
            parse_repository_put(json!({"type": "fs", "settings": {"location": "/b"}})).is_ok()
        );
        assert!(
            parse_repository_put(
                json!({"type": "fs", "settings": {"location": "/b"}, "verify": false})
            )
            .is_ok()
        );
        for bad_body in [
            json!({"type": "", "settings": {}}),
            json!({"type": "FS", "settings": {}}),
            json!({"type": "fs"}),
            json!({"type": "fs", "settings": []}),
            json!({"type": "fs", "settings": {}, "extra": 1}),
            json!({"type": "fs", "settings": {"": "x"}}),
            json!("fs"),
        ] {
            assert!(
                parse_repository_put(bad_body.clone()).is_err(),
                "{bad_body}"
            );
        }
    }

    #[test]
    fn summaries_follow_the_type() {
        let s = |kind: &str, v: Value| summarize_repository(kind, &obj(v));
        assert_eq!(s("fs", json!({"location": "/mnt/b"})), "/mnt/b");
        assert_eq!(
            s("s3", json!({"bucket": "b", "base_path": "/x/y/"})),
            "b/x/y"
        );
        assert_eq!(s("s3", json!({"bucket": "b"})), "b");
        assert_eq!(
            s("azure", json!({"container": "c", "base_path": "p"})),
            "c/p"
        );
        assert_eq!(s("url", json!({"url": "https://h/r"})), "https://h/r");
        assert_eq!(s("source", json!({"delegate_type": "fs"})), "source of fs");
        assert_eq!(s("custom", json!({"bucket": "b"})), "b");
        assert_eq!(s("fs", json!({})), "");
    }

    #[test]
    fn the_repository_list_is_masked_and_sorted() {
        let body = br#"{"b-repo":{"type":"s3","settings":{"bucket":"bk","access_key":"AKIA","client":"default"}},
                        "a-repo":{"type":"fs","settings":{"location":"/x","password":"pw"}}}"#;
        let list = parse_repositories(body).unwrap();
        let names: Vec<_> = list.repositories.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["a-repo", "b-repo"]);
        let out = serde_json::to_string(&list).unwrap();
        assert!(!out.contains("AKIA") && !out.contains("\"pw\""), "{out}");
        assert_eq!(list.repositories[1].summary, "bk");
        assert_eq!(list.repositories[0].settings["password"], MASK);
    }

    #[test]
    fn names_are_validated() {
        for ok in ["snap-1", "nightly.2026", "a_b", "x:y"] {
            assert!(validate_snapshot_name(ok, false).is_ok(), "{ok}");
        }
        for bad_name in [
            "", "_x", "Upper", "a b", "a,b", "a*", "a/b", "a\\b", "a#b", "a?b", "a\"b", "a<b",
            "..", "x\u{0}y",
        ] {
            assert!(
                validate_snapshot_name(bad_name, false).is_err(),
                "{bad_name:?}"
            );
        }
        assert!(validate_snapshot_name(&"a".repeat(256), false).is_err());
        // Date math is for creating only.
        assert!(validate_snapshot_name("<nightly-{now/d}>", true).is_ok());
        assert!(validate_snapshot_name("<nightly-{now/d}>", false).is_err());
        assert!(validate_snapshot_name("<x\n>", true).is_err());
        for ok in ["repo-1", "My.Repo"] {
            assert!(validate_repository_name(ok).is_ok(), "{ok}");
        }
        for bad_name in ["", "_r", "a b", "a/b", "a*"] {
            assert!(validate_repository_name(bad_name).is_err(), "{bad_name:?}");
        }
    }

    fn del(names: &[&str], confirm: Option<&[&str]>) -> Result<DeletePlan, String> {
        plan_delete(&SnapshotDelete {
            names: names.iter().map(|s| (*s).to_owned()).collect(),
            confirm_names: confirm.map(|c| c.iter().map(|s| (*s).to_owned()).collect()),
        })
        .map_err(|QueryError::BadRequest(m)| m)
    }

    #[test]
    fn the_deletion_guard_refuses_empty_and_wildcard_deletes() {
        assert!(del(&[], None).is_err());
        assert_eq!(
            del(&["b", "a", "a"], None).unwrap(),
            DeletePlan::Names(vec!["a".into(), "b".into()])
        );
        // Wildcards need a confirmation list.
        for pattern in ["*", "_all", "logs-*", "*-nightly", "a*b"] {
            assert!(del(&[pattern], None).is_err(), "{pattern}");
            assert!(
                del(&[pattern], Some(&[])).is_err(),
                "{pattern} with an empty list"
            );
            assert!(
                del(&["x", pattern], None).is_err(),
                "{pattern} next to a name"
            );
        }
        let plan = del(&["logs-*"], Some(&["logs-2", "logs-1"])).unwrap();
        assert_eq!(
            plan,
            DeletePlan::Patterns {
                patterns: vec!["logs-*".into()],
                names: vec![],
                confirm: vec!["logs-1".into(), "logs-2".into()],
            }
        );
        // A concrete list with a confirmation must match it exactly.
        assert!(del(&["a", "b"], Some(&["b", "a"])).is_ok());
        assert!(del(&["a", "b"], Some(&["a"])).is_err());
        assert!(del(&["a"], Some(&["a", "b"])).is_err());
        // Bad names and date math.
        assert!(del(&["Bad Name"], None).is_err());
        assert!(del(&["<x-{now/d}>"], None).is_err());
        let many: Vec<String> = (0..=MAX_DELETE_NAMES).map(|i| format!("s{i}")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(del(&refs, None).is_err());
    }

    #[test]
    fn a_pattern_deletes_only_what_was_confirmed() {
        let resolved = vec!["logs-2".to_owned(), "logs-1".to_owned()];
        let confirm = vec!["logs-1".to_owned(), "logs-2".to_owned()];
        assert_eq!(check_confirmation(&resolved, &confirm).unwrap(), confirm);
        // A snapshot appeared since the user looked.
        let mut more = resolved.clone();
        more.push("logs-3".to_owned());
        let e = check_confirmation(&more, &confirm).unwrap_err();
        assert!(e.contains("3") && e.contains("2"), "{e}");
        // One went away.
        assert!(check_confirmation(&resolved[..1], &confirm).is_err());
        let too_many: Vec<String> = (0..=MAX_DELETE_NAMES).map(|i| format!("s{i}")).collect();
        assert!(check_confirmation(&too_many, &too_many).is_err());
    }

    #[test]
    fn create_and_restore_bodies_are_validated() {
        assert!(parse_create(json!({})).is_ok());
        assert!(
            parse_create(
                json!({"indices": ["a-*", "-a-1"], "partial": true, "metadata": {"by": "x"}})
            )
            .is_ok()
        );
        assert!(parse_create(json!({"indices": "a,b"})).is_ok());
        for body in [
            json!({"indices": []}),
            json!({"indices": [""]}),
            json!({"indices": 5}),
            json!({"metadata": "text"}),
            json!({"partial": "yes"}),
            json!({"wait_for_completion": true}),
        ] {
            assert!(parse_create(body.clone()).is_err(), "{body}");
        }
        assert!(parse_restore(json!({"indices": "a*", "rename_pattern": "(.+)", "rename_replacement": "restored-$1", "index_settings": {"index.number_of_replicas": 0}, "ignore_index_settings": ["index.refresh_interval"]})).is_ok());
        for body in [
            json!({"rename_pattern": "(.+)"}),
            json!({"rename_replacement": "x"}),
            json!({"rename_pattern": "", "rename_replacement": "x"}),
            json!({"index_settings": []}),
            json!({"ignore_index_settings": [""]}),
            json!({"feature_states": ["x"]}),
            json!({"include_aliases": 1}),
        ] {
            assert!(parse_restore(body.clone()).is_err(), "{body}");
        }
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn index_selection_follows_the_restore_rules() {
        let all = names(&["logs-1", "logs-2", "metrics-1", "other"]);
        let pick = |list: &str| select_indices(&all, list);
        assert_eq!(pick("").len(), 4);
        assert_eq!(pick("_all").len(), 4);
        assert_eq!(pick("*").len(), 4);
        assert_eq!(pick("logs-*"), ["logs-1", "logs-2"]);
        assert_eq!(pick("logs-*,other"), ["logs-1", "logs-2", "other"]);
        assert_eq!(pick("logs-*,-logs-2"), ["logs-1"]);
        // A leading exclusion starts from every index.
        assert_eq!(pick("-logs-*"), ["metrics-1", "other"]);
        assert_eq!(pick("*-1"), ["logs-1", "metrics-1"]);
        assert_eq!(pick("nothing*"), Vec::<&str>::new());
        assert_eq!(pick("other, logs-1 "), ["logs-1", "other"]);
    }

    #[test]
    fn renaming_follows_java_replacement_rules() {
        let r = |p: &str, rep: &str, name: &str| Rename::new(p, rep).unwrap().apply(name);
        assert_eq!(r("(.+)", "restored-$1", "logs-1"), "restored-logs-1");
        assert_eq!(r("logs-(\\d+)", "old-logs-$1", "logs-42"), "old-logs-42");
        // Every match is replaced, as Java's replaceAll does.
        assert_eq!(r("a", "b", "banana"), "bbnbnb");
        // `$1abc` is group 1 followed by abc (only one group exists).
        assert_eq!(r("(x)", "$1abc", "x"), "xabc");
        // Two digits only when that group exists.
        assert_eq!(r("(x)", "$10", "x"), "x0");
        assert_eq!(r("(x)", "\\$1", "x"), "$1");
        assert_eq!(r("(?P<n>x)", "[${n}]", "x"), "[x]");
        assert_eq!(r("^", "pre-", "abc"), "pre-abc");
        assert_eq!(r("zzz", "q", "abc"), "abc");
        // Unsupported (look-around): a message, not a panic.
        let e = Rename::new("(?=a)a", "b").err().expect("unsupported");
        assert!(e.contains("cannot be previewed"), "{e}");
        assert!(Rename::new("(", "x").is_err());
    }

    #[test]
    fn the_restore_preview_marks_open_existing_indices() {
        let in_snapshot = names(&["logs-1", "logs-2", "logs-3", "metrics-1"]);
        let existing: HashMap<&str, bool> = [
            ("logs-1", false),
            ("logs-2", true),
            ("restored-logs-3", true),
        ]
        .into_iter()
        .collect();
        let lookup = |n: &str| existing.get(n).copied();
        let p = preview_restore(
            &in_snapshot,
            &RestorePreviewQuery {
                indices: Some("logs-*".to_owned()),
                ..Default::default()
            },
            lookup,
        );
        assert_eq!((p.snapshot_indices, p.matched, p.conflicts), (4, 3, 1));
        assert_eq!(p.rows.len(), 3);
        assert!(p.rows[0].exists && p.rows[0].open, "logs-1 is open");
        assert!(p.rows[1].exists && !p.rows[1].open, "logs-2 is closed");
        assert!(!p.rows[2].exists);
        assert_eq!(p.rows[0].target.as_deref(), Some("logs-1"));
        // With a rename the collision is looked up under the new name.
        let p = preview_restore(
            &in_snapshot,
            &RestorePreviewQuery {
                indices: Some("logs-*".to_owned()),
                rename_pattern: Some("(.+)".to_owned()),
                rename_replacement: Some("restored-$1".to_owned()),
            },
            lookup,
        );
        assert_eq!(p.conflicts, 0);
        assert_eq!(p.rows[2].target.as_deref(), Some("restored-logs-3"));
        assert!(p.rows[2].exists && !p.rows[2].open);
        assert_eq!(p.rename_error, None);
        // A pattern the preview cannot evaluate: no targets, an explanation, matches still counted.
        let p = preview_restore(
            &in_snapshot,
            &RestorePreviewQuery {
                rename_pattern: Some("(?=a)".to_owned()),
                rename_replacement: Some("x".to_owned()),
                ..Default::default()
            },
            lookup,
        );
        assert!(p.rename_error.is_some());
        assert_eq!(p.matched, 4);
        assert!(p.rows.iter().all(|r| r.target.is_none() && !r.open));
    }

    #[test]
    fn a_long_preview_is_cut_but_counted() {
        let many: Vec<String> = (0..1200).map(|i| format!("i-{i:04}")).collect();
        let p = preview_restore(&many, &RestorePreviewQuery::default(), |n| {
            (n == "i-1100").then_some(false)
        });
        assert_eq!(
            (p.matched, p.rows.len(), p.truncated),
            (1200, MAX_PREVIEW_ROWS, true)
        );
        assert_eq!(p.conflicts, 1, "conflicts are counted beyond the cut rows");
    }

    fn sample_list() -> Vec<u8> {
        let mut items = Vec::new();
        for i in 0..30u32 {
            let state = match i % 10 {
                0 => "FAILED",
                1 => "PARTIAL",
                2 => "IN_PROGRESS",
                _ => "SUCCESS",
            };
            items.push(json!({
                "snapshot": format!("snap-{i:02}"),
                "uuid": format!("u{i}"),
                "state": state,
                "start_time_in_millis": 1_000_000 + i64::from(i) * 1000,
                "end_time_in_millis": 1_000_000 + i64::from(i) * 1000 + 500 + i64::from(i),
                "duration_in_millis": 500 + u64::from(i),
                "indices": (0..(i % 4)).map(|k| format!("idx-{k}")).collect::<Vec<_>>(),
                "shards": {"total": 5, "failed": i % 3, "successful": 5 - i % 3},
            }));
        }
        serde_json::to_vec(&json!({"snapshots": items})).unwrap()
    }

    #[test]
    fn the_list_is_parsed_counted_and_ordered_newest_first() {
        let t = parse_table(&sample_list(), 42).unwrap();
        assert_eq!(t.len(), 30);
        let w = t.window(&SnapshotQuery::default()).unwrap();
        assert_eq!(
            (w.total, w.matched, w.offset, w.truncated),
            (30, 30, 0, false)
        );
        assert_eq!(w.rows[0].name, "snap-29");
        assert_eq!(w.rows[29].name, "snap-00");
        assert_eq!(w.rows[3].name, "snap-26");
        assert_eq!(w.rows[3].indices, 26 % 4);
        assert_eq!(w.rows[1].shards_failed, Some(28 % 3));
        assert_eq!(w.version, 42);
    }

    #[test]
    fn free_text_searches_every_column() {
        let t = parse_table(&sample_list(), 1).unwrap();
        let run = |text: &str| {
            let w = t
                .window(&SnapshotQuery {
                    q: Some(text.into()),
                    ..Default::default()
                })
                .unwrap();
            w.rows.into_iter().map(|r| r.name).collect::<Vec<_>>()
        };
        // The uuid, the start date and time (UTC), the duration, and the state word.
        assert_eq!(run("U7"), ["snap-07"]);
        assert_eq!(run("1970-01-01 00:17").len(), 10);
        assert_eq!(run("529"), ["snap-29"]);
        assert_eq!(run("snap-29 529 success"), ["snap-29"]);
        assert!(run("snap-29 529 failed").is_empty());
        assert_eq!(run("partial").len(), 3);
        assert!(run("snap-07 snap-08").is_empty());
        assert!(run("zzz").is_empty());
        assert_eq!(run("snap-*5").len(), 3);
    }

    #[test]
    fn the_list_pages_sorts_searches_and_filters() {
        let t = parse_table(&sample_list(), 1).unwrap();
        let q = |f: &dyn Fn(&mut SnapshotQuery)| {
            let mut q = SnapshotQuery::default();
            f(&mut q);
            t.window(&q).unwrap()
        };
        let names = |w: &SnapshotWindow| w.rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>();
        // Paging joins to the whole.
        let a = names(&q(&|q| {
            q.offset = Some(0);
            q.limit = Some(10);
        }));
        let b = names(&q(&|q| {
            q.offset = Some(10);
            q.limit = Some(10);
        }));
        let c = names(&q(&|q| {
            q.offset = Some(20);
            q.limit = Some(10);
        }));
        assert_eq!([a, b, c].concat(), names(&q(&|_| {})));
        // Name ascending, and descending.
        let w = q(&|q| q.sort = Some("name".into()));
        assert_eq!(
            (w.rows[0].name.as_str(), w.rows[29].name.as_str()),
            ("snap-00", "snap-29")
        );
        let w = q(&|q| {
            q.sort = Some("name".into());
            q.dir = Some("desc".into());
        });
        assert_eq!(w.rows[0].name, "snap-29");
        // Duration defaults to the longest first; state sorts by its word.
        let w = q(&|q| q.sort = Some("duration".into()));
        assert_eq!(w.rows[0].name, "snap-29");
        let w = q(&|q| q.sort = Some("state".into()));
        assert_eq!(w.rows[0].state, "FAILED");
        // Shards: most failures first when descending.
        let w = q(&|q| {
            q.sort = Some("shards".into());
            q.dir = Some("desc".into());
        });
        assert_eq!(w.rows[0].shards_failed, Some(2));
        // Search: substring (any case) and glob.
        let w = q(&|q| q.q = Some("SNAP-1".into()));
        assert_eq!(w.matched, 10);
        let w = q(&|q| q.q = Some("snap-*5".into()));
        assert_eq!(w.matched, 3);
        // State filter: one and several; unknown is a 400.
        let w = q(&|q| q.state = Some("failed".into()));
        assert_eq!(w.matched, 3);
        let w = q(&|q| q.state = Some("FAILED, PARTIAL".into()));
        assert_eq!(w.matched, 6);
        assert_eq!(w.total, 30);
        let w = q(&|q| {
            q.state = Some("SUCCESS".into());
            q.q = Some("snap-0".into());
        });
        assert_eq!(w.matched, 7);
        for bad_query in [
            SnapshotQuery {
                sort: Some("nope".into()),
                ..Default::default()
            },
            SnapshotQuery {
                dir: Some("up".into()),
                ..Default::default()
            },
            SnapshotQuery {
                state: Some("BROKEN".into()),
                ..Default::default()
            },
            SnapshotQuery {
                q: Some("a\u{1}".into()),
                ..Default::default()
            },
        ] {
            assert!(t.window(&bad_query).is_err());
        }
    }

    #[test]
    fn the_list_is_capped_and_survives_odd_answers() {
        let items: Vec<Value> = (0..MAX_ROWS + 5)
            .map(|i| json!({"snapshot": format!("s{i}"), "state": "SUCCESS"}))
            .collect();
        let body = serde_json::to_vec(&json!({"snapshots": items})).unwrap();
        let t = parse_table(&body, 1).unwrap();
        assert_eq!((t.len(), t.truncated), (MAX_ROWS, true));
        // Missing fields: no start sorts last, an empty answer is an empty table.
        let t = parse_table(
            br#"{"snapshots":[{"snapshot":"a"},{"snapshot":"b","start_time_in_millis":5}]}"#,
            1,
        )
        .unwrap();
        let w = t.window(&SnapshotQuery::default()).unwrap();
        assert_eq!(w.rows[0].name, "b");
        assert_eq!(w.rows[1].state, "UNKNOWN");
        assert!(parse_table(b"{}", 1).unwrap().is_empty());
        assert!(parse_table(b"not json", 1).is_err());
        // Never panics on a truncated body.
        let full = sample_list();
        for cut in (0..full.len()).step_by(97) {
            let _ = parse_table(&full[..cut], 1);
        }
    }

    #[test]
    fn the_detail_is_parsed_and_capped() {
        let indices: Vec<String> = (0..1500).map(|i| format!("i-{i:04}")).collect();
        let failures: Vec<Value> = (0..150)
            .map(|i| json!({"index": "i-0001", "shard_id": i, "reason": "boom", "node_id": "n1", "status": "INTERNAL_SERVER_ERROR"}))
            .collect();
        let body = serde_json::to_vec(&json!({"snapshots": [{
            "snapshot": "s1", "uuid": "u", "repository": "r", "state": "PARTIAL", "reason": "shard failures",
            "version": "8.15.0", "start_time_in_millis": 10, "end_time_in_millis": 20, "duration_in_millis": 10,
            "indices": indices, "data_streams": ["ds"], "feature_states": [{"feature_name": "security", "indices": [".security-7"]}],
            "include_global_state": true, "metadata": {"taken_by": "me"},
            "shards": {"total": 5, "failed": 1, "successful": 4},
            "failures": failures,
        }]})).unwrap();
        let d = parse_detail(&body, "r").unwrap();
        assert_eq!(
            (d.name.as_str(), d.state.as_str(), d.repository.as_str()),
            ("s1", "PARTIAL", "r")
        );
        assert_eq!(
            (d.indices.len(), d.indices_total),
            (MAX_DETAIL_INDICES, 1500)
        );
        assert_eq!(
            (d.failures.len(), d.failures_total),
            (MAX_DETAIL_FAILURES, 150)
        );
        assert_eq!(d.shards.failed, Some(1));
        assert_eq!(d.feature_states, ["security"]);
        assert_eq!(d.metadata, Some(json!({"taken_by": "me"})));
        assert_eq!(d.include_global_state, Some(true));
        assert!(parse_detail(br#"{"snapshots":[]}"#, "r").is_err());
        assert!(parse_detail(b"{}", "r").is_err());
    }

    #[test]
    fn running_snapshots_are_parsed() {
        let body = br#"{"snapshots":[{"snapshot":"s1","repository":"r","state":"STARTED",
            "shards_stats":{"initializing":0,"started":2,"finalizing":0,"done":3,"failed":0,"total":5},
            "stats":{"incremental":{"file_count":10,"size_in_bytes":1000},"processed":{"file_count":4,"size_in_bytes":400},
                     "total":{"file_count":12,"size_in_bytes":1200},"start_time_in_millis":99,"time_in_millis":5}}]}"#;
        let s = parse_status(body, 7).unwrap();
        let r = &s.snapshots[0];
        assert_eq!(
            (r.snapshot.as_str(), r.repository.as_str(), r.state.as_str()),
            ("s1", "r", "STARTED")
        );
        assert_eq!((r.shards.total, r.shards.done, r.shards.started), (5, 3, 2));
        assert_eq!((r.bytes_total, r.bytes_processed), (Some(1000), Some(400)));
        assert_eq!(
            (r.files_total, r.files_processed, r.start_time, r.elapsed_ms),
            (Some(10), Some(4), Some(99), Some(5))
        );
        assert!(
            parse_status(br#"{"snapshots":[]}"#, 1)
                .unwrap()
                .snapshots
                .is_empty()
        );
        assert!(parse_status(b"{}", 1).unwrap().snapshots.is_empty());
    }

    #[test]
    fn restores_are_the_snapshot_recoveries_grouped_by_index() {
        use crate::relocating::RawMove;
        let m = |index: &str, shard: u32, kind: &str, rec: u64, total: u64| RawMove {
            index: index.to_owned(),
            shard,
            recovery_type: kind.to_owned(),
            stage: "index".to_owned(),
            source: None,
            target: Some("node-1".to_owned()),
            bytes_percent: Some(rec as f64 / total as f64 * 100.0),
            bytes_recovered: Some(rec),
            bytes_to_copy: Some(total),
            files_percent: None,
            files_recovered: None,
            files_to_copy: None,
            translog_percent: None,
            time_ms: Some(10),
        };
        let active = ActiveRaw {
            taken_at: 5,
            truncated: false,
            rows: vec![
                m("a", 1, "snapshot", 50, 100),
                m("a", 0, "snapshot", 10, 100),
                m("b", 0, "snapshot", 90, 100),
                m("c", 0, "peer", 1, 100),
                m("d", 0, "empty_store", 1, 100),
            ],
        };
        let r = restores_from(&active);
        assert_eq!((r.indices_total, r.shards_total), (2, 3));
        assert_eq!(r.indices[0].index, "a", "the least advanced first");
        assert_eq!(r.indices[0].shards_active, 2);
        assert_eq!(r.indices[0].shards[0].shard, 0);
        assert_eq!(r.indices[0].bytes_percent, Some(30.0));
        assert_eq!(r.indices[1].index, "b");
        assert!(
            restores_from(&ActiveRaw {
                taken_at: 1,
                truncated: false,
                rows: vec![]
            })
            .indices
            .is_empty()
        );
    }

    #[test]
    fn verify_and_cleanup_answers_are_parsed() {
        let v = parse_verify(br#"{"nodes":{"id2":{"name":"node-b"},"id1":{"name":"node-a"}}}"#)
            .unwrap();
        assert_eq!(
            v.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["node-a", "node-b"]
        );
        assert!(parse_verify(b"{}").unwrap().nodes.is_empty());
    }
}
