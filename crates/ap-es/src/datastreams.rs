//! The Data Streams screen (ARCHITECTURE 5.28): the list of data streams kept in memory for a few
//! seconds and served in sorted, searched windows, and one data stream with its backing indices.
//! Read-only.
//!
//! The streams come from one `GET _data_stream` (read with `filter_path`, so mappings and
//! settings never travel). Size, documents, and health of the backing indices are not asked from
//! Elasticsearch at all: they are joined from the cluster snapshot that the indices list already
//! keeps, by index name, and cached per snapshot. The time of the last write needs
//! `GET _data_stream/_stats`, which can be slow on a big cluster; it lives in its own cache entry
//! ([`LastWrites`]) that is only touched when a request asks for it, and a failure of it never
//! fails the list.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use ap_api::{
    DataStreamBacking, DataStreamDetail, DataStreamQuery, DataStreamRow, DataStreamWindow,
};
use rustc_hash::FxHashMap;
use serde::Deserialize;
use serde_json::Value;

use crate::client::{BasicAuth, EsClient};
use crate::detail::path_segment;
use crate::error::EsError;
use crate::query::{DEFAULT_LIMIT, MAX_LIMIT, QueryError};
use crate::rates::StreamRates;
use crate::search::{Flags, SearchIndex, Terms, values_lower};
use crate::snapshot::{ClusterSnapshot, now_ms};

/// Tables with fewer streams (and a snapshot with fewer indices) are joined and sorted inline.
const INLINE_ROWS: usize = 2_000;
/// Backing indices above this many are not asked for their tier and policy.
const SETTINGS_LIMIT: usize = 100;

/// `expand_wildcards=all`: hidden and system streams are listed too; the window filters them.
const LIST_PATH: &str = "/_data_stream?expand_wildcards=all&filter_path=data_streams.name,data_streams.status,data_streams.generation,data_streams.template,data_streams.ilm_policy,data_streams.lifecycle.enabled,data_streams.lifecycle.data_retention,data_streams.hidden,data_streams.system,data_streams.timestamp_field.name,data_streams.indices.index_name,data_streams.indices.ilm_policy";
const STATS_PATH: &str = "/_data_stream/_stats?human=false&expand_wildcards=all&filter_path=data_streams.data_stream,data_streams.maximum_timestamp";
const SETTINGS_QUERY: &str = "/_settings?expand_wildcards=all&filter_path=*.settings.index.lifecycle.name,*.settings.index.routing.allocation.include._tier_preference";

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

fn clamp(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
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

// ---- the table ----

#[derive(Debug)]
struct Backing {
    name: String,
    ilm_policy: Option<String>,
}

#[derive(Debug)]
struct Stream {
    name: String,
    status: String,
    generation: u64,
    template: Option<String>,
    ilm_policy: Option<String>,
    retention_kind: &'static str,
    retention: Option<String>,
    /// `hidden` or `system` as Elasticsearch reports it, or a name starting with a dot.
    hidden: bool,
    system: bool,
    timestamp_field: String,
    backing: Vec<Backing>,
}

/// Size and documents of the backing indices of one stream, from the snapshot; `None` when a
/// backing index is not in it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Totals {
    size: Option<u64>,
    docs: Option<u64>,
}

/// The totals of every stream against one snapshot, in the order of the streams.
type Joined = Arc<Vec<Totals>>;

/// See [`DataStreamTable::backing_facts`].
#[derive(Debug, Clone, Copy)]
pub struct BackingFacts<'a> {
    pub stream: &'a str,
    pub newest: bool,
    /// `data_retention` of the data stream lifecycle (for example `30d`), when it has one.
    pub retention: Option<&'a str>,
    pub policy: Option<&'a str>,
}

/// What the health check reads of one data stream: its backing indices (oldest first) and how
/// it is retained. See [`DataStreamTable::streams_matching`].
#[derive(Debug, Clone)]
pub struct StreamFacts<'a> {
    pub name: &'a str,
    pub backing: Vec<&'a str>,
    /// `dsl`, `ilm`, or `none`.
    pub retention_kind: &'static str,
    /// `data_retention` of the data stream lifecycle (for example `30d`), when it has one.
    pub retention: Option<&'a str>,
    /// The ILM policy of the stream, when it has one.
    pub ilm_policy: Option<&'a str>,
    pub system: bool,
}

/// The data streams of one cluster and user, immutable (the join with the snapshot is cached
/// inside).
#[derive(Debug)]
pub struct DataStreamTable {
    streams: Vec<Stream>,
    pub taken_at: i64,
    /// The join for the snapshot identified by (`taken_at`, `version`).
    joined: Mutex<Option<((i64, u64), Joined)>>,
    /// Backing index name to the position of its stream, built on first use.
    by_backing: OnceLock<FxHashMap<Box<str>, u32>>,
    /// The free-text search strings of the columns that belong to the stream itself.
    search: SearchIndex,
}

/// The time of the last write of every stream (`maximum_timestamp` of `_data_stream/_stats`), in
/// epoch milliseconds. Streams without documents are absent.
#[derive(Debug, Default)]
pub struct LastWrites {
    by_stream: HashMap<String, i64>,
    pub taken_at: i64,
}

impl LastWrites {
    pub fn get(&self, stream: &str) -> Option<i64> {
        self.by_stream.get(stream).copied()
    }

    pub fn len(&self) -> usize {
        self.by_stream.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_stream.is_empty()
    }
}

#[derive(Deserialize, Default)]
struct RawList {
    #[serde(default)]
    data_streams: Vec<RawStream>,
}

#[derive(Deserialize)]
struct RawStream {
    name: String,
    status: Option<String>,
    #[serde(default)]
    generation: u64,
    template: Option<String>,
    ilm_policy: Option<String>,
    lifecycle: Option<RawLifecycle>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    system: bool,
    timestamp_field: Option<RawTimestampField>,
    #[serde(default)]
    indices: Vec<RawBacking>,
}

#[derive(Deserialize)]
struct RawLifecycle {
    enabled: Option<bool>,
    data_retention: Option<String>,
}

#[derive(Deserialize)]
struct RawTimestampField {
    name: Option<String>,
}

