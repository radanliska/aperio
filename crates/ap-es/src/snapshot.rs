//! The immutable columnar cluster snapshot and the code that fetches and assembles it.
//!
//! Four endpoints are fetched concurrently; each body is gunzipped and parsed as a stream straight
//! into columns on the blocking pool, so the async runtime never does CPU work for a refresh.
//!
//! Every source is optional: a source that Elasticsearch (or ReadonlyREST) refuses for the account
//! (401/403) is recorded in [`ClusterSnapshot::limits`] and the snapshot is built from the rest
//! (ARCHITECTURE 5.24). Node rows come from the shard list when `_cat/nodes` is refused, the health
//! summary from the visible indices when `_cluster/health` is refused. Any other failure (an
//! outage, a 5xx, a body that cannot be parsed) still fails the whole refresh.

use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ap_api::{HealthSummary, Limits, Unavailable};
use rustc_hash::FxHashMap;
use serde::Deserialize;

use crate::client::{BasicAuth, EsClient, EsInfo};
use crate::cores::{CORES_PATH, parse as parse_cores};
use crate::error::EsError;
use crate::parse::parse_rows;
use crate::progress::BuildProgress;
use crate::tables::Health;
use crate::tables::NodeAttrs;
use crate::tables::{
    IndexSink, IndexTable, NONE_ID, NodeSink, NodeTable, RawShards, ShardCounts, ShardSink,
    ShardState, ShardTable, state_bit,
};

// `expand_wildcards=all`: real ES hides dot-prefixed (hidden) indices from `_cat/indices` by
// default while `_cat/shards` lists their shards, which would leave orphan shards.
pub const INDICES_PATH: &str = "/_cat/indices?format=json&bytes=b&expand_wildcards=all&h=index,uuid,health,status,pri,rep,docs.count,store.size,pri.store.size,creation.date";
pub const SHARDS_PATH: &str =
    "/_cat/shards?format=json&bytes=b&h=index,shard,prirep,state,docs,store,node,unassigned.reason";
pub const NODES_PATH: &str = "/_cat/nodes?format=json&bytes=b&h=name,ip,node.role,master,heap.percent,ram.percent,cpu,load_1m,disk.used_percent,version,heap.max,heap.current,ram.max,ram.current,disk.total,disk.used,uptime&time=ms";
/// Node attributes (the allocation attributes such as `zone`); optional, see [`fetch_attrs`].
pub const NODE_ATTRS_PATH: &str = "/_cat/nodeattrs?format=json&h=node,attr,value";
pub const HEALTH_PATH: &str = "/_cluster/health";

/// The four sources of a snapshot, for the record of what was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Indices,
    Shards,
    Nodes,
    Health,
}

impl Source {
    fn id(self) -> &'static str {
        match self {
            Self::Indices => "indices",
            Self::Shards => "shards",
            Self::Nodes => "nodes",
            Self::Health => "health",
        }
    }

    /// The path without its query, as shown to the user.
    fn path(self) -> &'static str {
        match self {
            Self::Indices => "/_cat/indices",
            Self::Shards => "/_cat/shards",
            Self::Nodes => "/_cat/nodes",
            Self::Health => HEALTH_PATH,
        }
    }
}

/// Longest reason of a refusal that is kept.
const MAX_REFUSAL_CHARS: usize = 400;

fn refusal_of(source: Source, error: &EsError) -> Option<Unavailable> {
    let (status, message) = error.refusal(MAX_REFUSAL_CHARS)?;
    Some(Unavailable {
        source: source.id().to_owned(),
        path: source.path().to_owned(),
        status,
        message,
    })
}

/// Marker of [`Limits::scope`]: the figures cover the indices the account can see.
pub const SCOPE_VISIBLE: &str = "visible indices";

/// Current time in epoch milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// An immutable view of one cluster as one user sees it. Share it with `Arc`; readers take no
/// locks. The sort permutations inside the tables are the only lazily mutated state (`OnceLock`).
#[derive(Debug)]
pub struct ClusterSnapshot {
    /// Counter of snapshots of one (cluster, cache key); assigned by the cache.
    pub version: u64,
    /// Epoch ms when the refresh that produced the data started.
    pub taken_at: i64,
    /// Version of the elected master node (falls back to the first node).
    pub es_version: String,
    pub cluster_name: String,
    /// True when certificate verification is disabled for this cluster.
    pub insecure: bool,
    pub health: HealthSummary,
    pub indices: IndexTable,
    pub nodes: NodeTable,
    pub shards: ShardTable,
    /// What was refused for the account and what was worked out from less; empty for an account
    /// that may see everything.
    pub limits: Limits,
}

impl ClusterSnapshot {
    /// Builds a snapshot from already decoded response bodies, synchronously. The async
    /// [`fetch_snapshot`] does the same with parallel parsing on the blocking pool.
    pub fn from_bodies(
        indices: &[u8],
        shards: &[u8],
        nodes: &[u8],
        health: &[u8],
        insecure: bool,
        taken_at: i64,
    ) -> Result<Self, EsError> {
        Ok(assemble(
            Parts {
                indices: Some(parse_indices(indices)?),
                nodes: Some(parse_nodes(nodes)?),
                shards: Some(parse_shards(shards)?),
                health: Some(parse_health(health)?),
            },
            Extra::default(),
            insecure,
            taken_at,
        ))
    }

    /// Approximate heap size of the snapshot (sum of column capacities and arenas).
    pub fn approx_bytes(&self) -> usize {
        self.indices.heap_bytes()
            + self.nodes.heap_bytes()
            + self.shards.heap_bytes()
            + std::mem::size_of::<Self>()
    }
}

/// `_cluster/health` as ES returns it (only what the summary needs).
#[derive(Deserialize)]
pub(crate) struct RawHealth {
    #[serde(default)]
    cluster_name: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    number_of_nodes: u32,
    #[serde(default)]
    number_of_data_nodes: u32,
    #[serde(default)]
    active_primary_shards: u32,
    #[serde(default)]
    active_shards: u32,
    #[serde(default)]
    active_shards_percent_as_number: f64,
    #[serde(default)]
    unassigned_shards: u32,
    #[serde(default)]
    initializing_shards: u32,
    #[serde(default)]
    relocating_shards: u32,
}

fn invalid(what: &str, e: serde_json::Error) -> EsError {
    EsError::Invalid(format!("{what}: {e}"))
}

pub(crate) fn parse_indices(body: &[u8]) -> Result<IndexTable, EsError> {
    let mut sink = IndexSink::default();
    parse_rows(body, &mut sink).map_err(|e| invalid("_cat/indices", e))?;
    let mut table = sink.table;
    table.finish();
    Ok(table)
}

pub(crate) fn parse_nodes(body: &[u8]) -> Result<NodeTable, EsError> {
    let mut sink = NodeSink::default();
    parse_rows(body, &mut sink).map_err(|e| invalid("_cat/nodes", e))?;
    let mut table = sink.table;
    table.finish();
    Ok(table)
}

pub(crate) fn parse_shards(body: &[u8]) -> Result<RawShards, EsError> {
    let mut sink = ShardSink::default();
    parse_rows(body, &mut sink).map_err(|e| invalid("_cat/shards", e))?;
    Ok(sink.finish())
}

pub(crate) fn parse_health(body: &[u8]) -> Result<RawHealth, EsError> {
    serde_json::from_slice(body).map_err(|e| invalid("_cluster/health", e))
}

