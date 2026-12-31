//! Deterministic synthetic cluster generator. Pure: no I/O, no clock, no global state.
//!
//! The same [`GenOptions`] always produce an identical [`Cluster`], on every platform. Only
//! integer arithmetic and a SplitMix64 generator are used (no floats, no `rand` crate whose
//! streams may change between versions).

use std::collections::HashSet;
use std::ops::Range;

/// Marker for "no node" in [`Shard::node`] and [`Shard::target`].
pub const NO_NODE: u32 = u32::MAX;
pub const DAY_MS: i64 = 86_400_000;

const NOW_DAY: i64 = days_from_civil(2026, 10, 29);
/// The fixed "current time" of the synthetic cluster (2026-10-29T12:00:00Z).
pub const NOW_MS: i64 = NOW_DAY * DAY_MS + 12 * 3_600_000;

/// Bit masks of the data tiers a node serves (and an index requires).
pub const TIER_HOT: u8 = 1;
pub const TIER_WARM: u8 = 2;
pub const TIER_COLD: u8 = 4;
pub const TIER_ANY: u8 = 7;

const MAX_SHARD_STORE: u64 = 50 * (1 << 30);

pub const fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `2026.10.29`, the date format used in index names.
pub fn date_dots(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}.{m:02}.{d:02}")
}

/// `2026-10-29T12:00:00.000Z`
pub fn iso_millis(ms: i64) -> String {
    let day = ms.div_euclid(DAY_MS);
    let rem = ms.rem_euclid(DAY_MS);
    let (y, m, d) = civil_from_days(day);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

pub fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// SplitMix64.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.0)
    }

    /// Uniform in `0..n`; `n` must be positive.
    pub fn below(&mut self, n: u64) -> u64 {
        ((u128::from(self.next_u64()) * u128::from(n)) >> 64) as u64
    }

    /// Uniform in `lo..=hi`.
    pub fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }

    /// Index chosen with probability proportional to its weight.
    pub fn weighted(&mut self, weights: &[u32]) -> usize {
        let total: u64 = weights.iter().map(|&w| u64::from(w)).sum();
        let mut roll = self.below(total);
        for (i, &w) in weights.iter().enumerate() {
            if roll < u64::from(w) {
                return i;
            }
            roll -= u64::from(w);
        }
        weights.len() - 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Green,
    Yellow,
    Red,
}