#[derive(Deserialize)]
struct RawBacking {
    index_name: String,
    ilm_policy: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawStats {
    #[serde(default)]
    data_streams: Vec<RawStat>,
}

#[derive(Deserialize)]
struct RawStat {
    data_stream: String,
    maximum_timestamp: Option<i64>,
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

/// Builds the table from the body of `GET _data_stream`. Pure CPU: run it on the blocking pool.
pub fn parse_table(body: &[u8], taken_at: i64) -> Result<DataStreamTable, EsError> {
    let raw: RawList = serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut streams: Vec<Stream> = raw
        .data_streams
        .into_iter()
        .map(|s| {
            let ilm_policy = non_empty(s.ilm_policy);
            let (dsl, retention) = match s.lifecycle {
                Some(l) if l.enabled.unwrap_or(true) => (true, non_empty(l.data_retention)),
                _ => (false, None),
            };
            // A stream under the data stream lifecycle is reported as `dsl` even if it still has
            // an ILM policy name; ILM only counts when the lifecycle is not enabled.
            let retention_kind = if dsl {
                "dsl"
            } else if ilm_policy.is_some() {
                "ilm"
            } else {
                "none"
            };
            Stream {
                hidden: s.hidden || s.system || s.name.starts_with('.'),
                system: s.system,
                status: s.status.unwrap_or_default().to_lowercase(),
                generation: s.generation,
                template: non_empty(s.template),
                ilm_policy,
                retention_kind,
                retention: if dsl { retention } else { None },
                timestamp_field: s
                    .timestamp_field
                    .and_then(|t| t.name)
                    .unwrap_or_else(|| "@timestamp".to_owned()),
                backing: s
                    .indices
                    .into_iter()
                    .map(|b| Backing {
                        name: b.index_name,
                        ilm_policy: non_empty(b.ilm_policy),
                    })
                    .collect(),
                name: s.name,
            }
        })
        .collect();
    streams.sort_by(|a, b| cmp_ci(&a.name, &b.name).then_with(|| a.name.cmp(&b.name)));
    let table = DataStreamTable {
        streams,
        taken_at,
        joined: Mutex::new(None),
        by_backing: OnceLock::new(),
        search: SearchIndex::default(),
    };
    table.search_text();
    Ok(table)
}

/// Fetches and parses the list (no caching).
pub async fn fetch_table(client: &EsClient, auth: &BasicAuth) -> Result<DataStreamTable, EsError> {
    let raw = client.get_raw(auth, LIST_PATH).await?;
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || parse_table(&raw.decode(max)?, taken_at))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "data stream parse task failed");
            EsError::Invalid("internal parse task failed".to_owned())
        })?
}

/// Builds the last-write map from the body of `GET _data_stream/_stats`. A `maximum_timestamp`
/// of zero or less means "no documents" and is left out.
pub fn parse_last_writes(body: &[u8], taken_at: i64) -> Result<LastWrites, EsError> {
    let raw: RawStats =
        serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    Ok(LastWrites {
        by_stream: raw
            .data_streams
            .into_iter()
            .filter_map(|s| {
                s.maximum_timestamp
                    .filter(|&t| t > 0)
                    .map(|t| (s.data_stream, t))
            })
            .collect(),
        taken_at,
    })
}

/// Fetches `GET _data_stream/_stats` (no caching). Slow on big clusters: it has a cache entry of
/// its own, see the module comment.
pub async fn fetch_last_writes(client: &EsClient, auth: &BasicAuth) -> Result<LastWrites, EsError> {
    let raw = client.get_raw(auth, STATS_PATH).await?;
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || parse_last_writes(&raw.decode(max)?, taken_at))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "data stream stats parse task failed");
            EsError::Invalid("internal parse task failed".to_owned())
        })?
}

// ---- the join with the snapshot ----

fn totals_of<'a>(
    stream: &Stream,
    lookup: impl Fn(&str) -> Option<(Option<u64>, Option<u64>)> + 'a,
) -> Totals {
    let (mut size, mut docs) = (0u64, 0u64);
    for b in &stream.backing {
        // An index that is in the snapshot but reports no size (a closed one) adds nothing; one
        // that is not in it makes the whole figure unknown.
        let Some((s, d)) = lookup(&b.name) else {
            return Totals::default();
        };
        size = size.saturating_add(s.unwrap_or(0));
        docs = docs.saturating_add(d.unwrap_or(0));
    }
    Totals {
        size: Some(size),
        docs: Some(docs),
    }
}

impl DataStreamTable {
    /// The text the free-text filter searches, one lowercase string per stream: the columns that
    /// belong to the stream itself as the screen shows them. Built once per table.
    pub fn search_text(&self) -> &crate::search::RowText {
        self.search.build(self.streams.len(), |i| {
            let s = &self.streams[i];
            crate::search::row_values_as(
                &DataStreamRow {
                    name: s.name.clone(),
                    status: s.status.clone(),
                    generation: s.generation,
                    indices: clamp(s.backing.len()),
                    template: s.template.clone(),
                    ilm_policy: s.ilm_policy.clone(),
                    retention_kind: s.retention_kind.to_owned(),
                    retention: s.retention.clone(),
                    hidden: s.hidden,
                    size_bytes: None,
                    docs: None,
                    last_write: None,
                    indexing_per_s: None,
                    search_per_s: None,
                },
                Flags::Yes,
            )
        })
    }

    /// The newest backing index (the write index) of every stream that has one. The list of
    /// Elasticsearch is oldest first.
    pub fn newest_backing(&self) -> Vec<&str> {
        self.streams
            .iter()
            .filter_map(|s| s.backing.last().map(|b| b.name.as_str()))
            .collect()
    }

    /// Names of the backing indices of the streams whose name `matches`.
    pub fn backing_of_streams(
        &self,
        matches: impl Fn(&str) -> bool,
    ) -> std::collections::HashSet<String> {
        self.streams
            .iter()
            .filter(|s| matches(&s.name))
            .flat_map(|s| s.backing.iter().map(|b| b.name.clone()))
            .collect()
    }

    /// The streams whose name satisfies `matches`, with their backing indices and retention.
    pub fn streams_matching(&self, matches: impl Fn(&str) -> bool) -> Vec<StreamFacts<'_>> {
        self.streams
            .iter()
            .filter(|s| matches(&s.name))
            .map(|s| StreamFacts {
                name: &s.name,
                backing: s.backing.iter().map(|b| b.name.as_str()).collect(),
                retention_kind: s.retention_kind,
                retention: s.retention.as_deref(),
                ilm_policy: s.ilm_policy.as_deref(),
                system: s.system,
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.streams.len()
    }

    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }

