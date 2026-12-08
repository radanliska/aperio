//! The "Tasks and thread pools" page: thread pools (`_nodes/stats/thread_pool`), running tasks
//! (`_tasks`), cancel, the master queue (`_cluster/pending_tasks`), indexing pressure
//! (`_nodes/stats/indexing_pressure`), and hot threads. All reads are cached for a second or two
//! per (cluster, user) with single-flight ([`OpsInsightCache`]); big bodies are parsed on the
//! blocking pool. Rates and trends come from the request-driven sample rings of
//! [`crate::sampling`]. Everything is read-only except [`cancel_task`].
//!
//! The rules that decide findings, the filters, and the task id validation are pure functions
//! kept apart from the IO.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use ap_api::{
    CancelTaskResponse, FindingSeverity, HotThreadsResponse, IndexingPressureResponse,
    IndexingPressureRow, OpsFinding, PendingPriorityCount, PendingTaskRow, PendingTasksQuery,
    PendingTasksResponse, TaskActionSummary, TaskNodeSummary, TaskRow, TasksQuery, TasksResponse,
    ThreadPoolPoint, ThreadPoolRow, ThreadPoolSummary, ThreadPoolTopNode, ThreadPoolsQuery,
    ThreadPoolsResponse,
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::Value;

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::path_segment;
use crate::error::EsError;
use crate::nodestats::validate_node_name;
use crate::query::QueryError;
use crate::rates::{IndexCounters, RatesRaw};
use crate::sampling::{PairStore, Ring, Sampler, Stamped, approx_queue_wait_ms};
use crate::snapshot::now_ms;
use crate::ttlcache::TtlCache;

/// Rows per page when the client does not say, and the most a page may hold.
pub const DEFAULT_PAGE: u32 = 100;
pub const MAX_PAGE: u32 = 500;
/// The most task rows ever served (`offset + limit`), and the most kept from one `_tasks` call.
pub const MAX_TASK_ROWS: usize = 2_000;
const MAX_RAW_TASKS: usize = 50_000;
/// Pending master tasks kept (the longest waiting).
const MAX_PENDING_ROWS: usize = 500;
/// Longest task description kept, in characters.
const MAX_DESCRIPTION_CHARS: usize = 500;
/// Longest description kept of a search task, for the search analysis.
const MAX_SEARCH_DESCRIPTION_CHARS: usize = 16_000;
const MAX_PENDING_SOURCE_CHARS: usize = 300;
/// Hot threads text cap in bytes.
pub const MAX_HOT_THREADS_BYTES: usize = 200_000;
/// Points of a pool history.
pub(crate) const HISTORY_POINTS: usize = 60;
/// Windows of the rates and of the queue growth.
pub(crate) const RATE_WINDOW_MS: i64 = 30_000;
const GROWTH_WINDOW_MS: i64 = 60_000;
/// Bodies at or below this size are parsed inline.
const INLINE_PARSE_LIMIT: usize = 64 * 1024;
/// Findings kept per answer.
const MAX_FINDINGS: usize = 50;

/// Lifetimes of the cached sources.
pub const THREAD_POOLS_TTL: Duration = Duration::from_secs(2);
pub const QUEUE_SIZES_TTL: Duration = Duration::from_secs(300);
pub const NODE_NAMES_TTL: Duration = Duration::from_secs(30);
pub const TASKS_TTL: Duration = Duration::from_secs(1);
pub const PENDING_TTL: Duration = Duration::from_secs(1);
pub const PRESSURE_TTL: Duration = Duration::from_secs(2);

const SERIES_THREAD_POOLS: &str = "thread_pools";
const SERIES_PRESSURE: &str = "indexing_pressure";
/// Separates the parts of a sample key (node id, pool, metric).
const SEP: char = '\u{1f}';

const THREAD_POOL_PATH: &str =
    "/_nodes/stats/thread_pool?filter_path=nodes.*.name,nodes.*.thread_pool";
const QUEUE_SIZE_PATH: &str =
    "/_nodes/_all/thread_pool?filter_path=nodes.*.thread_pool.*.queue_size";
const NODE_NAMES_PATH: &str = "/_cat/nodes?h=id,name&full_id=true&format=json";
const TASKS_PATH: &str = "/_tasks?detailed=true&group_by=none";
const PENDING_PATH: &str = "/_cluster/pending_tasks";
const PRESSURE_PATH: &str =
    "/_nodes/stats/indexing_pressure?filter_path=nodes.*.name,nodes.*.indexing_pressure.memory";

// ---------------------------------------------------------------- shared helpers

pub(crate) fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

fn clamp32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

pub(crate) fn len32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Cuts `s` to `max` characters, with an ellipsis when something was cut.
pub fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        None => s.to_owned(),
        Some((at, _)) => format!("{}…", &s[..at]),
    }
}

/// The limit of `GET pending-tasks`.
pub fn parse_pending_limit(q: &PendingTasksQuery) -> Result<usize, QueryError> {
    page(None, q.limit).map(|(_, limit)| limit)
}

fn page(offset: Option<u32>, limit: Option<u32>) -> Result<(usize, usize), QueryError> {
    let limit = limit.unwrap_or(DEFAULT_PAGE).min(MAX_PAGE);
    if limit == 0 {
        return Err(bad("limit must be at least 1"));
    }
    Ok((offset.unwrap_or(0) as usize, limit as usize))
}

fn parse_dir(dir: Option<&str>) -> Result<Option<bool>, QueryError> {
    match dir {
        None => Ok(None),
        Some("asc") => Ok(Some(false)),
        Some("desc") => Ok(Some(true)),
        Some(other) => Err(bad(format!("unknown dir {other:?}: use asc or desc"))),
    }
}

pub(crate) fn severity_rank(s: FindingSeverity) -> u8 {
    match s {
        FindingSeverity::Crit => 0,
        FindingSeverity::Warn => 1,
        FindingSeverity::Info => 2,
    }
}

pub(crate) fn sort_findings(findings: &mut Vec<OpsFinding>) {
    findings.sort_by(|a, b| {
        severity_rank(a.severity)
            .cmp(&severity_rank(b.severity))
            .then(b.value.total_cmp(&a.value))
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.node.cmp(&b.node))
            .then_with(|| a.pool.cmp(&b.pool))
            .then_with(|| a.index.cmp(&b.index))
            .then_with(|| a.shard.cmp(&b.shard))
    });
    findings.truncate(MAX_FINDINGS);
}

pub(crate) fn finding(code: &str, severity: FindingSeverity, value: f64) -> OpsFinding {
    OpsFinding {
        code: code.to_owned(),
        severity,
        node: None,
        pool: None,
        index: None,
        shard: None,
        tier: None,
        metric: None,
        value,
        reference: None,
        share_percent: None,
        window_s: None,
    }
}

/// Fetches `path` and parses the body with `parse`: inline for small bodies, on the blocking
/// pool for big ones.
pub(crate) async fn fetch_parse<T, F>(
    client: &EsClient,
    auth: &BasicAuth,
    path: &str,
    parse: F,
) -> Result<T, EsError>
where
    T: Send + 'static,
    F: FnOnce(&[u8]) -> Result<T, EsError> + Send + 'static,
{
    let raw = client.get_raw(auth, path).await?;
    let max = client.max_body_bytes();
    if raw.bytes.len() <= INLINE_PARSE_LIMIT {
        let body = raw.decode(max)?;
        return parse(&body);
    }
    tokio::task::spawn_blocking(move || {
        let body = raw.decode(max)?;
        parse(&body)
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "ops insight parse task failed");
        EsError::Invalid("internal parse task failed".to_owned())
    })?
}

pub(crate) fn json_err(what: &str, e: serde_json::Error) -> EsError {
    EsError::Invalid(format!("cannot parse {what}: {e}"))
}

// ---------------------------------------------------------------- cache

/// The cached sources and the sample rings of the page, per (cluster, user).
pub struct OpsInsightCache {
    thread_pools: TtlCache<ThreadPoolRaw>,
    queue_sizes: TtlCache<QueueSizes>,
    node_names: TtlCache<HashMap<String, String>>,
    pub(crate) tasks: TtlCache<TasksRaw>,
    pending: TtlCache<PendingTasksResponse>,
    pressure: TtlCache<PressureRaw>,
    pub(crate) rates: TtlCache<RatesRaw>,
    /// The byte counters of the transport and of the HTTP layer of every node (single-flight, 2 s).
    pub(crate) net_transport: TtlCache<crate::nodenet::NetRaw>,
    pub(crate) net_http: TtlCache<crate::nodenet::NetRaw>,
    pub(crate) node_fs: TtlCache<crate::nodefill::FsRaw>,
    pub(crate) index_counters: TtlCache<Stamped<IndexCounters>>,
    /// The latest and a reference sample of the per-index counters (the busiest indices).
    pub(crate) index_pairs: PairStore<IndexCounters>,
    /// The same for single-index lookups (tiny samples, many series).
    pub(crate) index_one_pairs: PairStore<IndexCounters>,
    /// The sampled shards of the candidate indices (single-flight, 2 s) and their pair of samples.
    pub(crate) shard_samples: TtlCache<Stamped<crate::hotspots::ShardSample>>,
    pub(crate) shard_pairs: PairStore<crate::hotspots::ShardSample>,
    pub sampler: Sampler,
    pub(crate) search: crate::searchanalysis::SearchAnalysisCache,
}

