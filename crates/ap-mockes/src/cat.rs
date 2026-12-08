//! `_cat` APIs: column tables, header aliases and streaming JSON / text rendering.
//!
//! Rows are written straight into a byte buffer; no intermediate `serde_json::Value` tree is
//! built, so a 400k-row `_cat/shards` stays cheap. As in Elasticsearch every cell is a string.

use std::collections::HashMap;

use crate::filter::glob_match;
use crate::generator::{
    Cluster, Health, NO_NODE, NOW_MS, Shard, ShardState, UnassignedReason, iso_millis, mix,
    uuid_string,
};

pub struct Col {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    /// Right-aligned in the text format.
    pub right: bool,
}

const fn col(name: &'static str, aliases: &'static [&'static str], right: bool) -> Col {
    Col {
        name,
        aliases,
        right,
    }
}

// Index columns.
const I_HEALTH: usize = 0;
const I_STATUS: usize = 1;
const I_INDEX: usize = 2;
const I_UUID: usize = 3;
const I_PRI: usize = 4;
const I_REP: usize = 5;
const I_DOCS_COUNT: usize = 6;
const I_DOCS_DELETED: usize = 7;
const I_CREATION_DATE: usize = 8;
const I_CREATION_DATE_STRING: usize = 9;
const I_STORE_SIZE: usize = 10;
const I_PRI_STORE_SIZE: usize = 11;
const I_DATASET_SIZE: usize = 12;
const I_INDEXING_TOTAL: usize = 13;
#[allow(dead_code)]
const I_QUERY_TOTAL: usize = 14;
const I_QUERY_TIME: usize = 15;
#[allow(dead_code)]
const I_FETCH_TOTAL: usize = 16;
const I_FETCH_TIME: usize = 17;
#[allow(dead_code)]
const I_SCROLL_TOTAL: usize = 18;
const I_SCROLL_TIME: usize = 19;
const I_OPEN_CONTEXTS: usize = 20;
/// Indexing counter of the primary shards only: the all-copies counter divided by the copies of a document.
const I_PRI_INDEXING_TOTAL: usize = 21;

pub const INDEX_COLS: &[Col] = &[
    col("health", &["h"], false),
    col("status", &["s"], false),
    col("index", &["i", "idx"], false),
    col("uuid", &["id", "uuid"], false),
    col("pri", &["p", "shards.primary", "shardsPrimary"], true),
    col("rep", &["r", "shards.replica", "shardsReplica"], true),
    col("docs.count", &["dc", "docsCount"], true),
    col("docs.deleted", &["dd", "docsDeleted"], true),
    col("creation.date", &["cd"], true),
    col("creation.date.string", &["cds"], false),
    col("store.size", &["ss", "storeSize"], true),
    col("pri.store.size", &[], true),
    col("dataset.size", &[], true),
    col("indexing.index_total", &["iito"], true),
    col("search.query_total", &["sqto"], true),
    col("search.query_time", &["sqti"], true),
    col("search.fetch_total", &["sfto"], true),
    col("search.fetch_time", &["sfti"], true),
    col("search.scroll_total", &["scto"], true),
    col("search.scroll_time", &["scti"], true),
    col("search.open_contexts", &["soc"], true),
    col("pri.indexing.index_total", &["piito"], true),
];
const INDEX_DEFAULT: &[&str] = &[
    "health",
    "status",
    "index",
    "uuid",
    "pri",
    "rep",
    "docs.count",
    "docs.deleted",
    "store.size",
    "pri.store.size",
    "dataset.size",
];

// Shard columns.
const S_INDEX: usize = 0;
const S_SHARD: usize = 1;
const S_PREREP: usize = 2;
const S_STATE: usize = 3;
const S_DOCS: usize = 4;
const S_STORE: usize = 5;
const S_DATASET: usize = 6;
const S_IP: usize = 7;
const S_ID: usize = 8;
const S_NODE: usize = 9;
const S_UNASSIGNED_REASON: usize = 10;
const S_UNASSIGNED_AT: usize = 11;
const S_UNASSIGNED_FOR: usize = 12;
const S_UNASSIGNED_DETAILS: usize = 13;
const S_INDEXING_TOTAL: usize = 14;

pub const SHARD_COLS: &[Col] = &[
    col("index", &["i", "idx"], false),
    col("shard", &["s", "sh"], true),
    col("prirep", &["p", "pr", "primaryOrReplica"], false),
    col("state", &["st"], false),
    col("docs", &["d", "dc"], true),
    col("store", &["sto"], true),
    col("dataset", &[], true),
    col("ip", &[], false),
    col("id", &[], false),
    col("node", &["n"], false),
    col("unassigned.reason", &["ur"], false),
    col("unassigned.at", &["ua"], false),
    col("unassigned.for", &["uf"], true),
    col("unassigned.details", &["ud"], false),
    col("indexing.index_total", &["iito"], true),
];
const SHARD_DEFAULT: &[&str] = &[
    "index", "shard", "prirep", "state", "docs", "store", "dataset", "ip", "node",
];

// Node columns.
const N_IP: usize = 0;
const N_HEAP_PERCENT: usize = 1;
const N_HEAP_CURRENT: usize = 2;
const N_HEAP_MAX: usize = 3;
const N_RAM_PERCENT: usize = 4;
const N_RAM_CURRENT: usize = 5;
const N_RAM_MAX: usize = 6;
const N_CPU: usize = 7;
const N_LOAD_1M: usize = 8;
const N_LOAD_5M: usize = 9;
const N_LOAD_15M: usize = 10;
const N_ROLE: usize = 11;
const N_MASTER: usize = 12;
const N_NAME: usize = 13;
const N_ID: usize = 14;
const N_VERSION: usize = 15;
const N_DISK_USED_PERCENT: usize = 16;
const N_DISK_USED: usize = 17;
const N_DISK_TOTAL: usize = 18;
const N_DISK_AVAIL: usize = 19;
const N_UPTIME: usize = 20;

pub const NODE_COLS: &[Col] = &[
    col("ip", &["i"], false),
    col("heap.percent", &["hp", "heapPercent"], true),
    col("heap.current", &["hc", "heapCurrent"], true),
    col("heap.max", &["hm", "heapMax"], true),
    col("ram.percent", &["rp", "ramPercent"], true),
    col("ram.current", &["rc", "ramCurrent"], true),
    col("ram.max", &["rm", "ramMax"], true),
    col("cpu", &[], true),
    col("load_1m", &["l"], true),
    col("load_5m", &[], true),
    col("load_15m", &[], true),
    col("node.role", &["r", "role", "nodeRole"], false),
    col("master", &["m"], false),
    col("name", &["n"], false),
    col("id", &["nodeId"], false),
    col("version", &["v"], false),
    col("disk.used_percent", &["dup", "diskUsedPercent"], true),
    col("disk.used", &["du", "diskUsed"], true),
    col("disk.total", &["dt", "diskTotal"], true),
    col("disk.avail", &["d", "da", "disk", "diskAvail"], true),
    col("uptime", &["u"], true),
];
const NODE_DEFAULT: &[&str] = &[
    "ip",
    "heap.percent",
    "ram.percent",
    "cpu",
    "load_1m",
    "load_5m",
    "load_15m",
    "node.role",
    "master",
    "name",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ByteUnit {
    Human,
    B,
    Kb,
    Mb,
    Gb,
    Tb,
    Pb,
}

impl ByteUnit {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "b" => ByteUnit::B,
            "kb" | "k" => ByteUnit::Kb,
            "mb" | "m" => ByteUnit::Mb,
            "gb" | "g" => ByteUnit::Gb,
            "tb" | "t" => ByteUnit::Tb,
            "pb" | "p" => ByteUnit::Pb,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CatApi {
    Indices,
    Shards,
    Nodes,
}

impl CatApi {
    fn defs(self) -> (&'static [Col], &'static [&'static str]) {
        match self {
            CatApi::Indices => (INDEX_COLS, INDEX_DEFAULT),
            CatApi::Shards => (SHARD_COLS, SHARD_DEFAULT),
            CatApi::Nodes => (NODE_COLS, NODE_DEFAULT),
        }
    }
}

pub struct CatParams {
    /// Column definition index and the key to show (the name or alias the client asked for).
    pub cols: Vec<(usize, String)>,
    pub unit: ByteUnit,
    pub full_id: bool,
    pub verbose: bool,
    pub json: bool,
    /// `health=` filter of `_cat/indices`.
    pub health: Option<String>,
    /// `time=ms`: durations as plain milliseconds instead of `5.4h`.
    pub time_ms: bool,
}

/// How long a synthetic node has been up, in milliseconds: 3 to 92 days, an hour of its own, the
/// same for `_cat/nodes` and `_nodes/stats` so both screens agree.
pub fn node_uptime_ms(seed: u64, i: usize) -> u64 {
    let h = crate::generator::mix(seed ^ ((i as u64 + 1) * 0x9E37));
    86_400_000 * (3 + h % 90) + 3_600_000 * ((h >> 20) % 24)
}

/// Milliseconds since the mock started; drives the growing counters.
pub fn uptime_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    u64::try_from(
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

/// Monotonic counters of one index at `ms` after start, derived from its uuid only: about 2% of
/// the indices are busy, 18% are light, the rest are almost idle.
/// Returns [index_total, query_total, query_time_ms, fetch_total, fetch_time_ms, scroll_total,
/// scroll_time_ms, open_contexts].
fn index_counters(uuid: u128, ms: u64) -> [u64; 8] {
    let h = mix((uuid as u64) ^ ((uuid >> 64) as u64));
    // Operations per second times 1000 for indexing and for search.
    let (ir, qr) = match h % 50 {
        0 => (
            400_000 + (h >> 8) % 1_200_000,
            300_000 + (h >> 12) % 900_000,
        ),
        1..=9 => (1_000 + (h >> 8) % 20_000, 500 + (h >> 12) % 10_000),
        _ => ((h >> 8) % 300, (h >> 12) % 200),
    };
    let grow = |rate: u64| rate.saturating_mul(ms) / 1_000_000;
    let query = h % 1_000_000 + grow(qr);
    let fetch = h % 400_000 + grow(qr) * 4 / 5;
    let scroll = h % 5_000 + grow(qr) / 50;
    [
        h % 5_000_000 + grow(ir),
        query,
        query * (2 + h % 7),
        fetch,
        fetch * (1 + h % 3),
        scroll,
        scroll * (20 + h % 30),
        if h.is_multiple_of(50) {
            1 + (ms / 1000) % 4
        } else {
            0
        },
    ]
}

/// Growing node counters at `ms` after start with an uneven share (node 0 is the busiest):
/// [index_total, delete_total, query_total, fetch_total, get_total].
pub fn node_counters(seed: u64, node: usize, ms: u64) -> [u64; 5] {
    let h = mix(seed ^ ((node as u64 + 1) * 0x51ED));
    let w = if node == 0 { 8 } else { 1 + h % 3 };
    let grow = |rate: u64| rate.saturating_mul(w).saturating_mul(ms) / 1000;
    [
        h % 500_000_000 + grow(1_500),
        h % 2_000_000 + grow(40),
        h % 90_000_000 + grow(600),
        h % 40_000_000 + grow(450),
        h % 30_000_000 + grow(300),
    ]
}

fn flag(q: &HashMap<String, String>, key: &str) -> bool {
    q.get(key).is_some_and(|v| v.is_empty() || v == "true")
}

impl CatParams {
    pub fn from_query(api: CatApi, q: &HashMap<String, String>) -> Result<Self, String> {
        let json = match q.get("format").map(String::as_str) {
            Some("json") => true,
            None | Some("text") | Some("txt") => false,
            Some(other) => {
                return Err(format!(
                    "format [{other}] is not supported by the mock, use json or text"
                ));
            }
        };
        let unit = match q.get("bytes") {
            Some(b) => {
                ByteUnit::parse(b).ok_or_else(|| format!("failed to parse bytes unit [{b}]"))?
            }
            None => ByteUnit::Human,
        };
        let (defs, default) = api.defs();
        let requested: Vec<&str> = match q.get("h") {
            Some(h) if !h.is_empty() => h
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect(),
            _ => default.to_vec(),
        };
        let mut cols = Vec::new();
        for token in requested {
            if token.contains('*') {
                for (i, d) in defs.iter().enumerate() {
                    if glob_match(token, d.name) {
                        cols.push((i, d.name.to_owned()));
                    }
                }
            } else if let Some(i) = defs
                .iter()
                .position(|d| d.name == token || d.aliases.contains(&token))
            {
                cols.push((i, token.to_owned()));
            }
        }
        Ok(CatParams {
            cols,
            unit,
            full_id: flag(q, "full_id"),
            verbose: flag(q, "v"),
            json,
            health: q.get("health").cloned(),
            time_ms: q.get("time").is_some_and(|t| t == "ms"),
        })
    }

    pub fn content_type(&self) -> &'static str {
        if self.json {
            "application/json"
        } else {
            "text/plain; charset=UTF-8"
        }
    }
}

fn push_u64(out: &mut Vec<u8>, mut n: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

fn push_i64(out: &mut Vec<u8>, n: i64) {
    if n < 0 {
        out.push(b'-');
    }
    push_u64(out, n.unsigned_abs());
}

/// Appends `n` hundredths as `12.34`.
fn push_hundredths(out: &mut Vec<u8>, n: u64) {
    push_u64(out, n / 100);
    out.push(b'.');
    out.push(b'0' + (n / 10 % 10) as u8);
    out.push(b'0' + (n % 10) as u8);
}

pub fn push_size(out: &mut Vec<u8>, bytes: u64, unit: ByteUnit) {
    const UNITS: [(&str, u64); 5] = [
        ("pb", 1 << 50),
        ("tb", 1 << 40),
        ("gb", 1 << 30),
        ("mb", 1 << 20),
        ("kb", 1 << 10),
    ];
    let fixed = match unit {
        ByteUnit::B => Some(1),
        ByteUnit::Kb => Some(1 << 10),
        ByteUnit::Mb => Some(1 << 20),
        ByteUnit::Gb => Some(1 << 30),
        ByteUnit::Tb => Some(1 << 40),
        ByteUnit::Pb => Some(1 << 50),
        ByteUnit::Human => None,
    };
    if let Some(div) = fixed {
        push_u64(out, bytes / div);
        return;
    }
    for (suffix, size) in UNITS {
        if bytes >= size {
            let tenths = (bytes * 10 + size / 2) / size;
            push_u64(out, tenths / 10);
            if !tenths.is_multiple_of(10) {
                out.push(b'.');
                out.push(b'0' + (tenths % 10) as u8);
            }
            out.extend_from_slice(suffix.as_bytes());
            return;
        }
    }
    push_u64(out, bytes);
    out.push(b'b');
}

/// Elasticsearch-style duration such as `5.4h`.
fn push_duration(out: &mut Vec<u8>, ms: i64) {
    let (unit, div) = match ms {
        ..1000 => ("ms", 1),
        1000..60_000 => ("s", 1000),
        60_000..3_600_000 => ("m", 60_000),
        3_600_000..86_400_000 => ("h", 3_600_000),
        _ => ("d", 86_400_000),
    };
    let tenths = (ms * 10 + div / 2) / div;
    push_i64(out, tenths / 10);
    if tenths % 10 != 0 {
        out.push(b'.');
        out.push(b'0' + (tenths % 10) as u8);
    }
    out.extend_from_slice(unit.as_bytes());
}

fn push_node_id(out: &mut Vec<u8>, id: &str, full: bool) {
    out.extend_from_slice(if full { id } else { &id[..4] }.as_bytes());
}

fn index_cell(c: &Cluster, row: u32, col: usize, p: &CatParams, out: &mut Vec<u8>) -> bool {
    let idx = &c.indices[row as usize];
    match col {
        I_HEALTH => match idx.health {
            Some(h) => out.extend_from_slice(h.as_str().as_bytes()),
            None => return false,
        },
        I_STATUS => out.extend_from_slice(if idx.closed { b"close" } else { b"open" }),
        I_INDEX => out.extend_from_slice(idx.name.as_bytes()),
        I_UUID => out.extend_from_slice(uuid_string(idx.uuid).as_bytes()),
        I_PRI => push_u64(out, u64::from(idx.pri)),
        I_REP => push_u64(out, u64::from(idx.rep)),
        I_DOCS_COUNT
        | I_DOCS_DELETED
        | I_STORE_SIZE
        | I_PRI_STORE_SIZE
        | I_DATASET_SIZE
        | I_INDEXING_TOTAL..=I_PRI_INDEXING_TOTAL
            if idx.closed =>
        {
            return false;
        }
        I_DOCS_COUNT => push_u64(out, idx.docs),
        I_DOCS_DELETED => push_u64(out, idx.docs / 64),
        I_CREATION_DATE => push_i64(out, idx.created_ms),
        I_CREATION_DATE_STRING => out.extend_from_slice(iso_millis(idx.created_ms).as_bytes()),
        I_STORE_SIZE | I_DATASET_SIZE => push_size(out, idx.store, p.unit),
        I_PRI_STORE_SIZE => push_size(out, idx.pri_store, p.unit),
        I_PRI_INDEXING_TOTAL => {
            let copies = 1 + u64::from(idx.rep);
            push_u64(out, index_counters(idx.uuid, uptime_ms())[0] / copies);
        }
        I_INDEXING_TOTAL..=I_OPEN_CONTEXTS => {
            let v = index_counters(idx.uuid, uptime_ms())[col - I_INDEXING_TOTAL];
            if matches!(col, I_QUERY_TIME | I_FETCH_TIME | I_SCROLL_TIME) && !p.time_ms {
                push_duration(out, i64::try_from(v).unwrap_or(i64::MAX));
            } else {
                push_u64(out, v);
            }
        }
        _ => return false,
    }
    true
}

fn shard_cell(c: &Cluster, s: &Shard, col: usize, p: &CatParams, out: &mut Vec<u8>) -> bool {
    let assigned = s.state != ShardState::Unassigned;
    match col {
        S_INDEX => out.extend_from_slice(c.indices[s.index as usize].name.as_bytes()),
        S_SHARD => push_u64(out, u64::from(s.shard)),
        S_PREREP => out.push(if s.primary { b'p' } else { b'r' }),
        S_STATE => out.extend_from_slice(s.state.as_str().as_bytes()),
        S_DOCS if assigned => push_u64(out, s.docs),
        S_STORE | S_DATASET if assigned => push_size(out, s.store, p.unit),
        S_IP if assigned => out.extend_from_slice(c.nodes[s.node as usize].ip.as_bytes()),
        S_ID if assigned => push_node_id(out, &c.nodes[s.node as usize].id, p.full_id),
        S_NODE if assigned => {
            out.extend_from_slice(c.nodes[s.node as usize].name.as_bytes());
            if s.state == ShardState::Relocating && s.target != NO_NODE {
                let t = &c.nodes[s.target as usize];
                out.extend_from_slice(b" -> ");
                out.extend_from_slice(t.ip.as_bytes());
                out.push(b' ');
                push_node_id(out, &t.id, p.full_id);
                out.push(b' ');
                out.extend_from_slice(t.name.as_bytes());
            }
        }
        S_INDEXING_TOTAL if assigned => {
            // The counter of the index, spread evenly over its shard copies (the same growing
            // numbers as `_cat/indices`, so the rate of a shard follows the rate of its index).
            let idx = &c.indices[s.index as usize];
            let copies = (u64::from(idx.pri) * (1 + u64::from(idx.rep))).max(1);
            push_u64(out, index_counters(idx.uuid, uptime_ms())[0] / copies);
        }
        S_UNASSIGNED_REASON => match s.reason {
            Some(r) => out.extend_from_slice(r.as_str().as_bytes()),
            None => return false,
        },
        S_UNASSIGNED_AT | S_UNASSIGNED_FOR | S_UNASSIGNED_DETAILS if s.reason.is_none() => return false,
        S_UNASSIGNED_AT | S_UNASSIGNED_FOR => {
            let h = mix(u64::from(s.index) << 24 ^ u64::from(s.shard) << 1 ^ u64::from(s.primary));
            let ago = 60_000 + (h % (2 * 86_400_000)) as i64;
            if col == S_UNASSIGNED_AT {
                out.extend_from_slice(iso_millis(NOW_MS - ago).as_bytes());
            } else {
                push_duration(out, ago);
            }
        }
        S_UNASSIGNED_DETAILS => match s.reason {
            Some(UnassignedReason::NodeLeft) => out.extend_from_slice(b"node_left [synthetic-node]"),
            Some(UnassignedReason::AllocationFailed) => {
                out.extend_from_slice(b"failed shard on node [synthetic-node]: failed recovery, failure IOException[disk read error]")
            }
            _ => return false,
        },
        _ => return false,
    }
    true
}

fn node_cell(c: &Cluster, row: u32, col: usize, p: &CatParams, out: &mut Vec<u8>) -> bool {
    let n = &c.nodes[row as usize];
    match col {
        N_IP => out.extend_from_slice(n.ip.as_bytes()),
        N_HEAP_PERCENT => push_u64(out, u64::from(n.heap_percent)),
        N_HEAP_CURRENT => push_size(out, n.heap_used(), p.unit),
        N_HEAP_MAX => push_size(out, n.heap_max, p.unit),
        N_RAM_PERCENT => push_u64(out, u64::from(n.ram_percent)),
        N_RAM_CURRENT => push_size(out, n.ram_used(), p.unit),
        N_RAM_MAX => push_size(out, n.ram_total, p.unit),
        N_CPU => push_u64(out, u64::from(n.cpu)),
        N_LOAD_1M => push_hundredths(out, u64::from(n.load[0])),
        N_LOAD_5M => push_hundredths(out, u64::from(n.load[1])),
        N_LOAD_15M => push_hundredths(out, u64::from(n.load[2])),
        N_ROLE => out.extend_from_slice(n.roles.as_bytes()),
        N_MASTER => out.push(if n.elected_master { b'*' } else { b'-' }),
        N_NAME => out.extend_from_slice(n.name.as_bytes()),
        N_ID => push_node_id(out, &n.id, p.full_id),
        N_VERSION => out.extend_from_slice(n.version.as_bytes()),
        N_DISK_USED_PERCENT => push_hundredths(out, u64::from(n.disk_used_pct_x100)),
        N_DISK_USED => push_size(out, n.disk_used(), p.unit),
        N_DISK_TOTAL => push_size(out, n.disk_total, p.unit),
        N_DISK_AVAIL => push_size(out, n.disk_total - n.disk_used(), p.unit),
        N_UPTIME => {
            let ms = node_uptime_ms(c.seed, row as usize);
            if p.time_ms {
                push_u64(out, ms);
            } else {
                push_duration(out, i64::try_from(ms).unwrap_or(i64::MAX));
            }
        }
        _ => return false,
    }
    true
}

fn push_json_string_body(out: &mut Vec<u8>, raw: &[u8]) {
    for &b in raw {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0..0x20 => out.extend_from_slice(format!("\\u{b:04x}").as_bytes()),
            _ => out.push(b),
        }
    }
}

fn needs_escape(raw: &[u8]) -> bool {
    raw.iter().any(|&b| b == b'"' || b == b'\\' || b < 0x20)
}

fn render<T: Copy>(
    out: &mut Vec<u8>,
    p: &CatParams,
    defs: &[Col],
    rows: impl Iterator<Item = T>,
    mut cell: impl FnMut(T, usize, &mut Vec<u8>) -> bool,
) {
    if p.json {
        let prefixes: Vec<Vec<u8>> = p
            .cols
            .iter()
            .enumerate()
            .map(|(i, (_, key))| {
                let mut v = Vec::with_capacity(key.len() + 4);
                v.push(if i == 0 { b'{' } else { b',' });
                v.push(b'"');
                push_json_string_body(&mut v, key.as_bytes());
                v.extend_from_slice(b"\":");
                v
            })
            .collect();
        out.push(b'[');
        let mut first = true;
        for row in rows {
            if !first {
                out.push(b',');
            }
            first = false;
            if prefixes.is_empty() {
                out.push(b'{');
            }
            for (k, (col, _)) in p.cols.iter().enumerate() {
                out.extend_from_slice(&prefixes[k]);
                out.push(b'"');
                let start = out.len();
                if cell(row, *col, out) {
                    if needs_escape(&out[start..]) {
                        let raw = out.split_off(start);
                        push_json_string_body(out, &raw);
                    }
                    out.push(b'"');
                } else {
                    out.truncate(start - 1);
                    out.extend_from_slice(b"null");
                }
            }
            out.push(b'}');
        }
        out.push(b']');
        return;
    }
    // Plain text: collect cells to compute column widths.
    let mut table: Vec<Vec<Vec<u8>>> = Vec::new();
    if p.verbose {
        table.push(
            p.cols
                .iter()
                .map(|(_, key)| key.as_bytes().to_vec())
                .collect(),
        );
    }
    let mut scratch = Vec::new();
    for row in rows {
        let mut cells = Vec::with_capacity(p.cols.len());
        for (col, _) in &p.cols {
            scratch.clear();
            cell(row, *col, &mut scratch);
            cells.push(scratch.clone());
        }
        table.push(cells);
    }
    let widths: Vec<usize> = (0..p.cols.len())
        .map(|k| table.iter().map(|r| r[k].len()).max().unwrap_or(0))
        .collect();
    for row in &table {
        for (k, cell) in row.iter().enumerate() {
            let pad = widths[k] - cell.len();
            let right = defs[p.cols[k].0].right;
            if k > 0 {
                out.push(b' ');
            }
            if right {
                out.resize(out.len() + pad, b' ');
            }
            out.extend_from_slice(cell);
            if !right && k + 1 < row.len() {
                out.resize(out.len() + pad, b' ');
            }
        }
        out.push(b'\n');
    }
}

/// Renders `_cat/indices` for the selected index ids.
pub fn indices_response(c: &Cluster, mask: Option<&[bool]>, p: &CatParams) -> Vec<u8> {
    let rows = (0..c.indices.len() as u32).filter(|&i| {
        mask.is_none_or(|m| m[i as usize])
            && p.health.as_deref().is_none_or(|h| {
                c.indices[i as usize]
                    .health
                    .is_some_and(|ih: Health| ih.as_str() == h)
            })
    });
    let mut out = Vec::with_capacity(c.indices.len() * p.cols.len().max(1) * 24);
    render(&mut out, p, INDEX_COLS, rows, |row, col, out| {
        index_cell(c, row, col, p, out)
    });
    out
}

/// Renders `_cat/shards`, optionally restricted to the indices in `mask`.
pub fn shards_response(c: &Cluster, mask: Option<&[bool]>, p: &CatParams) -> Vec<u8> {
    let rows = c
        .shards
        .iter()
        .filter(|s| mask.is_none_or(|m| m[s.index as usize]));
    let mut out = Vec::with_capacity(c.shards.len() * p.cols.len().max(1) * 22);
    render(&mut out, p, SHARD_COLS, rows, |s, col, out| {
        shard_cell(c, s, col, p, out)
    });
    out
}

/// Renders `_cat/nodes`.
pub fn nodes_response(c: &Cluster, p: &CatParams) -> Vec<u8> {
    let mut out = Vec::with_capacity(c.nodes.len() * p.cols.len().max(1) * 22);
    render(
        &mut out,
        p,
        NODE_COLS,
        0..c.nodes.len() as u32,
        |row, col, out| node_cell(c, row, col, p, out),
    );
    out
}