    /// The name of the stream that has `index` as a backing index (an index added to a stream
    /// with `_data_stream/_modify` keeps its own name, so this is a lookup, not a name rule).
    pub fn stream_of(&self, index: &str) -> Option<&str> {
        let at = *self.backing_map().get(index)?;
        self.streams.get(at as usize).map(|s| s.name.as_str())
    }

    fn backing_map(&self) -> &FxHashMap<Box<str>, u32> {
        self.by_backing.get_or_init(|| {
            let mut map = FxHashMap::default();
            for (at, s) in self.streams.iter().enumerate() {
                for b in &s.backing {
                    map.insert(
                        b.name.as_str().into(),
                        u32::try_from(at).unwrap_or(u32::MAX),
                    );
                }
            }
            map
        })
    }

    /// What the stream of a backing index says about it: whether it is the newest (write) index,
    /// the stream's retention, and the policy of the backing index. `None` for any other index.
    pub fn backing_facts(&self, index: &str) -> Option<BackingFacts<'_>> {
        let at = *self.backing_map().get(index)?;
        let s = self.streams.get(at as usize)?;
        Some(BackingFacts {
            stream: &s.name,
            newest: s.backing.last().is_some_and(|b| b.name == index),
            retention: s.retention.as_deref(),
            policy: s
                .backing
                .iter()
                .find(|b| b.name == index)
                .and_then(|b| b.ilm_policy.as_deref())
                .or(s
                    .ilm_policy
                    .as_deref()
                    .filter(|_| s.retention_kind == "ilm")),
        })
    }

    /// The ILM policy of stream `name`: `None` when there is no such stream, `Some(None)` when
    /// the stream has no policy.
    /// The index template of a stream; `None` when there is no such stream, `Some(None)` when
    /// Elasticsearch names no template for it.
    pub fn template_of(&self, name: &str) -> Option<Option<&str>> {
        let s = &self.streams[self.find(name)?];
        Some(s.template.as_deref())
    }

    /// Names of the streams (sorted) whose index template is one of `templates`.
    pub fn streams_of_templates(&self, templates: &std::collections::HashSet<&str>) -> Vec<&str> {
        let mut out: Vec<&str> = self
            .streams
            .iter()
            .filter(|s| s.template.as_deref().is_some_and(|t| templates.contains(t)))
            .map(|s| s.name.as_str())
            .collect();
        out.sort_unstable();
        out
    }

    pub fn stream_policy(&self, name: &str) -> Option<Option<&str>> {
        let s = &self.streams[self.find(name)?];
        Some(s.ilm_policy.as_deref())
    }

    fn joined(&self, snapshot: Option<&ClusterSnapshot>) -> Joined {
        let Some(snap) = snapshot else {
            return Arc::new(vec![Totals::default(); self.streams.len()]);
        };
        let key = (snap.taken_at, snap.version);
        let mut slot = self.joined.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((k, joined)) = slot.as_ref()
            && *k == key
        {
            return Arc::clone(joined);
        }
        let t = &snap.indices;
        let mut at: FxHashMap<&str, u32> = FxHashMap::default();
        at.reserve(t.len());
        for i in 0..t.len() {
            at.insert(t.name(i), i as u32);
        }
        let joined: Joined = Arc::new(
            self.streams
                .iter()
                .map(|s| {
                    totals_of(s, |name| {
                        at.get(name)
                            .map(|&i| (t.store_of(i as usize), t.docs_of(i as usize)))
                    })
                })
                .collect(),
        );
        *slot = Some((key, Arc::clone(&joined)));
        joined
    }
}

// ---- the window ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    Status,
    Generation,
    Indices,
    Size,
    Docs,
    Template,
    Policy,
    Retention,
    LastWrite,
    Indexing,
    Search,
}

impl Column {
    fn parse(name: &str) -> Result<Self, QueryError> {
        Ok(match name {
            "name" => Self::Name,
            "status" => Self::Status,
            "generation" => Self::Generation,
            "indices" => Self::Indices,
            "size" => Self::Size,
            "docs" => Self::Docs,
            "template" => Self::Template,
            "policy" => Self::Policy,
            "retention" => Self::Retention,
            "last_write" => Self::LastWrite,
            "indexing" => Self::Indexing,
            "search" => Self::Search,
            other => return Err(bad(format!("unknown sort column {other:?}"))),
        })
    }
}

enum Key<'a> {
    Text(Option<&'a str>),
    Num(Option<i64>),
    Float(Option<f64>),
}

fn num(v: u64) -> Option<i64> {
    Some(i64::try_from(v).unwrap_or(i64::MAX))
}

/// `30d`, `12h`, `500ms` in milliseconds (Elasticsearch time units); `None` when not a duration.
fn duration_ms(text: &str) -> Option<i64> {
    let at = text.find(|c: char| !c.is_ascii_digit())?;
    let n: i64 = text[..at].parse().ok()?;
    let unit: i64 = match &text[at..] {
        "d" => 86_400_000,
        "h" => 3_600_000,
        "m" => 60_000,
        "s" => 1_000,
        "ms" => 1,
        _ => return None,
    };
    Some(n.saturating_mul(unit))
}

/// Streams without retention first, then ILM, then the lifecycle ordered by its retention (a
/// lifecycle without a retention keeps data forever and sorts last).
fn retention_key(s: &Stream) -> i64 {
    match s.retention_kind {
        "dsl" => {
            (2 << 50)
                | s.retention
                    .as_deref()
                    .and_then(duration_ms)
                    .map_or((1 << 50) - 1, |ms| ms.min((1 << 50) - 2))
        }
        "ilm" => 1 << 50,
        _ => 0,
    }
}

fn status_rank(status: &str) -> i64 {
    match status {
        "green" => 0,
        "yellow" => 1,
        "red" => 2,
        _ => 3,
    }
}

/// The indexing (`which` 0) or search (1) rate of a stream, `None` when unknown or not asked for.
fn rate_of(rates: Option<&StreamRates>, name: &str, which: usize) -> Option<f64> {
    let (indexing, search) = rates?.get(name)?;
    if which == 0 { indexing } else { search }
}

/// Missing values come last whatever the direction.
fn cmp_opt<T>(x: Option<T>, y: Option<T>, f: impl Fn(&T, &T) -> Ordering, desc: bool) -> Ordering {
    match (x, y) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let o = f(&a, &b);
            if desc { o.reverse() } else { o }
        }
    }
}