impl Default for OpsInsightCache {
    fn default() -> Self {
        Self {
            thread_pools: TtlCache::new(THREAD_POOLS_TTL),
            queue_sizes: TtlCache::new(QUEUE_SIZES_TTL),
            node_names: TtlCache::new(NODE_NAMES_TTL),
            tasks: TtlCache::new(TASKS_TTL),
            pending: TtlCache::new(PENDING_TTL),
            pressure: TtlCache::new(PRESSURE_TTL),
            rates: TtlCache::new(crate::rates::RATES_TTL),
            net_transport: TtlCache::new(crate::nodenet::NET_TTL),
            net_http: TtlCache::new(crate::nodenet::NET_TTL),
            node_fs: TtlCache::new(crate::nodefill::FS_TTL),
            index_counters: TtlCache::new(crate::rates::INDEX_COUNTERS_TTL),
            index_pairs: PairStore::new(crate::rates::MAX_INDEX_PAIRS),
            index_one_pairs: PairStore::new(crate::rates::MAX_INDEX_ONE_PAIRS),
            shard_samples: TtlCache::new(crate::hotspots::SHARD_SAMPLE_TTL),
            shard_pairs: PairStore::new(crate::hotspots::MAX_SHARD_PAIRS),
            sampler: Sampler::default(),
            search: crate::searchanalysis::SearchAnalysisCache::default(),
        }
    }
}

impl OpsInsightCache {
    /// Drops idle entries and rings; returns how many were dropped.
    pub fn sweep(&self) -> usize {
        self.thread_pools.sweep()
            + self.queue_sizes.sweep()
            + self.node_names.sweep()
            + self.tasks.sweep()
            + self.pending.sweep()
            + self.pressure.sweep()
            + self.rates.sweep()
            + self.net_transport.sweep()
            + self.net_http.sweep()
            + self.node_fs.sweep()
            + self.index_counters.sweep()
            + self.index_pairs.sweep()
            + self.index_one_pairs.sweep()
            + self.shard_samples.sweep()
            + self.shard_pairs.sweep()
            + self.sampler.sweep()
            + self.search.sweep()
    }