/// The parsed sources; `None` is a source the account may not read.
pub(crate) struct Parts {
    pub indices: Option<IndexTable>,
    pub nodes: Option<NodeTable>,
    pub shards: Option<RawShards>,
    pub health: Option<RawHealth>,
}

/// What [`assemble`] needs besides the sources.
#[derive(Default)]
pub(crate) struct Extra {
    /// The refusals to record, in source order.
    pub unavailable: Vec<Unavailable>,
    /// `GET /` when it was asked (every source refused): cluster name and version.
    pub info: Option<EsInfo>,
}

/// Roles that make a node hold data (`d`, `h`, `s`, `w`, `c`, `f` of `_cat/nodes`).
fn holds_data(roles: &str) -> bool {
    roles
        .chars()
        .any(|c| matches!(c, 'd' | 'h' | 's' | 'w' | 'c' | 'f'))
}

/// Joins the parsed pieces: remaps shard ids to the final tables and derives counts. Missing
/// sources are replaced by what the others allow (see the module comment) and noted in `limits`.
pub(crate) fn assemble(
    parts: Parts,
    extra: Extra,
    insecure: bool,
    taken_at: i64,
) -> ClusterSnapshot {
    let Parts {
        indices,
        nodes,
        shards: raw,
        health,
    } = parts;
    let mut limits = Limits {
        unavailable: extra.unavailable,
        ..Limits::default()
    };
    let have_shards = raw.is_some();
    let have_indices = indices.is_some();
    let mut indices = indices.unwrap_or_default();
    let raw = raw.unwrap_or_else(|| RawShards {
        table: ShardTable::default(),
        index_names: Vec::new(),
        node_names: Vec::new(),
    });
    let nodes_refused = nodes.is_none();
    let mut nodes = match nodes {
        Some(n) => n,
        // Names only: the shard list says which nodes hold shards, nothing about their capacity.
        None if have_shards => {
            limits.derived.push("nodes".to_owned());
            NodeTable::from_names(raw.node_names.iter().map(|n| &**n))
        }
        None => NodeTable::default(),
    };
    let mut shards = raw.table;

    // Parser-local ids -> ids in the final tables, by name.
    let index_ids: FxHashMap<&str, u32> = (0..indices.len())
        .map(|i| (indices.names.get(i), i as u32))
        .collect();
    let index_map: Vec<u32> = raw
        .index_names
        .iter()
        .map(|n| index_ids.get(&**n).copied().unwrap_or(NONE_ID))
        .collect();
    let mut node_ids: FxHashMap<&str, u32> = FxHashMap::default();
    for i in 0..nodes.len() {
        node_ids.entry(nodes.names.get(i)).or_insert(i as u32);
    }
    let node_map: Vec<u32> = raw
        .node_names
        .iter()
        .map(|n| node_ids.get(&**n).copied().unwrap_or(NONE_ID))
        .collect();

    for (_, node) in &mut shards.relocating_to {
        *node = node_map.get(*node as usize).copied().unwrap_or(NONE_ID);
    }

    let mut counts = ShardCounts::default();
    let mut active_primaries = 0u32;
    let mut index_states = vec![0u8; indices.len()];
    let mut per_node = vec![0u32; nodes.len()];
    let mut per_node_primary = vec![0u32; nodes.len()];
    for i in 0..shards.len() {
        let index = shards.index[i];
        let index = index_map.get(index as usize).copied().unwrap_or(NONE_ID);
        shards.index[i] = index;
        let node = shards.node[i];
        if node != NONE_ID {
            shards.node[i] = node_map.get(node as usize).copied().unwrap_or(NONE_ID);
        }
        let state = shards.state(i);
        // A shard of an index the account cannot list (`_cat/shards` is not filtered by index
        // privileges everywhere) is not part of its view: it is left out of the counts, and the
        // difference to the cluster's own totals sets the scope below.
        if index == NONE_ID && have_indices {
            continue;
        }
        counts.total += 1;
        let primary = shards.is_primary(i);
        if let Some(c) = per_node.get_mut(shards.node[i] as usize) {
            *c += 1;
            per_node_primary[shards.node[i] as usize] += u32::from(primary);
        }
        counts.primaries += u32::from(primary);
        match state {
            ShardState::Started => counts.started += 1,
            ShardState::Initializing => counts.initializing += 1,
            ShardState::Relocating => counts.relocating += 1,
            ShardState::Unassigned => counts.unassigned += 1,
            ShardState::Unknown => {}
        }
        if primary && matches!(state, ShardState::Started | ShardState::Relocating) {
            active_primaries += 1;
        }
        if let Some(bits) = index_states.get_mut(index as usize) {
            *bits |= state_bit(state);
        }
        if let Some(c) = indices.shard_count.get_mut(index as usize) {
            *c += 1;
            if state == ShardState::Unassigned {
                indices.unassigned_count[index as usize] += 1;
            }
        }
    }
    shards.counts = counts;
    shards.index_states = index_states;
    nodes.set_shard_counts(per_node, per_node_primary);

    let mut es_version = nodes
        .master_index()
        .or(if nodes.is_empty() { None } else { Some(0) })
        .map(|i| nodes.versions.get(i).to_owned())
        .unwrap_or_default();
    let mut cluster_name = String::new();
    if let Some(info) = &extra.info {
        cluster_name.clone_from(&info.cluster_name);
        if es_version.is_empty() {
            es_version.clone_from(&info.version.number);
        }
    }

    let health = match health {
        Some(h) => {
            cluster_name = h.cluster_name.clone();
            // Counts of the whole cluster against what the account sees: fewer visible shards
            // mean the account sees only part of it.
            let cluster_shards = h
                .active_shards
                .saturating_add(h.initializing_shards)
                .saturating_add(h.unassigned_shards);
            if have_shards && counts.total < cluster_shards {
                limits.scope = Some(SCOPE_VISIBLE.to_owned());
            }
            HealthSummary {
                status: h.status,
                number_of_nodes: h.number_of_nodes,
                number_of_data_nodes: h.number_of_data_nodes,
                active_primary_shards: h.active_primary_shards,
                active_shards: h.active_shards,
                active_shards_percent: h.active_shards_percent_as_number,
                unassigned_shards: h.unassigned_shards,
                initializing_shards: h.initializing_shards,
                relocating_shards: h.relocating_shards,
            }
        }
        None => {
            limits.derived.push("health".to_owned());
            limits.scope = Some(SCOPE_VISIBLE.to_owned());
            let worst = indices
                .health
                .iter()
                .filter_map(|&code| Health::from_code(code))
                .max();
            let status = match worst {
                Some(h) => h.as_str().to_owned(),
                None if indices.is_empty() && !have_shards => "unknown".to_owned(),
                None if counts.unassigned > 0 => "yellow".to_owned(),
                None => "green".to_owned(),
            };
            let data_nodes = if nodes_refused {
                nodes.len()
            } else {
                (0..nodes.len())
                    .filter(|&i| holds_data(nodes.roles.get(i)))
                    .count()
            };
            let active = counts.started + counts.relocating;
            HealthSummary {
                status,
                number_of_nodes: u32::try_from(nodes.len()).unwrap_or(u32::MAX),
                number_of_data_nodes: u32::try_from(data_nodes).unwrap_or(u32::MAX),
                active_primary_shards: active_primaries,
                active_shards: active,
                active_shards_percent: if counts.total == 0 {
                    100.0
                } else {
                    f64::from(active) * 100.0 / f64::from(counts.total)
                },
                unassigned_shards: counts.unassigned,
                initializing_shards: counts.initializing,
                relocating_shards: counts.relocating,
            }
        }
    };

    // The free-text search strings: built here, on the blocking pool, so that no filter request
    // pays for them.
    let _ = (indices.search_text(), nodes.search_text());
    ClusterSnapshot {
        version: 0,
        taken_at,
        es_version,
        cluster_name,
        insecure,
        health,
        indices,
        nodes,
        shards,
        limits,
    }
}