impl Health {
    pub fn as_str(self) -> &'static str {
        match self {
            Health::Green => "green",
            Health::Yellow => "yellow",
            Health::Red => "red",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShardState {
    Started,
    Initializing,
    Relocating,
    Unassigned,
}

impl ShardState {
    pub fn as_str(self) -> &'static str {
        match self {
            ShardState::Started => "STARTED",
            ShardState::Initializing => "INITIALIZING",
            ShardState::Relocating => "RELOCATING",
            ShardState::Unassigned => "UNASSIGNED",
        }
    }

    /// The copy serves data (started or being moved away).
    pub fn is_live(self) -> bool {
        matches!(self, ShardState::Started | ShardState::Relocating)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnassignedReason {
    IndexCreated,
    ClusterRecovered,
    IndexReopened,
    ReplicaAdded,
    AllocationFailed,
    NodeLeft,
    RerouteCancelled,
}

impl UnassignedReason {
    pub fn as_str(self) -> &'static str {
        match self {
            UnassignedReason::IndexCreated => "INDEX_CREATED",
            UnassignedReason::ClusterRecovered => "CLUSTER_RECOVERED",
            UnassignedReason::IndexReopened => "INDEX_REOPENED",
            UnassignedReason::ReplicaAdded => "REPLICA_ADDED",
            UnassignedReason::AllocationFailed => "ALLOCATION_FAILED",
            UnassignedReason::NodeLeft => "NODE_LEFT",
            UnassignedReason::RerouteCancelled => "REROUTE_CANCELLED",
        }
    }

    fn pick(rng: &mut Rng) -> Self {
        const ALL: [UnassignedReason; 7] = [
            UnassignedReason::NodeLeft,
            UnassignedReason::AllocationFailed,
            UnassignedReason::IndexCreated,
            UnassignedReason::ReplicaAdded,
            UnassignedReason::ClusterRecovered,
            UnassignedReason::RerouteCancelled,
            UnassignedReason::IndexReopened,
        ];
        ALL[rng.weighted(&[40, 25, 15, 10, 5, 3, 2])]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub ip: String,
    /// `node.role` string as shown by `_cat/nodes` (`dim`, `hs`, `cw`, `m`, `-`, ...).
    pub roles: &'static str,
    pub elected_master: bool,
    /// Bit mask of data tiers served; zero for non-data nodes.
    pub serves: u8,
    pub ram_total: u64,
    pub heap_max: u64,
    pub heap_percent: u8,
    pub ram_percent: u8,
    pub cpu: u8,
    /// 1m, 5m, 15m load average in hundredths.
    pub load: [u16; 3],
    pub disk_total: u64,
    /// Disk usage in hundredths of a percent.
    pub disk_used_pct_x100: u16,
    pub version: String,
}

impl Node {
    pub fn is_data(&self) -> bool {
        self.serves != 0
    }

    pub fn master_eligible(&self) -> bool {
        self.roles.contains('m')
    }

    pub fn role_names(&self) -> Vec<&'static str> {
        self.roles
            .chars()
            .filter_map(|c| {
                Some(match c {
                    'm' => "master",
                    'd' => "data",
                    'h' => "data_hot",
                    'w' => "data_warm",
                    'c' => "data_cold",
                    'f' => "data_frozen",
                    's' => "data_content",
                    'i' => "ingest",
                    'r' => "remote_cluster_client",
                    'l' => "ml",
                    't' => "transform",
                    'v' => "voting_only",
                    _ => return None,
                })
            })
            .collect()
    }

    pub fn disk_used(&self) -> u64 {
        self.disk_total / 10_000 * u64::from(self.disk_used_pct_x100)
    }

    pub fn heap_used(&self) -> u64 {
        self.heap_max / 100 * u64::from(self.heap_percent)
    }

    pub fn ram_used(&self) -> u64 {
        self.ram_total / 100 * u64::from(self.ram_percent)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    pub name: String,
    pub uuid: u128,
    pub closed: bool,
    pub pri: u16,
    pub rep: u8,
    /// Required tier mask, see `TIER_*`.
    pub tier: u8,
    pub created_ms: i64,
    /// Generation parameters, kept so that shards can be regenerated on `_open`.
    pub docs_base: u64,
    pub bytes_per_doc: u32,
    // Derived from the shard table by `Cluster::refresh_*`.
    pub health: Option<Health>,
    pub docs: u64,
    pub store: u64,
    pub pri_store: u64,
}

/// One shard copy. Rows of one index are contiguous, ordered by shard number, primary first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shard {
    pub index: u32,
    pub shard: u16,
    pub primary: bool,
    pub state: ShardState,
    /// Kept while initializing, like Elasticsearch does.
    pub reason: Option<UnassignedReason>,
    pub node: u32,
    /// Relocation target while `state == Relocating`.
    pub target: u32,
    pub docs: u64,
    pub store: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cluster {
    pub name: String,
    pub uuid: String,
    pub version: String,
    pub seed: u64,
    pub nodes: Vec<Node>,
    pub indices: Vec<Index>,
    pub shards: Vec<Shard>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub active_primary: u64,
    pub active: u64,
    pub relocating: u64,
    pub initializing: u64,
    pub unassigned: u64,
    /// Primary copies that are not started.
    pub inactive_primary: u64,
}

impl Cluster {
    /// Makes the nodes differ the way a cluster in the middle of an upgrade or spread over
    /// networks does, for tests that filter the Nodes table by version or address: every fifth
    /// node reports `8.14.2`, every seventh (of the rest) `8.15.1`, the others keep the version of
    /// the cluster; the nodes on a position of 1 and 2 modulo 3 move to `10.1.x.y` and
    /// `172.16.x.y`, the rest stay in `10.0.x.y`. The elected master and the first node keep
    /// theirs, so the cluster version and the first row do not change.
    pub fn mix_nodes(&mut self) {
        for (i, node) in self.nodes.iter_mut().enumerate() {
            if i == 0 || node.elected_master {
                continue;
            }
            if i % 5 == 3 {
                node.version = "8.14.2".to_owned();
            } else if i % 7 == 5 {
                node.version = "8.15.1".to_owned();
            }
            match i % 3 {
                1 => node.ip = format!("10.1.{}.{}", i / 250, i % 250 + 1),
                2 => node.ip = format!("172.16.{}.{}", i / 250, i % 250 + 1),
                _ => {}
            }
        }
    }

    /// Rows of `shards` that belong to `index`.
    pub fn index_shards(&self, index: u32) -> Range<usize> {
        let lo = self.shards.partition_point(|s| s.index < index);
        let hi = lo + self.shards[lo..].partition_point(|s| s.index == index);
        lo..hi
    }

    pub fn find_index(&self, name: &str) -> Option<u32> {
        self.indices
            .iter()
            .position(|i| i.name == name)
            .map(|i| i as u32)
    }

    /// Finds a node by name, id or IP.
    pub fn elected_master(&self) -> &Node {
        self.nodes
            .iter()
            .find(|n| n.elected_master)
            .unwrap_or(&self.nodes[0])
    }

    pub fn find_node(&self, key: &str) -> Option<u32> {
        self.nodes
            .iter()
            .position(|n| n.name == key || n.id == key || n.ip == key)
            .map(|i| i as u32)
    }

    pub fn counts(&self) -> Counts {
        let mut c = Counts::default();
        for s in &self.shards {
            match s.state {
                ShardState::Started | ShardState::Relocating => {
                    c.active += 1;
                    if s.primary {
                        c.active_primary += 1;
                    }
                    if s.state == ShardState::Relocating {
                        c.relocating += 1;
                    }
                }
                ShardState::Initializing => c.initializing += 1,
                ShardState::Unassigned => c.unassigned += 1,
            }
            if s.primary && !s.state.is_live() {
                c.inactive_primary += 1;
            }
        }
        c
    }

    pub fn status(&self) -> Health {
        let c = self.counts();
        if c.inactive_primary > 0 {
            Health::Red
        } else if c.unassigned + c.initializing > 0 {
            Health::Yellow
        } else {
            Health::Green
        }
    }

    pub fn data_node_count(&self) -> usize {
        self.nodes.iter().filter(|n| n.is_data()).count()
    }

    /// Rough heap footprint of the dataset in bytes.
    pub fn approx_bytes(&self) -> usize {
        self.shards.len() * size_of::<Shard>()
            + self.indices.len() * size_of::<Index>()
            + self.indices.iter().map(|i| i.name.len()).sum::<usize>()
            + self.nodes.len() * size_of::<Node>()
    }

    /// Recomputes health and statistics of every index from the shard table.
    pub fn refresh_all(&mut self) {
        let mut lo = 0;
        for (i, idx) in self.indices.iter_mut().enumerate() {
            let mut hi = lo;
            while hi < self.shards.len() && self.shards[hi].index as usize == i {
                hi += 1;
            }
            summarize(idx, &self.shards[lo..hi]);
            lo = hi;
        }
    }

    pub fn refresh_index(&mut self, index: u32) {
        let range = self.index_shards(index);
        summarize(&mut self.indices[index as usize], &self.shards[range]);
    }
}

fn summarize(idx: &mut Index, shards: &[Shard]) {
    idx.docs = 0;
    idx.store = 0;
    idx.pri_store = 0;
    if idx.closed {
        idx.health = None;
        return;
    }
    let (mut red, mut yellow) = (false, false);
    for s in shards {
        if s.state.is_live() {
            idx.store += s.store;
            if s.primary {
                idx.docs += s.docs;
                idx.pri_store += s.store;
            }
        } else if s.primary {
            red = true;
        } else {
            yellow = true;
        }
    }
    idx.health = Some(if red {
        Health::Red
    } else if yellow {
        Health::Yellow
    } else {
        Health::Green
    });
}

/// Candidate nodes per tier. A tier without a dedicated node falls back to any data node.
pub struct Candidates {
    tiers: [Vec<u32>; 3],
    any: Vec<u32>,
}

impl Candidates {
    pub fn new(nodes: &[Node]) -> Self {
        let pick = |mask: u8| -> Vec<u32> {
            nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.serves & mask != 0)
                .map(|(i, _)| i as u32)
                .collect()
        };
        let any = pick(TIER_ANY);
        let mut tiers = [pick(TIER_HOT), pick(TIER_WARM), pick(TIER_COLD)];
        for t in &mut tiers {
            if t.is_empty() {
                t.clone_from(&any);
            }
        }
        Candidates { tiers, any }
    }

    fn list(&self, tier: u8) -> &[u32] {
        match tier {
            TIER_HOT => &self.tiers[0],
            TIER_WARM => &self.tiers[1],
            TIER_COLD => &self.tiers[2],
            _ => &self.any,
        }
    }
}

/// Picks nodes by "best of two random candidates" so shard counts stay balanced.
pub struct Placer<'a> {
    cand: &'a Candidates,
    pub loads: Vec<u32>,
}

impl<'a> Placer<'a> {
    pub fn new(cand: &'a Candidates, node_count: usize) -> Self {
        Placer {
            cand,
            loads: vec![0; node_count],
        }
    }