    /// Node id to name. A failure (for example no privilege) only leaves ids in place of names.
    pub(crate) async fn names(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Arc<HashMap<String, String>> {
        self.node_names
            .get(cluster, user_key, || {
                fetch_parse(client, auth, NODE_NAMES_PATH, parse_node_names)
            })
            .await
            .unwrap_or_default()
    }

    /// The thread pool view: one `_nodes/stats/thread_pool` call (single-flight, 2 s), a sample
    /// stored for this request, and rates and findings from the ring.
    pub async fn thread_pools(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        parsed: ThreadPoolsParsed,
    ) -> Result<ThreadPoolsResponse, EsError> {
        let raw = self
            .thread_pools
            .get(cluster, user_key, || {
                fetch_parse(client, auth, THREAD_POOL_PATH, parse_thread_pools)
            })
            .await?;
        // The configured queue sizes: best effort, they hardly ever change.
        let sizes = self
            .queue_sizes
            .get(cluster, user_key, || {
                fetch_parse(client, auth, QUEUE_SIZE_PATH, parse_queue_sizes)
            })
            .await
            .ok();
        let ring =
            self.sampler
                .record(cluster, user_key, SERIES_THREAD_POOLS, raw.taken_at, || {
                    thread_pool_sample(&raw)
                });
        let build =
            move || ring.read(|ring| build_thread_pools(&raw, sizes.as_deref(), ring, &parsed));
        run_build(build).await
    }

    /// The running tasks (single-flight, 1 s).
    pub async fn tasks(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        parsed: TasksParsed,
    ) -> Result<TasksResponse, EsError> {
        let raw = self
            .tasks
            .get(cluster, user_key, || fetch_tasks(client, auth))
            .await?;
        let names = self.names(client, auth, cluster, user_key).await;
        let build = move || build_tasks(&raw, &names, &parsed);
        run_build(build).await
    }

    /// The cached thread pool counters of every node (single-flight, 2 s), without the sample
    /// ring: the health check only needs the totals.
    pub async fn thread_pool_raw(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<Arc<ThreadPoolRaw>, EsError> {
        self.thread_pools
            .get(cluster, user_key, || {
                fetch_parse(client, auth, THREAD_POOL_PATH, parse_thread_pools)
            })
            .await
    }

    /// The cached indexing pressure of every node (single-flight, 2 s), without the sample ring.
    pub async fn pressure_raw(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<Arc<PressureRaw>, EsError> {
        self.pressure
            .get(cluster, user_key, || {
                fetch_parse(client, auth, PRESSURE_PATH, parse_pressure)
            })
            .await
    }

    /// The master's pending tasks (single-flight, 1 s).
    pub async fn pending_tasks(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        limit: usize,
    ) -> Result<PendingTasksResponse, EsError> {
        let all = self
            .pending
            .get(cluster, user_key, || {
                fetch_parse(client, auth, PENDING_PATH, parse_pending)
            })
            .await?;
        let mut out = (*all).clone();
        out.truncated = out.rows.len() > limit || (out.count as usize) > out.rows.len();
        out.rows.truncate(limit);
        Ok(out)
    }

    /// Indexing pressure per node (single-flight, 2 s) with rejection rates from the ring.
    pub async fn indexing_pressure(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<IndexingPressureResponse, EsError> {
        let raw = self
            .pressure
            .get(cluster, user_key, || {
                fetch_parse(client, auth, PRESSURE_PATH, parse_pressure)
            })
            .await?;
        let ring = self
            .sampler
            .record(cluster, user_key, SERIES_PRESSURE, raw.taken_at, || {
                pressure_sample(&raw)
            });
        let build = move || ring.read(|ring| build_pressure(&raw, ring));
        run_build(build).await
    }
}

/// Runs a build (a few passes over every row of the cluster) on the blocking pool.
pub(crate) async fn run_build<T: Send + 'static>(
    build: impl FnOnce() -> T + Send + 'static,
) -> Result<T, EsError> {
    tokio::task::spawn_blocking(build).await.map_err(|e| {
        tracing::error!(error = %e, "ops insight build task failed");
        EsError::Invalid("internal task failed".to_owned())
    })
}

// ---------------------------------------------------------------- thread pools: parse

/// One thread pool of one node, as `_nodes/stats` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolRaw {
    pub node_id: String,
    pub node: String,
    pub pool: String,
    pub active: u64,
    pub threads: u64,
    pub queue: u64,
    pub rejected: u64,
    pub completed: u64,
    pub largest: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ThreadPoolRaw {
    pub taken_at: i64,
    pub rows: Vec<PoolRaw>,
}

/// `"{node id}\u{1f}{pool}"` to the configured queue size.
pub type QueueSizes = HashMap<String, u64>;

#[derive(Deserialize)]
struct StatsBody<T> {
    #[serde(default = "HashMap::new")]
    nodes: HashMap<String, T>,
}

#[derive(Deserialize)]
struct PoolNode {
    name: Option<String>,
    #[serde(default)]
    thread_pool: HashMap<String, PoolStats>,
}

#[derive(Deserialize, Default)]
struct PoolStats {
    #[serde(default)]
    threads: u64,
    #[serde(default)]
    queue: u64,
    #[serde(default)]
    active: u64,
    #[serde(default)]
    rejected: u64,
    #[serde(default)]
    largest: u64,
    #[serde(default)]
    completed: u64,
}

pub fn parse_thread_pools(body: &[u8]) -> Result<ThreadPoolRaw, EsError> {
    let parsed: StatsBody<PoolNode> =
        serde_json::from_slice(body).map_err(|e| json_err("thread pool stats", e))?;
    let mut rows = Vec::new();
    for (node_id, node) in parsed.nodes {
        let name = node.name.unwrap_or_else(|| node_id.clone());
        for (pool, s) in node.thread_pool {
            rows.push(PoolRaw {
                node_id: node_id.clone(),
                node: name.clone(),
                pool,
                active: s.active,
                threads: s.threads,
                queue: s.queue,
                rejected: s.rejected,
                completed: s.completed,
                largest: s.largest,
            });
        }
    }
    // Stable order for everything derived from it.
    rows.sort_by(|a, b| (&a.node, &a.pool).cmp(&(&b.node, &b.pool)));
    Ok(ThreadPoolRaw {
        taken_at: now_ms(),
        rows,
    })
}

#[derive(Deserialize)]
struct InfoNode {
    #[serde(default)]
    thread_pool: HashMap<String, InfoPool>,
}

#[derive(Deserialize)]
struct InfoPool {
    queue_size: Option<i64>,
}

pub fn parse_queue_sizes(body: &[u8]) -> Result<QueueSizes, EsError> {
    let parsed: StatsBody<InfoNode> =
        serde_json::from_slice(body).map_err(|e| json_err("thread pool info", e))?;
    let mut out = HashMap::new();
    for (node_id, node) in parsed.nodes {
        for (pool, info) in node.thread_pool {
            // -1 is "unbounded".
            if let Some(size) = info.queue_size.and_then(|n| u64::try_from(n).ok()) {
                out.insert(format!("{node_id}{SEP}{pool}"), size);
            }
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
struct CatNode {
    id: Option<String>,
    name: Option<String>,
}

pub fn parse_node_names(body: &[u8]) -> Result<HashMap<String, String>, EsError> {
    let rows: Vec<CatNode> =
        serde_json::from_slice(body).map_err(|e| json_err("the node list", e))?;
    Ok(rows
        .into_iter()
        .filter_map(|r| Some((r.id?, r.name?)))
        .collect())
}

fn pool_key(node_id: &str, pool: &str, metric: &str) -> String {
    format!("{node_id}{SEP}{pool}{SEP}{metric}")
}

/// Splits a sample key into (pool, metric).
fn key_pool_metric(key: &str) -> Option<(&str, &str)> {
    let mut it = key.split(SEP);
    let _node = it.next()?;
    Some((it.next()?, it.next()?))
}

fn thread_pool_sample(raw: &ThreadPoolRaw) -> Vec<(String, u64)> {
    let mut out = Vec::with_capacity(raw.rows.len() * 3);
    for r in &raw.rows {
        out.push((pool_key(&r.node_id, &r.pool, "q"), r.queue));
        out.push((pool_key(&r.node_id, &r.pool, "r"), r.rejected));
        out.push((pool_key(&r.node_id, &r.pool, "c"), r.completed));
    }
    out
}

// ---------------------------------------------------------------- thread pools: query

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PoolSort {
    Node,
    Pool,
    Active,
    Threads,
    Queue,
    QueueSize,
    Rejected,
    RejectedPerS,
    Completed,
    CompletedPerS,
    Largest,
    ApproxWaitMs,
}

/// A validated thread pool request.
#[derive(Debug, Clone)]
pub struct ThreadPoolsParsed {
    pools: Vec<String>,
    node: Option<String>,
    sort: PoolSort,
    desc: bool,
    offset: usize,
    limit: usize,
}

impl ThreadPoolsParsed {
    pub fn parse(q: &ThreadPoolsQuery) -> Result<Self, QueryError> {
        let sort = match q.sort.as_deref() {
            None | Some("queue") => PoolSort::Queue,
            Some("node") => PoolSort::Node,
            Some("pool") => PoolSort::Pool,
            Some("active") => PoolSort::Active,
            Some("threads") => PoolSort::Threads,
            Some("queue_size") => PoolSort::QueueSize,
            Some("rejected") => PoolSort::Rejected,
            Some("rejected_per_s") => PoolSort::RejectedPerS,
            Some("completed") => PoolSort::Completed,
            Some("completed_per_s") => PoolSort::CompletedPerS,
            Some("largest") => PoolSort::Largest,
            Some("approx_wait_ms") => PoolSort::ApproxWaitMs,
            Some(other) => {
                return Err(bad(format!(
                    "unknown sort field {other:?}: use node, pool, active, threads, queue, queue_size, rejected, rejected_per_s, completed, completed_per_s, largest, or approx_wait_ms"
                )));
            }
        };
        // Numbers sort descending unless told otherwise, names ascending.
        let desc = parse_dir(q.dir.as_deref())?
            .unwrap_or(!matches!(sort, PoolSort::Node | PoolSort::Pool));
        let pools: Vec<String> = q
            .pool
            .as_deref()
            .map(|p| {
                p.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if pools.len() > 50 || pools.iter().any(|p| p.len() > 100) {
            return Err(bad("too many or too long pool names"));
        }
        let node = q
            .node
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.len() > 255 {
                    Err(bad("node filter longer than 255 bytes"))
                } else {
                    Ok(s.to_lowercase())
                }
            })
            .transpose()?;
        let (offset, limit) = page(q.offset, q.limit)?;
        Ok(Self {
            pools,
            node,
            sort,
            desc,
            offset,
            limit,
        })
    }
}

// ---------------------------------------------------------------- thread pools: findings

/// What the finding rules look at, per node and pool.
#[derive(Debug, Clone)]
pub struct PoolFact {
    pub node: String,
    pub pool: String,
    pub queue: u64,
    pub queue_size: Option<u64>,
    /// The queue at the start of the growth window and the window length in seconds.
    pub queue_before: Option<(u64, f64)>,
    pub rejected_per_s: Option<f64>,
}

/// A queue holding at least this much, and 1.5 times more than before, is growing.
const GROW_MIN_ADDED: u64 = 10;
const CRIT_QUEUE: u64 = 1_000;
const REJECT_CRIT_PER_S: f64 = 10.0;
/// Hot node: at least this share of a pool's total, with at least `HOT_MIN_NODES` nodes.
const HOT_SHARE: f64 = 0.7;
const HOT_MIN_NODES: usize = 3;
const HOT_MIN_QUEUE: u64 = 20;
const HOT_MIN_REJECT_PER_S: f64 = 1.0;

/// The findings of the thread pool view: queue growing, queue near its limit, rising
/// rejections, and one hot node per pool. Pure.
pub fn thread_pool_findings(facts: &[PoolFact]) -> Vec<OpsFinding> {
    let mut out = Vec::new();
    for f in facts {
        let base = |code: &str, sev: FindingSeverity, value: f64| {
            let mut x = finding(code, sev, value);
            x.node = Some(f.node.clone());
            x.pool = Some(f.pool.clone());
            x
        };
        if let Some(size) = f.queue_size.filter(|s| *s > 0)
            && f.queue > 0
        {
            let used = f.queue as f64 * 100.0 / size as f64;
            if used >= 50.0 {
                let mut x = base(
                    "queue_near_limit",
                    if used >= 80.0 {
                        FindingSeverity::Crit
                    } else {
                        FindingSeverity::Warn
                    },
                    f.queue as f64,
                );
                x.reference = Some(size as f64);
                x.share_percent = Some(used);
                out.push(x);
            }
        }
        if let Some((before, window_s)) = f.queue_before
            && f.queue >= before + GROW_MIN_ADDED
            && f.queue * 2 >= before * 3
        {
            let mut x = base(
                "queue_growing",
                if f.queue >= CRIT_QUEUE {
                    FindingSeverity::Crit
                } else {
                    FindingSeverity::Warn
                },
                f.queue as f64,
            );
            x.reference = Some(before as f64);
            x.window_s = Some(window_s);
            out.push(x);
        }
        if let Some(rate) = f.rejected_per_s.filter(|r| *r > 0.0) {
            let mut x = base(
                "rejections_rising",
                if rate >= REJECT_CRIT_PER_S {
                    FindingSeverity::Crit
                } else {
                    FindingSeverity::Warn
                },
                rate,
            );
            x.window_s = Some(RATE_WINDOW_MS as f64 / 1000.0);
            out.push(x);
        }
    }
    // One hot node per pool.
    let mut by_pool: BTreeMap<&str, Vec<&PoolFact>> = BTreeMap::new();
    for f in facts {
        by_pool.entry(&f.pool).or_default().push(f);
    }
    for (pool, nodes) in by_pool {
        if nodes.len() < HOT_MIN_NODES {
            continue;
        }
        let total_q: u64 = nodes.iter().map(|f| f.queue).sum();
        if total_q >= HOT_MIN_QUEUE
            && let Some(top) = nodes.iter().max_by_key(|f| f.queue)
            && top.queue as f64 >= total_q as f64 * HOT_SHARE
        {
            let mut x = finding(
                "hot_node_queue",
                if top.queue >= CRIT_QUEUE {
                    FindingSeverity::Crit
                } else {
                    FindingSeverity::Warn
                },
                top.queue as f64,
            );
            x.node = Some(top.node.clone());
            x.pool = Some(pool.to_owned());
            x.reference = Some(total_q as f64);
            x.share_percent = Some(top.queue as f64 * 100.0 / total_q as f64);
            out.push(x);
        }
        let total_r: f64 = nodes.iter().filter_map(|f| f.rejected_per_s).sum();
        if total_r >= HOT_MIN_REJECT_PER_S
            && let Some(top) = nodes
                .iter()
                .filter(|f| f.rejected_per_s.is_some())
                .max_by(|a, b| {
                    a.rejected_per_s
                        .unwrap_or(0.0)
                        .total_cmp(&b.rejected_per_s.unwrap_or(0.0))
                })
        {
            let rate = top.rejected_per_s.unwrap_or(0.0);
            if rate >= total_r * HOT_SHARE {
                let mut x = finding("hot_node_rejections", FindingSeverity::Warn, rate);
                x.node = Some(top.node.clone());
                x.pool = Some(pool.to_owned());
                x.reference = Some(total_r);
                x.share_percent = Some(rate * 100.0 / total_r);
                x.window_s = Some(RATE_WINDOW_MS as f64 / 1000.0);
                out.push(x);
            }
        }
    }
    sort_findings(&mut out);
    out
}

// ---------------------------------------------------------------- thread pools: build

fn cmp_opt<T>(
    a: Option<T>,
    b: Option<T>,
    desc: bool,
    cmp: impl Fn(&T, &T) -> std::cmp::Ordering,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Some(a), Some(b)) => {
            let o = cmp(&a, &b);
            if desc { o.reverse() } else { o }
        }
        // A missing value sorts last either way.
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn sort_pool_rows(rows: &mut [ThreadPoolRow], sort: PoolSort, desc: bool) {
    let num = |a: u64, b: u64| if desc { b.cmp(&a) } else { a.cmp(&b) };
    rows.sort_by(|a, b| {
        let primary = match sort {
            PoolSort::Node => {
                let o = a.node.to_lowercase().cmp(&b.node.to_lowercase());
                if desc { o.reverse() } else { o }
            }
            PoolSort::Pool => {
                let o = a.pool.cmp(&b.pool);
                if desc { o.reverse() } else { o }
            }
            PoolSort::Active => num(a.active.into(), b.active.into()),
            PoolSort::Threads => num(a.threads.into(), b.threads.into()),
            PoolSort::Queue => num(a.queue.into(), b.queue.into()),
            PoolSort::QueueSize => cmp_opt(a.queue_size, b.queue_size, desc, u64::cmp),
            PoolSort::Rejected => num(a.rejected, b.rejected),
            PoolSort::RejectedPerS => {
                cmp_opt(a.rejected_per_s, b.rejected_per_s, desc, f64::total_cmp)
            }
            PoolSort::Completed => num(a.completed, b.completed),
            PoolSort::CompletedPerS => {
                cmp_opt(a.completed_per_s, b.completed_per_s, desc, f64::total_cmp)
            }
            PoolSort::Largest => num(a.largest.into(), b.largest.into()),
            PoolSort::ApproxWaitMs => cmp_opt(a.approx_wait_ms, b.approx_wait_ms, desc, u64::cmp),
        };
        primary
            .then_with(|| a.node.cmp(&b.node))
            .then_with(|| a.pool.cmp(&b.pool))
    });
}

pub(crate) fn sum_opt(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    let mut any = false;
    let mut sum = 0.0;
    for v in values.flatten() {
        any = true;
        sum += v;
    }
    any.then_some(sum)
}

/// Builds the answer from the raw stats, the configured queue sizes, and the ring. Pure.
pub fn build_thread_pools(
    raw: &ThreadPoolRaw,
    sizes: Option<&QueueSizes>,
    ring: &Ring,
    q: &ThreadPoolsParsed,
) -> ThreadPoolsResponse {
    let mut pool_names: Vec<String> = raw.rows.iter().map(|r| r.pool.clone()).collect();
    pool_names.sort();
    pool_names.dedup();

    let mut rows = Vec::with_capacity(raw.rows.len());
    let mut facts = Vec::with_capacity(raw.rows.len());
    for r in &raw.rows {
        let rejected_per_s = ring.counter_rate(&pool_key(&r.node_id, &r.pool, "r"), RATE_WINDOW_MS);
        let completed_per_s =
            ring.counter_rate(&pool_key(&r.node_id, &r.pool, "c"), RATE_WINDOW_MS);
        let queue_size =
            sizes.and_then(|s| s.get(&format!("{}{SEP}{}", r.node_id, r.pool)).copied());
        let queue_before = ring
            .gauge_window(&pool_key(&r.node_id, &r.pool, "q"), GROWTH_WINDOW_MS)
            .map(|w| (w.first, w.elapsed_ms as f64 / 1000.0));
        facts.push(PoolFact {
            node: r.node.clone(),
            pool: r.pool.clone(),
            queue: r.queue,
            queue_size,
            queue_before,
            rejected_per_s,
        });
        rows.push(ThreadPoolRow {
            node: r.node.clone(),
            pool: r.pool.clone(),
            active: clamp32(r.active),
            threads: clamp32(r.threads),
            queue: clamp32(r.queue),
            queue_size,
            rejected: r.rejected,
            rejected_per_s,
            completed: r.completed,
            completed_per_s,
            largest: clamp32(r.largest),
            approx_wait_ms: approx_queue_wait_ms(r.queue, completed_per_s),
        });
    }
    let findings = thread_pool_findings(&facts);

    // Per-pool cluster view.
    let pool_index: HashMap<&str, usize> = pool_names
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i))
        .collect();
    let history_n = HISTORY_POINTS;
    let times = ring.times(history_n);
    let queue_hist = ring.grouped_gauge_sums(
        |k| match key_pool_metric(k) {
            Some((pool, "q")) => pool_index.get(pool).copied(),
            _ => None,
        },
        pool_names.len(),
        history_n,
    );
    let rate_hist = ring.grouped_rate_sums(
        |k| match key_pool_metric(k) {
            Some((pool, "r")) => pool_index.get(pool).copied(),
            _ => None,
        },
        pool_names.len(),
        history_n,
    );
    let mut pools: Vec<ThreadPoolSummary> = Vec::with_capacity(pool_names.len());
    for (i, name) in pool_names.iter().enumerate() {
        let of_pool: Vec<&ThreadPoolRow> = rows.iter().filter(|r| &r.pool == name).collect();
        let top = |key: fn(&ThreadPoolRow) -> f64, keep: fn(&ThreadPoolRow) -> bool| {
            let mut v: Vec<&&ThreadPoolRow> = of_pool.iter().filter(|r| keep(r)).collect();
            v.sort_by(|a, b| key(b).total_cmp(&key(a)).then_with(|| a.node.cmp(&b.node)));
            v.into_iter()
                .take(3)
                .map(|r| ThreadPoolTopNode {
                    node: r.node.clone(),
                    queue: r.queue,
                    rejected: r.rejected,
                    rejected_per_s: r.rejected_per_s,
                })
                .collect::<Vec<_>>()
        };
        let history = times
            .iter()
            .enumerate()
            .map(|(p, t)| ThreadPoolPoint {
                t: *t,
                queue: queue_hist
                    .get(i)
                    .and_then(|h| h.get(p))
                    .copied()
                    .unwrap_or(0),
                rejected_per_s: rate_hist.get(i).and_then(|h| h.get(p)).copied().flatten(),
            })
            .collect();
        pools.push(ThreadPoolSummary {
            pool: name.clone(),
            nodes: len32(of_pool.len()),
            active: of_pool.iter().map(|r| u64::from(r.active)).sum(),
            threads: of_pool.iter().map(|r| u64::from(r.threads)).sum(),
            queue: of_pool.iter().map(|r| u64::from(r.queue)).sum(),
            rejected: of_pool.iter().map(|r| r.rejected).sum(),
            rejected_per_s: sum_opt(of_pool.iter().map(|r| r.rejected_per_s)),
            completed: of_pool.iter().map(|r| r.completed).sum(),
            completed_per_s: sum_opt(of_pool.iter().map(|r| r.completed_per_s)),
            queue_size: of_pool.iter().filter_map(|r| r.queue_size).max(),
            top_by_queue: top(|r| f64::from(r.queue), |r| r.queue > 0),
            top_by_rejections: top(|r| r.rejected as f64, |r| r.rejected > 0),
            history,
        });
    }
    // Busiest first: queue, then rejection rate, then name.
    pools.sort_by(|a, b| {
        b.queue
            .cmp(&a.queue)
            .then(
                b.rejected_per_s
                    .unwrap_or(0.0)
                    .total_cmp(&a.rejected_per_s.unwrap_or(0.0)),
            )
            .then_with(|| a.pool.cmp(&b.pool))
    });

    // Filters, sort, window.
    let node_filter = q.node.as_deref();
    rows.retain(|r| {
        (q.pools.is_empty() || q.pools.iter().any(|p| p == &r.pool))
            && node_filter.is_none_or(|n| r.node.to_lowercase().contains(n))
    });
    sort_pool_rows(&mut rows, q.sort, q.desc);
    let total = len32(rows.len());
    let window: Vec<ThreadPoolRow> = rows.into_iter().skip(q.offset).take(q.limit).collect();

    ThreadPoolsResponse {
        taken_at: raw.taken_at,
        sample_count: len32(ring.len()),
        sample_span_s: ring.span_ms() as f64 / 1000.0,
        pools,
        pool_names,
        total,
        offset: u32::try_from(q.offset).unwrap_or(u32::MAX),
        limit: u32::try_from(q.limit).unwrap_or(u32::MAX),
        rows: window,
        findings,
    }
}

// ---------------------------------------------------------------- tasks

/// One task from the flat `_tasks` listing.
#[derive(Debug, Clone)]
pub struct TaskRaw {
    pub id: String,
    pub node_id: String,
    pub action: String,
    pub description: Option<String>,
    /// The full description of a coordinating search task (capped), for the search analysis.
    pub search_description: Option<String>,
    pub running_ms: u64,
    pub parent_id: Option<String>,
    pub opaque_id: Option<String>,
    pub cancellable: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TasksRaw {
    pub taken_at: i64,
    /// Tasks ES listed, also those over the keep cap.
    pub total_all: usize,
    pub truncated: bool,
    pub rows: Vec<TaskRaw>,
    /// Parent task id to the number of tasks naming it.
    pub children: HashMap<String, u32>,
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
    id: u64,
    #[serde(default)]
    action: String,
    description: Option<String>,
    #[serde(default)]
    running_time_in_nanos: u64,
    #[serde(default)]
    cancellable: bool,
    parent_task_id: Option<String>,
    headers: Option<HashMap<String, Value>>,
}

pub fn parse_tasks(body: &[u8]) -> Result<TasksRaw, EsError> {
    let parsed: TasksBody =
        serde_json::from_slice(body).map_err(|e| json_err("the task list", e))?;
    let total_all = parsed.tasks.len();
    let mut children: HashMap<String, u32> = HashMap::new();
    let mut rows = Vec::with_capacity(total_all.min(MAX_RAW_TASKS));
    for t in parsed.tasks {
        let parent_id = t.parent_task_id.filter(|p| !p.is_empty());
        if let Some(p) = &parent_id {
            *children.entry(p.clone()).or_default() += 1;
        }
        if rows.len() >= MAX_RAW_TASKS {
            continue;
        }
        let opaque_id = t.headers.and_then(|h| {
            h.into_iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("x-opaque-id"))
                .and_then(|(_, v)| v.as_str().map(str::to_owned))
        });
        let is_search = crate::searchanalysis::shapes::is_coordinating_search(&t.action);
        rows.push(TaskRaw {
            id: format!("{}:{}", t.node, t.id),
            node_id: t.node,
            action: t.action,
            search_description: t
                .description
                .as_deref()
                .filter(|d| !d.is_empty() && is_search)
                .map(|d| truncate_chars(d, MAX_SEARCH_DESCRIPTION_CHARS)),
            description: t
                .description
                .filter(|d| !d.is_empty())
                .map(|d| truncate_chars(&d, MAX_DESCRIPTION_CHARS)),
            running_ms: t.running_time_in_nanos / 1_000_000,
            parent_id,
            opaque_id,
            cancellable: t.cancellable,
        });
    }
    Ok(TasksRaw {
        taken_at: now_ms(),
        total_all,
        truncated: total_all > MAX_RAW_TASKS,
        rows,
        children,
    })
}

pub(crate) async fn fetch_tasks(client: &EsClient, auth: &BasicAuth) -> Result<TasksRaw, EsError> {
    fetch_parse(client, auth, TASKS_PATH, parse_tasks).await
}

/// Presets of the task list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskPreset {
    All,
    Bulk,
    Search,
    Reindex,
    Snapshots,
    Merge,
    Long,
}

/// Tasks running at least this long are `long`.
pub const LONG_TASK_MS: u64 = 30_000;

impl TaskPreset {
    pub fn parse(s: Option<&str>) -> Result<Self, QueryError> {
        Ok(match s {
            None | Some("all") => Self::All,
            Some("bulk") => Self::Bulk,
            Some("search") => Self::Search,
            Some("reindex") => Self::Reindex,
            Some("snapshots") => Self::Snapshots,
            Some("merge") => Self::Merge,
            Some("long") => Self::Long,
            Some(other) => {
                return Err(bad(format!(
                    "unknown preset {other:?}: use all, bulk, search, reindex, snapshots, merge, or long"
                )));
            }
        })
    }

    /// Whether a task with this action and running time belongs to the preset. Pure.
    pub fn matches(self, action: &str, running_ms: u64) -> bool {
        match self {
            Self::All => true,
            Self::Bulk => action.starts_with("indices:data/write/bulk"),
            Self::Search => {
                action.starts_with("indices:data/read/search")
                    || action.starts_with("indices:data/read/msearch")
                    || action.starts_with("indices:data/read/scroll")
            }
            Self::Reindex => {
                action.starts_with("indices:data/write/reindex")
                    || action.starts_with("indices:data/write/update/byquery")
                    || action.starts_with("indices:data/write/delete/byquery")
            }
            Self::Snapshots => {
                action.starts_with("cluster:admin/snapshot/")
                    || action.starts_with("internal:index/shard/recovery/")
            }
            Self::Merge => action.contains("forcemerge"),
            Self::Long => running_ms >= LONG_TASK_MS,
        }
    }
}

/// A task id as ES prints it: `nodeId:number`. The node id is URL-safe base64 (letters, digits,
/// `_`, `-`), at most 64 characters; the number has 1-18 digits. Nothing else is accepted, so the
/// id can be put into a URL path as is.
pub fn validate_task_id(id: &str) -> Result<(), QueryError> {
    let invalid = || bad("invalid task id: expected nodeId:number");
    let (node, number) = id.split_once(':').ok_or_else(invalid)?;
    let node_ok = !node.is_empty()
        && node.len() <= 64
        && node
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    let number_ok =
        !number.is_empty() && number.len() <= 18 && number.bytes().all(|b| b.is_ascii_digit());
    if node_ok && number_ok {
        Ok(())
    } else {
        Err(invalid())
    }
}

/// Columns of the task list a request can sort by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskSort {
    Running,
    Node,
    Action,
    Description,
    Parent,
    Opaque,
    Cancellable,
}

/// A validated task list request.
#[derive(Debug, Clone)]
pub struct TasksParsed {
    sort: TaskSort,
    desc: bool,
    preset: TaskPreset,
    node: Option<String>,
    action: Option<String>,
    min_ms: u64,
    parent: Option<String>,
    opaque_id: Option<String>,
    offset: usize,
    limit: usize,
}

impl TasksParsed {
    pub fn parse(q: &TasksQuery) -> Result<Self, QueryError> {
        let clean = |s: &Option<String>, what: &str| -> Result<Option<String>, QueryError> {
            match s.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None => Ok(None),
                Some(s) if s.len() > 255 => Err(bad(format!("{what} longer than 255 bytes"))),
                Some(s) => Ok(Some(s.to_owned())),
            }
        };
        let parent = clean(&q.parent, "parent")?;
        if let Some(p) = &parent {
            validate_task_id(p)?;
        }
        let sort = match q.sort.as_deref().map(str::trim) {
            None | Some("") | Some("running") => TaskSort::Running,
            Some("node") => TaskSort::Node,
            Some("action") => TaskSort::Action,
            Some("description") => TaskSort::Description,
            Some("parent") => TaskSort::Parent,
            Some("opaque") => TaskSort::Opaque,
            Some("cancellable") => TaskSort::Cancellable,
            Some(other) => {
                return Err(bad(format!(
                    "unknown sort field {other:?}: use running, node, action, description, parent, opaque, or cancellable"
                )));
            }
        };
        // The running time starts with the longest, text with A.
        let desc = parse_dir(q.dir.as_deref())?.unwrap_or(sort == TaskSort::Running);
        let (offset, limit) = page(q.offset, q.limit)?;
        if offset >= MAX_TASK_ROWS {
            return Err(bad(format!("offset must be below {MAX_TASK_ROWS}")));
        }
        Ok(Self {
            sort,
            desc,
            preset: TaskPreset::parse(q.preset.as_deref())?,
            node: clean(&q.node, "node")?.map(|s| s.to_lowercase()),
            action: clean(&q.action, "action")?.map(|s| s.to_lowercase()),
            min_ms: q.min_ms.unwrap_or(0),
            parent,
            opaque_id: clean(&q.opaque_id, "opaque_id")?,
            offset,
            limit: limit.min(MAX_TASK_ROWS - offset),
        })
    }
}

/// A coordinating bulk running at least this long is reported.
const LONG_BULK_WARN_MS: u64 = 60_000;
const LONG_BULK_CRIT_MS: u64 = 300_000;
const MAX_LONG_BULK_FINDINGS: usize = 5;
const MAX_SUMMARY: usize = 50;

/// Findings over all tasks: coordinating bulk requests running too long. Pure.
pub fn task_findings(tasks: &[(String, u64)]) -> Vec<OpsFinding> {
    let mut longest: Vec<&(String, u64)> = tasks
        .iter()
        .filter(|(_, ms)| *ms >= LONG_BULK_WARN_MS)
        .collect();
    longest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    longest
        .into_iter()
        .take(MAX_LONG_BULK_FINDINGS)
        .map(|(node, ms)| {
            let mut x = finding(
                "long_bulk",
                if *ms >= LONG_BULK_CRIT_MS {
                    FindingSeverity::Crit
                } else {
                    FindingSeverity::Warn
                },
                *ms as f64,
            );
            x.node = Some(node.clone());
            x.reference = Some(LONG_BULK_WARN_MS as f64);
            x
        })
        .collect()
}

/// Builds the task answer. Pure.
pub fn build_tasks(
    raw: &TasksRaw,
    names: &HashMap<String, String>,
    q: &TasksParsed,
) -> TasksResponse {
    let name_of = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_owned());