/// What a source fetch produced: the parsed data, or a refusal for the account.
type Fetched<T> = Result<Option<T>, EsError>;

/// Sorts a fetch into data (`Some`), a recorded refusal (`None`), or a failure that stops the
/// refresh.
fn settle<T>(
    source: Source,
    result: Result<T, EsError>,
    unavailable: &mut Vec<Unavailable>,
) -> Fetched<T> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(e) => match refusal_of(source, &e) {
            Some(r) => {
                unavailable.push(r);
                Ok(None)
            }
            None => Err(e),
        },
    }
}

/// Fetches the four endpoints concurrently and builds a snapshot (version 0; the cache assigns
/// the real one). Decoding and parsing run on the blocking pool.
///
/// A source refused with 401/403 is left out and noted in `limits`. When all four are refused the
/// account is tested with `GET /` and `GET /_security/_authenticate`: if either works, the
/// account is valid and the app runs with nothing to show; if neither does, the refusal is
/// returned as before (wrong credentials).
pub async fn fetch_snapshot(
    client: &EsClient,
    auth: &BasicAuth,
) -> Result<ClusterSnapshot, EsError> {
    fetch_snapshot_tracked(client, auth, &BuildProgress::default()).await
}

/// How long the optional extras (node attributes, processor counts) may keep a build waiting
/// after the four required sources are in. Without them the snapshot is still complete for every
/// screen; the next refresh picks them up.
const OPTIONAL_GRACE: Duration = Duration::from_secs(2);

/// Runs `required` to its end, polling `optional` alongside; if `optional` is still running by
/// then it gets at most `grace` more and is dropped after that (`None`).
async fn required_then_optional<R, O>(
    required: impl Future<Output = R>,
    optional: impl Future<Output = O>,
    grace: Duration,
) -> (R, Option<O>) {
    let mut required = Box::pin(required);
    let mut optional = Box::pin(optional);
    let mut got: Option<O> = None;
    let done = loop {
        // `biased`: the required sources are polled first, so their requests queue for the
        // cluster's in-flight slots ahead of the optional ones.
        tokio::select! {
            biased;
            r = &mut required => break r,
            o = &mut optional, if got.is_none() => got = Some(o),
        }
    };
    if got.is_none() {
        got = tokio::time::timeout(grace, optional).await.ok();
    }
    (done, got)
}

/// [`fetch_snapshot`] that reports what it is doing to `progress` (sources answered, stage).
pub async fn fetch_snapshot_tracked(
    client: &EsClient,
    auth: &BasicAuth,
    progress: &BuildProgress,
) -> Result<ClusterSnapshot, EsError> {
    let taken_at = now_ms();
    let phase = ap_debug::on().then(std::time::Instant::now);
    // The four sources are independent and run at once (the biggest, the shards, is started
    // first so it is never queued behind a smaller one when the cluster's request cap is low).
    // `refresh_cores` has no result: it only fills the cache that `assemble` reads below.
    let ((shards, indices, nodes, health), optional) = required_then_optional(
        async {
            tokio::join!(
                fetch_parse(
                    client,
                    auth,
                    progress,
                    "shards",
                    SHARDS_PATH,
                    parse_shards,
                    |raw: &RawShards| raw.table.len()
                ),
                fetch_parse(
                    client,
                    auth,
                    progress,
                    "indices",
                    INDICES_PATH,
                    parse_indices,
                    IndexTable::len
                ),
                fetch_parse(
                    client,
                    auth,
                    progress,
                    "nodes",
                    NODES_PATH,
                    parse_nodes,
                    NodeTable::len
                ),
                fetch_parse(
                    client,
                    auth,
                    progress,
                    "health",
                    HEALTH_PATH,
                    parse_health,
                    |_: &RawHealth| 1
                ),
            )
        },
        async { tokio::join!(refresh_cores(client, auth), fetch_attrs(client, auth)) },
        OPTIONAL_GRACE,
    )
    .await;
    if optional.is_none() {
        tracing::debug!("optional snapshot sources dropped after the grace period");
    }
    let attrs = optional.and_then(|((), attrs)| attrs);
    let mut unavailable = Vec::new();
    // Source order, so the record reads the same on every refresh.
    let first_refusal = [
        indices.as_ref().err(),
        shards.as_ref().err(),
        nodes.as_ref().err(),
        health.as_ref().err(),
    ]
    .into_iter()
    .flatten()
    .find(|e| matches!(e, EsError::Unauthorized(_) | EsError::Forbidden(_)))
    .cloned();
    let indices = settle(Source::Indices, indices, &mut unavailable);
    let shards = settle(Source::Shards, shards, &mut unavailable);
    let nodes = settle(Source::Nodes, nodes, &mut unavailable);
    let health = settle(Source::Health, health, &mut unavailable);
    // A failure that is not a refusal (outage, 5xx, junk) fails the refresh; the first one wins.
    let (indices, shards, nodes, health) = match (indices, shards, nodes, health) {
        (Ok(i), Ok(s), Ok(n), Ok(h)) => (i, s, n, h),
        (i, s, n, h) => {
            let error = [i.err(), s.err(), n.err(), h.err()]
                .into_iter()
                .flatten()
                .next();
            return Err(error.unwrap_or_else(|| EsError::Invalid("refresh failed".to_owned())));
        }
    };

    let mut info = None;
    if indices.is_none() && shards.is_none() && nodes.is_none() && health.is_none() {
        // Nothing was readable: wrong credentials look the same as an account without rights.
        match probe_account(client, auth).await {
            Probe::Valid(i) => info = i,
            Probe::Rejected => {
                return Err(
                    first_refusal.unwrap_or_else(|| EsError::Invalid("refresh failed".to_owned()))
                );
            }
            Probe::Failed(e) => return Err(e),
        }
    }

    if let Some(phase) = phase {
        ap_debug::emit(ap_debug::Level::Debug, "snapshot", "fetched", |f| {
            f.ms("ms", phase.elapsed())
                .u("unavailable_sources", unavailable.len() as u64)
                .b("account_probe", info.is_some() || unavailable.len() == 4)
                .b("nodeattrs_available", attrs.is_some());
        });
    }
    let insecure = client.insecure();
    // A few hundred map lookups at most: cheap enough to do inline.
    let mut nodes = nodes;
    if let Some(nodes) = nodes.as_mut() {
        let cores = client.core_cache().get();
        nodes.set_cores(|name| cores.get(name).copied());
        client
            .core_cache()
            .note_missing(nodes.names_without_cores().next().is_some());
        if let Some(rows) = &attrs {
            let built = attrs_of(nodes, rows);
            nodes.attrs = built;
        }
    }
    progress.assembling();
    let assemble_started = ap_debug::on().then(std::time::Instant::now);
    let snapshot = tokio::task::spawn_blocking(move || {
        assemble(
            Parts {
                indices,
                nodes,
                shards,
                health,
            },
            Extra { unavailable, info },
            insecure,
            taken_at,
        )
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "snapshot assemble task failed");
        EsError::Invalid("internal assemble task failed".to_owned())
    })?;
    if let Some(started) = assemble_started {
        ap_debug::emit(ap_debug::Level::Debug, "snapshot", "assembled", |f| {
            f.ms("ms", started.elapsed())
                .u("indices", snapshot.indices.len() as u64)
                .u("shards", snapshot.shards.len() as u64)
                .u("nodes", snapshot.nodes.len() as u64)
                .u(
                    "limits_unavailable",
                    snapshot.limits.unavailable.len() as u64,
                )
                .u("limits_derived", snapshot.limits.derived.len() as u64)
                .str("es_version", &snapshot.es_version);
        });
        ap_debug::note("indices", snapshot.indices.len() as u64);
    }
    Ok(snapshot)
}