    fn pick_from(&mut self, rng: &mut Rng, list: &[u32], used: &[u32]) -> Option<u32> {
        if list.is_empty() {
            return None;
        }
        for _ in 0..6 {
            let a = list[rng.below(list.len() as u64) as usize];
            let b = list[rng.below(list.len() as u64) as usize];
            let best = [a, b]
                .into_iter()
                .filter(|n| !used.contains(n))
                .min_by_key(|&n| self.loads[n as usize]);
            if let Some(n) = best {
                self.loads[n as usize] += 1;
                return Some(n);
            }
        }
        let best = list
            .iter()
            .copied()
            .filter(|n| !used.contains(n))
            .min_by_key(|&n| self.loads[n as usize])?;
        self.loads[best as usize] += 1;
        Some(best)
    }

    /// A node of the tier that holds no other copy of the shard, or `NO_NODE`.
    pub fn pick(&mut self, rng: &mut Rng, tier: u8, used: &[u32]) -> u32 {
        let cand = self.cand;
        self.pick_from(rng, cand.list(tier), used)
            .or_else(|| self.pick_from(rng, &cand.any, used))
            .unwrap_or(NO_NODE)
    }
}

/// Docs and store size of a primary shard (and of its replicas), derived from the index only.
pub fn shard_stats(idx: &Index, shard: u16) -> (u64, u64) {
    let h = mix(idx.uuid as u64
        ^ (idx.uuid >> 64) as u64
        ^ (u64::from(shard) + 1).wrapping_mul(0x9E37_79B9));
    let docs = (idx.docs_base * (700 + h % 600) / 1000).max(1);
    let store = (docs * u64::from(idx.bytes_per_doc)).clamp(1024, MAX_SHARD_STORE);
    (docs, store)
}

/// Injected problem for one index at generation time.
pub enum Fault {
    None,
    /// Unassigned replicas: copy 0 of `shard`, or every replica when `all`.
    Yellow {
        shard: u16,
        all: bool,
    },
    /// The primary of `shard` and all its replicas are unassigned.
    Red {
        shard: u16,
    },
}

/// Creates (and places) all shard copies of one index, appending to `out`.
pub fn build_shards(
    idx: &Index,
    idx_id: u32,
    fault: &Fault,
    placer: &mut Placer,
    rng: &mut Rng,
    out: &mut Vec<Shard>,
) {
    let reason = UnassignedReason::pick(rng);
    for s in 0..idx.pri {
        let (docs, store) = shard_stats(idx, s);
        let mut used: Vec<u32> = Vec::with_capacity(1 + usize::from(idx.rep));
        for copy in 0..=idx.rep {
            let primary = copy == 0;
            let forced_unassigned = match *fault {
                Fault::None => false,
                Fault::Red { shard } => shard == s,
                Fault::Yellow { shard, all } => !primary && (all || (shard == s && copy == 1)),
            };
            let node = if forced_unassigned {
                NO_NODE
            } else {
                placer.pick(rng, idx.tier, &used)
            };
            let assigned = node != NO_NODE;
            if assigned {
                used.push(node);
            }
            out.push(Shard {
                index: idx_id,
                shard: s,
                primary,
                state: if assigned {
                    ShardState::Started
                } else {
                    ShardState::Unassigned
                },
                reason: if assigned {
                    None
                } else if forced_unassigned {
                    Some(reason)
                } else {
                    Some(UnassignedReason::IndexCreated)
                },
                node,
                target: NO_NODE,
                docs,
                store,
            });
        }
    }
}

#[derive(Clone, Debug)]
pub struct GenOptions {
    pub indices: usize,
    pub nodes: usize,
    pub seed: u64,
    pub es_version: String,
    /// Multiplier for the primary shard count of every non-system index (clamped to 40 primaries).
    /// 1 keeps the output byte-identical to earlier versions.
    pub shard_factor: u16,
}

impl Default for GenOptions {
    fn default() -> Self {
        GenOptions {
            indices: 50_000,
            nodes: 200,
            seed: 42,
            es_version: "8.15.0".to_owned(),
            shard_factor: 1,
        }
    }
}

const NOUNS: [&str; 40] = [
    "payments",
    "orders",
    "checkout",
    "search",
    "catalog",
    "billing",
    "auth",
    "gateway",
    "inventory",
    "shipping",
    "notifications",
    "recommendations",
    "analytics",
    "reporting",
    "ledger",
    "profile",
    "messaging",
    "media",
    "telemetry",
    "scheduler",
    "ingest",
    "pricing",
    "cart",
    "returns",
    "fraud",
    "loyalty",
    "support",
    "identity",
    "payouts",
    "risk",
    "storefront",
    "warehouse",
    "mailer",
    "sync",
    "audit",
    "feeds",
    "ranking",
    "geo",
    "tax",
    "files",
];
const ADJS: [&str; 24] = [
    "alpha", "blue", "rapid", "green", "quiet", "bold", "swift", "amber", "cedar", "delta",
    "ember", "frost", "grand", "harbor", "iron", "jade", "kilo", "lunar", "maple", "noble",
    "ocean", "polar", "quartz", "river",
];
const SYSTEM_INDICES: [&str; 16] = [
    ".kibana_{v}_001",
    ".kibana_task_manager_{v}_001",
    ".kibana_analytics_{v}_001",
    ".kibana_security_solution_{v}_001",
    ".kibana_alerting_cases_{v}_001",
    ".kibana_ingest_{v}_001",
    ".kibana-event-log-{v}-000001",
    ".security-7",
    ".apm-agent-configuration",
    ".apm-custom-link",
    ".async-search",
    ".tasks",
    ".fleet-agents-7",
    ".fleet-policies-7",
    ".fleet-enrollment-api-keys-7",
    ".geoip_databases",
];
const LOG_PREFIXES: [&str; 4] = ["logs-app", "logs-nginx", "logs-audit", "logs-k8s"];
const METRIC_PREFIXES: [&str; 4] = [
    "metrics-system",
    "metrics-app",
    "metrics-k8s",
    "metrics-jvm",
];
const ENTITIES: [&str; 6] = [
    "orders",
    "customers",
    "products",
    "events",
    "sessions",
    "invoices",
];

fn service_name(i: usize) -> String {
    let noun = NOUNS[i % NOUNS.len()];
    let rest = i / NOUNS.len();
    if rest == 0 {
        return noun.to_owned();
    }
    let adj = ADJS[(rest - 1) % ADJS.len()];
    let round = (rest - 1) / ADJS.len();
    if round == 0 {
        format!("{noun}-{adj}")
    } else {
        format!("{noun}-{adj}-{}", round + 1)
    }
}

fn base64url_id(bytes: [u8; 16]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::with_capacity(22);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, &b)| acc | u32::from(b) << (16 - 8 * i));
        let chars = chunk.len() + 1;
        for i in 0..chars {
            s.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

/// 22-character URL-safe id (same shape as Elasticsearch uuids).
pub fn uuid_string(uuid: u128) -> String {
    base64url_id(uuid.to_be_bytes())
}

/// Hardware profile of a node kind; sizes in GiB, ranges are inclusive percentages.
struct Hardware {
    prefix: &'static str,
    roles: &'static str,
    serves: u8,
    ram: u64,
    heap: u64,
    disk: u64,
    cpu: (u64, u64),
    heap_pct: (u64, u64),
    disk_pct: (u64, u64),
}

fn gen_nodes(n: usize, version: &str, rng: &mut Rng) -> Vec<Node> {
    #[derive(Clone, Copy)]
    enum Kind {
        Master,
        Hot,
        Warm,
        Cold,
        Generic,
        Coord,
    }
    let masters = if n >= 8 { 3 } else { 0 };
    let coord = n * 3 / 100;
    let data = n - masters - coord;
    let hot = data * 40 / 100;
    let warm = data * 25 / 100;
    let cold = data * 15 / 100;
    let generic = data - hot - warm - cold;
    let plan = [
        (Kind::Master, masters),
        (Kind::Hot, hot),
        (Kind::Warm, warm),
        (Kind::Cold, cold),
        (Kind::Generic, generic),
        (Kind::Coord, coord),
    ];
    let gib = 1u64 << 30;
    let mut nodes = Vec::with_capacity(n);
    for (kind, count) in plan {
        for k in 0..count {
            let i = nodes.len();
            let alt = k % 2 == 1;
            let hw = |prefix, roles, serves, ram, heap, disk, cpu, heap_pct, disk_pct| Hardware {
                prefix,
                roles,
                serves,
                ram,
                heap,
                disk,
                cpu,
                heap_pct,
                disk_pct,
            };
            let Hardware {
                prefix,
                roles,
                serves,
                ram,
                heap,
                disk,
                cpu: cpu_r,
                heap_pct: heap_r,
                disk_pct: disk_r,
            } = match kind {
                Kind::Master => hw("master", "m", 0, 16, 8, 100, (1, 15), (20, 50), (5, 30)),
                Kind::Hot => {
                    let roles = if alt { "hirs" } else { "hs" };
                    hw(
                        "hot",
                        roles,
                        TIER_HOT,
                        128,
                        30,
                        4096,
                        (20, 90),
                        (45, 85),
                        (40, 85),
                    )
                }
                Kind::Warm => hw(
                    "warm",
                    "w",
                    TIER_WARM,
                    64,
                    30,
                    8192,
                    (5, 50),
                    (40, 80),
                    (55, 88),
                ),
                Kind::Cold => {
                    let (roles, serves) = if alt {
                        ("cw", TIER_WARM | TIER_COLD)
                    } else {
                        ("c", TIER_COLD)
                    };
                    hw(
                        "cold",
                        roles,
                        serves,
                        64,
                        30,
                        16_384,
                        (1, 30),
                        (35, 75),
                        (60, 90),
                    )
                }
                Kind::Generic => {
                    let roles = if masters == 0 { "dim" } else { "di" };
                    hw(
                        "data",
                        roles,
                        TIER_ANY,
                        64,
                        30,
                        4096,
                        (10, 70),
                        (40, 85),
                        (30, 80),
                    )
                }
                Kind::Coord => hw(
                    "coord",
                    if alt { "ir" } else { "-" },
                    0,
                    32,
                    16,
                    100,
                    (5, 40),
                    (30, 70),
                    (5, 30),
                ),
            };
            let cpu = rng.range(cpu_r.0, cpu_r.1);
            let load1 = cpu * 16 + rng.below(40);
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&rng.next_u64().to_be_bytes());
            id[8..].copy_from_slice(&rng.next_u64().to_be_bytes());
            nodes.push(Node {
                id: base64url_id(id),
                name: format!("es-{prefix}-{:03}", k + 1),
                ip: format!("10.0.{}.{}", i / 250, i % 250 + 1),
                roles,
                elected_master: false,
                serves,
                ram_total: ram * gib,
                heap_max: heap * gib,
                heap_percent: rng.range(heap_r.0, heap_r.1) as u8,
                ram_percent: rng.range(80, 99) as u8,
                cpu: cpu as u8,
                load: [
                    load1 as u16,
                    (load1 * 9 / 10 + rng.below(20)) as u16,
                    (load1 * 8 / 10 + rng.below(30)) as u16,
                ],
                disk_total: disk * gib,
                disk_used_pct_x100: rng.range(disk_r.0 * 100, disk_r.1 * 100) as u16,
                version: version.to_owned(),
            });
        }
    }
    if let Some(master) = nodes.iter_mut().find(|n| n.master_eligible()) {
        master.elected_master = true;
    }
    nodes
}