    let bulk: Vec<(String, u64)> = raw
        .rows
        .iter()
        .filter(|t| t.action == "indices:data/write/bulk")
        .map(|t| (name_of(&t.node_id), t.running_ms))
        .collect();
    let findings = task_findings(&bulk);

    let mut matched: Vec<&TaskRaw> = raw
        .rows
        .iter()
        .filter(|t| {
            q.preset.matches(&t.action, t.running_ms)
                && t.running_ms >= q.min_ms
                && q.parent
                    .as_deref()
                    .is_none_or(|p| t.parent_id.as_deref() == Some(p))
                && q.opaque_id
                    .as_deref()
                    .is_none_or(|o| t.opaque_id.as_deref() == Some(o))
                && q.action
                    .as_deref()
                    .is_none_or(|a| t.action.to_lowercase().contains(a))
                && q.node.as_deref().is_none_or(|n| {
                    t.node_id.to_lowercase().contains(n)
                        || name_of(&t.node_id).to_lowercase().contains(n)
                })
        })
        .collect();
    matched.sort_by(|a, b| {
        let primary = match q.sort {
            TaskSort::Running => cmp_opt(Some(a.running_ms), Some(b.running_ms), q.desc, u64::cmp),
            TaskSort::Node => {
                let o = name_of(&a.node_id).cmp(&name_of(&b.node_id));
                if q.desc { o.reverse() } else { o }
            }
            TaskSort::Action => {
                let o = a.action.cmp(&b.action);
                if q.desc { o.reverse() } else { o }
            }
            TaskSort::Description => cmp_opt(
                a.description.as_deref().filter(|d| !d.is_empty()),
                b.description.as_deref().filter(|d| !d.is_empty()),
                q.desc,
                |x, y| x.cmp(y),
            ),
            TaskSort::Parent => cmp_opt(
                a.parent_id.as_deref(),
                b.parent_id.as_deref(),
                q.desc,
                |x, y| x.cmp(y),
            ),
            TaskSort::Opaque => cmp_opt(
                a.opaque_id.as_deref(),
                b.opaque_id.as_deref(),
                q.desc,
                |x, y| x.cmp(y),
            ),
            TaskSort::Cancellable => {
                let o = a.cancellable.cmp(&b.cancellable);
                if q.desc { o.reverse() } else { o }
            }
        };
        primary.then_with(|| a.id.cmp(&b.id))
    });

