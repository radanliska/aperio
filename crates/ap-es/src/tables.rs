//! Column-wise tables of a snapshot (indices, nodes, shards) and the sinks that fill them while a
//! `_cat` response is parsed.

use std::cmp::Ordering;
use std::mem::size_of;
use std::sync::OnceLock;

use ap_api::{IndexRow, NodeAttr, NodeRow};
use rustc_hash::FxHashMap;

use crate::parse::{RowSink, Val};
use crate::search::{RowText, row_values};
use crate::sort::{
    IndexSort, NameOrder, NodeSort, SortCache, SortDir, f64_key, i64_key, perm_by_key,
};

/// Marker for a missing `u64` (closed index, unassigned shard).
pub const NULL_U64: u64 = u64::MAX;
/// Marker for a missing timestamp.
pub const NULL_I64: i64 = i64::MIN;
/// Shard without a (known) node, or index id of a shard whose index is not in the index table.
pub const NONE_ID: u32 = u32::MAX;
/// `IndexTable::health` value of a closed index.
pub const HEALTH_NONE: u8 = 255;

fn opt_u64(v: u64) -> Option<u64> {
    (v != NULL_U64).then_some(v)
}

fn clamp_u32(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// Many strings in one allocation: `data` holds the bytes back to back, `offsets` the ends.
#[derive(Debug)]
pub struct StrArena {
    data: String,
    offsets: Vec<u32>,
}

impl Default for StrArena {
    fn default() -> Self {
        Self {
            data: String::new(),
            offsets: vec![0],
        }
    }
}

impl StrArena {
    /// Reserves room for `items` more strings of `bytes` bytes in total.
    pub fn reserve(&mut self, items: usize, bytes: usize) {
        self.data.reserve(bytes);
        self.offsets.reserve_exact(items);
    }

    pub fn push(&mut self, s: &str) {
        self.data.push_str(s);
        self.close();
    }

    /// Pushes the lowercase form of `s` (Unicode-aware; an ASCII-lowercase input is copied as is).
    pub fn push_lower(&mut self, s: &str) {
        if s.bytes().any(|b| b.is_ascii_uppercase() || b >= 0x80) {
            self.data.push_str(&s.to_lowercase());
        } else {
            self.data.push_str(s);
        }
        self.close();
    }

    /// Appends every string of `other`.
    pub fn extend_from(&mut self, other: &StrArena) {
        let base = u32::try_from(self.data.len()).unwrap_or(u32::MAX);
        self.data.push_str(&other.data);
        self.offsets.extend(
            other
                .offsets
                .iter()
                .skip(1)
                .map(|&o| base.saturating_add(o)),
        );
    }

    fn close(&mut self) {
        // The response size cap keeps the total far below 4 GiB; saturate rather than wrap.
        self.offsets
            .push(u32::try_from(self.data.len()).unwrap_or(u32::MAX));
    }

    pub fn len(&self) -> usize {
        self.offsets.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, i: usize) -> &str {
        match (self.offsets.get(i), self.offsets.get(i + 1)) {
            (Some(&a), Some(&b)) => self.data.get(a as usize..b as usize).unwrap_or(""),
            _ => "",
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        (0..self.len()).map(|i| self.get(i))
    }

    pub fn heap_bytes(&self) -> usize {
        self.data.capacity() + self.offsets.capacity() * size_of::<u32>()
    }
}

/// Health of an index, ordered by severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Health {
    Green = 0,
    Yellow = 1,
    Red = 2,
}

impl Health {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Red => "red",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("green") {
            Some(Self::Green)
        } else if s.eq_ignore_ascii_case("yellow") {
            Some(Self::Yellow)
        } else if s.eq_ignore_ascii_case("red") {
            Some(Self::Red)
        } else {
            None
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Green),
            1 => Some(Self::Yellow),
            2 => Some(Self::Red),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- indices

/// Index columns. Row `i` is index `i` in every column; `names` are unique.
#[derive(Debug)]
pub struct IndexTable {
    pub names: StrArena,
    /// Lowercased names, for case-insensitive filtering without allocating.
    pub names_lc: StrArena,
    pub uuids: StrArena,
    /// [`Health`] code, or [`HEALTH_NONE`] (closed index).
    pub health: Vec<u8>,
    pub closed: Vec<bool>,
    pub pri: Vec<u32>,
    pub rep: Vec<u32>,
    /// [`NULL_U64`] when ES reports no value (closed indices).
    pub docs: Vec<u64>,
    pub store: Vec<u64>,
    pub pri_store: Vec<u64>,
    /// Epoch ms or [`NULL_I64`].
    pub created: Vec<i64>,
    /// Number of shard rows per index (filled when the shard table is attached).
    pub shard_count: Vec<u32>,
    /// Number of unassigned shards per index.
    pub unassigned_count: Vec<u32>,
    pub closed_count: u32,
    /// Sum of `store.size` over all indices that report one (closed indices have none).
    pub store_total: u64,
    /// Sum of `pri.store.size`, same rule.
    pub pri_store_total: u64,
    name_order: NameOrder,
    sorts: SortCache,
    /// The free-text search string of every row (see [`crate::search`]); built on first use.
    search: OnceLock<RowText>,
}

impl Default for IndexTable {
    fn default() -> Self {
        Self {
            names: StrArena::default(),
            names_lc: StrArena::default(),
            uuids: StrArena::default(),
            health: Vec::new(),
            closed: Vec::new(),
            pri: Vec::new(),
            rep: Vec::new(),
            docs: Vec::new(),
            store: Vec::new(),
            pri_store: Vec::new(),
            created: Vec::new(),
            shard_count: Vec::new(),
            unassigned_count: Vec::new(),
            closed_count: 0,
            store_total: 0,
            pri_store_total: 0,
            name_order: NameOrder::default(),
            sorts: SortCache::new(IndexSort::ALL.len()),
            search: OnceLock::new(),
        }
    }
}

/// Sum of the known values (`NULL_U64` entries are skipped), saturating.
fn sum_known(v: &[u64]) -> u64 {
    v.iter()
        .filter(|&&x| x != NULL_U64)
        .fold(0u64, |a, &x| a.saturating_add(x))
}

impl IndexTable {
    pub fn len(&self) -> usize {
        self.health.len()
    }

    pub fn is_empty(&self) -> bool {
        self.health.is_empty()
    }

    pub fn name(&self, i: usize) -> &str {
        self.names.get(i)
    }

    pub fn health_of(&self, i: usize) -> Option<Health> {
        self.health.get(i).copied().and_then(Health::from_code)
    }

    pub fn docs_of(&self, i: usize) -> Option<u64> {
        self.docs.get(i).copied().and_then(opt_u64)
    }

    pub fn store_of(&self, i: usize) -> Option<u64> {
        self.store.get(i).copied().and_then(opt_u64)
    }

    pub fn pri_store_of(&self, i: usize) -> Option<u64> {
        self.pri_store.get(i).copied().and_then(opt_u64)
    }

    pub fn created_of(&self, i: usize) -> Option<i64> {
        self.created.get(i).copied().filter(|&c| c != NULL_I64)
    }

    /// What the free-text filter of the Indices screen searches: the values of every column of
    /// the row, one lowercase string per index. Built once per table, on first use.
    pub fn search_text(&self) -> &RowText {
        self.search.get_or_init(|| {
            RowText::build(self.len(), |i| {
                let mut t = row_values(&self.row(i));
                if self.closed.get(i).copied().unwrap_or(false) {
                    t.push('\n');
                    t.push_str("closed");
                }
                t
            })
        })
    }

    pub fn row(&self, i: usize) -> IndexRow {
        let closed = self.closed.get(i).copied().unwrap_or(false);
        IndexRow {
            name: self.names.get(i).to_owned(),
            uuid: self.uuids.get(i).to_owned(),
            health: self.health_of(i).map(|h| h.as_str().to_owned()),
            status: if closed { "close" } else { "open" }.to_owned(),
            pri: self.pri.get(i).copied().unwrap_or(0),
            rep: self.rep.get(i).copied().unwrap_or(0),
            docs: self.docs_of(i),
            store_bytes: self.store_of(i),
            pri_store_bytes: self.pri_store_of(i),
            created: self.created_of(i),
            indexing_per_s: None,
            search_per_s: None,
        }
    }

    /// Row ids ordered by a rate per second that `rate(index name)` gives (largest first when
    /// `Desc`). Indices without a rate sort last in both directions, ties by name. Not cached:
    /// the rates come with the request.
    pub fn sorted_by_rate(&self, dir: SortDir, rate: impl Fn(&str) -> Option<f64>) -> Box<[u32]> {
        perm_by_key(&self.name_order, dir, |i| {
            rate(self.names.get(i)).and_then(opt_f).map(f64_key)
        })
    }

    /// Row ids in display order for `field`/`dir`; built on first use and cached.
    pub fn sorted(&self, field: IndexSort, dir: SortDir) -> &[u32] {
        let names = &self.name_order;
        self.sorts.get(field as usize, dir, || match field {
            IndexSort::Name => names.perm(dir),
            IndexSort::Health => perm_by_key(names, dir, |i| self.health_of(i).map(|h| h as u64)),
            IndexSort::Status => perm_by_key(names, dir, |i| {
                Some(u64::from(self.closed.get(i).copied().unwrap_or(false)))
            }),
            IndexSort::Pri => perm_by_key(names, dir, |i| self.pri.get(i).map(|&v| u64::from(v))),
            IndexSort::Rep => perm_by_key(names, dir, |i| self.rep.get(i).map(|&v| u64::from(v))),
            IndexSort::Docs => perm_by_key(names, dir, |i| self.docs_of(i)),
            IndexSort::Store => perm_by_key(names, dir, |i| self.store_of(i)),
            IndexSort::Created => perm_by_key(names, dir, |i| self.created_of(i).map(i64_key)),
            // Need the rates (`sorted_by_rate`); by name when asked without them.
            IndexSort::Indexing | IndexSort::Search => names.perm(dir),
        })
    }

    /// Finishes a freshly parsed table: computes the name order and the closed count.
    pub(crate) fn finish(&mut self) {
        self.closed_count = clamp_u32(self.closed.iter().filter(|c| **c).count() as u64);
        self.store_total = sum_known(&self.store);
        self.pri_store_total = sum_known(&self.pri_store);
        self.shard_count = vec![0; self.len()];
        self.unassigned_count = vec![0; self.len()];
        let (names, lc) = (&self.names, &self.names_lc);
        self.name_order = NameOrder::build(self.health.len(), |a, b| {
            lc.get(a as usize)
                .cmp(lc.get(b as usize))
                .then_with(|| names.get(a as usize).cmp(names.get(b as usize)))
        });
    }

    pub fn heap_bytes(&self) -> usize {
        self.names.heap_bytes()
            + self.names_lc.heap_bytes()
            + self.uuids.heap_bytes()
            + self.health.capacity()
            + self.closed.capacity()
            + (self.pri.capacity() + self.rep.capacity()) * 4
            + (self.docs.capacity() + self.store.capacity() + self.pri_store.capacity()) * 8
            + self.created.capacity() * 8
            + (self.shard_count.capacity() + self.unassigned_count.capacity()) * 4
            + self.name_order.order.len() * 8
            + self.sorts.heap_bytes()
            + self.search.get().map_or(0, RowText::heap_bytes)
    }
}

/// Sink for `_cat/indices?h=index,uuid,health,status,pri,rep,docs.count,store.size,pri.store.size,creation.date`.
#[derive(Default)]
pub(crate) struct IndexSink {
    pub table: IndexTable,
}

impl RowSink<10> for IndexSink {
    const KEYS: [&'static str; 10] = [
        "index",
        "uuid",
        "health",
        "status",
        "pri",
        "rep",
        "docs.count",
        "store.size",
        "pri.store.size",
        "creation.date",
    ];

    fn reserve(&mut self, rows: usize) {
        let t = &mut self.table;
        t.names.reserve(rows, rows * 32);
        t.names_lc.reserve(rows, rows * 32);
        t.uuids.reserve(rows, rows * 22);
        t.health.reserve_exact(rows);
        t.closed.reserve_exact(rows);
        t.pri.reserve_exact(rows);
        t.rep.reserve_exact(rows);
        t.docs.reserve_exact(rows);
        t.store.reserve_exact(rows);
        t.pri_store.reserve_exact(rows);
        t.created.reserve_exact(rows);
    }

    fn row(&mut self, c: &[Val<'_>; 10]) {
        let Some(name) = c[0].text() else { return };
        let t = &mut self.table;
        t.names.push(&name);
        t.names_lc.push_lower(&name);
        t.uuids.push(c[1].text_or_none().as_deref().unwrap_or(""));
        let closed = c[3]
            .text()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("close"));
        t.closed.push(closed);
        let health = if closed {
            None
        } else {
            c[2].text().and_then(|s| Health::parse(&s))
        };
        t.health.push(health.map_or(HEALTH_NONE, |h| h as u8));
        t.pri.push(clamp_u32(c[4].u64().unwrap_or(0)));
        t.rep.push(clamp_u32(c[5].u64().unwrap_or(0)));
        t.docs.push(c[6].u64().unwrap_or(NULL_U64));
        t.store.push(c[7].u64().unwrap_or(NULL_U64));
        t.pri_store.push(c[8].u64().unwrap_or(NULL_U64));
        t.created.push(c[9].i64().unwrap_or(NULL_I64));
    }
}

// ---------------------------------------------------------------- nodes

/// Node columns. Percentages and load are `NaN` when ES reports no value.
#[derive(Debug)]
pub struct NodeTable {
    pub names: StrArena,
    pub names_lc: StrArena,
    pub ips: StrArena,
    pub roles: StrArena,
    /// [`role_bits`] of every node (cached at parse time, filtered without allocation).
    pub role_mask: Vec<u16>,
    pub versions: StrArena,
    pub master: Vec<bool>,
    pub heap: Vec<f64>,
    pub ram: Vec<f64>,
    pub cpu: Vec<f64>,
    pub load: Vec<f64>,
    pub disk: Vec<f64>,
    /// Capacities in bytes ([`NULL_U64`] when ES reports none): `heap.max`, `heap.current`,
    /// `ram.max`, `ram.current`, `disk.total`, `disk.used`.
    pub heap_max: Vec<u64>,
    pub heap_used: Vec<u64>,
    pub ram_max: Vec<u64>,
    pub ram_used: Vec<u64>,
    pub disk_total: Vec<u64>,
    pub disk_used: Vec<u64>,
    /// Node uptime in milliseconds (`uptime` with `time=ms`); [`NULL_U64`] when unknown.
    pub uptime_ms: Vec<u64>,
    /// Allocated processors; 0 = unknown (see [`NodeTable::set_cores`]).
    pub cores: Vec<u16>,
    /// Shard copies on each node and how many of them are primaries (set by
    /// [`NodeTable::set_shard_counts`]; empty = unknown, counted as 0).
    pub shard_count: Vec<u32>,
    pub primary_count: Vec<u32>,
    /// Node attributes (`_cat/nodeattrs`); empty when none were read.
    pub attrs: NodeAttrs,
    name_order: NameOrder,
    sorts: SortCache,
    /// The free-text search string of every row (see [`crate::search`]); built on first use.
    search: OnceLock<RowText>,
}

impl Default for NodeTable {
    fn default() -> Self {
        Self {
            names: StrArena::default(),
            names_lc: StrArena::default(),
            ips: StrArena::default(),
            roles: StrArena::default(),
            role_mask: Vec::new(),
            versions: StrArena::default(),
            master: Vec::new(),
            heap: Vec::new(),
            ram: Vec::new(),
            cpu: Vec::new(),
            load: Vec::new(),
            disk: Vec::new(),
            heap_max: Vec::new(),
            heap_used: Vec::new(),
            ram_max: Vec::new(),
            ram_used: Vec::new(),
            disk_total: Vec::new(),
            disk_used: Vec::new(),
            uptime_ms: Vec::new(),
            cores: Vec::new(),
            shard_count: Vec::new(),
            primary_count: Vec::new(),
            attrs: NodeAttrs::default(),
            name_order: NameOrder::default(),
            sorts: SortCache::new(NodeSort::ALL.len()),
            search: OnceLock::new(),
        }
    }
}

fn opt_f(v: f64) -> Option<f64> {
    (!v.is_nan()).then_some(v)
}

fn opt_u(v: u64) -> Option<u64> {
    (v != NULL_U64).then_some(v)
}

/// Compares dotted version strings numerically segment by segment, falling back to text.
fn version_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = a.split(['.', '-']);
    let mut ib = b.split(['.', '-']);
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    _ => x.cmp(y),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

/// IPv4 addresses compare numerically and sort before anything else; the rest compares as text.
fn ip_cmp(a: &str, b: &str) -> Ordering {
    match (
        a.parse::<std::net::Ipv4Addr>(),
        b.parse::<std::net::Ipv4Addr>(),
    ) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

impl NodeTable {
    pub fn len(&self) -> usize {
        self.master.len()
    }

    pub fn is_empty(&self) -> bool {
        self.master.is_empty()
    }

    pub fn name(&self, i: usize) -> &str {
        self.names.get(i)
    }

    /// What the free-text filter of the Nodes screen searches: the values of every column of the
    /// row plus the name of each role, one lowercase string per node. Built once per table, on
    /// first use (after the attributes, processor and shard counts are set).
    pub fn search_text(&self) -> &RowText {
        self.search.get_or_init(|| {
            RowText::build(self.len(), |i| {
                let mut t = row_values(&self.row(i));
                for word in role_words(self.roles.get(i)) {
                    t.push('\n');
                    t.push_str(word);
                }
                t
            })
        })
    }

    /// Forgets the search strings, for tests that change the table after the snapshot was built.
    #[cfg(test)]
    pub(crate) fn reset_search(&mut self) {
        self.search = OnceLock::new();
    }

    pub fn row(&self, i: usize) -> NodeRow {
        let f = |col: &Vec<f64>| col.get(i).copied().and_then(opt_f);
        let b = |col: &Vec<u64>| col.get(i).copied().and_then(opt_u);
        NodeRow {
            name: self.names.get(i).to_owned(),
            ip: self.ips.get(i).to_owned(),
            roles: self.roles.get(i).to_owned(),
            master: self.master.get(i).copied().unwrap_or(false),
            heap_pct: f(&self.heap),
            ram_pct: f(&self.ram),
            cpu_pct: f(&self.cpu),
            load_1m: f(&self.load),
            disk_pct: f(&self.disk),
            heap_max_bytes: b(&self.heap_max),
            heap_used_bytes: b(&self.heap_used),
            ram_max_bytes: b(&self.ram_max),
            ram_used_bytes: b(&self.ram_used),
            disk_total_bytes: b(&self.disk_total),
            disk_used_bytes: b(&self.disk_used),
            uptime_ms: b(&self.uptime_ms),
            cpu_count: self.cores.get(i).copied().filter(|&c| c > 0).map(u32::from),
            shards: self.shard_count.get(i).copied().unwrap_or(0),
            shards_primary: self.primary_count.get(i).copied().unwrap_or(0),
            version: self.versions.get(i).to_owned(),
            zone: self.attrs.get(i, ZONE_ATTR).map(str::to_owned),
            attrs: self
                .attrs
                .of(i)
                .map(|(name, value)| NodeAttr {
                    name: name.to_owned(),
                    value: value.to_owned(),
                })
                .collect(),
            disk_marks: None,
        }
    }

    /// Node rows that know nothing but their names (taken from the shard list when `_cat/nodes`
    /// is refused): no address, roles, version or capacity figures.
    pub fn from_names<'a>(names: impl Iterator<Item = &'a str>) -> Self {
        let mut t = Self::default();
        for name in names {
            t.names.push(name);
            t.names_lc.push_lower(name);
            t.ips.push("");
            t.roles.push("");
            t.versions.push("");
            t.role_mask.push(0);
            t.master.push(false);
            for col in [
                &mut t.heap,
                &mut t.ram,
                &mut t.cpu,
                &mut t.load,
                &mut t.disk,
            ] {
                col.push(f64::NAN);
            }
            for col in [
                &mut t.heap_max,
                &mut t.heap_used,
                &mut t.ram_max,
                &mut t.ram_used,
                &mut t.disk_total,
                &mut t.disk_used,
                &mut t.uptime_ms,
            ] {
                col.push(NULL_U64);
            }
            t.cores.push(0);
        }
        t.finish();
        t
    }

    /// Sets the allocated processors of every node from `cores(name)`; `None` or 0 = unknown.
    pub fn set_cores(&mut self, cores: impl Fn(&str) -> Option<u32>) {
        self.cores = (0..self.len())
            .map(|i| cores(self.names.get(i)).map_or(0, |c| u16::try_from(c).unwrap_or(u16::MAX)))
            .collect();
    }

    /// Sets the shard copies per node (all, and the primaries among them); both slices hold one
    /// entry per node.
    pub fn set_shard_counts(&mut self, all: Vec<u32>, primaries: Vec<u32>) {
        debug_assert_eq!(all.len(), self.len());
        debug_assert_eq!(primaries.len(), self.len());
        self.shard_count = all;
        self.primary_count = primaries;
    }

    /// Names of the nodes without a known processor count.
    pub fn names_without_cores(&self) -> impl Iterator<Item = &str> {
        (0..self.len())
            .filter(|&i| self.cores.get(i).is_none_or(|&c| c == 0))
            .map(|i| self.names.get(i))
    }

    /// Index of the elected master, if any.
    pub fn master_index(&self) -> Option<usize> {
        self.master.iter().position(|m| *m)
    }

    /// Row ids in display order. `master` asc lists the elected master first.
    pub fn sorted(&self, field: NodeSort, dir: SortDir) -> &[u32] {
        let names = &self.name_order;
        self.sorts.get(field as usize, dir, || {
            let float = |col: &Vec<f64>| {
                perm_by_key(names, dir, |i| {
                    col.get(i).copied().and_then(opt_f).map(f64_key)
                })
            };
            // Ranks of a text column under a comparator; nodes are few, so a plain sort is fine.
            let by_text = |cmp: fn(&str, &str) -> Ordering, col: &StrArena| {
                let order = NameOrder::build(self.len(), |a, b| {
                    cmp(col.get(a as usize), col.get(b as usize))
                });
                perm_by_key(names, dir, |i| order.rank.get(i).map(|&r| u64::from(r)))
            };
            match field {
                NodeSort::Name => names.perm(dir),
                NodeSort::Ip => by_text(ip_cmp, &self.ips),
                NodeSort::Version => by_text(version_cmp, &self.versions),
                NodeSort::Master => perm_by_key(names, dir, |i| {
                    Some(u64::from(!self.master.get(i).copied().unwrap_or(false)))
                }),
                NodeSort::Heap => float(&self.heap),
                NodeSort::Ram => float(&self.ram),
                NodeSort::Cpu => float(&self.cpu),
                NodeSort::Load => float(&self.load),
                NodeSort::Disk => float(&self.disk),
                NodeSort::Shards => perm_by_key(names, dir, |i| {
                    Some(u64::from(self.shard_count.get(i).copied().unwrap_or(0)))
                }),
                NodeSort::Uptime => perm_by_key(names, dir, |i| {
                    self.uptime_ms.get(i).copied().and_then(opt_u)
                }),
                NodeSort::Roles => by_text(|a, b| a.cmp(b), &self.roles),
                NodeSort::Zone => {
                    // The zones in text order give each node a rank; nodes without a zone are last.
                    let mut zones: Vec<&str> = (0..self.len())
                        .filter_map(|i| self.attrs.get(i, ZONE_ATTR))
                        .collect();
                    zones.sort_unstable();
                    zones.dedup();
                    perm_by_key(names, dir, |i| {
                        self.attrs
                            .get(i, ZONE_ATTR)
                            .and_then(|z| zones.binary_search(&z).ok())
                            .map(|r| r as u64)
                    })
                }
                // Need the watermarks (`sorted_by_watermark`) or the rates (`sorted_by_rate`); by
                // name when asked without them.
                NodeSort::Watermark
                | NodeSort::Indexing
                | NodeSort::Search
                | NodeSort::NetRx
                | NodeSort::NetTx
                | NodeSort::NetRxTotal
                | NodeSort::NetTxTotal
                | NodeSort::Fill => names.perm(dir),
            }
        })
    }

    /// Row ids ordered by the distance to the next disk watermark (smallest first when `Asc`; a
    /// node past flood stage has a negative distance and comes first). Nodes without disk figures
    /// sort last in both directions, ties by name. Not cached: the marks come with the request.
    pub fn sorted_by_watermark(
        &self,
        dir: SortDir,
        marks: impl Fn(u64) -> Option<ap_api::DiskMarks>,
    ) -> Box<[u32]> {
        perm_by_key(&self.name_order, dir, |i| {
            let total = self.disk_total.get(i).copied().and_then(opt_u)?;
            let used = self.disk_used.get(i).copied().and_then(opt_u)?;
            let m = marks(total)?;
            Some(i64_key(crate::watermarks::distance_to_next(used, &m)))
        })
    }

    /// Row ids ordered by a rate per second that `rate(node name)` gives (largest first when
    /// `Desc`). Nodes without a rate sort last in both directions, ties by name. Not cached: the
    /// rates come with the request.
    pub fn sorted_by_rate(&self, dir: SortDir, rate: impl Fn(&str) -> Option<f64>) -> Box<[u32]> {
        perm_by_key(&self.name_order, dir, |i| {
            rate(self.names.get(i)).and_then(opt_f).map(f64_key)
        })
    }

    pub(crate) fn finish(&mut self) {
        let (names, lc) = (&self.names, &self.names_lc);
        self.name_order = NameOrder::build(self.master.len(), |a, b| {
            lc.get(a as usize)
                .cmp(lc.get(b as usize))
                .then_with(|| names.get(a as usize).cmp(names.get(b as usize)))
        });
    }

    pub fn heap_bytes(&self) -> usize {
        self.names.heap_bytes()
            + self.names_lc.heap_bytes()
            + self.ips.heap_bytes()
            + self.roles.heap_bytes()
            + self.versions.heap_bytes()
            + self.master.capacity()
            + self.role_mask.capacity() * 2
            + 5 * self.heap.capacity() * 8
            + 6 * self.heap_max.capacity() * 8
            + self.cores.capacity() * 2
            + (self.shard_count.capacity() + self.primary_count.capacity()) * 4
            + self.attrs.heap_bytes()
            + self.name_order.order.len() * 8
            + self.sorts.heap_bytes()
            + self.search.get().map_or(0, RowText::heap_bytes)
    }
}

/// The attribute that the Zone column and the planned-move pairing use.
pub const ZONE_ATTR: &str = "zone";

/// Node attributes in compact form: names and values are interned once, every node holds a
/// slice of `(name, value)` positions, sorted by name.
#[derive(Debug, Default)]
pub struct NodeAttrs {
    names: Vec<Box<str>>,
    values: Vec<Box<str>>,
    pairs: Vec<(u16, u16)>,
    /// `pairs[off[i]..off[i + 1]]` belong to node `i`; empty when no attribute was read.
    off: Vec<u32>,
}

impl NodeAttrs {
    /// Builds the table for `nodes` nodes from `(node position, name, value)` triples; triples
    /// with an unknown node (`None`) are skipped.
    pub fn build<'a>(
        nodes: usize,
        rows: impl Iterator<Item = (Option<usize>, &'a str, &'a str)>,
    ) -> Self {
        fn intern(pool: &mut Vec<Box<str>>, ix: &mut FxHashMap<Box<str>, u16>, s: &str) -> u16 {
            if let Some(&i) = ix.get(s) {
                return i;
            }
            let i = u16::try_from(pool.len()).unwrap_or(u16::MAX);
            if i == u16::MAX {
                return i;
            }
            pool.push(s.into());
            ix.insert(s.into(), i);
            i
        }
        let mut t = Self::default();
        let (mut nix, mut vix) = (FxHashMap::default(), FxHashMap::default());
        let mut per: Vec<Vec<(u16, u16)>> = vec![Vec::new(); nodes];
        for (node, name, value) in rows {
            let Some(list) = node.and_then(|n| per.get_mut(n)) else {
                continue;
            };
            let (n, v) = (
                intern(&mut t.names, &mut nix, name),
                intern(&mut t.values, &mut vix, value),
            );
            if n != u16::MAX && v != u16::MAX {
                list.push((n, v));
            }
        }
        if per.iter().all(Vec::is_empty) {
            return t;
        }
        t.off.reserve(nodes + 1);
        t.off.push(0);
        for mut list in per {
            list.sort_by(|a, b| t.names[a.0 as usize].cmp(&t.names[b.0 as usize]));
            t.pairs.extend(list);
            t.off.push(u32::try_from(t.pairs.len()).unwrap_or(u32::MAX));
        }
        t.names.shrink_to_fit();
        t.values.shrink_to_fit();
        t.pairs.shrink_to_fit();
        t
    }

    /// True when at least one node has an attribute.
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// The attributes of node `i`, sorted by name.
    pub fn of(&self, i: usize) -> impl Iterator<Item = (&str, &str)> {
        let range = match (self.off.get(i), self.off.get(i + 1)) {
            (Some(&a), Some(&b)) => a as usize..b as usize,
            _ => 0..0,
        };
        self.pairs[range]
            .iter()
            .map(|&(n, v)| (&*self.names[n as usize], &*self.values[v as usize]))
    }

    /// The value of attribute `name` of node `i`.
    pub fn get(&self, i: usize, name: &str) -> Option<&str> {
        self.of(i).find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    pub fn heap_bytes(&self) -> usize {
        let strs = |p: &Vec<Box<str>>| p.iter().map(|s| s.len() + 16).sum::<usize>();
        strs(&self.names) + strs(&self.values) + self.pairs.capacity() * 4 + self.off.capacity() * 4
    }
}

/// Role filter bits (`GET nodes?role=`), one per role name.
pub mod role {
    pub const COLD: u16 = 1;
    pub const DATA: u16 = 1 << 1;
    pub const FROZEN: u16 = 1 << 2;
    pub const HOT: u16 = 1 << 3;
    pub const INGEST: u16 = 1 << 4;
    pub const ML: u16 = 1 << 5;
    pub const MASTER: u16 = 1 << 6;
    pub const REMOTE: u16 = 1 << 7;
    pub const CONTENT: u16 = 1 << 8;
    pub const TRANSFORM: u16 = 1 << 9;
    pub const VOTING_ONLY: u16 = 1 << 10;
    pub const WARM: u16 = 1 << 11;
    /// Virtual: set when the node has none of the roles in [`WORK`].
    pub const COORDINATING: u16 = 1 << 12;
    /// Roles that make a node more than a coordinating node (`remote` and `voting_only` do not).
    pub const WORK: u16 =
        COLD | DATA | FROZEN | HOT | INGEST | ML | MASTER | CONTENT | TRANSFORM | WARM;

    /// Role name of the `role` query parameter to its bit.
    pub fn bit(name: &str) -> Option<u16> {
        Some(match name {
            "cold" => COLD,
            "data" => DATA,
            "frozen" => FROZEN,
            "hot" => HOT,
            "ingest" => INGEST,
            "ml" => ML,
            "master" => MASTER,
            "remote" => REMOTE,
            "content" => CONTENT,
            "transform" => TRANSFORM,
            "voting_only" => VOTING_ONLY,
            "warm" => WARM,
            "coordinating" => COORDINATING,
            _ => return None,
        })
    }
}

/// The names of the roles in a `node.role` string (`hs`, `-`): the role name with and without its
/// `data_` prefix, and the words the screen's tooltips use.
pub fn role_words(letters: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    for c in letters.chars() {
        out.extend_from_slice(match c {
            'c' => &["data_cold", "cold", "data cold"][..],
            'd' => &["data"],
            'f' => &["data_frozen", "frozen", "data frozen"],
            'h' => &["data_hot", "hot", "data hot"],
            'i' => &["ingest"],
            'l' => &["ml", "machine learning"],
            'm' => &["master", "master-eligible"],
            'r' => &["remote_cluster_client", "remote", "remote cluster client"],
            's' => &["data_content", "content", "data content"],
            't' => &["transform"],
            'v' => &["voting_only", "voting only"],
            'w' => &["data_warm", "warm", "data warm"],
            _ => &[],
        });
    }
    if role_bits(letters) & role::COORDINATING != 0 {
        out.extend_from_slice(&["coordinating", "coordinating only"]);
    }
    out
}

/// The role bits of a `node.role` string (`dim`, `hs`, `-`), including the virtual coordinating bit.
pub fn role_bits(letters: &str) -> u16 {
    let mut m = 0u16;
    for c in letters.chars() {
        m |= match c {
            'c' => role::COLD,
            'd' => role::DATA,
            'f' => role::FROZEN,
            'h' => role::HOT,
            'i' => role::INGEST,
            'l' => role::ML,
            'm' => role::MASTER,
            'r' => role::REMOTE,
            's' => role::CONTENT,
            't' => role::TRANSFORM,
            'v' => role::VOTING_ONLY,
            'w' => role::WARM,
            _ => 0,
        };
    }
    if m & role::WORK == 0 {
        m |= role::COORDINATING;
    }
    m
}

/// Sink for `_cat/nodes?h=name,ip,node.role,master,heap.percent,ram.percent,cpu,load_1m,disk.used_percent,version,heap.max,heap.current,ram.max,ram.current,disk.total,disk.used,uptime`.
#[derive(Default)]
pub(crate) struct NodeSink {
    pub table: NodeTable,
}

impl RowSink<17> for NodeSink {
    const KEYS: [&'static str; 17] = [
        "name",
        "ip",
        "node.role",
        "master",
        "heap.percent",
        "ram.percent",
        "cpu",
        "load_1m",
        "disk.used_percent",
        "version",
        "heap.max",
        "heap.current",
        "ram.max",
        "ram.current",
        "disk.total",
        "disk.used",
        "uptime",
    ];

    fn reserve(&mut self, rows: usize) {
        let t = &mut self.table;
        t.names.reserve(rows, rows * 24);
        t.names_lc.reserve(rows, rows * 24);
        t.ips.reserve(rows, rows * 12);
        t.roles.reserve(rows, rows * 4);
        t.versions.reserve(rows, rows * 8);
        t.master.reserve_exact(rows);
        t.role_mask.reserve_exact(rows);
        for col in [
            &mut t.heap,
            &mut t.ram,
            &mut t.cpu,
            &mut t.load,
            &mut t.disk,
        ] {
            col.reserve_exact(rows);
        }
        for col in [
            &mut t.heap_max,
            &mut t.heap_used,
            &mut t.ram_max,
            &mut t.ram_used,
            &mut t.disk_total,
            &mut t.disk_used,
            &mut t.uptime_ms,
        ] {
            col.reserve_exact(rows);
        }
    }

    fn row(&mut self, c: &[Val<'_>; 17]) {
        let Some(name) = c[0].text() else { return };
        let t = &mut self.table;
        t.names.push(&name);
        t.names_lc.push_lower(&name);
        t.ips.push(c[1].text_or_none().as_deref().unwrap_or(""));
        let roles = c[2].text();
        t.roles.push(roles.as_deref().unwrap_or(""));
        t.role_mask.push(role_bits(roles.as_deref().unwrap_or("")));
        t.master.push(c[3].text().is_some_and(|m| m == "*"));
        t.heap.push(c[4].f64().unwrap_or(f64::NAN));
        t.ram.push(c[5].f64().unwrap_or(f64::NAN));
        t.cpu.push(c[6].f64().unwrap_or(f64::NAN));
        t.load.push(c[7].f64().unwrap_or(f64::NAN));
        t.disk.push(c[8].f64().unwrap_or(f64::NAN));
        t.versions
            .push(c[9].text_or_none().as_deref().unwrap_or(""));
        t.heap_max.push(c[10].u64().unwrap_or(NULL_U64));
        t.heap_used.push(c[11].u64().unwrap_or(NULL_U64));
        t.ram_max.push(c[12].u64().unwrap_or(NULL_U64));
        t.ram_used.push(c[13].u64().unwrap_or(NULL_U64));
        t.disk_total.push(c[14].u64().unwrap_or(NULL_U64));
        t.disk_used.push(c[15].u64().unwrap_or(NULL_U64));
        t.uptime_ms.push(c[16].duration_ms().unwrap_or(NULL_U64));
        t.cores.push(0);
    }
}

// ---------------------------------------------------------------- shards

/// Lifecycle state of a shard copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ShardState {
    Started = 0,
    Initializing = 1,
    Relocating = 2,
    Unassigned = 3,
    Unknown = 4,
}

impl ShardState {
    pub fn parse(s: &str) -> Self {
        let s = s.trim();
        if s.eq_ignore_ascii_case("started") {
            Self::Started
        } else if s.eq_ignore_ascii_case("initializing") {
            Self::Initializing
        } else if s.eq_ignore_ascii_case("relocating") {
            Self::Relocating
        } else if s.eq_ignore_ascii_case("unassigned") {
            Self::Unassigned
        } else {
            Self::Unknown
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "STARTED",
            Self::Initializing => "INITIALIZING",
            Self::Relocating => "RELOCATING",
            Self::Unassigned => "UNASSIGNED",
            Self::Unknown => "UNKNOWN",
        }
    }

    fn from_bits(bits: u8) -> Self {
        match bits & STATE_MASK {
            0 => Self::Started,
            1 => Self::Initializing,
            2 => Self::Relocating,
            3 => Self::Unassigned,
            _ => Self::Unknown,
        }
    }
}

/// Bit of a shard state in [`ShardTable::index_states`] and in the `shard_state` filter.
/// An unknown state counts as initializing (not yet started), like in the overview.
pub const fn state_bit(state: ShardState) -> u8 {
    match state {
        ShardState::Unassigned => 1,
        ShardState::Relocating => 2,
        ShardState::Initializing | ShardState::Unknown => 4,
        ShardState::Started => 8,
    }
}

const STATE_MASK: u8 = 0b0111;
const PRIMARY_BIT: u8 = 0b1000;

/// Totals over the shard table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShardCounts {
    pub total: u32,
    pub primaries: u32,
    pub started: u32,
    pub initializing: u32,
    pub relocating: u32,
    pub unassigned: u32,
}

/// One row per shard copy (about 27 bytes per row). Rows keep the order ES returned them in.
/// Stage 3 can add a per-index offset table (counting sort on `index`) on top of this layout.
#[derive(Debug, Default)]
pub struct ShardTable {
    /// Row id into the index table, or [`NONE_ID`].
    pub index: Vec<u32>,
    /// Row id into the node table, or [`NONE_ID`] (unassigned or node not in the node table).
    pub node: Vec<u32>,
    /// Shard number.
    pub shard: Vec<u16>,
    /// Bits 0-2: [`ShardState`]; bit 3: primary.
    pub kind: Vec<u8>,
    /// [`NULL_U64`] when ES reports no value.
    pub docs: Vec<u64>,
    pub store: Vec<u64>,
    /// 0 = none, otherwise 1 + position in `reasons`; code 254 collects overflow.
    pub reason: Vec<u8>,
    /// Distinct `unassigned.reason` values.
    pub reasons: Vec<Box<str>>,
    pub counts: ShardCounts,
    /// Relocation targets: `(shard row, node id)` sorted by row, only for RELOCATING rows
    /// whose target node is known. The node id is [`NONE_ID`] when the target is not in the
    /// node table.
    pub relocating_to: Vec<(u32, u32)>,
    /// Per index (same positions as the index table): the [`state_bit`]s of its shard copies,
    /// filled when the snapshot is assembled. Empty for a bare table.
    pub index_states: Vec<u8>,
    by_index: OnceLock<ShardsByIndex>,
    sigs: OnceLock<Vec<u64>>,
}

/// Shard rows grouped by index (CSR layout), built on first use. Rows keep the table order
/// within one index; rows whose index is unknown are left out.
#[derive(Debug, Default)]
pub struct ShardsByIndex {
    offsets: Vec<u32>,
    rows: Vec<u32>,
}

impl ShardsByIndex {
    /// Shard rows of index `index` (empty for closed indices and unknown ids).
    pub fn of(&self, index: usize) -> &[u32] {
        match (self.offsets.get(index), self.offsets.get(index + 1)) {
            (Some(&a), Some(&b)) => self.rows.get(a as usize..b as usize).unwrap_or(&[]),
            _ => &[],
        }
    }

    fn heap_bytes(&self) -> usize {
        (self.offsets.capacity() + self.rows.capacity()) * 4
    }
}

const MAX_REASONS: usize = 253;
const OVERFLOW_REASON: u8 = 254;

impl ShardTable {
    pub fn len(&self) -> usize {
        self.kind.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kind.is_empty()
    }

    pub fn state(&self, i: usize) -> ShardState {
        ShardState::from_bits(self.kind.get(i).copied().unwrap_or(STATE_MASK))
    }

    pub fn is_primary(&self, i: usize) -> bool {
        self.kind.get(i).is_some_and(|k| k & PRIMARY_BIT != 0)
    }

    pub fn reason_of(&self, i: usize) -> Option<&str> {
        match self.reason.get(i).copied()? {
            0 => None,
            code => Some(
                self.reasons
                    .get(usize::from(code) - 1)
                    .map_or("OTHER", |r| &**r),
            ),
        }
    }

    /// Target node id of a relocating shard row, if recorded.
    pub fn relocating_target(&self, i: usize) -> Option<u32> {
        let i = u32::try_from(i).ok()?;
        let pos = self
            .relocating_to
            .binary_search_by_key(&i, |&(r, _)| r)
            .ok()?;
        Some(self.relocating_to[pos].1)
    }

    /// Shard rows grouped by index; `n_indices` is the length of the index table of the same
    /// snapshot. Built once (counting sort over the index column) and then shared.
    pub fn by_index(&self, n_indices: usize) -> &ShardsByIndex {
        self.by_index.get_or_init(|| {
            let mut offsets = vec![0u32; n_indices + 1];
            for &ix in &self.index {
                if (ix as usize) < n_indices {
                    offsets[ix as usize + 1] += 1;
                }
            }
            for i in 0..n_indices {
                offsets[i + 1] += offsets[i];
            }
            let mut fill = offsets.clone();
            let mut rows = vec![0u32; offsets[n_indices] as usize];
            for (row, &ix) in self.index.iter().enumerate() {
                if (ix as usize) < n_indices {
                    let at = &mut fill[ix as usize];
                    rows[*at as usize] = row as u32;
                    *at += 1;
                }
            }
            ShardsByIndex { offsets, rows }
        })
    }

    /// A per-snapshot cache slot for derived per-index data (used by the diff); `init` runs once.
    pub fn cached_sigs(&self, init: impl FnOnce() -> Vec<u64>) -> &[u64] {
        self.sigs.get_or_init(init)
    }

    pub fn heap_bytes(&self) -> usize {
        (self.index.capacity() + self.node.capacity()) * 4
            + self.shard.capacity() * 2
            + self.kind.capacity()
            + (self.docs.capacity() + self.store.capacity()) * 8
            + self.reason.capacity()
            + self.relocating_to.capacity() * 8
            + self.index_states.capacity()
            + self.by_index.get().map_or(0, ShardsByIndex::heap_bytes)
            + self.sigs.get().map_or(0, |s| s.capacity() * 8)
    }
}

/// Assigns dense ids to strings with a fast path for runs of the same value.
#[derive(Default)]
struct Interner {
    names: Vec<Box<str>>,
    map: FxHashMap<Box<str>, u32>,
    last: u32,
}

impl Interner {
    fn intern(&mut self, s: &str) -> u32 {
        if let Some(n) = self.names.get(self.last as usize)
            && &**n == s
        {
            return self.last;
        }
        let id = match self.map.get(s) {
            Some(&id) => id,
            None => {
                let id = u32::try_from(self.names.len()).unwrap_or(u32::MAX);
                self.names.push(s.into());
                self.map.insert(s.into(), id);
                id
            }
        };
        self.last = id;
        id
    }
}

/// Output of the shard parser: the table with parser-local index and node ids, plus the names
/// those ids stand for. [`crate::snapshot`] remaps them to the final tables.
pub(crate) struct RawShards {
    pub table: ShardTable,
    pub index_names: Vec<Box<str>>,
    pub node_names: Vec<Box<str>>,
}

/// Sink for `_cat/shards?h=index,shard,prirep,state,docs,store,node,unassigned.reason`.
#[derive(Default)]
pub(crate) struct ShardSink {
    table: ShardTable,
    indices: Interner,
    nodes: Interner,
    reasons: Interner,
}

impl ShardSink {
    pub fn finish(self) -> RawShards {
        let mut table = self.table;
        table.reasons = self.reasons.names;
        RawShards {
            table,
            index_names: self.indices.names,
            node_names: self.nodes.names,
        }
    }
}

impl RowSink<8> for ShardSink {
    const KEYS: [&'static str; 8] = [
        "index",
        "shard",
        "prirep",
        "state",
        "docs",
        "store",
        "node",
        "unassigned.reason",
    ];

    fn reserve(&mut self, rows: usize) {
        let t = &mut self.table;
        t.index.reserve_exact(rows);
        t.node.reserve_exact(rows);
        t.shard.reserve_exact(rows);
        t.kind.reserve_exact(rows);
        t.docs.reserve_exact(rows);
        t.store.reserve_exact(rows);
        t.reason.reserve_exact(rows);
    }

    fn row(&mut self, c: &[Val<'_>; 8]) {
        let Some(index) = c[0].text() else { return };
        let state = c[3]
            .text()
            .map_or(ShardState::Unknown, |s| ShardState::parse(&s));
        let primary = c[2].text().is_some_and(|p| p.starts_with(['p', 'P']));
        let mut target = None;
        let node = match c[6].text_or_none() {
            // Relocating shards read `source -> ip id target`; the shard still lives on the source.
            Some(n) => {
                if state == ShardState::Relocating
                    && let Some((_, rest)) = n.split_once(" -> ")
                    // `ip id target`: the node name is everything after the second space.
                    && let Some(name) = rest.splitn(3, ' ').nth(2)
                    && !name.trim().is_empty()
                {
                    target = Some(self.nodes.intern(name.trim()));
                }
                self.nodes
                    .intern(n.split(" -> ").next().unwrap_or(&n).trim())
            }
            None => NONE_ID,
        };
        let reason = match c[7].text_or_none() {
            Some(r) => {
                if self.reasons.names.len() >= MAX_REASONS && !self.reasons.map.contains_key(&*r) {
                    OVERFLOW_REASON
                } else {
                    (self.reasons.intern(&r) + 1) as u8
                }
            }
            None => 0,
        };
        let t = &mut self.table;
        if let Some(target) = target {
            t.relocating_to
                .push((u32::try_from(t.index.len()).unwrap_or(u32::MAX), target));
        }
        t.index.push(self.indices.intern(&index));
        t.node.push(node);
        t.shard
            .push(u16::try_from(c[1].u64().unwrap_or(0)).unwrap_or(u16::MAX));
        t.kind
            .push(state as u8 | if primary { PRIMARY_BIT } else { 0 });
        t.docs.push(c[4].u64().unwrap_or(NULL_U64));
        t.store.push(c[5].u64().unwrap_or(NULL_U64));
        t.reason.push(reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_roundtrip() {
        let mut a = StrArena::default();
        a.push("abc");
        a.push("");
        a.push_lower("AbÇ");
        assert_eq!(a.len(), 3);
        assert_eq!(a.get(0), "abc");
        assert_eq!(a.get(1), "");
        assert_eq!(a.get(2), "abç");
        assert_eq!(a.get(9), "");
    }

    #[test]
    fn version_and_ip_ordering() {
        assert_eq!(version_cmp("8.9.0", "8.15.0"), Ordering::Less);
        assert_eq!(version_cmp("9.0.0", "8.15.0"), Ordering::Greater);
        assert_eq!(version_cmp("8.15.0", "8.15.0"), Ordering::Equal);
        assert_eq!(ip_cmp("10.0.0.2", "10.0.0.10"), Ordering::Less);
        assert_eq!(ip_cmp("10.0.0.1", "fe80::1"), Ordering::Less);
    }
}