struct Namer {
    services: usize,
    seen: HashSet<String>,
}

impl Namer {
    fn unique(&mut self, rng: &mut Rng, day: i64, kind: usize) -> String {
        let date = date_dots(day);
        for _ in 0..8 {
            let svc = service_name(rng.below(self.services as u64) as usize);
            let name = match kind {
                0 => format!("{}-{svc}-{date}", LOG_PREFIXES[rng.below(4) as usize]),
                1 => format!("{}-{svc}-{date}", METRIC_PREFIXES[rng.below(4) as usize]),
                2 => {
                    let ty = if rng.below(2) == 0 { "logs" } else { "metrics" };
                    format!(".ds-{ty}-{svc}-default-{date}-{:06}", rng.range(1, 9))
                }
                _ => format!(
                    "{svc}-{}-{:06}",
                    ENTITIES[rng.below(6) as usize],
                    rng.range(1, 40)
                ),
            };
            if self.seen.insert(name.clone()) {
                return name;
            }
        }
        let base = format!(
            "logs-app-{}-{date}",
            service_name(rng.below(self.services as u64) as usize)
        );
        (2u32..)
            .map(|n| format!("{base}-{n}"))
            .find(|name| self.seen.insert(name.clone()))
            .expect("unbounded iterator")
    }
}