    let mut by_node: HashMap<String, (u32, u64)> = HashMap::new();
    let mut by_action: HashMap<&str, (u32, u64)> = HashMap::new();
    for t in &matched {
        let e = by_node.entry(name_of(&t.node_id)).or_default();
        e.0 += 1;
        e.1 = e.1.max(t.running_ms);
        let e = by_action.entry(&t.action).or_default();
        e.0 += 1;
        e.1 = e.1.max(t.running_ms);
    }
    let mut by_node: Vec<TaskNodeSummary> = by_node
        .into_iter()
        .map(|(node, (tasks, max_running_ms))| TaskNodeSummary {
            node,
            tasks,
            max_running_ms,
        })
        .collect();
    by_node.sort_by(|a, b| b.tasks.cmp(&a.tasks).then_with(|| a.node.cmp(&b.node)));
    by_node.truncate(MAX_SUMMARY);
    let mut by_action: Vec<TaskActionSummary> = by_action
        .into_iter()
        .map(|(action, (tasks, max_running_ms))| TaskActionSummary {
            action: action.to_owned(),
            tasks,
            max_running_ms,
        })
        .collect();
    by_action.sort_by(|a, b| b.tasks.cmp(&a.tasks).then_with(|| a.action.cmp(&b.action)));
    by_action.truncate(MAX_SUMMARY);