/// The verdict of [`probe_account`].
enum Probe {
    /// The account is accepted; `GET /` answered with this when it was allowed.
    Valid(Option<EsInfo>),
    /// Both checks refused the account: the credentials are wrong (or the account has no rights
    /// at all).
    Rejected,
    /// A check failed in another way (outage, 5xx): the refresh fails with that error.
    Failed(EsError),
}

/// Tests the account with `GET /` and, failing that, `GET /_security/_authenticate`: an account
/// that may read nothing else is still valid when either answers.
async fn probe_account(client: &EsClient, auth: &BasicAuth) -> Probe {
    match client.info(auth).await {
        Ok(info) => return Probe::Valid(Some(info)),
        Err(e) if e.allows_stale() => return Probe::Failed(e),
        // A refusal, or an answer that is no verdict: the other check decides.
        Err(_) => {}
    }
    match client.get_bytes(auth, "/_security/_authenticate").await {
        Ok(_) => Probe::Valid(None),
        Err(e) if e.allows_stale() => Probe::Failed(e),
        // Refused too, or no `_security` API (ReadonlyREST): not an account that works.
        Err(_) => Probe::Rejected,
    }
}

/// Fetches the processor counts when the cache says they are due. Never fails: an answer that
/// cannot be had (no permission, an old or odd ES) leaves the counts as they were.
async fn refresh_cores(client: &EsClient, auth: &BasicAuth) {
    let cache = client.core_cache();
    if !cache.due() {
        return;
    }
    let started = ap_debug::on().then(std::time::Instant::now);
    let answer = match client.get_raw(auth, CORES_PATH).await {
        Ok(raw) => {
            let max = client.max_body_bytes();
            tokio::task::spawn_blocking(move || {
                raw.decode(max)
                    .ok()
                    .and_then(|body| parse_cores(&body).ok())
            })
            .await
            .ok()
            .flatten()
        }
        Err(e) => {
            tracing::debug!(error = %e, "cannot fetch the node processor counts");
            source_failed("cores", CORES_PATH, &e, started);
            None
        }
    };
    cache.store(answer);
}

/// One row of `_cat/nodeattrs`: node name, attribute, value.
type AttrRow = (String, String, String);

#[derive(Deserialize)]
struct RawAttr {
    node: Option<String>,
    attr: Option<String>,
    value: Option<String>,
}

pub(crate) fn parse_attrs(body: &[u8]) -> Result<Vec<AttrRow>, EsError> {
    let raw: Vec<RawAttr> =
        serde_json::from_slice(body).map_err(|e| invalid("_cat/nodeattrs", e))?;
    Ok(raw
        .into_iter()
        .filter_map(|r| Some((r.node?, r.attr?, r.value.unwrap_or_default())))
        .collect())
}

/// Attributes of the nodes of `nodes` (matched by name) from the rows of `_cat/nodeattrs`.
pub(crate) fn attrs_of(nodes: &NodeTable, rows: &[AttrRow]) -> NodeAttrs {
    let mut ix: FxHashMap<&str, usize> = FxHashMap::default();
    for i in 0..nodes.len() {
        ix.entry(nodes.names.get(i)).or_insert(i);
    }
    NodeAttrs::build(
        nodes.len(),
        rows.iter()
            .map(|(n, a, v)| (ix.get(n.as_str()).copied(), a.as_str(), v.as_str())),
    )
}

/// Fetches the node attributes. Never fails: a refusal (403 for a restricted account), an old
/// node without the API (404), or any other failure means "no attributes".
async fn fetch_attrs(client: &EsClient, auth: &BasicAuth) -> Option<Vec<AttrRow>> {
    match fetch_parse(
        client,
        auth,
        &BuildProgress::default(),
        "attrs",
        NODE_ATTRS_PATH,
        parse_attrs,
        Vec::<AttrRow>::len,
    )
    .await
    {
        Ok(rows) => Some(rows),
        Err(e) => {
            tracing::debug!(error = %e, "cannot fetch the node attributes");
            None
        }
    }
}

/// Notes a source that could not be read (debug mode only; the caller decides what the failure
/// means). A refusal (401, 403) and the optional sources (`cores`, `attrs`) are tolerated.
fn source_failed(
    source: &'static str,
    path: &str,
    error: &EsError,
    started: Option<std::time::Instant>,
) {
    ap_debug::emit(ap_debug::Level::Debug, "snapshot", "source", |f| {
        let status = error.failure().map_or(0, |e| u64::from(e.status));
        f.str("source", source)
            .str("path", &ap_debug::redact::path_template(path))
            .b("ok", false)
            .u("status", status)
            .b(
                "optional",
                matches!(source, "cores" | "attrs") || matches!(status, 401 | 403),
            );
        if let Some(category) = crate::debug::error_category(error) {
            f.str("error", category);
        }
        if let Some(started) = started {
            f.ms("ms", started.elapsed());
        }
    });
}

/// Fetches and parses one source, then tells `progress` that it answered (also when it failed).
async fn fetch_parse<T: Send + 'static>(
    client: &EsClient,
    auth: &BasicAuth,
    progress: &BuildProgress,
    source: &'static str,
    path: &'static str,
    parse: fn(&[u8]) -> Result<T, EsError>,
    rows: fn(&T) -> usize,
) -> Result<T, EsError> {
    let result = fetch_parse_timed(client, auth, source, path, parse, rows).await;
    progress.source_done(source);
    result
}