fn pick_primaries(rng: &mut Rng, kind: usize) -> u16 {
    let weights: [u32; 5] = match kind {
        1 => [30, 30, 20, 12, 8],
        3 => [10, 20, 30, 20, 20],
        _ => [10, 15, 20, 20, 35],
    };
    // A small tail of wider indices.
    if kind != 1 && rng.below(100) < 4 {
        return rng.range(6, 10) as u16;
    }
    rng.weighted(&weights) as u16 + 1
}

/// Generates the whole synthetic cluster.
pub fn generate(opts: &GenOptions) -> Cluster {
    let mut rng = Rng::new(opts.seed);
    let nodes = gen_nodes(opts.nodes.max(1), &opts.es_version, &mut rng);
    let cand = Candidates::new(&nodes);
    let mut placer = Placer::new(&cand, nodes.len());
    let mut namer = Namer {
        services: (opts.indices / 12).clamp(20, 20_000),
        seen: HashSet::with_capacity(opts.indices),
    };

    let mut cluster_uuid = [0u8; 16];
    cluster_uuid[..8].copy_from_slice(&mix(opts.seed ^ 0xC1u64).to_be_bytes());
    cluster_uuid[8..].copy_from_slice(&mix(opts.seed ^ 0xC2u64).to_be_bytes());

    let mut indices: Vec<Index> = Vec::with_capacity(opts.indices);
    let mut shards: Vec<Shard> = Vec::with_capacity(opts.indices * 7);
    let n_system = (opts.indices / 50).min(SYSTEM_INDICES.len());

    for i in 0..opts.indices {
        let is_system = i < n_system;
        let (name, tier, pri, created_ms) = if is_system {
            let name = SYSTEM_INDICES
                .get(i)
                .copied()
                .unwrap_or_default()
                .replace("{v}", &opts.es_version);
            namer.seen.insert(name.clone());
            let day = NOW_DAY - rng.range(300, 700) as i64;
            (
                name,
                TIER_ANY,
                1u16,
                day * DAY_MS + rng.below(DAY_MS as u64) as i64,
            )
        } else {
            let kind = rng.weighted(&[55, 25, 15, 5]);
            let (tier, lo, hi) = match rng.weighted(&[35, 30, 25]) {
                0 => (TIER_HOT, 1, 14),
                1 => (TIER_WARM, 14, 90),
                _ => (TIER_COLD, 90, 540),
            };
            let day = NOW_DAY - rng.range(lo, hi) as i64;
            let name = namer.unique(&mut rng, day, kind);
            let pri = pick_primaries(&mut rng, kind)
                .saturating_mul(opts.shard_factor.max(1))
                .min(40);
            (
                name,
                tier,
                pri,
                day * DAY_MS + rng.below(DAY_MS as u64) as i64,
            )
        };
        let rep = [1u8, 0, 2][rng.weighted(&[88, 8, 4])];
        let exp = match tier {
            TIER_HOT => rng.range(5, 8),
            TIER_COLD => rng.range(4, 7),
            TIER_WARM => rng.range(4, 7),
            _ => rng.range(1, 3),
        };
        let docs_base = 10u64.pow(exp as u32) * (1000 + rng.below(9000)) / 1000;
        let closed = !is_system && rng.below(1000) < 3;
        let uuid = u128::from(rng.next_u64()) << 64 | u128::from(rng.next_u64());
        let idx = Index {
            name,
            uuid,
            closed,
            pri,
            rep,
            tier,
            created_ms,
            docs_base,
            bytes_per_doc: rng.range(300, 1500) as u32,
            health: None,
            docs: 0,
            store: 0,
            pri_store: 0,
        };
        let fault = match rng.below(10_000) {
            _ if closed || is_system => Fault::None,
            0..10 => Fault::Red {
                shard: rng.below(u64::from(pri)) as u16,
            },
            10..100 if rep >= 1 => Fault::Yellow {
                shard: rng.below(u64::from(pri)) as u16,
                all: rng.below(10) == 0,
            },
            _ => Fault::None,
        };
        if !closed {
            build_shards(&idx, i as u32, &fault, &mut placer, &mut rng, &mut shards);
        }
        indices.push(idx);
    }

    inject_transitions(&mut shards, &indices, &nodes, &cand, &mut rng);
    assign_data_streams(&mut indices, opts.seed, n_system);

    let mut cluster = Cluster {
        name: "aperio-mock".to_owned(),
        uuid: base64url_id(cluster_uuid),
        version: opts.es_version.clone(),
        seed: opts.seed,
        nodes,
        indices,
        shards,
    };
    cluster.refresh_all();
    cluster
}