    let total = len32(matched.len());
    // Rows beyond the hard cap are never served.
    let capped = matched.len() > MAX_TASK_ROWS;
    let rows = matched
        .into_iter()
        .take(MAX_TASK_ROWS)
        .skip(q.offset)
        .take(q.limit)
        .map(|t| TaskRow {
            id: t.id.clone(),
            node: name_of(&t.node_id),
            node_id: t.node_id.clone(),
            action: t.action.clone(),
            description: t.description.clone(),
            running_ms: t.running_ms,
            parent_id: t.parent_id.clone(),
            opaque_id: t.opaque_id.clone(),
            cancellable: t.cancellable,
            children: raw.children.get(&t.id).copied().unwrap_or(0),
        })
        .collect();

    TasksResponse {
        taken_at: raw.taken_at,
        total_all: len32(raw.total_all),
        total,
        offset: u32::try_from(q.offset).unwrap_or(u32::MAX),
        limit: u32::try_from(q.limit).unwrap_or(u32::MAX),
        truncated: raw.truncated || capped,
        rows,
        by_node,
        by_action,
        findings,
    }
}

// ---------------------------------------------------------------- cancel

/// Asks ES to cancel a task. `task_id` must have passed [`validate_task_id`] (checked again
/// here, the id goes into the URL path).
pub async fn cancel_task(
    client: &EsClient,
    auth: &BasicAuth,
    task_id: &str,
) -> Result<CancelTaskResponse, EsError> {
    validate_task_id(task_id).map_err(|e| EsError::Invalid(e.to_string()))?;
    let answer = client
        .send_write(
            auth,
            WriteMethod::Post,
            &format!("/_tasks/{task_id}/_cancel"),
            None,
            Duration::from_secs(30),
        )
        .await?;
    parse_cancel(task_id, &answer)
}

pub fn parse_cancel(task_id: &str, body: &[u8]) -> Result<CancelTaskResponse, EsError> {
    let v: Value = serde_json::from_slice(body).map_err(|e| json_err("the cancel answer", e))?;
    let cancelled = v
        .get("nodes")
        .and_then(Value::as_object)
        .map(|nodes| {
            nodes
                .values()
                .filter_map(|n| n.get("tasks").and_then(Value::as_object))
                .map(serde_json::Map::len)
                .sum::<usize>()
        })
        .unwrap_or(0);
    let reason_of = |f: &Value| -> Option<String> {
        let r = f.get("reason")?;
        let text = r
            .as_str()
            .or_else(|| r.get("reason").and_then(Value::as_str))?;
        Some(truncate_chars(text, 200))
    };
    let failures = ["node_failures", "task_failures"]
        .iter()
        .filter_map(|k| v.get(*k).and_then(Value::as_array))
        .flatten()
        .filter_map(reason_of)
        .take(5)
        .collect();
    Ok(CancelTaskResponse {
        task_id: task_id.to_owned(),
        cancelled: len32(cancelled),
        failures,
    })
}

// ---------------------------------------------------------------- master queue

#[derive(Deserialize)]
struct PendingBody {
    #[serde(default)]
    tasks: Vec<PendingEntry>,
}

#[derive(Deserialize)]
struct PendingEntry {
    #[serde(default)]
    insert_order: u64,
    #[serde(default)]
    priority: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    executing: bool,
    #[serde(default)]
    time_in_queue_millis: u64,
}

const PRIORITIES: [&str; 6] = ["immediate", "urgent", "high", "normal", "low", "languid"];

pub fn parse_pending(body: &[u8]) -> Result<PendingTasksResponse, EsError> {
    let parsed: PendingBody =
        serde_json::from_slice(body).map_err(|e| json_err("the pending tasks", e))?;
    let count = parsed.tasks.len();
    let mut counts: HashMap<String, u32> = HashMap::new();
    let mut executing = 0;
    let mut max_wait = 0;
    let mut rows: Vec<PendingTaskRow> = Vec::with_capacity(count.min(4096));
    for t in parsed.tasks {
        let priority = t.priority.to_lowercase();
        *counts.entry(priority.clone()).or_default() += 1;
        executing += u32::from(t.executing);
        max_wait = max_wait.max(t.time_in_queue_millis);
        rows.push(PendingTaskRow {
            insert_order: t.insert_order,
            priority,
            source: truncate_chars(&t.source, MAX_PENDING_SOURCE_CHARS),
            time_in_queue_ms: t.time_in_queue_millis,
            executing: t.executing,
        });
    }
    rows.sort_by(|a, b| {
        b.time_in_queue_ms
            .cmp(&a.time_in_queue_ms)
            .then(a.insert_order.cmp(&b.insert_order))
    });
    rows.truncate(MAX_PENDING_ROWS);
    let mut by_priority: Vec<PendingPriorityCount> = counts
        .into_iter()
        .map(|(priority, count)| PendingPriorityCount { priority, count })
        .collect();
    let rank = |p: &str| {
        PRIORITIES
            .iter()
            .position(|x| *x == p)
            .unwrap_or(PRIORITIES.len())
    };
    by_priority.sort_by(|a, b| {
        rank(&a.priority)
            .cmp(&rank(&b.priority))
            .then_with(|| a.priority.cmp(&b.priority))
    });
    Ok(PendingTasksResponse {
        taken_at: now_ms(),
        count: len32(count),
        by_priority,
        executing,
        max_time_in_queue_ms: max_wait,
        rows,
        truncated: false,
    })
}

// ---------------------------------------------------------------- indexing pressure

#[derive(Debug, Clone, Default)]
pub struct PressureNodeRaw {
    pub node_id: String,
    pub node: String,
    pub coordinating: u64,
    pub primary: u64,
    pub replica: u64,
    pub combined: u64,
    pub limit: Option<u64>,
    pub coordinating_total: u64,
    pub primary_total: u64,
    pub replica_total: u64,
    pub coordinating_rejections: u64,
    pub primary_rejections: u64,
    pub replica_rejections: u64,
}

