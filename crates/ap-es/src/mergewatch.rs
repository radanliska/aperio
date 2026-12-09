//! Monitoring of RUNNING force merges: `GET /c/{c}/forcemerge/running`.
//!
//! What Elasticsearch gives (verified live on 8.19 and 9.3), and what it does not:
//!
//! * `GET _tasks?actions=*forcemerge*&detailed=true` lists the force merge tasks with the index
//!   names in the description and `running_time_in_nanos`. A task has no status or progress.
//! * `GET <indices>/_stats/docs,store,segments,merge` gives, per index, the segment count, the
//!   store size, and the merges in flight: `merges.current_docs` and `current_size_in_bytes` are
//!   the INPUT of the merges running now, not their output.
//! * There is no overall percent, and none is invented. Two phases are told apart instead:
//!   1. **Preparing**: merges that do not cover the whole index yet. The segment count is the
//!      progress; it falls as merges finish.
//!   2. **Final**: the merges in flight read (nearly) every document of the index. The output
//!      written is `store size now - store size when that merge began`, shown against the input
//!      and held below 100 % until the task ends. It is not linear in time (in a verified run it
//!      reached 88 % at 77 % of the elapsed time and stayed flat for the last fifth while
//!      Elasticsearch finished), and Elasticsearch refreshes the store size only every
//!      `index.store.stats_refresh_interval` (10 s by default), so it moves in steps.
//! * `docs.count` is NOT used for progress. It stayed constant during force merges on 8.19 and
//!   9.3 (it is only compared with the input documents to tell the final merge from a
//!   preparatory one).
//!
//! The store size at the start of the final merge is the BASELINE. It comes from a request-driven
//! tracker (nothing runs in the background and no credentials are kept): the baseline is taken
//! when the merges in flight first cover the index, or at the first sight of a task that began
//! only moments ago. A task first seen in the middle of its final merge has an unknown baseline
//! and shows no output. Tracks live per (cluster, user, index), are dropped after
//! [`IDLE_DROP_MS`] without a request, and are capped.
//!
//! (The sample rings of [`crate::sampling`] keep at most 90 samples, which a force merge of hours
//! outlives, so the baseline lives in a small state machine here instead.)

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_api::{
    MergeOutput, MergePhase, MergeStatsProblem, RunningMergeRow, RunningMergesQuery,
    RunningMergesResponse,
};
use serde::Deserialize;

use crate::client::{BasicAuth, EsClient};
use crate::detail::path_segment;
use crate::error::EsError;
use crate::opsinsight::{fetch_parse, json_err};
use crate::query::QueryError;
use crate::snapshot::now_ms;
use crate::ttlcache::TtlCache;

// ---------------------------------------------------------------- constants

/// How long one observation is shared by every request of a user.
pub const TTL: Duration = Duration::from_secs(2);
/// A tracker nobody asked for during this long is dropped.
pub const IDLE_DROP_MS: i64 = 15 * 60 * 1000;
/// A merge that ended is still listed (with its final segment count) for this long.
pub const ENDED_KEEP_MS: i64 = 5 * 60 * 1000;
/// Indices whose stats are read per observation (the ones running longest); the rest are listed
/// without numbers.
pub const MAX_STATS_INDICES: usize = 100;
/// Tracks kept per user, and users kept in total.
const MAX_TRACKS: usize = 500;
const MAX_USERS: usize = 64;
/// A task first seen this soon after it began has its baseline taken at once: the store size
/// Elasticsearch reports lags by up to its refresh interval (10 s by default), so little output
/// can be hidden in it.
pub const START_GRACE_MS: u64 = 15_000;
/// Merges in flight whose input holds at least this share of the index's documents are the final
/// merge.
pub const FINAL_SHARE_PERCENT: u64 = 90;
/// The percent of the output never reaches 100 while the task runs.
pub const PERCENT_CAP: f64 = 99.0;
/// A running time shorter than the last one by more than this is a new task.
const RESET_SLACK_MS: u64 = 5_000;
/// The final merge counts as a new one when its input grew by more than this share.
const NEW_GENERATION_PERCENT: u64 = 10;
/// Longest request path of a stats call.
const MAX_PATH_BYTES: usize = 3_500;
const MAX_PARALLEL_CHUNKS: usize = 3;
pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 200;

const TASKS_PATH: &str = "/_tasks?actions=*forcemerge*&detailed=true&group_by=none";
const STATS_PREFIX: &str = "/";
const STATS_SUFFIX: &str = "/_stats/docs,store,segments,merge?level=indices&ignore_unavailable=true&filter_path=\
indices.*.primaries.docs.count,indices.*.primaries.store.size_in_bytes,\
indices.*.primaries.segments.count,indices.*.primaries.merges.current,\
indices.*.primaries.merges.current_docs,indices.*.primaries.merges.current_size_in_bytes";

// ---------------------------------------------------------------- tasks

/// One force merge task (the request level and the per-node level both appear).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeTask {
    /// `node:number`.
    pub id: String,
    /// The task that started this one (a per-node task names the request-level task).
    pub parent_id: Option<String>,
    /// The names in the description: indices, aliases, or patterns; empty means every index. A
    /// per-node task lists the indices the request resolved to.
    pub names: Vec<String>,
    pub running_ms: u64,
    /// `max_num_segments` of the request.
    pub target: Option<u32>,
}

#[derive(Deserialize)]
struct TasksBody {
    #[serde(default)]
    tasks: Vec<TaskEntry>,
}

#[derive(Deserialize)]
struct TaskEntry {
    #[serde(default)]
    node: String,
    #[serde(default)]
    id: u64,
    parent_task_id: Option<String>,
    #[serde(default)]
    action: String,
    description: Option<String>,
    #[serde(default)]
    running_time_in_nanos: u64,
}