fn cmp_keys(a: Key<'_>, b: Key<'_>, desc: bool) -> Ordering {
    match (a, b) {
        (Key::Text(x), Key::Text(y)) => cmp_opt(x, y, |a, b| cmp_ci(a, b), desc),
        (Key::Num(x), Key::Num(y)) => cmp_opt(x, y, |a, b| a.cmp(b), desc),
        (Key::Float(x), Key::Float(y)) => cmp_opt(x, y, |a, b| a.total_cmp(b), desc),
        _ => Ordering::Equal,
    }
}

impl DataStreamTable {
    /// The version of an answer: the newest of the table, the snapshot, and the last-write map,
    /// so a refresh of any of them changes it.
    pub fn version(&self, snapshot: Option<&ClusterSnapshot>, last: Option<&LastWrites>) -> u64 {
        self.version_with(snapshot, last, None)
    }

    /// [`Self::version`] that also counts the latest sample of the rates.
    pub fn version_with(
        &self,
        snapshot: Option<&ClusterSnapshot>,
        last: Option<&LastWrites>,
        rates: Option<&StreamRates>,
    ) -> u64 {
        let newest = [
            Some(self.taken_at),
            snapshot.map(|s| s.taken_at),
            last.map(|l| l.taken_at),
            rates.map(|r| r.at_ms),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(0);
        u64::try_from(newest).unwrap_or(0)
    }

    /// Filter, search, sort, and cut one window. Pure CPU: see [`data_stream_window`].
    pub fn window(
        &self,
        snapshot: Option<&ClusterSnapshot>,
        last: Option<&LastWrites>,
        query: &DataStreamQuery,
    ) -> Result<DataStreamWindow, QueryError> {
        self.window_with_rates(snapshot, last, None, query)
    }

    /// [`Self::window`] with the rates of the streams: the rows carry them and they can be sorted by.
    pub fn window_with_rates(
        &self,
        snapshot: Option<&ClusterSnapshot>,
        last: Option<&LastWrites>,
        rates: Option<&StreamRates>,
        query: &DataStreamQuery,
    ) -> Result<DataStreamWindow, QueryError> {
        let offset = query.offset.unwrap_or(0) as usize;
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let desc = match query.dir.as_deref() {
            None | Some("") | Some("asc") => false,
            Some("desc") => true,
            Some(other) => {
                return Err(bad(format!("invalid dir {other:?} (use asc or desc)")));
            }
        };
        let sort = match query.sort.as_deref().filter(|s| !s.is_empty()) {
            None => None,
            Some(name) => Some(Column::parse(name)?),
        };
        let q = query.q.as_deref().unwrap_or("");
        if q.bytes().any(|b| b.is_ascii_control()) {
            return Err(bad("q must not contain control characters"));
        }
        let show_hidden = query.hidden.unwrap_or(false);
        let last_loaded = query.last_write.unwrap_or(false) && last.is_some();
        let last = if last_loaded { last } else { None };

        let totals = self.joined(snapshot);
        let terms = Terms::new(Some(q));
        // Rows after the hidden filter, in name order.
        let visible: Vec<u32> = (0..self.streams.len() as u32)
            .filter(|&i| show_hidden || !self.streams[i as usize].hidden)
            .collect();
        let total = visible.len();
        let mut ids: Vec<u32> = if terms.is_any() {
            visible
        } else {
            // The columns of the stream itself come from the cached text; the figures that come
            // with the request (size, documents, last write, rates) are tried for a row that the
            // cached text did not match.
            let text = self.search_text();
            visible
                .into_iter()
                .filter(|&i| {
                    terms.matches_with(text.get(i as usize), || {
                        let s = &self.streams[i as usize];
                        Some(values_lower(&serde_json::json!({
                            "size_bytes": totals[i as usize].size,
                            "docs": totals[i as usize].docs,
                            "last_write": last.and_then(|l| l.get(&s.name)),
                            "indexing_per_s": rate_of(rates, &s.name, 0),
                            "search_per_s": rate_of(rates, &s.name, 1),
                        })))
                    })
                })
                .collect()
        };
        if let Some(column) = sort {
            let key = |i: u32| -> Key<'_> {
                let s = &self.streams[i as usize];
                match column {
                    Column::Name => Key::Text(Some(&s.name)),
                    Column::Status => Key::Num(Some(status_rank(&s.status))),
                    Column::Generation => Key::Num(num(s.generation)),
                    Column::Indices => Key::Num(num(s.backing.len() as u64)),
                    Column::Size => Key::Num(totals[i as usize].size.and_then(num)),
                    Column::Docs => Key::Num(totals[i as usize].docs.and_then(num)),
                    Column::Template => Key::Text(s.template.as_deref()),
                    Column::Policy => Key::Text(s.ilm_policy.as_deref()),
                    Column::Retention => Key::Num(Some(retention_key(s))),
                    Column::LastWrite => Key::Num(last.and_then(|l| l.get(&s.name))),
                    Column::Indexing => Key::Float(rate_of(rates, &s.name, 0)),
                    Column::Search => Key::Float(rate_of(rates, &s.name, 1)),
                }
            };
            ids.sort_by(|&a, &b| cmp_keys(key(a), key(b), desc));
        } else if desc {
            ids.reverse();
        }
        let matched = ids.len();
        let end = matched.min(offset.saturating_add(limit));
        let rows = ids[offset.min(end)..end]
            .iter()
            .map(|&i| {
                let s = &self.streams[i as usize];
                DataStreamRow {
                    name: s.name.clone(),
                    status: s.status.clone(),
                    generation: s.generation,
                    indices: clamp(s.backing.len()),
                    template: s.template.clone(),
                    ilm_policy: s.ilm_policy.clone(),
                    retention_kind: s.retention_kind.to_owned(),
                    retention: s.retention.clone(),
                    hidden: s.hidden,
                    size_bytes: totals[i as usize].size,
                    docs: totals[i as usize].docs,
                    last_write: last.and_then(|l| l.get(&s.name)),
                    indexing_per_s: rate_of(rates, &s.name, 0),
                    search_per_s: rate_of(rates, &s.name, 1),
                }
            })
            .collect();
        Ok(DataStreamWindow {
            version: self.version_with(snapshot, last, rates),
            taken_at: self.taken_at,
            total: clamp(total),
            matched: clamp(matched),
            offset: clamp(offset),
            last_write_loaded: last_loaded,
            rates_loaded: rates.is_some(),
            rates_ready: rates.is_some_and(|r| r.ready),
            rows,
        })
    }
}