impl PressureNodeRaw {
    fn rejections(&self) -> u64 {
        self.coordinating_rejections
            .saturating_add(self.primary_rejections)
            .saturating_add(self.replica_rejections)
    }
}

#[derive(Debug, Clone, Default)]
pub struct PressureRaw {
    pub taken_at: i64,
    pub nodes: Vec<PressureNodeRaw>,
}

#[derive(Deserialize)]
struct PressureNode {
    name: Option<String>,
    indexing_pressure: Option<PressureBlock>,
}

#[derive(Deserialize)]
struct PressureBlock {
    memory: Option<PressureMemory>,
}

#[derive(Deserialize)]
struct PressureMemory {
    #[serde(default)]
    current: PressureCounts,
    #[serde(default)]
    total: PressureCounts,
    limit_in_bytes: Option<u64>,
}

#[derive(Deserialize, Default)]
struct PressureCounts {
    #[serde(default)]
    coordinating_in_bytes: u64,
    #[serde(default)]
    primary_in_bytes: u64,
    #[serde(default)]
    replica_in_bytes: u64,
    #[serde(default)]
    combined_coordinating_and_primary_in_bytes: u64,
    #[serde(default)]
    coordinating_rejections: u64,
    #[serde(default)]
    primary_rejections: u64,
    #[serde(default)]
    replica_rejections: u64,
}

pub fn parse_pressure(body: &[u8]) -> Result<PressureRaw, EsError> {
    let parsed: StatsBody<PressureNode> =
        serde_json::from_slice(body).map_err(|e| json_err("indexing pressure stats", e))?;
    let mut nodes = Vec::with_capacity(parsed.nodes.len());
    for (node_id, n) in parsed.nodes {
        let Some(m) = n.indexing_pressure.and_then(|p| p.memory) else {
            continue;
        };
        let combined = if m.current.combined_coordinating_and_primary_in_bytes > 0 {
            m.current.combined_coordinating_and_primary_in_bytes
        } else {
            m.current
                .coordinating_in_bytes
                .saturating_add(m.current.primary_in_bytes)
        };
        nodes.push(PressureNodeRaw {
            node: n.name.unwrap_or_else(|| node_id.clone()),
            node_id,
            coordinating: m.current.coordinating_in_bytes,
            primary: m.current.primary_in_bytes,
            replica: m.current.replica_in_bytes,
            combined,
            limit: m.limit_in_bytes.filter(|l| *l > 0),
            coordinating_total: m.total.coordinating_in_bytes,
            primary_total: m.total.primary_in_bytes,
            replica_total: m.total.replica_in_bytes,
            coordinating_rejections: m.total.coordinating_rejections,
            primary_rejections: m.total.primary_rejections,
            replica_rejections: m.total.replica_rejections,
        });
    }
    nodes.sort_by(|a, b| a.node.cmp(&b.node));
    Ok(PressureRaw {
        taken_at: now_ms(),
        nodes,
    })
}

fn pressure_sample(raw: &PressureRaw) -> Vec<(String, u64)> {
    raw.nodes
        .iter()
        .map(|n| (format!("{}{SEP}rej", n.node_id), n.rejections()))
        .collect()
}

/// What the pressure rules look at, per node.
#[derive(Debug, Clone)]
pub struct PressureFact {
    pub node: String,
    /// The higher of the combined and the replica percent of their limits.
    pub percent: Option<f64>,
    pub limit: Option<u64>,
    pub rejections_per_s: Option<f64>,
}

/// Findings of the pressure view: a node close to its limit, rejections happening. Pure.
pub fn pressure_findings(facts: &[PressureFact]) -> Vec<OpsFinding> {
    let mut out = Vec::new();
    for f in facts {
        if let Some(p) = f.percent.filter(|p| *p >= 50.0) {
            let mut x = finding(
                "indexing_pressure_high",
                if p >= 80.0 {
                    FindingSeverity::Crit
                } else {
                    FindingSeverity::Warn
                },
                p,
            );
            x.node = Some(f.node.clone());
            x.reference = f.limit.map(|l| l as f64);
            out.push(x);
        }
        if let Some(r) = f.rejections_per_s.filter(|r| *r > 0.0) {
            let mut x = finding(
                "indexing_rejections",
                if r >= REJECT_CRIT_PER_S {
                    FindingSeverity::Crit
                } else {
                    FindingSeverity::Warn
                },
                r,
            );
            x.node = Some(f.node.clone());
            x.window_s = Some(RATE_WINDOW_MS as f64 / 1000.0);
            out.push(x);
        }
    }
    sort_findings(&mut out);
    out
}

fn percent_of(value: u64, limit: Option<u64>) -> Option<f64> {
    limit.map(|l| value as f64 * 100.0 / l as f64)
}

/// Builds the pressure answer. Pure.
pub fn build_pressure(raw: &PressureRaw, ring: &Ring) -> IndexingPressureResponse {
    let mut facts = Vec::with_capacity(raw.nodes.len());
    let mut rows: Vec<IndexingPressureRow> = raw
        .nodes
        .iter()
        .map(|n| {
            let replica_limit = n.limit.map(|l| l + l / 2);
            let combined_percent = percent_of(n.combined, n.limit);
            let replica_percent = percent_of(n.replica, replica_limit);
            let rate = ring.counter_rate(&format!("{}{SEP}rej", n.node_id), RATE_WINDOW_MS);
            facts.push(PressureFact {
                node: n.node.clone(),
                percent: match (combined_percent, replica_percent) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                },
                limit: n.limit,
                rejections_per_s: rate,
            });
            IndexingPressureRow {
                node: n.node.clone(),
                coordinating_bytes: n.coordinating,
                primary_bytes: n.primary,
                replica_bytes: n.replica,
                combined_bytes: n.combined,
                limit_bytes: n.limit,
                replica_limit_bytes: replica_limit,
                combined_percent,
                replica_percent,
                coordinating_total_bytes: n.coordinating_total,
                primary_total_bytes: n.primary_total,
                replica_total_bytes: n.replica_total,
                coordinating_rejections: n.coordinating_rejections,
                primary_rejections: n.primary_rejections,
                replica_rejections: n.replica_rejections,
                rejections_per_s: rate,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        b.combined_percent
            .unwrap_or(-1.0)
            .total_cmp(&a.combined_percent.unwrap_or(-1.0))
            .then_with(|| a.node.cmp(&b.node))
    });
    IndexingPressureResponse {
        taken_at: raw.taken_at,
        sample_count: len32(ring.len()),
        sample_span_s: ring.span_ms() as f64 / 1000.0,
        total_rejections: raw.nodes.iter().map(PressureNodeRaw::rejections).sum(),
        rejections_per_s: sum_opt(rows.iter().map(|r| r.rejections_per_s)),
        findings: pressure_findings(&facts),
        rows,
    }
}

// ---------------------------------------------------------------- hot threads

/// Runs `_nodes/{node}/hot_threads` (3 threads, idle ones ignored) and returns the plain text,
/// cut to [`MAX_HOT_THREADS_BYTES`]. On demand only: never cached. `node` must be an exact node
/// name or id.
pub async fn fetch_hot_threads(
    client: &EsClient,
    auth: &BasicAuth,
    node: &str,
) -> Result<HotThreadsResponse, EsError> {
    validate_node_name(node).map_err(|e| EsError::Invalid(e.to_string()))?;
    let path = format!(
        "/_nodes/{}/hot_threads?threads=3&ignore_idle_threads=true",
        path_segment(node)
    );
    let bytes: Bytes = client.get_bytes(auth, &path).await?;
    Ok(hot_threads_response(node, &bytes))
}