/// The index names and `maxSegments` of a description such as
/// `Force-merge indices [a, b], maxSegments[1], onlyExpungeDeletes[false], flush[true]`. Pure.
pub fn parse_description(description: &str) -> (Vec<String>, Option<u32>) {
    let bracket = |key: &str| -> Option<&str> {
        let at = description.find(key)? + key.len();
        let rest = &description[at..];
        Some(&rest[..rest.find(']')?])
    };
    let names = bracket("indices [")
        .map(|list| {
            list.split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let target = bracket("maxSegments[").and_then(|v| v.trim().parse::<u32>().ok());
    (names, target)
}

/// Parses `GET _tasks?actions=*forcemerge*&detailed=true&group_by=none`.
pub fn parse_tasks(body: &[u8]) -> Result<Vec<MergeTask>, EsError> {
    let parsed: TasksBody =
        serde_json::from_slice(body).map_err(|e| json_err("the force merge tasks", e))?;
    Ok(parsed
        .tasks
        .into_iter()
        .filter(|t| {
            t.action == "indices:admin/forcemerge" || t.action == "indices:admin/forcemerge[n]"
        })
        .map(|t| {
            let (names, target) = t
                .description
                .as_deref()
                .map(parse_description)
                .unwrap_or_default();
            MergeTask {
                id: format!("{}:{}", t.node, t.id),
                parent_id: t.parent_task_id.filter(|p| !p.is_empty()),
                names,
                running_ms: t.running_time_in_nanos / 1_000_000,
                target,
            }
        })
        .collect())
}

/// One index (or pattern) with a task, the longest running time of the tasks that name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub pattern: bool,
    pub running_ms: u64,
    pub target: Option<u32>,
}

/// True for a name that is not one concrete index (a wildcard, `_all`, or an exclusion).
pub fn is_pattern(name: &str) -> bool {
    name.contains('*') || name == "_all" || name.starts_with('-')
}

/// One entry per name, the longest running first (then by name). A request without names covers
/// every index and becomes the pattern `*`. A request that names a pattern is left out once its
/// per-node tasks exist: they list the indices the pattern resolved to (verified live), which are
/// the rows that carry numbers. Pure.
pub fn entries_of(tasks: &[MergeTask]) -> Vec<Entry> {
    let parents: HashSet<&str> = tasks
        .iter()
        .filter_map(|t| t.parent_id.as_deref())
        .collect();
    let mut map: HashMap<String, Entry> = HashMap::new();
    for t in tasks {
        let broad = t.names.is_empty() || t.names.iter().any(|n| is_pattern(n));
        if broad && parents.contains(t.id.as_str()) {
            continue;
        }
        let names: Vec<&str> = if t.names.is_empty() {
            vec!["*"]
        } else {
            t.names.iter().map(String::as_str).collect()
        };
        for name in names {
            let e = map.entry(name.to_owned()).or_insert_with(|| Entry {
                name: name.to_owned(),
                pattern: is_pattern(name),
                running_ms: 0,
                target: None,
            });
            e.running_ms = e.running_ms.max(t.running_ms);
            e.target = e.target.or(t.target);
        }
    }
    let mut out: Vec<Entry> = map.into_values().collect();
    out.sort_by(|a, b| {
        b.running_ms
            .cmp(&a.running_ms)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

// ---------------------------------------------------------------- index stats

/// The primary-shard numbers of one index that the monitor reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub docs: u64,
    pub store: u64,
    pub segments: u64,
    /// Merges in flight and what they read (input documents and bytes).
    pub merges: u64,
    pub merge_docs: u64,
    pub merge_bytes: u64,
}

#[derive(Deserialize)]
struct StatsBody {
    #[serde(default)]
    indices: HashMap<String, StatsIndex>,
}

#[derive(Deserialize, Default)]
struct StatsIndex {
    #[serde(default)]
    primaries: StatsPrimaries,
}

#[derive(Deserialize, Default)]
struct StatsPrimaries {
    #[serde(default)]
    docs: Docs,
    #[serde(default)]
    store: Store,
    #[serde(default)]
    segments: Segments,
    #[serde(default)]
    merges: Merges,
}

#[derive(Deserialize, Default)]
struct Docs {
    #[serde(default)]
    count: u64,
}

#[derive(Deserialize, Default)]
struct Store {
    #[serde(default)]
    size_in_bytes: u64,
}

#[derive(Deserialize, Default)]
struct Segments {
    #[serde(default)]
    count: u64,
}

#[derive(Deserialize, Default)]
struct Merges {
    #[serde(default)]
    current: u64,
    #[serde(default)]
    current_docs: u64,
    #[serde(default)]
    current_size_in_bytes: u64,
}

/// Parses the `_stats` answer into numbers per index name.
pub fn parse_stats(body: &[u8]) -> Result<HashMap<String, IndexStats>, EsError> {
    let parsed: StatsBody =
        serde_json::from_slice(body).map_err(|e| json_err("the index stats", e))?;
    Ok(parsed
        .indices
        .into_iter()
        .map(|(name, i)| {
            let p = i.primaries;
            (
                name,
                IndexStats {
                    docs: p.docs.count,
                    store: p.store.size_in_bytes,
                    segments: p.segments.count,
                    merges: p.merges.current,
                    merge_docs: p.merges.current_docs,
                    merge_bytes: p.merges.current_size_in_bytes,
                },
            )
        })
        .collect())
}

/// The `_stats` request paths for `names`: escaped names joined by commas, in as many requests as
/// keep every path within [`MAX_PATH_BYTES`]. Pure.
pub fn stats_paths(names: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for n in names {
        let seg = path_segment(n);
        if !cur.is_empty()
            && STATS_PREFIX.len() + cur.len() + 1 + seg.len() + STATS_SUFFIX.len() > MAX_PATH_BYTES
        {
            out.push(format!(
                "{STATS_PREFIX}{}{STATS_SUFFIX}",
                std::mem::take(&mut cur)
            ));
        }
        if !cur.is_empty() {
            cur.push(',');
        }
        cur.push_str(&seg);
    }
    if !cur.is_empty() {
        out.push(format!("{STATS_PREFIX}{cur}{STATS_SUFFIX}"));
    }
    out
}

// ---------------------------------------------------------------- one index over time

/// What one observation of one index saw.
#[derive(Debug, Clone, Copy)]
pub struct Obs {
    pub now_ms: i64,
    pub running_ms: u64,
    pub target: Option<u32>,
    pub stats: IndexStats,
}

/// The state of one index's force merge between requests.
#[derive(Debug, Clone)]
pub struct Track {
    last_running_ms: u64,
    ended_ms: Option<i64>,
    /// The segment count after the end has been read.
    closed: bool,
    segments_first: u64,
    final_active: bool,
    /// Input bytes of the final merge when it began (a bigger input is a new merge).
    gen_input: u64,
    /// Store size when the final merge began; None when it began before watching.
    baseline: Option<u64>,
    /// The store size has moved from the baseline since the final merge began.
    store_changed: bool,
    row: RunningMergeRow,
}

/// True when the merges in flight read at least [`FINAL_SHARE_PERCENT`] of the documents.
pub fn is_final(s: &IndexStats) -> bool {
    s.merges > 0
        && s.docs > 0
        && s.merge_docs.saturating_mul(100) >= s.docs.saturating_mul(FINAL_SHARE_PERCENT)
}

impl Track {
    fn blank(index: &str, obs: &Obs) -> Self {
        Self {
            last_running_ms: obs.running_ms,
            ended_ms: None,
            closed: false,
            segments_first: obs.stats.segments,
            final_active: false,
            gen_input: 0,
            baseline: None,
            store_changed: false,
            row: RunningMergeRow {
                index: index.to_owned(),
                pattern: false,
                phase: MergePhase::Waiting,
                running_ms: obs.running_ms,
                target_segments: obs.target,
                segments: Some(obs.stats.segments),
                segments_first: Some(obs.stats.segments),
                in_flight: 0,
                input_docs: 0,
                input_bytes: 0,
                output: MergeOutput::NotFinal,
                output_bytes: None,
                output_percent: None,
                ended_ago_ms: None,
            },
        }
    }

    /// Folds one observation in. `prev` is the track of the same (cluster, user, index); a track
    /// that ended, or whose running time went back, is replaced by a fresh one. Pure.
    pub fn observe(prev: Option<Track>, index: &str, obs: &Obs) -> Track {
        let (mut t, first) = match prev {
            Some(p)
                if p.ended_ms.is_none() && obs.running_ms + RESET_SLACK_MS >= p.last_running_ms =>
            {
                (p, false)
            }
            _ => (Track::blank(index, obs), true),
        };
        let s = &obs.stats;
        t.last_running_ms = t.last_running_ms.max(obs.running_ms);
        let fin = is_final(s);
        if fin {
            let grew = t.final_active
                && s.merge_bytes.saturating_mul(100)
                    > t.gen_input.saturating_mul(100 + NEW_GENERATION_PERCENT);
            if !t.final_active || grew {
                // The final merge begins (or a bigger one replaces the last): the store size now
                // is the baseline, unless this is the first sight of a task that has run for a
                // while, when the merge began before watching.
                t.baseline = if first && obs.running_ms > START_GRACE_MS {
                    None
                } else {
                    Some(s.store)
                };
                t.store_changed = false;
                t.gen_input = s.merge_bytes;
            } else {
                t.gen_input = s.merge_bytes;
            }
            t.final_active = true;
            if let Some(b) = t.baseline {
                if s.store < b {
                    // Sources of a finished merge were deleted: follow the store down.
                    t.baseline = Some(s.store);
                } else if s.store > b {
                    t.store_changed = true;
                }
            }
        } else {
            t.final_active = false;
            t.baseline = None;
            t.store_changed = false;
        }

        let phase = if fin {
            MergePhase::Final
        } else if s.merges > 0 {
            MergePhase::Preparing
        } else {
            MergePhase::Waiting
        };
        let (output, output_bytes, output_percent) = match (t.final_active, t.baseline) {
            (false, _) => (MergeOutput::NotFinal, None, None),
            (true, None) => (MergeOutput::UnknownBaseline, None, None),
            (true, Some(_)) if !t.store_changed => (MergeOutput::Pending, None, None),
            (true, Some(b)) => {
                let written = s.store.saturating_sub(b);
                let pct = (s.merge_bytes > 0)
                    .then(|| (written as f64 * 100.0 / s.merge_bytes as f64).min(PERCENT_CAP));
                (MergeOutput::Known, Some(written), pct)
            }
        };
        t.row = RunningMergeRow {
            index: index.to_owned(),
            pattern: false,
            phase,
            running_ms: obs.running_ms,
            target_segments: obs.target.or(t.row.target_segments),
            segments: Some(s.segments),
            segments_first: Some(t.segments_first),
            in_flight: s.merges,
            input_docs: s.merge_docs,
            input_bytes: s.merge_bytes,
            output,
            output_bytes,
            output_percent,
            ended_ago_ms: None,
        };
        t
    }

    /// The task is gone: what was last seen stays, with the segment count read after the end
    /// (when known).
    fn end(&mut self, now_ms: i64, stats: Option<&IndexStats>) {
        self.ended_ms.get_or_insert(now_ms);
        if let Some(s) = stats {
            self.row.segments = Some(s.segments);
            self.closed = true;
        }
        self.row.phase = MergePhase::Ended;
        self.row.in_flight = 0;
        self.row.input_docs = 0;
        self.row.input_bytes = 0;
        self.row.output = MergeOutput::NotFinal;
        self.row.output_bytes = None;
        self.row.output_percent = None;
    }

    fn view(&self, now_ms: i64) -> RunningMergeRow {
        let mut row = self.row.clone();
        row.ended_ago_ms = self
            .ended_ms
            .map(|e| u64::try_from((now_ms - e).max(0)).unwrap_or(0));
        row
    }
}

// ---------------------------------------------------------------- the tracker

struct UserTracks {
    last_used_ms: i64,
    tracks: HashMap<String, Track>,
}

/// The tracks of all users, per (cluster, user key, index). Request-driven; see the module docs.
#[derive(Default)]
pub struct Tracker {
    users: Mutex<HashMap<(String, String), UserTracks>>,
}

impl Tracker {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), UserTracks>> {
        self.users.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Indices a stats call must include although no task names them any more: tracks that were
    /// running a moment ago, and ended ones whose final segment count has not been read yet.
    pub fn names_to_watch(
        &self,
        cluster: &str,
        user_key: &str,
        present: &HashSet<&str>,
    ) -> Vec<String> {
        let map = self.lock();
        let Some(u) = map.get(&(cluster.to_owned(), user_key.to_owned())) else {
            return Vec::new();
        };
        let mut names: Vec<String> = u
            .tracks
            .iter()
            .filter(|(name, t)| !present.contains(name.as_str()) && !t.closed)
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    /// Folds one observation in and returns the rows to show: every entry (with numbers when its
    /// stats were read), then the merges that ended within [`ENDED_KEEP_MS`]. `stats` is None
    /// when the stats call failed.
    pub fn update(
        &self,
        cluster: &str,
        user_key: &str,
        now_ms: i64,
        entries: &[Entry],
        stats: Option<&HashMap<String, IndexStats>>,
    ) -> Vec<RunningMergeRow> {
        let mut map = self.lock();
        Self::evict(&mut map, now_ms);
        let u = map
            .entry((cluster.to_owned(), user_key.to_owned()))
            .or_insert_with(|| UserTracks {
                last_used_ms: now_ms,
                tracks: HashMap::new(),
            });
        u.last_used_ms = now_ms;
        let present: HashSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();

        // Tasks that are gone.
        for (name, t) in u.tracks.iter_mut() {
            if !present.contains(name.as_str()) {
                t.end(now_ms, stats.and_then(|m| m.get(name)));
            }
        }
        u.tracks
            .retain(|_, t| t.ended_ms.is_none_or(|e| now_ms - e <= ENDED_KEEP_MS));

        let mut rows = Vec::with_capacity(entries.len() + u.tracks.len());
        for e in entries {
            let seen = (!e.pattern)
                .then(|| stats.and_then(|m| m.get(&e.name)))
                .flatten();
            match seen {
                Some(s) => {
                    let obs = Obs {
                        now_ms,
                        running_ms: e.running_ms,
                        target: e.target,
                        stats: *s,
                    };
                    if u.tracks.len() >= MAX_TRACKS && !u.tracks.contains_key(&e.name) {
                        rows.push(Self::unknown_row(e));
                        continue;
                    }
                    let prev = u.tracks.remove(&e.name);
                    let t = Track::observe(prev, &e.name, &obs);
                    rows.push(t.view(now_ms));
                    u.tracks.insert(e.name.clone(), t);
                }
                None => {
                    // No numbers this time; an old track of the index keeps its state.
                    if let Some(t) = u.tracks.get_mut(&e.name) {
                        t.last_running_ms = t.last_running_ms.max(e.running_ms);
                        t.row.running_ms = e.running_ms;
                        rows.push(t.view(now_ms));
                    } else {
                        rows.push(Self::unknown_row(e));
                    }
                }
            }
        }
        for (name, t) in &u.tracks {
            if t.ended_ms.is_some() && !present.contains(name.as_str()) {
                rows.push(t.view(now_ms));
            }
        }
        rows
    }

    fn unknown_row(e: &Entry) -> RunningMergeRow {
        RunningMergeRow {
            index: e.name.clone(),
            pattern: e.pattern,
            phase: MergePhase::Unknown,
            running_ms: e.running_ms,
            target_segments: e.target,
            segments: None,
            segments_first: None,
            in_flight: 0,
            input_docs: 0,
            input_bytes: 0,
            output: MergeOutput::NotFinal,
            output_bytes: None,
            output_percent: None,
            ended_ago_ms: None,
        }
    }

    fn evict(map: &mut HashMap<(String, String), UserTracks>, now_ms: i64) {
        map.retain(|_, u| now_ms - u.last_used_ms < IDLE_DROP_MS);
        while map.len() >= MAX_USERS {
            let Some(oldest) = map
                .iter()
                .min_by_key(|(_, u)| u.last_used_ms)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            map.remove(&oldest);
        }
    }

    /// Drops idle users (for the periodic sweeper); returns how many were dropped.
    pub fn sweep(&self, now_ms: i64) -> usize {
        let mut map = self.lock();
        let before = map.len();
        map.retain(|_, u| now_ms - u.last_used_ms < IDLE_DROP_MS);
        before - map.len()
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------- the monitor

/// One observation, shared by the requests of a user for [`TTL`].
#[derive(Debug, Clone)]
pub struct MergeState {
    pub taken_at: i64,
    pub rows: Vec<RunningMergeRow>,
    pub capped: bool,
    pub problem: Option<MergeStatsProblem>,
}

/// The cached observations and the tracker.
pub struct MergeMonitor {
    cache: TtlCache<MergeState>,
    tracker: Tracker,
}

impl Default for MergeMonitor {
    fn default() -> Self {
        Self {
            cache: TtlCache::new(TTL),
            tracker: Tracker::default(),
        }
    }
}

impl MergeMonitor {
    pub fn sweep(&self) -> usize {
        self.cache.sweep() + self.tracker.sweep(now_ms())
    }

    /// The running merges as of now (at most [`TTL`] old). One task list and, when something is
    /// merging, one stats call per refresh, however many clients ask.
    pub async fn running(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<Arc<MergeState>, EsError> {
        self.cache
            .get(cluster, user_key, || {
                self.collect(client, auth, cluster, user_key)
            })
            .await
    }

    async fn collect(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<MergeState, EsError> {
        let tasks = fetch_parse(client, auth, TASKS_PATH, parse_tasks).await?;
        let entries = entries_of(&tasks);
        let readable: Vec<&Entry> = entries.iter().filter(|e| !e.pattern).collect();
        let capped = readable.len() > MAX_STATS_INDICES;
        let present: HashSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        let mut names: Vec<String> = readable
            .iter()
            .take(MAX_STATS_INDICES)
            .map(|e| e.name.clone())
            .collect();
        names.extend(self.tracker.names_to_watch(cluster, user_key, &present));

        let (stats, problem) = if names.is_empty() {
            (Some(HashMap::new()), None)
        } else {
            match fetch_stats(client, auth, &names).await {
                Ok(map) => (Some(map), None),
                Err(EsError::Forbidden(_)) => (None, Some(MergeStatsProblem::Forbidden)),
                Err(e) => {
                    tracing::debug!(error = %e, "force merge stats failed");
                    (None, Some(MergeStatsProblem::Failed))
                }
            }
        };
        let taken_at = now_ms();
        let rows = self
            .tracker
            .update(cluster, user_key, taken_at, &entries, stats.as_ref());
        Ok(MergeState {
            taken_at,
            rows,
            capped,
            problem,
        })
    }
}

async fn fetch_stats(
    client: &EsClient,
    auth: &BasicAuth,
    names: &[String],
) -> Result<HashMap<String, IndexStats>, EsError> {
    let mut out = HashMap::new();
    let mut pending = stats_paths(names).into_iter();
    let mut set = tokio::task::JoinSet::new();
    loop {
        while set.len() < MAX_PARALLEL_CHUNKS
            && let Some(path) = pending.next()
        {
            let (client, auth) = (client.clone(), auth.clone());
            set.spawn(async move { fetch_parse(&client, &auth, &path, parse_stats).await });
        }
        let Some(joined) = set.join_next().await else {
            break;
        };
        match joined {
            Ok(Ok(map)) => out.extend(map),
            Ok(Err(e)) => {
                set.abort_all();
                return Err(e);
            }
            Err(e) => {
                tracing::error!(error = %e, "force merge stats task failed");
                return Err(EsError::Invalid("internal task failed".to_owned()));
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- the query

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Index,
    Phase,
    Running,
    Segments,
    Merges,
    Input,
    Output,
}

/// A validated request.
#[derive(Debug, Clone)]
pub struct RunningParsed {
    sort: Sort,
    desc: bool,
    offset: usize,
    limit: usize,
}

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

impl RunningParsed {
    pub fn parse(q: &RunningMergesQuery) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref().map(str::trim) {
            None | Some("") | Some("running") => Sort::Running,
            Some("index") => Sort::Index,
            Some("phase") => Sort::Phase,
            Some("segments") => Sort::Segments,
            Some("merges") => Sort::Merges,
            Some("input") => Sort::Input,
            Some("output") => Sort::Output,
            Some(other) => {
                return Err(bad(format!(
                    "unknown sort field {other:?}: use index, phase, running, segments, merges, input, or output"
                )));
            }
        };
        let desc = match q.dir.as_deref() {
            None => !matches!(sort, Sort::Index | Sort::Phase),
            Some("asc") => false,
            Some("desc") => true,
            Some(other) => return Err(bad(format!("unknown dir {other:?}: use asc or desc"))),
        };
        let limit = q.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
        if limit == 0 {
            return Err(bad("limit must be at least 1"));
        }
        Ok(Self {
            sort,
            desc,
            offset: q.offset.unwrap_or(0) as usize,
            limit: limit as usize,
        })
    }
}

fn phase_rank(p: MergePhase) -> u8 {
    match p {
        MergePhase::Final => 0,
        MergePhase::Preparing => 1,
        MergePhase::Waiting => 2,
        MergePhase::Unknown => 3,
        MergePhase::Ended => 4,
    }
}

fn cmp_opt<T: PartialOrd>(a: Option<T>, b: Option<T>, desc: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(a), Some(b)) => {
            let o = a.partial_cmp(&b).unwrap_or(Ordering::Equal);
            if desc { o.reverse() } else { o }
        }
        // A missing value sorts last either way.
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Sorts and pages one observation. Pure.
pub fn build(state: &MergeState, q: &RunningParsed) -> RunningMergesResponse {
    let mut rows: Vec<&RunningMergeRow> = state.rows.iter().collect();
    rows.sort_by(|a, b| {
        let o = match q.sort {
            Sort::Index => {
                let o = a.index.cmp(&b.index);
                if q.desc { o.reverse() } else { o }
            }
            Sort::Phase => {
                let o = phase_rank(a.phase).cmp(&phase_rank(b.phase));
                if q.desc { o.reverse() } else { o }
            }
            Sort::Running => cmp_opt(Some(a.running_ms), Some(b.running_ms), q.desc),
            Sort::Segments => cmp_opt(a.segments, b.segments, q.desc),
            Sort::Merges => cmp_opt(Some(a.in_flight), Some(b.in_flight), q.desc),
            Sort::Input => cmp_opt(Some(a.input_bytes), Some(b.input_bytes), q.desc),
            Sort::Output => cmp_opt(a.output_percent, b.output_percent, q.desc),
        };
        o.then_with(|| a.index.cmp(&b.index))
    });
    let total = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let ended = rows.iter().filter(|r| r.phase == MergePhase::Ended).count();
    RunningMergesResponse {
        taken_at: state.taken_at,
        total,
        ended: u32::try_from(ended).unwrap_or(u32::MAX),
        offset: u32::try_from(q.offset).unwrap_or(u32::MAX),
        rows: rows
            .into_iter()
            .skip(q.offset)
            .take(q.limit)
            .cloned()
            .collect(),
        capped: state.capped,
        stats_problem: state.problem,
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    type Point = (i64, Option<u64>, u64, u64, u64, u64, u64, u64);

    // Captured live (ES 9.3, one shard, no replica, 360,000 documents, refresh every second): per
    // poll `(second, task running seconds, store bytes, segments, merges in flight, input docs,
    // input bytes, docs.count)`. The final merge began at about second 41.
    const RUN_SMALL: &[Point] = &[
        (0, Some(0), 881663138, 253, 2, 288748, 603127659, 360000),
        (6, Some(6), 984804294, 253, 2, 288748, 603127659, 360000),
        (12, Some(12), 984804294, 253, 2, 288748, 603127659, 360000),
        (16, Some(16), 1089100602, 253, 2, 288748, 603127659, 360000),
        (27, Some(27), 1192273380, 253, 2, 288748, 603127659, 360000),
        (29, Some(29), 1192273380, 154, 1, 145156, 303078005, 360000),
        (31, Some(31), 1192273380, 154, 1, 145156, 303078005, 360000),
        (38, Some(38), 941333404, 154, 1, 145156, 303078005, 360000),
        (41, Some(41), 941333404, 154, 1, 360000, 650516429, 360000),
        (42, Some(42), 941333404, 55, 1, 360000, 650516429, 360000),
        (44, Some(44), 941333404, 55, 1, 360000, 650516429, 360000),
        (48, Some(48), 1175070493, 55, 1, 360000, 650516429, 360000),
        (50, Some(50), 1175070493, 55, 1, 360000, 650516429, 360000),
        (55, None, 1175070493, 1, 0, 0, 0, 360000),
    ];

    // Captured live (ES 9.3, 2.5 GB, 1,258,290 documents (the input of the final merge), index
    // stats polled about once a second). The final merge began at about second 47; the task ended
    // at second 83. The store size is updated by Elasticsearch in steps of about ten seconds.
    const RUN_BIG: &[Point] = &[
        (34, Some(34), 3556227777, 328, 2, 210103, 432801562, 1258290),
        (40, Some(40), 3556227777, 229, 1, 105615, 217548751, 1258290),
        (42, Some(42), 3800591216, 229, 1, 105615, 217548751, 1258290),
        (
            48,
            Some(48),
            3800591216,
            130,
            1,
            1258290,
            2295361922,
            1258290,
        ),
        (
            52,
            Some(52),
            4627304122,
            130,
            1,
            1258290,
            2295361922,
            1258290,
        ),
        (
            62,
            Some(62),
            5457343282,
            130,
            1,
            1258290,
            2295361922,
            1258290,
        ),
        (
            73,
            Some(73),
            5817546562,
            130,
            1,
            1258290,
            2295361922,
            1258290,
        ),
        (
            82,
            Some(82),
            5817546562,
            130,
            1,
            1258290,
            2295361922,
            1258290,
        ),
        (83, None, 5817546562, 1, 0, 0, 0, 1258290),
    ];

    fn obs_of(p: &Point, start_ms: i64) -> Obs {
        Obs {
            now_ms: start_ms + p.0 * 1000,
            running_ms: p.1.unwrap_or(0) * 1000,
            target: Some(1),
            stats: IndexStats {
                docs: p.7,
                store: p.2,
                segments: p.3,
                merges: p.4,
                merge_docs: p.5,
                merge_bytes: p.6,
            },
        }
    }

    fn replay(run: &[Point], from: usize) -> Vec<RunningMergeRow> {
        let mut track: Option<Track> = None;
        let mut rows = Vec::new();
        for p in run.iter().skip(from).filter(|p| p.1.is_some()) {
            let t = Track::observe(track.take(), "idx", &obs_of(p, 0));
            rows.push(t.row.clone());
            track = Some(t);
        }
        rows
    }

    #[test]
    fn description_names_and_target() {
        let (names, target) = parse_description(
            "Force-merge indices [a, b-1], maxSegments[5], onlyExpungeDeletes[false], flush[true]",
        );
        assert_eq!(names, vec!["a", "b-1"]);
        assert_eq!(target, Some(5));
        let (names, target) = parse_description("Force-merge indices [], maxSegments[-1]");
        assert!(names.is_empty());
        assert_eq!(target, None);
        assert_eq!(parse_description("something else"), (Vec::new(), None));
    }

    #[test]
    fn tasks_are_merged_per_index() {
        let body = br#"{"tasks":[
            {"node":"n1","id":1,"action":"indices:admin/forcemerge","description":"Force-merge indices [a, b], maxSegments[1], flush[true]","running_time_in_nanos":5000000000},
            {"node":"n2","id":2,"parent_task_id":"n1:1","action":"indices:admin/forcemerge[n]","description":"Force-merge indices [a, b], maxSegments[1], flush[true]","running_time_in_nanos":4000000000},
            {"node":"n1","id":3,"action":"indices:admin/forcemerge","description":"Force-merge indices [zz-*], maxSegments[1]","running_time_in_nanos":9000000000},
            {"node":"n1","id":4,"action":"cluster:admin/other","description":"Force-merge indices [x]","running_time_in_nanos":1}
        ]}"#;
        let entries = entries_of(&parse_tasks(body).unwrap());
        let names: Vec<(&str, bool, u64)> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.pattern, e.running_ms))
            .collect();
        assert_eq!(
            names,
            vec![("zz-*", true, 9000), ("a", false, 5000), ("b", false, 5000)]
        );
    }

    #[test]
    fn a_pattern_request_is_replaced_by_the_indices_its_node_tasks_name() {
        // Captured live: the request-level task keeps the pattern, the per-node tasks name the
        // indices it resolved to.
        let body = br#"{"tasks":[
            {"node":"n1","id":49462,"parent_task_id":"n0:58942","action":"indices:admin/forcemerge[n]","description":"Force-merge indices [zz-fm-2, zz-fm-3], maxSegments[1], onlyExpungeDeletes[false], flush[true]","running_time_in_nanos":2217358584},
            {"node":"n0","id":58942,"action":"indices:admin/forcemerge","description":"Force-merge indices [zz-fm-*], maxSegments[1], onlyExpungeDeletes[false], flush[true]","running_time_in_nanos":2222854793}
        ]}"#;
        let entries = entries_of(&parse_tasks(body).unwrap());
        let names: Vec<(&str, bool)> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.pattern))
            .collect();
        assert_eq!(names, vec![("zz-fm-2", false), ("zz-fm-3", false)]);
        // Before the per-node tasks exist the pattern is all there is.
        let parent_only = parse_tasks(
            br#"{"tasks":[{"node":"n0","id":58942,"action":"indices:admin/forcemerge","description":"Force-merge indices [zz-fm-*], maxSegments[1]","running_time_in_nanos":1000000}]}"#,
        )
        .unwrap();
        let entries = entries_of(&parent_only);
        assert_eq!(
            (entries[0].name.as_str(), entries[0].pattern),
            ("zz-fm-*", true)
        );
    }

    #[test]
    fn a_request_without_names_is_the_pattern_star() {
        let tasks = vec![MergeTask {
            id: "n:1".to_owned(),
            parent_id: None,
            names: Vec::new(),
            running_ms: 1,
            target: None,
        }];
        let e = entries_of(&tasks);
        assert_eq!((e[0].name.as_str(), e[0].pattern), ("*", true));
    }

    #[test]
    fn stats_parse_and_missing_parts_default() {
        let body = br#"{"indices":{"a":{"primaries":{"docs":{"count":10},"store":{"size_in_bytes":99},
            "segments":{"count":3},"merges":{"current":1,"current_docs":10,"current_size_in_bytes":50}}},
            "b":{"primaries":{"store":{"size_in_bytes":1}}}}}"#;
        let m = parse_stats(body).unwrap();
        assert_eq!(
            m["a"],
            IndexStats {
                docs: 10,
                store: 99,
                segments: 3,
                merges: 1,
                merge_docs: 10,
                merge_bytes: 50
            }
        );
        assert_eq!(m["b"].store, 1);
        assert_eq!(m["b"].merges, 0);
        assert!(parse_stats(b"{}").unwrap().is_empty());
        assert!(parse_stats(b"nope").is_err());
    }

    #[test]
    fn stats_paths_split_long_lists_and_escape() {
        let names: Vec<String> = (0..400)
            .map(|i| format!("index-with-a-long-name-{i:04}"))
            .collect();
        let paths = stats_paths(&names);
        assert!(paths.len() > 1);
        assert!(paths.iter().all(|p| p.len() <= MAX_PATH_BYTES));
        let joined: usize = paths
            .iter()
            .map(|p| p.matches("index-with-a-long-name-").count())
            .sum();
        assert_eq!(joined, 400);
        let one = stats_paths(&["a b".to_owned()]);
        assert!(one[0].starts_with("/a%20b/_stats/docs,store,segments,merge?"));
        assert!(stats_paths(&[]).is_empty());
    }

    #[test]
    fn final_merge_is_told_by_the_share_of_documents() {
        let mut s = IndexStats {
            docs: 1000,
            merges: 1,
            merge_docs: 900,
            ..IndexStats::default()
        };
        assert!(is_final(&s));
        s.merge_docs = 899;
        assert!(!is_final(&s));
        s.merge_docs = 1000;
        s.merges = 0;
        assert!(!is_final(&s));
        s.merges = 1;
        s.docs = 0;
        assert!(!is_final(&s));
    }

    #[test]
    fn small_run_phases_and_baseline_at_the_start_of_the_final_merge() {
        let rows = replay(RUN_SMALL, 0);
        let phases: Vec<MergePhase> = rows.iter().map(|r| r.phase).collect();
        assert_eq!(rows.len(), 13);
        // Two merges in flight (not the final one), then one, then the final merge from second 41.
        assert_eq!(phases[0], MergePhase::Preparing);
        assert_eq!(phases[7], MergePhase::Preparing);
        assert_eq!(phases[8], MergePhase::Final);
        // Preparing: segments fall from 253 and the first count is kept.
        assert_eq!(rows[5].segments, Some(154));
        assert_eq!(rows[5].segments_first, Some(253));
        assert!(rows[..8].iter().all(|r| r.output == MergeOutput::NotFinal));
        // The final merge began when the store read 941,333,404: no output reported yet.
        assert_eq!(rows[8].output, MergeOutput::Pending);
        assert_eq!(rows[10].output, MergeOutput::Pending);
        // Second 48: the store grew by 233,737,089 bytes of the 650,516,429 read.
        let r = &rows[11];
        assert_eq!(r.output, MergeOutput::Known);
        assert_eq!(r.output_bytes, Some(1175070493 - 941333404));
        let pct = r.output_percent.unwrap();
        assert!((pct - 35.93).abs() < 0.01, "{pct}");
    }

    #[test]
    fn big_run_percent_follows_the_store_and_stays_below_100() {
        let rows = replay(RUN_BIG, 0);
        // Final merge from the poll at second 48 (index 3): baseline 3,800,591,216.
        assert_eq!(rows[3].phase, MergePhase::Final);
        assert_eq!(rows[3].output, MergeOutput::Pending);
        let pct = |i: usize| rows[i].output_percent.unwrap();
        // 4,627,304,122 - 3,800,591,216 = 826,712,906 of 2,295,361,922.
        assert!((pct(4) - 36.02).abs() < 0.01);
        // 5,817,546,562: 2,016,955,346 of 2,295,361,922 = 87.87 % (the verified "about 88 %").
        assert!((pct(6) - 87.87).abs() < 0.01);
        assert_eq!(pct(7), pct(6));
        assert!(
            rows[..8]
                .iter()
                .all(|r| r.output_percent.is_none_or(|p| p < 100.0))
        );
    }

    #[test]
    fn percent_never_reaches_100() {
        let mut obs = obs_of(&RUN_SMALL[8], 0);
        obs.running_ms = 2_000;
        let first = Track::observe(None, "idx", &obs);
        assert_eq!(first.row.output, MergeOutput::Pending);
        // The store grows by more than the merge reads (input 650,516,429).
        obs.now_ms += 5000;
        obs.running_ms += 5000;
        obs.stats.store += 3_000_000_000;
        let t = Track::observe(Some(first), "idx", &obs);
        assert_eq!(t.row.output_percent, Some(PERCENT_CAP));
    }

    #[test]
    fn first_look_mid_merge_has_an_unknown_baseline_and_never_a_percent() {
        // Watching starts at second 50 of the small run: 50 s into the task, final merge running.
        let rows = replay(RUN_SMALL, 12);
        assert_eq!(rows[0].phase, MergePhase::Final);
        assert_eq!(rows[0].output, MergeOutput::UnknownBaseline);
        assert_eq!(rows[0].output_bytes, None);
        assert_eq!(rows[0].output_percent, None);
        // Even when the store moves later, the baseline stays unknown.
        let mut track = Track::observe(None, "idx", &obs_of(&RUN_BIG[3], 0));
        assert_eq!(track.row.output, MergeOutput::UnknownBaseline);
        for p in &RUN_BIG[4..8] {
            track = Track::observe(Some(track), "idx", &obs_of(p, 0));
            assert_eq!(track.row.output, MergeOutput::UnknownBaseline);
            assert_eq!(track.row.output_percent, None);
        }
    }

    #[test]
    fn first_look_at_a_task_that_just_began_takes_the_baseline_at_once() {
        // The final merge is running 3 s into the task (an index that was already one merge away).
        let mut obs = obs_of(&RUN_SMALL[8], 0);
        obs.running_ms = 3_000;
        let t = Track::observe(None, "idx", &obs);
        assert_eq!(t.row.output, MergeOutput::Pending);
        let mut later = obs;
        later.running_ms = 20_000;
        later.stats.store += 100 * MIB;
        let t = Track::observe(Some(t), "idx", &later);
        assert_eq!(t.row.output, MergeOutput::Known);
        assert_eq!(t.row.output_bytes, Some(100 * MIB));
    }

    #[test]
    fn a_bigger_final_merge_starts_a_new_baseline() {
        let mut a = obs_of(&RUN_SMALL[8], 0);
        a.running_ms = 2_000;
        let t = Track::observe(None, "idx", &a);
        let mut b = a;
        b.running_ms = 20_000;
        b.stats.store += 200 * MIB;
        let t = Track::observe(Some(t), "idx", &b);
        assert_eq!(t.row.output, MergeOutput::Known);
        // Another shard's merge starts: the input is twice as big.
        let mut c = b;
        c.running_ms = 40_000;
        c.stats.merge_bytes *= 2;
        c.stats.docs = c.stats.merge_docs;
        let t = Track::observe(Some(t), "idx", &c);
        assert_eq!(t.row.output, MergeOutput::Pending);
        assert_eq!(t.row.output_percent, None);
    }

    #[test]
    fn a_store_that_drops_moves_the_baseline_down() {
        let mut a = obs_of(&RUN_SMALL[8], 0);
        a.running_ms = 2_000;
        let t = Track::observe(None, "idx", &a);
        let mut b = a;
        b.running_ms = 12_000;
        b.stats.store -= 100 * MIB;
        let t = Track::observe(Some(t), "idx", &b);
        // The store fell below the baseline (sources of another merge were deleted).
        assert_eq!(t.row.output, MergeOutput::Pending);
        let mut c = b;
        c.running_ms = 22_000;
        c.stats.store += 50 * MIB;
        let t = Track::observe(Some(t), "idx", &c);
        assert_eq!(t.row.output_bytes, Some(50 * MIB));
    }

    #[test]
    fn phase_switches_back_when_the_final_merge_ends_before_the_task() {
        let mut a = obs_of(&RUN_SMALL[8], 0);
        a.running_ms = 2_000;
        let t = Track::observe(None, "idx", &a);
        assert_eq!(t.row.phase, MergePhase::Final);
        let mut b = a;
        b.running_ms = 30_000;
        b.stats.merges = 0;
        b.stats.merge_docs = 0;
        b.stats.merge_bytes = 0;
        b.stats.segments = 1;
        let t = Track::observe(Some(t), "idx", &b);
        assert_eq!(t.row.phase, MergePhase::Waiting);
        assert_eq!(t.row.output, MergeOutput::NotFinal);
        assert_eq!(t.row.segments, Some(1));
        assert_eq!(t.row.segments_first, Some(a.stats.segments));
    }

    #[test]
    fn a_task_whose_running_time_goes_back_is_a_new_run() {
        let a = obs_of(&RUN_SMALL[0], 0);
        let mut late = a;
        late.running_ms = 600_000;
        let t = Track::observe(None, "idx", &late);
        let mut again = obs_of(&RUN_SMALL[5], 0);
        again.running_ms = 1_000;
        let t = Track::observe(Some(t), "idx", &again);
        // Fresh track: the first segment count is the one of the new run.
        assert_eq!(t.row.segments_first, Some(154));
        // A little jitter is not a new run.
        let mut j = again;
        j.running_ms = 400;
        j.stats.segments = 100;
        let t = Track::observe(Some(t), "idx", &j);
        assert_eq!(t.row.segments_first, Some(154));
    }

    fn entry(name: &str, running_ms: u64) -> Entry {
        Entry {
            name: name.to_owned(),
            pattern: is_pattern(name),
            running_ms,
            target: Some(1),
        }
    }

    fn stats_of(p: &Point) -> HashMap<String, IndexStats> {
        let o = obs_of(p, 0);
        HashMap::from([("idx".to_owned(), o.stats)])
    }

    #[test]
    fn tracker_keeps_the_baseline_across_requests_and_reports_the_end() {
        let tr = Tracker::default();
        let mut last = Vec::new();
        for p in RUN_SMALL.iter().filter(|p| p.1.is_some()) {
            let now = p.0 * 1000;
            last = tr.update(
                "c",
                "u",
                now,
                &[entry("idx", p.1.unwrap() * 1000)],
                Some(&stats_of(p)),
            );
        }
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].output, MergeOutput::Known);
        // The task is gone: the same tracker asks for the index once more to read its segments.
        let watch = tr.names_to_watch("c", "u", &HashSet::new());
        assert_eq!(watch, vec!["idx".to_owned()]);
        let end = RUN_SMALL.last().unwrap();
        let rows = tr.update("c", "u", 56_000, &[], Some(&stats_of(end)));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].phase, MergePhase::Ended);
        assert_eq!(rows[0].segments, Some(1));
        assert_eq!(rows[0].segments_first, Some(253));
        assert_eq!(rows[0].running_ms, 50_000);
        assert_eq!(rows[0].ended_ago_ms, Some(0));
        assert_eq!(rows[0].output, MergeOutput::NotFinal);
        // Read; no more stats call for it.
        assert!(tr.names_to_watch("c", "u", &HashSet::new()).is_empty());
        let rows = tr.update("c", "u", 70_000, &[], Some(&HashMap::new()));
        assert_eq!(rows[0].ended_ago_ms, Some(14_000));
        // After the keep time nothing is invented.
        let rows = tr.update(
            "c",
            "u",
            56_000 + ENDED_KEEP_MS + 1,
            &[],
            Some(&HashMap::new()),
        );
        assert!(rows.is_empty());
    }

    #[test]
    fn tracker_separates_users_and_clusters() {
        let tr = Tracker::default();
        let p = &RUN_SMALL[8];
        tr.update("c", "u1", 1000, &[entry("idx", 2_000)], Some(&stats_of(p)));
        // Another user first sees the same index mid-merge: unknown baseline.
        let rows = tr.update("c", "u2", 2000, &[entry("idx", 42_000)], Some(&stats_of(p)));
        assert_eq!(rows[0].output, MergeOutput::UnknownBaseline);
        let rows = tr.update("c", "u1", 3000, &[entry("idx", 3_000)], Some(&stats_of(p)));
        assert_eq!(rows[0].output, MergeOutput::Pending);
        let rows = tr.update("d", "u1", 3000, &[entry("idx", 43_000)], Some(&stats_of(p)));
        assert_eq!(rows[0].output, MergeOutput::UnknownBaseline);
    }

    #[test]
    fn patterns_and_failed_stats_give_rows_without_numbers() {
        let tr = Tracker::default();
        let rows = tr.update(
            "c",
            "u",
            1000,
            &[entry("zz-*", 5000)],
            Some(&HashMap::new()),
        );
        assert_eq!(rows[0].phase, MergePhase::Unknown);
        assert!(rows[0].pattern);
        assert_eq!(rows[0].segments, None);
        let rows = tr.update("c", "u", 2000, &[entry("a", 5000)], None);
        assert_eq!(rows[0].phase, MergePhase::Unknown);
        assert_eq!(rows[0].running_ms, 5000);
        // A missing index (an alias, deleted meanwhile) is listed with the time only.
        let rows = tr.update("c", "u", 3000, &[entry("a", 6000)], Some(&HashMap::new()));
        assert_eq!(rows[0].phase, MergePhase::Unknown);
    }

    #[test]
    fn a_failed_stats_call_keeps_the_track_of_a_known_index() {
        let tr = Tracker::default();
        let p = &RUN_SMALL[8];
        tr.update("c", "u", 1000, &[entry("idx", 2000)], Some(&stats_of(p)));
        let rows = tr.update("c", "u", 2000, &[entry("idx", 3000)], None);
        assert_eq!(rows[0].phase, MergePhase::Final);
        assert_eq!(rows[0].running_ms, 3000);
    }

    #[test]
    fn idle_users_are_swept() {
        let tr = Tracker::default();
        tr.update("c", "u", 1000, &[], None);
        assert_eq!(tr.len(), 1);
        assert_eq!(tr.sweep(1000 + IDLE_DROP_MS - 1), 0);
        assert_eq!(tr.sweep(1000 + IDLE_DROP_MS), 1);
        assert!(tr.is_empty());
    }

    fn row(index: &str, phase: MergePhase, running: u64, segments: Option<u64>) -> RunningMergeRow {
        let mut r = Tracker::unknown_row(&entry(index, running));
        r.phase = phase;
        r.segments = segments;
        r
    }

    #[test]
    fn sorting_and_paging() {
        let state = MergeState {
            taken_at: 1,
            rows: vec![
                row("b", MergePhase::Preparing, 5, Some(10)),
                row("a", MergePhase::Final, 9, Some(1)),
                row("c", MergePhase::Waiting, 1, None),
            ],
            capped: false,
            problem: None,
        };
        let q = |sort: &str, dir: Option<&str>, offset, limit| {
            RunningParsed::parse(&RunningMergesQuery {
                sort: Some(sort.to_owned()),
                dir: dir.map(str::to_owned),
                offset: Some(offset),
                limit: Some(limit),
            })
            .unwrap()
        };
        let names = |r: &RunningMergesResponse| -> Vec<String> {
            r.rows.iter().map(|x| x.index.clone()).collect()
        };
        assert_eq!(
            names(&build(&state, &q("running", None, 0, 10))),
            ["a", "b", "c"]
        );
        assert_eq!(
            names(&build(&state, &q("index", None, 0, 10))),
            ["a", "b", "c"]
        );
        assert_eq!(
            names(&build(&state, &q("index", Some("desc"), 0, 10))),
            ["c", "b", "a"]
        );
        assert_eq!(
            names(&build(&state, &q("phase", None, 0, 10))),
            ["a", "b", "c"]
        );
        // Segments: the missing value sorts last in both directions.
        assert_eq!(
            names(&build(&state, &q("segments", None, 0, 10))),
            ["b", "a", "c"]
        );
        assert_eq!(
            names(&build(&state, &q("segments", Some("asc"), 0, 10))),
            ["a", "b", "c"]
        );
        let page = build(&state, &q("index", None, 1, 1));
        assert_eq!(
            (page.total, page.offset, names(&page)),
            (3, 1, vec!["b".to_owned()])
        );
        for key in ["merges", "input", "output"] {
            assert_eq!(build(&state, &q(key, None, 0, 10)).rows.len(), 3);
        }
        assert!(
            RunningParsed::parse(&RunningMergesQuery {
                sort: Some("bogus".to_owned()),
                ..RunningMergesQuery::default()
            })
            .is_err()
        );
        assert!(
            RunningParsed::parse(&RunningMergesQuery {
                dir: Some("up".to_owned()),
                ..RunningMergesQuery::default()
            })
            .is_err()
        );
        assert!(
            RunningParsed::parse(&RunningMergesQuery {
                limit: Some(0),
                ..RunningMergesQuery::default()
            })
            .is_err()
        );
    }
}