/// One data stream for every this many indices (about 3,000 on the 50,000 preset).
const INDICES_PER_STREAM: usize = 16;
const STREAM_TYPES: [&str; 3] = ["logs", "metrics", "traces"];
const STREAM_NAMESPACES: [&str; 4] = ["default", "prod", "staging", "eu"];

/// Renames existing indices into the backing indices of data streams
/// (`.ds-<stream>-<yyyy.mm.dd>-<generation>`), so the streams really are part of the cluster:
/// the counts, shards, sizes, and health of the indices stay as generated, only their names
/// change. The indices the generator already named like backing indices are always part of it
/// (those left over lose the `.ds-` prefix); of the others about one in two is eligible (the `logs-nginx` indices stay as they are, the screens' tests rely on them); a stream takes 2 to 12 of them, oldest first.
/// About one stream in thirty is hidden (a dot-prefixed name). It has its own generator, so the
/// rest of the cluster is the same as without it.
fn assign_data_streams(indices: &mut [Index], seed: u64, skip: usize) {
    let target = (indices.len() / INDICES_PER_STREAM).max(3);
    let mut renamed = vec![false; indices.len()];
    let mut rng = Rng::new(seed ^ 0xD5D5_0000_D5D5);
    let mut pool: Vec<usize> = (skip..indices.len())
        .filter(|&i| {
            indices[i].name.starts_with(".ds-")
                || (!indices[i].closed
                    && !indices[i].name.starts_with("logs-nginx")
                    && mix(seed ^ (i as u64) ^ 0x5EED) & 1 == 0)
        })
        .collect();
    for k in 0..target {
        let want = rng.range(2, 12) as usize;
        if pool.len() < want {
            break;
        }
        // Spread a stream's indices over the pool so that they differ in age and tier.
        let mut members: Vec<usize> = Vec::with_capacity(want);
        for _ in 0..want {
            let at = rng.below(pool.len() as u64) as usize;
            members.push(pool.swap_remove(at));
        }
        members.sort_by_key(|&i| (indices[i].created_ms, i));
        let ns = STREAM_NAMESPACES[(k / 7) % STREAM_NAMESPACES.len()];
        let ty = STREAM_TYPES[k % STREAM_TYPES.len()];
        let stream = if k % 30 == 7 {
            format!(".internal.{ty}-{}", service_name(k))
        } else {
            format!("{ty}-{}-{ns}", service_name(k))
        };
        let first_generation = 1 + rng.below(15);
        for (n, &i) in members.iter().enumerate() {
            renamed[i] = true;
            let day = indices[i].created_ms.div_euclid(DAY_MS);
            indices[i].name = format!(
                ".ds-{stream}-{}-{:06}",
                date_dots(day),
                first_generation + n as u64
            );
        }
    }
    // Indices that look like backing indices but belong to no stream are plain indices.
    for (i, idx) in indices.iter_mut().enumerate().skip(skip) {
        if !renamed[i] && idx.name.starts_with(".ds-") {
            idx.name.remove(0);
        }
    }
}