async fn fetch_parse_timed<T: Send + 'static>(
    client: &EsClient,
    auth: &BasicAuth,
    source: &'static str,
    path: &'static str,
    parse: fn(&[u8]) -> Result<T, EsError>,
    rows: fn(&T) -> usize,
) -> Result<T, EsError> {
    let started = ap_debug::on().then(std::time::Instant::now);
    let raw = match client.get_raw(auth, path).await {
        Ok(raw) => raw,
        Err(e) => {
            if started.is_some() {
                source_failed(source, path, &e, started);
            }
            return Err(e);
        }
    };
    let fetch_ms = started.map(|s| s.elapsed());
    let wire_bytes = raw.bytes.len();
    let max = client.max_body_bytes();
    let timed = started.is_some();
    let parsed = tokio::task::spawn_blocking(move || {
        let began = timed.then(std::time::Instant::now);
        let body = raw.decode(max)?;
        let decoded = body.len();
        let value = parse(&body)?;
        Ok::<_, EsError>((value, decoded, began.map(|b| b.elapsed())))
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "snapshot parse task failed");
        EsError::Invalid("internal parse task failed".to_owned())
    })?;
    match parsed {
        Ok((value, decoded, parse_time)) => {
            if let (Some(fetch), Some(parse_time)) = (fetch_ms, parse_time) {
                ap_debug::emit(ap_debug::Level::Debug, "snapshot", "source", |f| {
                    f.str("source", source)
                        .str("path", &ap_debug::redact::path_template(path))
                        .b("ok", true)
                        .ms("fetch_ms", fetch)
                        .ms("parse_ms", parse_time)
                        .u("rows", rows(&value) as u64)
                        .u("wire_bytes", wire_bytes as u64)
                        .u("body_bytes", decoded as u64);
                });
            }
            Ok(value)
        }
        Err(e) => {
            if started.is_some() {
                source_failed(source, path, &e, started);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
pub(crate) mod testdata {
    use super::*;

    pub const INDICES: &str = r#"[
      {"index":"logs-b","uuid":"u2","health":"yellow","status":"open","pri":"2","rep":"1","docs.count":"500","store.size":"2000","pri.store.size":"1000","creation.date":"1700000000000"},
      {"index":"Logs-A","uuid":"u1","health":"green","status":"open","pri":"1","rep":"1","docs.count":"1000","store.size":"4000","pri.store.size":"2000","creation.date":"1710000000000"},
      {"index":"closed-1","uuid":"u3","health":null,"status":"close","pri":"1","rep":"1","docs.count":null,"store.size":null,"pri.store.size":null,"creation.date":"1690000000000"},
      {"index":"red-1","uuid":"u4","health":"red","status":"open","pri":"3","rep":"0","docs.count":"0","store.size":"0","pri.store.size":"0","creation.date":"-"},
      {"index":"logs-c","uuid":"-","health":"green","status":"open","pri":"1","rep":"1","docs.count":"500","store.size":"2000","pri.store.size":"1000","creation.date":"1700000000000"}
    ]"#;

    pub const SHARDS: &str = r#"[
      {"index":"logs-b","shard":"0","prirep":"p","state":"STARTED","docs":"250","store":"1000","node":"n1","unassigned.reason":null},
      {"index":"logs-b","shard":"0","prirep":"r","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"NODE_LEFT"},
      {"index":"Logs-A","shard":"0","prirep":"p","state":"STARTED","docs":"1000","store":"2000","node":"n2","unassigned.reason":null},
      {"index":"Logs-A","shard":"0","prirep":"r","state":"RELOCATING","docs":"1000","store":"2000","node":"n1 -> 10.0.0.2 abc n2","unassigned.reason":null},
      {"index":"red-1","shard":"1","prirep":"p","state":"INITIALIZING","docs":"-","store":"-","node":"n2","unassigned.reason":""},
      {"index":"red-1","shard":"2","prirep":"p","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"ALLOCATION_FAILED"},
      {"index":"gone","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"1","node":"ghost","unassigned.reason":null}
    ]"#;

    pub const NODES: &str = r#"[
      {"name":"N2","ip":"10.0.0.10","node.role":"dim","master":"-","heap.percent":"40","ram.percent":"90","cpu":"5","load_1m":"0.50","disk.used_percent":"20.5","version":"8.15.0","heap.max":"8589934592","heap.current":"3435973837","ram.max":"34359738368","ram.current":"30923764531","disk.total":"1000000000000","disk.used":"205000000000","uptime":"259200000"},
      {"name":"n1","ip":"10.0.0.2","node.role":"dim","master":"*","heap.percent":"60","ram.percent":"-","cpu":null,"load_1m":"1.25","disk.used_percent":"70.00","version":"8.15.1","heap.max":"1073741824","heap.current":"-","ram.max":null,"disk.total":"500","uptime":"3.5h"},
      {"name":"n3","ip":"10.0.0.3","node.role":"-","master":"-","heap.percent":null,"ram.percent":"10","cpu":"7","load_1m":null,"disk.used_percent":null,"version":"8.9.0"}
    ]"#;

    pub const HEALTH: &str = r#"{"cluster_name":"test","status":"red","timed_out":false,"number_of_nodes":3,"number_of_data_nodes":2,"active_primary_shards":3,"active_shards":3,"relocating_shards":1,"initializing_shards":1,"unassigned_shards":2,"active_shards_percent_as_number":42.5}"#;

    pub fn snapshot() -> ClusterSnapshot {
        ClusterSnapshot::from_bodies(
            INDICES.as_bytes(),
            SHARDS.as_bytes(),
            NODES.as_bytes(),
            HEALTH.as_bytes(),
            true,
            1_000,
        )
        .expect("test snapshot")
    }
}

#[cfg(test)]
mod tests {
    use super::testdata::*;
    use super::*;
    use crate::tables::{HEALTH_NONE, NULL_U64};

    #[tokio::test(start_paused = true)]
    async fn optional_sources_wait_only_for_the_grace_period() {
        let sleep = |ms| tokio::time::sleep(Duration::from_millis(ms));
        let grace = Duration::from_secs(2);
        let t0 = tokio::time::Instant::now();
        // optional finishes before the required ones: its result is kept, no extra wait
        let (r, o) = required_then_optional(
            async {
                sleep(500).await;
                1
            },
            async {
                sleep(100).await;
                2
            },
            grace,
        )
        .await;
        assert_eq!((r, o), (1, Some(2)));
        assert_eq!(t0.elapsed(), Duration::from_millis(500));
        // optional finishes inside the grace: waited for it
        let t1 = tokio::time::Instant::now();
        let (_, o) = required_then_optional(
            sleep(100),
            async {
                sleep(1500).await;
                7
            },
            grace,
        )
        .await;
        assert_eq!(o, Some(7));
        assert_eq!(t1.elapsed(), Duration::from_millis(1500));
        // optional is far too slow: dropped after the grace, the build is not held up longer
        let t2 = tokio::time::Instant::now();
        let (r, o) = required_then_optional(
            async {
                sleep(300).await;
                "done"
            },
            async {
                sleep(60_000).await;
                0
            },
            grace,
        )
        .await;
        assert_eq!((r, o), ("done", None));
        assert_eq!(t2.elapsed(), Duration::from_millis(2300));
    }

    #[test]
    fn parses_indices_including_missing_values() {
        let s = snapshot();
        let t = &s.indices;
        assert_eq!(t.len(), 5);
        assert_eq!(t.closed_count, 1);
        assert_eq!((t.pri_store_total, t.store_total), (4000, 8000));
        assert_eq!(t.name(1), "Logs-A");
        assert_eq!(t.names_lc.get(1), "logs-a");
        assert_eq!(t.uuids.get(4), "");
        // closed index: no health, docs or sizes
        assert_eq!(t.health[2], HEALTH_NONE);
        assert!(t.closed[2]);
        assert_eq!(t.docs[2], NULL_U64);
        assert_eq!(t.store_of(2), None);
        // "-" creation date
        assert_eq!(t.created_of(3), None);
        assert_eq!(t.created_of(0), Some(1_700_000_000_000));
        let row = t.row(2);
        assert_eq!(
            (row.health, row.status.as_str(), row.docs),
            (None, "close", None)
        );
        assert_eq!(t.row(0).health.as_deref(), Some("yellow"));
    }

    #[test]
    fn counts_shard_copies_per_node() {
        let s = snapshot();
        let t = &s.nodes;
        // n1: the started primary of logs-b and the relocating replica of Logs-A (listed on its source);
        // "n2" is not "N2", so those shards belong to no known node; "gone" is on an unknown node.
        let by = |name: &str| (0..t.len()).find(|&i| t.name(i) == name).map(|i| t.row(i));
        let n1 = by("n1").unwrap();
        assert_eq!((n1.shards, n1.shards_primary), (2, 1));
        let n3 = by("n3").unwrap();
        assert_eq!((n3.shards, n3.shards_primary), (0, 0));
        let total: u32 = (0..t.len()).map(|i| t.row(i).shards).sum();
        assert!(total <= s.shards.counts.total - s.shards.counts.unassigned);
    }

    #[test]
    fn parses_nodes() {
        let s = snapshot();
        let t = &s.nodes;
        assert_eq!(t.len(), 3);
        assert_eq!(t.master_index(), Some(1));
        assert_eq!(s.es_version, "8.15.1");
        let r = t.row(1);
        assert_eq!(r.ram_pct, None);
        assert_eq!(r.cpu_pct, None);
        assert_eq!(r.heap_pct, Some(60.0));
        assert!(r.master);
        assert_eq!(t.row(2).roles, "-");
        assert_eq!(t.row(2).heap_pct, None);
        assert_eq!(t.row(0).disk_pct, Some(20.5));
    }

    #[test]
    fn parses_shards_and_counts() {
        let s = snapshot();
        let sh = &s.shards;
        assert_eq!(sh.len(), 7);
        let c = sh.counts;
        assert_eq!(
            (
                c.total,
                c.primaries,
                c.started,
                c.initializing,
                c.relocating,
                c.unassigned
            ),
            // the shard of the index `gone` is not in the index table: not counted
            (6, 4, 2, 1, 1, 2)
        );
        // per-index counts (logs-b is row 0, Logs-A row 1, red-1 row 3)
        assert_eq!(s.indices.shard_count[0], 2);
        assert_eq!(s.indices.unassigned_count[0], 1);
        assert_eq!(s.indices.shard_count[3], 2);
        assert_eq!(s.indices.shard_count[2], 0);
        // relocating shard stays on its source node; unknown node and index map to NONE_ID
        assert_eq!(sh.node[3], 1);
        assert_eq!(sh.index[3], 1);
        assert_eq!(sh.node[6], NONE_ID);
        assert_eq!(sh.index[6], NONE_ID);
        assert_eq!(sh.node[1], NONE_ID);
        assert_eq!(sh.state(1), ShardState::Unassigned);
        assert!(!sh.is_primary(1));
        assert_eq!(sh.reason_of(1), Some("NODE_LEFT"));
        assert_eq!(sh.reason_of(0), None);
        assert_eq!(sh.reason_of(4), None);
        assert_eq!(sh.reason_of(5), Some("ALLOCATION_FAILED"));
        assert_eq!(sh.docs[4], NULL_U64);
        assert_eq!(sh.docs[2], 1000);
    }

    #[test]
    fn parses_node_capacities_and_missing_values() {
        let s = snapshot();
        let t = &s.nodes;
        // N2 (row 0): everything reported
        let r = t.row(0);
        assert_eq!(r.heap_max_bytes, Some(8_589_934_592));
        assert_eq!(r.heap_used_bytes, Some(3_435_973_837));
        assert_eq!(r.ram_max_bytes, Some(34_359_738_368));
        assert_eq!(r.ram_used_bytes, Some(30_923_764_531));
        assert_eq!(r.disk_total_bytes, Some(1_000_000_000_000));
        assert_eq!(r.disk_used_bytes, Some(205_000_000_000));
        // n1 (row 1): "-", null and absent keys are null, not zero
        let r = t.row(1);
        assert_eq!(r.heap_max_bytes, Some(1_073_741_824));
        assert_eq!(r.heap_used_bytes, None);
        assert_eq!(r.ram_max_bytes, None);
        assert_eq!(r.ram_used_bytes, None);
        assert_eq!(r.disk_total_bytes, Some(500));
        assert_eq!(r.disk_used_bytes, None);
        // n3 (row 2): no capacity keys at all
        let r = t.row(2);
        assert_eq!(
            (r.heap_max_bytes, r.ram_max_bytes, r.disk_total_bytes),
            (None, None, None)
        );
        // uptime: plain milliseconds (`time=ms`), the `_cat` form with a unit, and absent
        assert_eq!(t.row(0).uptime_ms, Some(259_200_000));
        assert_eq!(t.row(1).uptime_ms, Some(12_600_000));
        assert_eq!(t.row(2).uptime_ms, None);
        // the processor count is not part of _cat/nodes: unknown until set
        assert!((0..3).all(|i| t.row(i).cpu_count.is_none()));
    }

    #[test]
    fn parses_node_attributes_and_skips_junk_rows() {
        let body = br#"[
          {"node":"n1","attr":"zone","value":"dc1"},
          {"node":"n1","attr":"ml.machine_memory","value":"123"},
          {"node":"n3","attr":"zone","value":null},
          {"node":"gone","attr":"zone","value":"dc9"},
          {"attr":"zone","value":"x"}
        ]"#;
        let rows = parse_attrs(body).expect("parse");
        assert_eq!(rows.len(), 4);
        assert!(parse_attrs(b"not json").is_err());
        let mut s = snapshot();
        assert!(s.nodes.attrs.is_empty());
        s.nodes.attrs = attrs_of(&s.nodes, &rows);
        let n1 = s.nodes.row(1);
        assert_eq!(n1.zone.as_deref(), Some("dc1"));
        assert_eq!(n1.attrs.len(), 2);
        assert_eq!(n1.attrs[0].name, "ml.machine_memory");
        assert_eq!(s.nodes.row(2).zone.as_deref(), Some(""));
        assert_eq!(s.nodes.row(0).zone, None);
    }

    #[test]
    fn maps_processor_counts_by_node_name() {
        let mut s = snapshot();
        let known: std::collections::HashMap<&str, u32> = [("N2", 4), ("n1", 16)].into();
        s.nodes.set_cores(|name| known.get(name).copied());
        assert_eq!(s.nodes.row(0).cpu_count, Some(4));
        assert_eq!(s.nodes.row(1).cpu_count, Some(16));
        assert_eq!(s.nodes.row(2).cpu_count, None);
        assert_eq!(s.nodes.names_without_cores().collect::<Vec<_>>(), ["n3"]);
        // a count that does not fit is capped, zero means unknown
        s.nodes.set_cores(|name| match name {
            "N2" => Some(1_000_000),
            "n1" => Some(0),
            _ => None,
        });
        assert_eq!(s.nodes.row(0).cpu_count, Some(65_535));
        assert_eq!(s.nodes.row(1).cpu_count, None);
    }

    #[test]
    fn health_and_meta() {
        let s = snapshot();
        assert_eq!(s.cluster_name, "test");
        assert_eq!(s.health.status, "red");
        assert_eq!(s.health.active_shards_percent, 42.5);
        assert!(s.insecure);
        assert_eq!(s.taken_at, 1_000);
        assert!(s.approx_bytes() > 0);
    }

    #[test]
    fn empty_cluster_is_fine() {
        let s =
            ClusterSnapshot::from_bodies(b"[]", b"[]", b"[]", br#"{"status":"green"}"#, false, 1)
                .expect("empty");
        assert_eq!(s.indices.len(), 0);
        assert_eq!(s.es_version, "");
        assert_eq!(s.shards.counts, ShardCounts::default());
    }

    #[test]
    fn garbage_is_invalid_not_a_panic() {
        let r = ClusterSnapshot::from_bodies(b"{", b"[]", b"[]", b"{}", false, 1);
        assert!(matches!(r, Err(EsError::Invalid(_))));
    }

    // ---- hostile or broken ES answers: errors are fine, panics are not ----

    /// Deterministic mutations of a valid body: every truncation point, single byte flips and
    /// replacements, and a few structural edits.
    fn mutations(valid: &str) -> Vec<Vec<u8>> {
        let bytes = valid.as_bytes();
        let mut out: Vec<Vec<u8>> = Vec::new();
        for cut in 0..bytes.len() {
            out.push(bytes[..cut].to_vec());
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..600 {
            let mut m = bytes.to_vec();
            for _ in 0..=(next() % 3) {
                let at = (next() as usize) % m.len();
                m[at] = match next() % 6 {
                    0 => b'"',
                    1 => b'[',
                    2 => b'}',
                    3 => 0xff,
                    4 => b'9',
                    _ => (next() & 0xff) as u8,
                };
            }
            out.push(m);
        }
        out.push(Vec::new());
        out.push(b"null".to_vec());
        out.push(b"{}".to_vec());
        out.push(b"[1,2,3]".to_vec());
        out.push(b"[null]".to_vec());
        out.push(b"[[]]".to_vec());
        out.push(b"\"just a string\"".to_vec());
        out.push("[".repeat(100_000).into_bytes()); // deeper than serde_json's recursion limit
        out.push(format!("[{}]", "{},".repeat(10_000)).into_bytes());
        out
    }

    #[test]
    fn broken_answers_never_panic() {
        for (i, valid) in [INDICES, SHARDS, NODES, HEALTH].into_iter().enumerate() {
            for body in mutations(valid) {
                let mut bodies: [&[u8]; 4] = [
                    INDICES.as_bytes(),
                    SHARDS.as_bytes(),
                    NODES.as_bytes(),
                    HEALTH.as_bytes(),
                ];
                bodies[i] = &body;
                let _ = ClusterSnapshot::from_bodies(
                    bodies[0], bodies[1], bodies[2], bodies[3], false, 1,
                );
            }
        }
    }

    #[test]
    fn absurd_but_valid_values_are_handled() {
        let indices = r#"[
          {"index":"a","uuid":"u","health":"green","status":"open","pri":"99999999999999999999","rep":"-5","docs.count":"1e30","store.size":"18446744073709551616","pri.store.size":"NaN","creation.date":"-9223372036854775809"},
          {"index":"a","uuid":"u","health":"purple","status":"banana","pri":"1","rep":"1","docs.count":"1","store.size":"1","pri.store.size":"1","creation.date":"1"},
          {"index":"","uuid":"","health":"","status":"","pri":"","rep":"","docs.count":"","store.size":"","pri.store.size":"","creation.date":""}
        ]"#;
        let shards = r#"[
          {"index":"a","shard":"-1","prirep":"x","state":"WEIRD","docs":"99999999999999999999","store":"-1","node":" -> ","unassigned.reason":"\u0000"},
          {"index":"a","shard":"4294967296","prirep":"p","state":"STARTED","docs":"1","store":"1","node":"n1 -> -> -> n2","unassigned.reason":null},
          {"index":"nonexistent","shard":"0","prirep":"r","state":"RELOCATING","docs":"1","store":"1","node":"a -> b","unassigned.reason":null}
        ]"#;
        let s = ClusterSnapshot::from_bodies(
            indices.as_bytes(),
            shards.as_bytes(),
            NODES.as_bytes(),
            HEALTH.as_bytes(),
            false,
            1,
        );
        // Either outcome is acceptable; reading the result must not panic either.
        if let Ok(s) = s {
            let _ = crate::summary(&s, 1000);
            let _ = crate::indices_window(&s, &Default::default());
            let _ = crate::grid(&s, &Default::default());
            let _ = crate::shards_of(&s, "a");
            let _ = crate::diff::diff(&s, &s, 500);
        }
    }

    // ---- partial snapshots: sources the account may not read ----

    fn refused(source: &str) -> Unavailable {
        Unavailable {
            source: source.to_owned(),
            path: format!("/{source}"),
            status: 403,
            message: "security_exception: refused".to_owned(),
        }
    }

    /// The test data with the sources flagged in `skip` (indices, shards, nodes, health) left out.
    fn partial(skip: [bool; 4]) -> ClusterSnapshot {
        let keep = |i: usize| !skip[i];
        let ids = ["indices", "shards", "nodes", "health"];
        assemble(
            Parts {
                indices: keep(0).then(|| parse_indices(INDICES.as_bytes()).unwrap()),
                shards: keep(1).then(|| parse_shards(SHARDS.as_bytes()).unwrap()),
                nodes: keep(2).then(|| parse_nodes(NODES.as_bytes()).unwrap()),
                health: keep(3).then(|| parse_health(HEALTH.as_bytes()).unwrap()),
            },
            Extra {
                unavailable: (0..4)
                    .filter(|&i| skip[i])
                    .map(|i| refused(ids[i]))
                    .collect(),
                info: None,
            },
            false,
            5,
        )
    }

    #[test]
    fn a_full_account_has_no_limits() {
        let s = snapshot();
        assert!(s.limits.is_empty());
        assert!(s.limits.to_option().is_none());
        assert!(crate::summary(&s, 1000).limits.is_none());
    }

    #[test]
    fn refused_nodes_become_names_from_the_shard_list() {
        let s = partial([false, false, true, false]);
        assert_eq!(s.limits.unavailable.len(), 1);
        assert_eq!(s.limits.unavailable[0].source, "nodes");
        assert_eq!(s.limits.derived, ["nodes"]);
        // n1, n2 and the unknown node of the shard list; names only
        let names: Vec<&str> = (0..s.nodes.len()).map(|i| s.nodes.name(i)).collect();
        assert_eq!(names, ["n1", "n2", "ghost"]);
        let row = s.nodes.row(0);
        assert_eq!(
            (row.ip.as_str(), row.roles.as_str(), row.version.as_str()),
            ("", "", "")
        );
        assert_eq!(
            (row.heap_pct, row.heap_max_bytes, row.disk_total_bytes),
            (None, None, None)
        );
        assert_eq!(row.cpu_count, None);
        assert!(!row.master);
        // shards now point at the derived rows, the relocating shard stays on its source
        assert_eq!(s.nodes.name(s.shards.node[3] as usize), "n1");
        assert_eq!(s.nodes.name(s.shards.node[6] as usize), "ghost");
        // the health of the cluster is real
        assert_eq!(s.health.status, "red");
        assert_eq!(s.health.number_of_nodes, 3);
        assert_eq!(s.cluster_name, "test");
        assert_eq!(s.es_version, "");
        assert!(s.limits.scope.is_none());
    }

    #[test]
    fn refused_health_is_the_worst_health_of_the_visible_indices() {
        let s = partial([false, false, false, true]);
        assert_eq!(s.limits.derived, ["health"]);
        assert_eq!(s.limits.scope.as_deref(), Some(SCOPE_VISIBLE));
        // red-1 is red
        assert_eq!(s.health.status, "red");
        assert_eq!(s.health.number_of_nodes, 3);
        // only N2 and n1 hold data (`dim`); n3 has no roles
        assert_eq!(s.health.number_of_data_nodes, 2);
        // 6 shards of known indices: 2 started, 1 relocating, 1 initializing, 2 unassigned;
        // primaries that are started or relocating: logs-b p, Logs-A p
        assert_eq!(s.health.unassigned_shards, 2);
        assert_eq!(s.health.initializing_shards, 1);
        assert_eq!(s.health.relocating_shards, 1);
        assert_eq!(s.health.active_shards, 3);
        assert_eq!(s.health.active_primary_shards, 2);
        assert!((s.health.active_shards_percent - 50.0).abs() < 1e-9);
        assert_eq!(s.cluster_name, "");
        // the summary carries the label
        let sum = crate::summary(&s, 1000);
        let limits = sum.limits.expect("limits");
        assert_eq!(limits.unavailable[0].source, "health");
        assert_eq!(limits.scope.as_deref(), Some(SCOPE_VISIBLE));
    }

    #[test]
    fn derived_health_follows_the_visible_indices() {
        let green = r#"[{"index":"a","uuid":"u","health":"green","status":"open","pri":"1","rep":"0","docs.count":"1","store.size":"1","pri.store.size":"1","creation.date":"1"},
            {"index":"b","uuid":"u","health":"yellow","status":"open","pri":"1","rep":"0","docs.count":"1","store.size":"1","pri.store.size":"1","creation.date":"1"}]"#;
        let build = |indices: &str| {
            assemble(
                Parts {
                    indices: Some(parse_indices(indices.as_bytes()).unwrap()),
                    shards: Some(parse_shards(b"[]").unwrap()),
                    nodes: Some(parse_nodes(b"[]").unwrap()),
                    health: None,
                },
                Extra::default(),
                false,
                1,
            )
        };
        assert_eq!(build(green).health.status, "yellow");
        assert_eq!(build("[]").health.status, "green");
        assert_eq!(build("[]").health.active_shards_percent, 100.0);
    }

    #[test]
    fn refused_indices_leave_an_empty_index_table_and_the_shards() {
        let s = partial([true, false, false, false]);
        assert_eq!(s.limits.unavailable[0].source, "indices");
        assert!(s.limits.derived.is_empty());
        assert_eq!(s.indices.len(), 0);
        assert_eq!(s.shards.len(), 7);
        assert!(s.shards.index.iter().all(|&i| i == NONE_ID));
        assert_eq!(s.nodes.len(), 3);
    }

    #[test]
    fn nothing_readable_is_still_a_snapshot() {
        let s = partial([true; 4]);
        assert_eq!(s.limits.unavailable.len(), 4);
        assert_eq!(s.limits.derived, ["health"]);
        assert_eq!(s.health.status, "unknown");
        assert_eq!((s.indices.len(), s.nodes.len(), s.shards.len()), (0, 0, 0));
        // every screen's query works on it
        let _ = crate::summary(&s, 1000);
        let _ = crate::indices_window(&s, &Default::default()).unwrap();
        let _ = crate::nodes_window(&s, &Default::default()).unwrap();
        let _ = crate::grid(&s, &Default::default());
        let _ = crate::overview(&s, &Default::default());
    }

    #[test]
    fn every_combination_of_refused_sources_assembles() {
        for mask in 0..16u8 {
            let skip = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0];
            let s = partial(skip);
            assert_eq!(
                s.limits.unavailable.len(),
                skip.iter().filter(|&&x| x).count(),
                "{skip:?}"
            );
            // The derived health always leaves a status; reading every query never panics.
            assert!(!s.health.status.is_empty(), "{skip:?}");
            let _ = crate::summary(&s, 1);
            let _ = crate::indices_window(&s, &Default::default()).unwrap();
            let _ = crate::nodes_window(&s, &Default::default()).unwrap();
            let _ = crate::overview(&s, &Default::default());
            // nodes are derived exactly when the node list is refused and the shards are not
            assert_eq!(
                s.limits.derived.iter().any(|d| d == "nodes"),
                skip[2] && !skip[1],
                "{skip:?}"
            );
            // health is derived exactly when it is refused
            assert_eq!(
                s.limits.derived.iter().any(|d| d == "health"),
                skip[3],
                "{skip:?}"
            );
        }
    }

    #[test]
    fn fewer_visible_shards_than_the_cluster_has_set_the_scope() {
        // The cluster counts 3 + 1 + 100 shards, the account sees 6.
        let health = HEALTH.replace("\"unassigned_shards\":2", "\"unassigned_shards\":100");
        let s = ClusterSnapshot::from_bodies(
            INDICES.as_bytes(),
            SHARDS.as_bytes(),
            NODES.as_bytes(),
            health.as_bytes(),
            false,
            1,
        )
        .unwrap();
        assert_eq!(s.limits.scope.as_deref(), Some(SCOPE_VISIBLE));
        assert!(s.limits.unavailable.is_empty() && s.limits.derived.is_empty());
        // equal or more visible shards than the cluster counts: no scope
        assert!(snapshot().limits.scope.is_none());
    }

    #[test]
    fn the_info_of_the_probe_names_the_cluster_when_nothing_else_does() {
        let info: EsInfo = serde_json::from_str(
            r#"{"cluster_name":"prod","version":{"number":"8.15.2"},"name":"x"}"#,
        )
        .unwrap();
        let s = assemble(
            Parts {
                indices: None,
                nodes: None,
                shards: None,
                health: None,
            },
            Extra {
                unavailable: vec![refused("indices")],
                info: Some(info),
            },
            false,
            1,
        );
        assert_eq!(
            (s.cluster_name.as_str(), s.es_version.as_str()),
            ("prod", "8.15.2")
        );
    }

    #[test]
    fn a_refusal_keeps_the_status_and_the_reason_but_no_more() {
        let long = "x".repeat(2_000);
        let body = format!(
            r#"{{"error":{{"type":"security_exception","reason":"{long}"}},"status":403}}"#
        );
        let e = EsError::from_response(403, body.as_bytes());
        let u = refusal_of(Source::Nodes, &e).expect("a refusal");
        assert_eq!(
            (u.status, u.source.as_str(), u.path.as_str()),
            (403, "nodes", "/_cat/nodes")
        );
        assert!(u.message.starts_with("security_exception: xxx"));
        assert!(u.message.chars().count() <= MAX_REFUSAL_CHARS + 3);
        let e = EsError::from_response(401, br#"{"error":"forbidden","status":401}"#);
        assert_eq!(refusal_of(Source::Health, &e).unwrap().status, 401);
        // anything that is not a refusal stays a failure
        assert!(refusal_of(Source::Health, &EsError::from_response(500, b"{}")).is_none());
        assert!(refusal_of(Source::Health, &EsError::Unavailable("down".into())).is_none());
        assert!(refusal_of(Source::Health, &EsError::from_response(404, b"{}")).is_none());
    }
}