/// Runs [`DataStreamTable::window`], on the blocking pool when the table or the snapshot is big
/// (the first call per snapshot also builds the join).
pub async fn data_stream_window(
    table: Arc<DataStreamTable>,
    snapshot: Option<Arc<ClusterSnapshot>>,
    last: Option<Arc<LastWrites>>,
    rates: Option<Arc<StreamRates>>,
    query: DataStreamQuery,
) -> Result<DataStreamWindow, QueryError> {
    let big = table
        .len()
        .max(snapshot.as_ref().map_or(0, |s| s.indices.len()))
        > INLINE_ROWS;
    if !big {
        return table.window_with_rates(
            snapshot.as_deref(),
            last.as_deref(),
            rates.as_deref(),
            &query,
        );
    }
    tokio::task::spawn_blocking(move || {
        table.window_with_rates(
            snapshot.as_deref(),
            last.as_deref(),
            rates.as_deref(),
            &query,
        )
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "data stream window task failed");
        bad("internal error while reading the data streams")
    })?
}

// ---- one data stream ----

/// What `GET {indices}/_settings` says about the backing indices: the ILM policy and the tier.
#[derive(Default)]
struct IndexExtras {
    ilm_policy: Option<String>,
    tier: Option<String>,
}

/// `data_hot` gives `hot`; for a preference list the first (most wanted) tier counts.
fn tier_of(preference: &str) -> Option<String> {
    let first = preference.split(',').next()?.trim();
    let tier = first.strip_prefix("data_").unwrap_or(first);
    (!tier.is_empty()).then(|| tier.to_owned())
}

fn parse_extras(root: &Value) -> HashMap<String, IndexExtras> {
    let Some(map) = root.as_object() else {
        return HashMap::new();
    };
    map.iter()
        .map(|(name, v)| {
            let index = &v["settings"]["index"];
            let text = |p: &Value| p.as_str().map(str::to_owned).filter(|s| !s.is_empty());
            (
                name.clone(),
                IndexExtras {
                    ilm_policy: text(&index["lifecycle"]["name"]),
                    tier: text(&index["routing"]["allocation"]["include"]["_tier_preference"])
                        .and_then(|p| tier_of(&p)),
                },
            )
        })
        .collect()
}

/// Health, size, and documents of one backing index in the snapshot.
type Known = (Option<String>, Option<u64>, Option<u64>);

impl DataStreamTable {
    pub fn contains(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.streams
            .binary_search_by(|s| cmp_ci(&s.name, name).then_with(|| s.name.as_str().cmp(name)))
            .ok()
    }