/// Splits the name of a backing index into the data stream and the generation:
/// `.ds-logs-app-2026.10.01-000007` gives `("logs-app", 7)`.
pub fn split_backing_name(name: &str) -> Option<(&str, u64)> {
    let rest = name.strip_prefix(".ds-")?;
    let (rest, gen_text) = rest.rsplit_once('-')?;
    let (stream, date) = rest.rsplit_once('-')?;
    if date.len() != 10 || stream.is_empty() {
        return None;
    }
    Some((stream, gen_text.parse().ok()?))
}

/// Turns a handful of started shards into relocating primaries/replicas and initializing replicas.
fn inject_transitions(
    shards: &mut [Shard],
    indices: &[Index],
    nodes: &[Node],
    cand: &Candidates,
    rng: &mut Rng,
) {
    if shards.is_empty() {
        return;
    }
    let count = (indices.len() / 3000).max(2);
    let mut placer = Placer::new(cand, nodes.len());
    for kind in 0..2 {
        let mut done = 0;
        let mut attempts = 0;
        while done < count && attempts < count * 200 {
            attempts += 1;
            let pos = rng.below(shards.len() as u64) as usize;
            let s = shards[pos];
            if s.state != ShardState::Started || (kind == 1 && s.primary) {
                continue;
            }
            // Copies of the same shard are contiguous: primary first, then replicas.
            let start = pos - copy_offset(shards, pos);
            let group: Vec<u32> = shards[start..]
                .iter()
                .take_while(|o| o.index == s.index && o.shard == s.shard)
                .flat_map(|o| [o.node, o.target])
                .filter(|&n| n != NO_NODE)
                .collect();
            if kind == 0 {
                let target = placer.pick(rng, indices[s.index as usize].tier, &group);
                if target == NO_NODE {
                    continue;
                }
                shards[pos].state = ShardState::Relocating;
                shards[pos].target = target;
            } else {
                shards[pos].state = ShardState::Initializing;
                shards[pos].reason = Some(UnassignedReason::NodeLeft);
            }
            done += 1;
        }
    }
}

fn copy_offset(shards: &[Shard], pos: usize) -> usize {
    let s = shards[pos];
    let mut off = 0;
    while pos > off
        && shards[pos - off - 1].index == s.index
        && shards[pos - off - 1].shard == s.shard
    {
        off += 1;
    }
    off
}