pub fn hot_threads_response(node: &str, bytes: &[u8]) -> HotThreadsResponse {
    let truncated = bytes.len() > MAX_HOT_THREADS_BYTES;
    let cut = &bytes[..bytes.len().min(MAX_HOT_THREADS_BYTES)];
    // `from_utf8_lossy` also repairs a multi-byte character cut in the middle.
    HotThreadsResponse {
        node: node.to_owned(),
        text: String::from_utf8_lossy(cut).into_owned(),
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_id_accepted_forms() {
        for id in [
            "abc:1",
            "oTUltX4IQMOUUVeiohTt8A:124",
            "node_1-x:0",
            "N:123456789012345678",
        ] {
            assert!(validate_task_id(id).is_ok(), "{id}");
        }
        let long_ok = format!("{}:5", "a".repeat(64));
        assert!(validate_task_id(&long_ok).is_ok());
    }

    #[test]
    fn task_id_rejected_forms() {
        let too_long_node = format!("{}:5", "a".repeat(65));
        let too_many_digits = format!("abc:{}", "1".repeat(19));
        for id in [
            "",
            ":",
            ":5",
            "abc:",
            "abc",
            "abc123",
            "../etc:1",
            "abc/../x:1",
            "abc:1/../x",
            "abc/def:1",
            "abc:1/_cancel",
            "ab c:1",
            "abc:1 2",
            " abc:1",
            "abc:1\n",
            "abc:-1",
            "abc:1a",
            "abc:1:2",
            "abc:1?x=1",
            "a%2fb:1",
            "abc:\u{661}",
            "\u{e9}:1",
            too_long_node.as_str(),
            too_many_digits.as_str(),
        ] {
            assert!(validate_task_id(id).is_err(), "{id:?}");
        }
    }

    fn fact(node: &str, pool: &str, queue: u64) -> PoolFact {
        PoolFact {
            node: node.to_owned(),
            pool: pool.to_owned(),
            queue,
            queue_size: None,
            queue_before: None,
            rejected_per_s: None,
        }
    }

    fn codes(f: &[OpsFinding]) -> Vec<&str> {
        f.iter().map(|x| x.code.as_str()).collect()
    }

    #[test]
    fn pool_findings_queue_near_limit() {
        let mut f = fact("n1", "write", 60);
        f.queue_size = Some(100);
        let out = thread_pool_findings(&[f.clone()]);
        assert_eq!(codes(&out), ["queue_near_limit"]);
        assert_eq!(out[0].severity, FindingSeverity::Warn);
        f.queue = 80;
        assert_eq!(
            thread_pool_findings(&[f.clone()])[0].severity,
            FindingSeverity::Crit
        );
        f.queue = 49;
        assert!(thread_pool_findings(&[f.clone()]).is_empty());
        // Unbounded queue or empty queue: nothing.
        f.queue_size = Some(0);
        f.queue = 60;
        assert!(thread_pool_findings(&[f]).is_empty());
    }

    #[test]
    fn pool_findings_queue_growing() {
        let mut f = fact("n1", "search", 30);
        f.queue_before = Some((10, 60.0));
        let out = thread_pool_findings(&[f.clone()]);
        assert_eq!(codes(&out), ["queue_growing"]);
        assert_eq!(out[0].severity, FindingSeverity::Warn);
        assert_eq!(out[0].window_s, Some(60.0));
        // Grew by less than 10 or less than 1.5x: no finding.
        f.queue = 19;
        assert!(thread_pool_findings(&[f.clone()]).is_empty());
        f.queue_before = Some((100, 60.0));
        f.queue = 120;
        assert!(thread_pool_findings(&[f.clone()]).is_empty());
        f.queue_before = Some((10, 60.0));
        f.queue = 1_000;
        assert_eq!(
            thread_pool_findings(&[f])[0].severity,
            FindingSeverity::Crit
        );
    }

    #[test]
    fn pool_findings_rejections() {
        let mut f = fact("n1", "write", 0);
        f.rejected_per_s = Some(0.0);
        assert!(thread_pool_findings(&[f.clone()]).is_empty());
        f.rejected_per_s = Some(0.5);
        let out = thread_pool_findings(&[f.clone()]);
        assert_eq!(codes(&out), ["rejections_rising"]);
        assert_eq!(out[0].severity, FindingSeverity::Warn);
        f.rejected_per_s = Some(10.0);
        assert_eq!(
            thread_pool_findings(&[f])[0].severity,
            FindingSeverity::Crit
        );
    }

    #[test]
    fn pool_findings_hot_node_needs_enough_nodes_and_share() {
        let hot = [
            fact("n1", "write", 90),
            fact("n2", "write", 5),
            fact("n3", "write", 5),
        ];
        let out = thread_pool_findings(&hot);
        let h = out.iter().find(|x| x.code == "hot_node_queue").unwrap();
        assert_eq!(h.node.as_deref(), Some("n1"));
        assert_eq!(h.reference, Some(100.0));
        assert_eq!(h.share_percent, Some(90.0));
        // Only two nodes: never hot.
        assert!(!codes(&thread_pool_findings(&hot[..2])).contains(&"hot_node_queue"));
        // Spread evenly: not hot.
        let even = [
            fact("n1", "write", 30),
            fact("n2", "write", 30),
            fact("n3", "write", 30),
        ];
        assert!(!codes(&thread_pool_findings(&even)).contains(&"hot_node_queue"));
        // Total below the minimum: not hot.
        let small = [
            fact("n1", "write", 10),
            fact("n2", "write", 0),
            fact("n3", "write", 0),
        ];
        assert!(!codes(&thread_pool_findings(&small)).contains(&"hot_node_queue"));
    }

    #[test]
    fn pool_findings_hot_node_rejections() {
        let mut a = fact("n1", "write", 0);
        let mut b = fact("n2", "write", 0);
        let c = fact("n3", "write", 0);
        a.rejected_per_s = Some(8.0);
        b.rejected_per_s = Some(1.0);
        let out = thread_pool_findings(&[a, b, c]);
        let h = out
            .iter()
            .find(|x| x.code == "hot_node_rejections")
            .unwrap();
        assert_eq!(h.node.as_deref(), Some("n1"));
        assert_eq!(h.reference, Some(9.0));
    }

    #[test]
    fn task_findings_thresholds_order_and_cap() {
        assert!(task_findings(&[]).is_empty());
        assert!(task_findings(&[("n".into(), 59_999)]).is_empty());
        let out = task_findings(&[
            ("a".into(), 60_000),
            ("b".into(), 300_000),
            ("c".into(), 120_000),
        ]);
        assert_eq!(
            out.iter()
                .map(|x| x.node.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["b", "c", "a"]
        );
        assert_eq!(out[0].severity, FindingSeverity::Crit);
        assert_eq!(out[1].severity, FindingSeverity::Warn);
        let many: Vec<(String, u64)> = (0..20).map(|i| (format!("n{i}"), 100_000 + i)).collect();
        assert_eq!(task_findings(&many).len(), 5);
    }

    #[test]
    fn truncate_chars_counts_characters() {
        assert_eq!(truncate_chars("abc", 5), "abc");
        assert!(truncate_chars("abcdef", 3).chars().count() <= 4);
    }

    fn task(
        id: &str,
        node: &str,
        action: &str,
        ms: u64,
        desc: Option<&str>,
        parent: Option<&str>,
        cancellable: bool,
    ) -> TaskRaw {
        TaskRaw {
            id: id.to_owned(),
            node_id: node.to_owned(),
            action: action.to_owned(),
            description: desc.map(str::to_owned),
            search_description: None,
            running_ms: ms,
            parent_id: parent.map(str::to_owned),
            opaque_id: None,
            cancellable,
        }
    }

    fn task_ids(sort: Option<&str>, dir: Option<&str>) -> Vec<String> {
        let raw = TasksRaw {
            rows: vec![
                task(
                    "n1:1",
                    "n1",
                    "indices:data/read/search",
                    500,
                    Some("b query"),
                    None,
                    true,
                ),
                task(
                    "n2:2",
                    "n2",
                    "indices:data/write/bulk",
                    9_000,
                    None,
                    Some("n1:1"),
                    false,
                ),
                task(
                    "n1:3",
                    "n1",
                    "cluster:monitor/tasks/lists",
                    100,
                    Some("a query"),
                    None,
                    true,
                ),
            ],
            ..TasksRaw::default()
        };
        let names: HashMap<String, String> = [("n1", "zeta"), ("n2", "alpha")]
            .into_iter()
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .collect();
        let q = TasksParsed::parse(&TasksQuery {
            sort: sort.map(str::to_owned),
            dir: dir.map(str::to_owned),
            ..TasksQuery::default()
        })
        .unwrap();
        build_tasks(&raw, &names, &q)
            .rows
            .into_iter()
            .map(|r| r.id)
            .collect()
    }

    #[test]
    fn tasks_sort_by_every_column_with_missing_values_last() {
        // Default: the longest running first.
        assert_eq!(task_ids(None, None), ["n2:2", "n1:1", "n1:3"]);
        assert_eq!(
            task_ids(Some("running"), Some("asc")),
            ["n1:3", "n1:1", "n2:2"]
        );
        // Text starts ascending: the node name (not the id), the action.
        assert_eq!(task_ids(Some("node"), None), ["n2:2", "n1:1", "n1:3"]);
        assert_eq!(
            task_ids(Some("node"), Some("desc")),
            ["n1:1", "n1:3", "n2:2"]
        );
        assert_eq!(task_ids(Some("action"), None), ["n1:3", "n1:1", "n2:2"]);
        // A task without a description or a parent is last in both directions.
        assert_eq!(
            task_ids(Some("description"), None),
            ["n1:3", "n1:1", "n2:2"]
        );
        assert_eq!(
            task_ids(Some("description"), Some("desc")),
            ["n1:1", "n1:3", "n2:2"]
        );
        assert_eq!(task_ids(Some("parent"), Some("desc"))[0], "n2:2");
        assert_eq!(
            task_ids(Some("cancellable"), Some("desc")),
            ["n1:1", "n1:3", "n2:2"]
        );
    }

    #[test]
    fn task_sort_and_dir_are_validated() {
        let parse = |sort: &str, dir: &str| {
            TasksParsed::parse(&TasksQuery {
                sort: Some(sort.to_owned()),
                dir: Some(dir.to_owned()),
                ..TasksQuery::default()
            })
        };
        assert!(parse("nope", "asc").is_err());
        assert!(parse("node", "sideways").is_err());
        assert!(parse("opaque", "desc").is_ok());
    }
}