    /// One stream from the table, `None` when there is none of that name. Health, size, and
    /// documents come from `snapshot`; `extras` (per backing index) from the settings call.
    fn detail(
        &self,
        name: &str,
        snapshot: Option<&ClusterSnapshot>,
        extras: &HashMap<String, IndexExtras>,
    ) -> Option<DataStreamDetail> {
        let s = &self.streams[self.find(name)?];
        let wanted: HashMap<&str, ()> = s.backing.iter().map(|b| (b.name.as_str(), ())).collect();
        let mut found: HashMap<&str, Known> = HashMap::new();
        if let Some(snap) = snapshot {
            let t = &snap.indices;
            for i in 0..t.len() {
                let n = t.name(i);
                if wanted.contains_key(n) {
                    found.insert(
                        n,
                        (
                            t.health_of(i).map(|h| h.as_str().to_owned()),
                            t.store_of(i),
                            t.docs_of(i),
                        ),
                    );
                }
            }
        }
        let totals = totals_of(s, |n| found.get(n).map(|(_, size, docs)| (*size, *docs)));
        let last = s.backing.len().saturating_sub(1);
        let backing = s
            .backing
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let extra = extras.get(&b.name);
                let known = found.get(b.name.as_str());
                DataStreamBacking {
                    name: b.name.clone(),
                    ilm_policy: b
                        .ilm_policy
                        .clone()
                        .or_else(|| extra.and_then(|e| e.ilm_policy.clone())),
                    tier: extra.and_then(|e| e.tier.clone()),
                    write_index: i == last,
                    health: known.and_then(|k| k.0.clone()),
                    size_bytes: known.and_then(|k| k.1),
                    docs: known.and_then(|k| k.2),
                }
            })
            .collect();
        Some(DataStreamDetail {
            name: s.name.clone(),
            status: s.status.clone(),
            generation: s.generation,
            template: s.template.clone(),
            timestamp_field: s.timestamp_field.clone(),
            ilm_policy: s.ilm_policy.clone(),
            retention_kind: s.retention_kind.to_owned(),
            retention: s.retention.clone(),
            hidden: s.hidden,
            system: s.system,
            size_bytes: totals.size,
            docs: totals.docs,
            backing,
            rates_loaded: false,
            indexing_per_s: None,
            search_per_s: None,
        })
    }

    /// The backing index names of a stream, for the one settings call.
    fn backing_names(&self, name: &str) -> Vec<&str> {
        self.find(name)
            .map(|i| {
                self.streams[i]
                    .backing
                    .iter()
                    .map(|b| b.name.as_str())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// `GET /_data_stream/{name}` from the cached table, `None` when the table has no such stream.
/// One extra call (`GET {backing indices}/_settings` with the names as a comma list) adds the
/// tier and the policy of each backing index; it is skipped for a stream with more than
/// [`SETTINGS_LIMIT`] backing indices and its failure (a restricted account) leaves them null.
pub async fn data_stream_detail(
    client: &EsClient,
    auth: &BasicAuth,
    table: &DataStreamTable,
    snapshot: Option<&ClusterSnapshot>,
    name: &str,
) -> Option<DataStreamDetail> {
    let names = table.backing_names(name);
    let extras = if names.is_empty() || names.len() > SETTINGS_LIMIT {
        HashMap::new()
    } else {
        let list: Vec<String> = names.iter().map(|n| path_segment(n)).collect();
        let path = format!("/{}{SETTINGS_QUERY}", list.join(","));
        match client.get_bytes(auth, &path).await {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                .map(|v| parse_extras(&v))
                .unwrap_or_default(),
            Err(_) => HashMap::new(),
        }
    };
    table.detail(name, snapshot, &extras)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body() -> Vec<u8> {
        serde_json::to_vec(&json!({"data_streams": [
            {"name": "logs-b", "status": "YELLOW", "generation": 3, "template": "t-logs",
             "ilm_policy": "p30", "timestamp_field": {"name": "@timestamp"},
             "indices": [{"index_name": ".ds-logs-b-2026.10.01-000001", "ilm_policy": "p30"},
                         {"index_name": ".ds-logs-b-2026.10.02-000002", "ilm_policy": "p30"},
                         {"index_name": ".ds-logs-b-2026.10.03-000003"}]},
            {"name": "metrics-a", "status": "GREEN", "generation": 1, "template": "t-metrics",
             "lifecycle": {"enabled": true, "data_retention": "30d"},
             "indices": [{"index_name": ".ds-metrics-a-2026.10.01-000001"}]},
            {"name": "traces-c", "status": "RED", "generation": 2,
             "lifecycle": {"enabled": true},
             "indices": [{"index_name": ".ds-traces-c-2026.10.01-000001"},
                         {"index_name": ".ds-traces-c-2026.10.02-000002"}]},
            {"name": "plain", "status": "GREEN", "generation": 1, "ilm_policy": "old",
             "lifecycle": {"enabled": false}, "indices": [{"index_name": ".ds-plain-2026.10.01-000001"}]},
            {"name": "bare", "status": "GREEN", "generation": 1,
             "indices": [{"index_name": ".ds-bare-2026.10.01-000001"}]},
            {"name": ".internal-x", "status": "GREEN", "generation": 1, "hidden": true,
             "indices": [{"index_name": ".ds-.internal-x-2026.10.01-000001"}]},
            {"name": "sys", "status": "GREEN", "generation": 1, "system": true,
             "indices": [{"index_name": ".ds-sys-2026.10.01-000001"}]},
        ]}))
        .unwrap()
    }

    fn table() -> DataStreamTable {
        parse_table(&body(), 1_000).unwrap()
    }

    /// A snapshot where every backing index exists except those named in `missing`; every index
    /// has 100 bytes and 10 documents per ordinal of its generation.
    fn snapshot(missing: &[&str]) -> ClusterSnapshot {
        let mut rows = Vec::new();
        for s in table().streams.iter() {
            for b in &s.backing {
                if missing.contains(&b.name.as_str()) {
                    continue;
                }
                let n: u64 = b.name[b.name.len() - 6..].parse().unwrap();
                rows.push(
                    json!({"index": b.name, "uuid": "u", "health": "green", "status": "open",
                    "pri": "1", "rep": "1", "docs.count": (n * 10).to_string(),
                    "store.size": (n * 100).to_string(), "pri.store.size": (n * 50).to_string(),
                    "creation.date": "1"}),
                );
            }
        }
        ClusterSnapshot::from_bodies(
            &serde_json::to_vec(&rows).unwrap(),
            b"[]",
            b"[]",
            br#"{"cluster_name":"c","status":"green"}"#,
            false,
            2_000,
        )
        .unwrap()
    }

    fn names(w: &DataStreamWindow) -> Vec<&str> {
        w.rows.iter().map(|r| r.name.as_str()).collect()
    }

    fn q(f: impl FnOnce(&mut DataStreamQuery)) -> DataStreamQuery {
        let mut query = DataStreamQuery::default();
        f(&mut query);
        query
    }

    #[test]
    fn parsing_reads_every_field_and_sorts_by_name() {
        let t = table();
        let all: Vec<&str> = t.streams.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            all,
            [
                ".internal-x",
                "bare",
                "logs-b",
                "metrics-a",
                "plain",
                "sys",
                "traces-c"
            ]
        );
        let logs = &t.streams[2];
        assert_eq!(logs.status, "yellow");
        assert_eq!(logs.generation, 3);
        assert_eq!(logs.template.as_deref(), Some("t-logs"));
        assert_eq!(logs.timestamp_field, "@timestamp");
        assert_eq!(logs.backing.len(), 3);
        assert_eq!(logs.backing[2].ilm_policy, None);
        assert!(parse_table(b"nonsense", 1).is_err());
        assert_eq!(parse_table(b"{}", 1).unwrap().len(), 0);
    }

    #[test]
    fn free_text_searches_every_column() {
        let t = table();
        let snap = snapshot(&[]);
        let run = |query: &str| {
            let w = t
                .window(Some(&snap), None, &q(|x| x.q = Some(query.into())))
                .unwrap();
            names(&w).into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(run("yellow"), ["logs-b"]);
        assert_eq!(run("T-METRICS"), ["metrics-a"]);
        assert_eq!(run("p30 yellow"), ["logs-b"]);
        assert_eq!(run("30d"), ["metrics-a"]);
        assert_eq!(run("dsl"), ["metrics-a", "traces-c"]);
        assert_eq!(run("ilm green"), ["plain"]);
        // The size and document totals come with the request (the join with the snapshot).
        assert_eq!(run("logs-b 600"), ["logs-b"]);
        assert!(run("logs-b 601").is_empty());
        assert!(run("zzz").is_empty());
        assert!(!t.search_text().get(0).is_empty());
    }

    #[test]
    fn retention_kind_follows_the_lifecycle_before_the_policy() {
        let t = table();
        let kind = |n: &str| {
            let s = &t.streams[t.find(n).unwrap()];
            (s.retention_kind, s.retention.clone())
        };
        assert_eq!(kind("logs-b"), ("ilm", None));
        assert_eq!(kind("metrics-a"), ("dsl", Some("30d".to_owned())));
        assert_eq!(kind("traces-c"), ("dsl", None));
        // A disabled lifecycle does not count; the stale policy name does.
        assert_eq!(kind("plain"), ("ilm", None));
        assert_eq!(kind("bare"), ("none", None));
    }

    #[test]
    fn hidden_streams_are_left_out_unless_asked_for() {
        let t = table();
        let w = t.window(None, None, &q(|_| {})).unwrap();
        assert_eq!(
            names(&w),
            ["bare", "logs-b", "metrics-a", "plain", "traces-c"]
        );
        assert_eq!((w.total, w.matched), (5, 5));
        let w = t.window(None, None, &q(|x| x.hidden = Some(true))).unwrap();
        assert_eq!(w.total, 7);
        assert!(w.rows.iter().filter(|r| r.hidden).count() == 2);
        // Searching never brings a hidden stream back.
        let w = t
            .window(None, None, &q(|x| x.q = Some("sys".into())))
            .unwrap();
        assert_eq!(w.matched, 0);
        assert_eq!(w.total, 5);
    }

    #[test]
    fn the_join_sums_backing_indices_and_is_null_when_one_is_missing() {
        let t = table();
        let snap = snapshot(&[]);
        let w = t.window(Some(&snap), None, &q(|_| {})).unwrap();
        let logs = w.rows.iter().find(|r| r.name == "logs-b").unwrap();
        // Generations 1 + 2 + 3: 600 bytes and 60 documents.
        assert_eq!((logs.size_bytes, logs.docs), (Some(600), Some(60)));
        let mut snap = snapshot(&[".ds-logs-b-2026.10.02-000002"]);
        snap.taken_at = 2_100;
        let w = t.window(Some(&snap), None, &q(|_| {})).unwrap();
        let logs = w.rows.iter().find(|r| r.name == "logs-b").unwrap();
        assert_eq!((logs.size_bytes, logs.docs), (None, None));
        let other = w.rows.iter().find(|r| r.name == "metrics-a").unwrap();
        assert_eq!(other.size_bytes, Some(100));
        // No snapshot at all: everything unknown.
        let w = t.window(None, None, &q(|_| {})).unwrap();
        assert!(
            w.rows
                .iter()
                .all(|r| r.size_bytes.is_none() && r.docs.is_none())
        );
    }

    #[test]
    fn the_join_is_cached_per_snapshot() {
        let t = table();
        let a = snapshot(&[]);
        let first = t.joined(Some(&a));
        assert!(Arc::ptr_eq(&first, &t.joined(Some(&a))));
        let mut b = snapshot(&[]);
        b.taken_at = 3_000;
        assert!(!Arc::ptr_eq(&first, &t.joined(Some(&b))));
    }

    #[test]
    fn sorting_by_size_and_docs_is_numeric_with_unknown_last() {
        let t = table();
        let snap = snapshot(&[".ds-sys-2026.10.01-000001", ".ds-bare-2026.10.01-000001"]);
        for dir in ["asc", "desc"] {
            let w = t
                .window(
                    Some(&snap),
                    None,
                    &q(|x| {
                        x.sort = Some("size".into());
                        x.dir = Some(dir.into());
                        x.hidden = Some(true);
                    }),
                )
                .unwrap();
            let n = names(&w);
            // Unknown sizes (`sys`, `bare`) are last in both directions, by name.
            assert_eq!(&n[5..], ["bare", "sys"], "{dir}");
            let sizes: Vec<u64> = w.rows.iter().filter_map(|r| r.size_bytes).collect();
            let mut sorted = sizes.clone();
            sorted.sort_unstable();
            if dir == "desc" {
                sorted.reverse();
            }
            assert_eq!(sizes, sorted, "{dir}");
        }
        let w = t
            .window(Some(&snap), None, &q(|x| x.sort = Some("docs".into())))
            .unwrap();
        // Largest known: logs-b with 60 documents, last of the known ones ascending.
        assert_eq!(names(&w)[3], "logs-b");
    }

    #[test]
    fn every_documented_sort_key_works_and_unknown_ones_are_refused() {
        let t = table();
        let snap = snapshot(&[]);
        let last = parse_last_writes(
            br#"{"data_streams":[{"data_stream":"plain","maximum_timestamp":5},
                {"data_stream":"bare","maximum_timestamp":9}]}"#,
            2_500,
        )
        .unwrap();
        let key = |key: &str, dir: &str| {
            let w = t
                .window(
                    Some(&snap),
                    Some(&last),
                    &q(|x| {
                        x.sort = Some(key.into());
                        x.dir = Some(dir.into());
                        x.last_write = Some(true);
                    }),
                )
                .unwrap();
            names(&w).into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        for k in [
            "name",
            "status",
            "generation",
            "indices",
            "size",
            "docs",
            "template",
            "policy",
            "retention",
            "last_write",
        ] {
            assert_eq!(key(k, "asc").len(), 5, "{k}");
        }
        assert_eq!(key("status", "desc")[0], "traces-c");
        assert_eq!(key("status", "asc")[..2], ["bare", "metrics-a"]);
        assert_eq!(key("indices", "desc")[0], "logs-b");
        assert_eq!(key("generation", "desc")[0], "logs-b");
        assert_eq!(key("template", "asc")[0], "logs-b");
        assert_eq!(key("policy", "asc")[..2], ["plain", "logs-b"]);
        // none, then ILM, then the lifecycle by retention, a lifecycle without retention last.
        assert_eq!(
            key("retention", "asc"),
            ["bare", "logs-b", "plain", "metrics-a", "traces-c"]
        );
        assert_eq!(key("last_write", "desc")[..2], ["bare", "plain"]);
        assert_eq!(key("last_write", "asc")[..2], ["plain", "bare"]);
        let err = t
            .window(None, None, &q(|x| x.sort = Some("nope".into())))
            .unwrap_err();
        assert!(err.to_string().contains("unknown sort column"));
        assert!(
            t.window(None, None, &q(|x| x.dir = Some("up".into())))
                .is_err()
        );
    }

    #[test]
    fn search_matches_name_template_and_policy_and_globs() {
        let t = table();
        let search = |s: &str| {
            let w = t.window(None, None, &q(|x| x.q = Some(s.into()))).unwrap();
            names(&w).into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(search("LOGS"), ["logs-b"]);
        assert_eq!(search("t-metrics"), ["metrics-a"]);
        assert_eq!(search("p30"), ["logs-b"]);
        assert_eq!(search("*-a"), ["metrics-a"]);
        assert_eq!(search("m*s-a"), ["metrics-a"]);
        assert!(search("zzz").is_empty());
    }

    #[test]
    fn paging_cuts_windows_and_reports_counts() {
        let t = table();
        let w = t
            .window(
                None,
                None,
                &q(|x| {
                    x.offset = Some(1);
                    x.limit = Some(2);
                }),
            )
            .unwrap();
        assert_eq!(names(&w), ["logs-b", "metrics-a"]);
        assert_eq!((w.total, w.matched, w.offset), (5, 5, 1));
        let w = t.window(None, None, &q(|x| x.offset = Some(99))).unwrap();
        assert!(w.rows.is_empty());
    }

    #[test]
    fn last_write_only_shows_when_asked_for_and_present() {
        let t = table();
        let last = parse_last_writes(
            br#"{"data_streams":[{"data_stream":"logs-b","maximum_timestamp":1700000000000},
                {"data_stream":"bare","maximum_timestamp":0}]}"#,
            2_500,
        )
        .unwrap();
        assert_eq!(last.len(), 1);
        // Not asked for: the column stays empty even when the map is at hand.
        let w = t.window(None, Some(&last), &q(|_| {})).unwrap();
        assert!(!w.last_write_loaded && w.rows.iter().all(|r| r.last_write.is_none()));
        let w = t
            .window(None, Some(&last), &q(|x| x.last_write = Some(true)))
            .unwrap();
        assert!(w.last_write_loaded);
        let rows: Vec<_> = w.rows.iter().filter(|r| r.last_write.is_some()).collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].last_write, Some(1_700_000_000_000));
        assert_eq!(w.version, 2_500);
    }

    #[test]
    fn a_failed_stats_call_degrades_to_an_empty_column() {
        let t = table();
        // The server passes `None` when `_data_stream/_stats` failed.
        let w = t
            .window(None, None, &q(|x| x.last_write = Some(true)))
            .unwrap();
        assert!(!w.last_write_loaded);
        assert_eq!(w.rows.len(), 5);
        assert!(w.rows.iter().all(|r| r.last_write.is_none()));
        assert!(parse_last_writes(b"nonsense", 1).is_err());
    }

    #[test]
    fn the_version_follows_the_newest_source() {
        let t = table();
        let snap = snapshot(&[]);
        assert_eq!(t.version(None, None), 1_000);
        assert_eq!(t.version(Some(&snap), None), 2_000);
    }

    #[test]
    fn detail_joins_the_snapshot_and_marks_the_write_index() {
        let t = table();
        let snap = snapshot(&[]);
        let extras = parse_extras(&json!({
            ".ds-logs-b-2026.10.03-000003": {"settings": {"index": {
                "lifecycle": {"name": "p-from-settings"},
                "routing": {"allocation": {"include": {"_tier_preference": "data_warm,data_hot"}}}}}},
            ".ds-logs-b-2026.10.01-000001": {"settings": {"index": {
                "routing": {"allocation": {"include": {"_tier_preference": "data_hot"}}}}}},
        }));
        let d = t.detail("logs-b", Some(&snap), &extras).unwrap();
        assert_eq!((d.size_bytes, d.docs), (Some(600), Some(60)));
        assert_eq!(d.backing.len(), 3);
        assert!(!d.backing[0].write_index && d.backing[2].write_index);
        assert_eq!(d.backing[0].tier.as_deref(), Some("hot"));
        assert_eq!(d.backing[1].tier, None);
        assert_eq!(d.backing[2].tier.as_deref(), Some("warm"));
        assert_eq!(d.backing[0].ilm_policy.as_deref(), Some("p30"));
        assert_eq!(d.backing[2].ilm_policy.as_deref(), Some("p-from-settings"));
        assert_eq!(d.backing[1].size_bytes, Some(200));
        assert_eq!(d.backing[1].health.as_deref(), Some("green"));
        assert_eq!(d.status, "yellow");
        assert!(t.detail("nope", Some(&snap), &extras).is_none());
        // A missing backing index makes the totals unknown but keeps the others.
        let snap = snapshot(&[".ds-logs-b-2026.10.01-000001"]);
        let d = t.detail("logs-b", Some(&snap), &HashMap::new()).unwrap();
        assert_eq!(d.size_bytes, None);
        assert_eq!(d.backing[0].size_bytes, None);
        assert_eq!(d.backing[1].size_bytes, Some(200));
        // Hidden streams have a detail too.
        let d = t.detail(".internal-x", None, &HashMap::new()).unwrap();
        assert!(d.hidden && !d.system);
        assert!(t.detail("sys", None, &HashMap::new()).unwrap().system);
    }

    #[test]
    fn stream_of_finds_the_stream_of_a_backing_index() {
        let t = table();
        assert_eq!(t.stream_of(".ds-logs-b-2026.10.02-000002"), Some("logs-b"));
        assert_eq!(
            t.stream_of(".ds-.internal-x-2026.10.01-000001"),
            Some(".internal-x")
        );
        assert_eq!(t.stream_of("logs-b"), None);
        assert_eq!(t.stream_of(".ds-logs-b-2026.10.02-000099"), None);
    }

    #[test]
    fn durations_parse_in_elasticsearch_units() {
        assert_eq!(duration_ms("30d"), Some(30 * 86_400_000));
        assert_eq!(duration_ms("12h"), Some(12 * 3_600_000));
        assert_eq!(duration_ms("500ms"), Some(500));
        assert_eq!(duration_ms("soon"), None);
        assert_eq!(tier_of("data_cold,data_warm"), Some("cold".to_owned()));
        assert_eq!(tier_of(""), None);
    }

    #[test]
    fn rates_are_carried_by_rows_and_sortable_with_unknown_last() {
        let t = table();
        let mut by_stream = HashMap::new();
        by_stream.insert("logs-b".to_owned(), (Some(5.0), Some(1.0)));
        by_stream.insert("metrics-a".to_owned(), (Some(20.0), None));
        by_stream.insert("traces-c".to_owned(), (Some(0.0), Some(9.0)));
        let rates = StreamRates {
            at_ms: 5_000,
            ready: true,
            by_stream,
        };
        let names_of = |sort: &str, dir: &str| -> Vec<String> {
            t.window_with_rates(
                None,
                None,
                Some(&rates),
                &q(|x| {
                    x.sort = Some(sort.into());
                    x.dir = Some(dir.into());
                }),
            )
            .unwrap()
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
        };
        // Streams without a rate (plain, bare) are last in both directions.
        assert_eq!(
            names_of("indexing", "desc"),
            ["metrics-a", "logs-b", "traces-c", "bare", "plain"]
        );
        assert_eq!(
            names_of("indexing", "asc"),
            ["traces-c", "logs-b", "metrics-a", "bare", "plain"]
        );
        assert_eq!(
            names_of("search", "desc"),
            ["traces-c", "logs-b", "bare", "metrics-a", "plain"]
        );
        let w = t
            .window_with_rates(None, None, Some(&rates), &q(|_| {}))
            .unwrap();
        assert!(w.rates_loaded && w.rates_ready);
        let logs = w.rows.iter().find(|r| r.name == "logs-b").unwrap();
        assert_eq!(
            (logs.indexing_per_s, logs.search_per_s),
            (Some(5.0), Some(1.0))
        );
        assert_eq!(t.version_with(None, None, Some(&rates)), 5_000);
        // Without the rates the columns are empty and the flags say so.
        let w = t.window(None, None, &q(|_| {})).unwrap();
        assert!(!w.rates_loaded && !w.rates_ready);
        assert!(w.rows.iter().all(|r| r.indexing_per_s.is_none()));
    }
}
