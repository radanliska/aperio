//! Sort fields, directions, and the lazily built, cached sort permutations.
//!
//! A permutation is a boxed `[u32]` of row ids in display order (4 bytes per row). Building one
//! sorts `(key, name_rank)` pairs of plain integers, so ties fall back to the name order for free
//! and no string is compared (the name order itself is computed once per snapshot).

use std::cmp::Ordering;
use std::sync::OnceLock;

use crate::query::QueryError;

/// Sort direction (`dir=asc|desc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    /// `None` or an empty value means ascending.
    pub fn parse(value: Option<&str>) -> Result<Self, QueryError> {
        match value.map(str::trim) {
            None | Some("") => Ok(Self::Asc),
            Some(v) if v.eq_ignore_ascii_case("asc") => Ok(Self::Asc),
            Some(v) if v.eq_ignore_ascii_case("desc") => Ok(Self::Desc),
            Some(v) => Err(QueryError::BadRequest(format!(
                "invalid dir {v:?} (use asc or desc)"
            ))),
        }
    }
}

/// Sort fields of the index list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexSort {
    Name,
    Health,
    Status,
    Pri,
    Rep,
    Docs,
    Store,
    Created,
    /// Indexing and search rate per second: they come from the sampled counters, so the index
    /// window sorts them itself (see `IndexTable::sorted_by_rate`).
    Indexing,
    Search,
}

impl IndexSort {
    pub const ALL: [IndexSort; 10] = [
        Self::Name,
        Self::Health,
        Self::Status,
        Self::Pri,
        Self::Rep,
        Self::Docs,
        Self::Store,
        Self::Created,
        Self::Indexing,
        Self::Search,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Health => "health",
            Self::Status => "status",
            Self::Pri => "pri",
            Self::Rep => "rep",
            Self::Docs => "docs",
            Self::Store => "store",
            Self::Created => "created",
            Self::Indexing => "indexing",
            Self::Search => "search",
        }
    }

    pub fn parse(value: Option<&str>) -> Result<Self, QueryError> {
        match value.map(str::trim) {
            None | Some("") => Ok(Self::Name),
            Some(v) => Self::ALL
                .into_iter()
                .find(|f| f.as_str().eq_ignore_ascii_case(v))
                .ok_or_else(|| {
                    QueryError::BadRequest(format!(
                        "unknown sort field {v:?} (use name, health, status, pri, rep, docs, store, created, indexing, search)"
                    ))
                }),
        }
    }
}

/// Sort fields of the node list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeSort {
    Name,
    Ip,
    Master,
    Heap,
    Ram,
    Cpu,
    Load,
    Disk,
    Shards,
    /// Distance to the next disk watermark; needs the watermarks, so the node window sorts it
    /// itself (see `NodeTable::sorted_by_watermark`).
    Watermark,
    Version,
    Roles,
    Zone,
    /// Node uptime; the shortest first when ascending.
    Uptime,
    /// Indexing and search rate per second: they come from the sampled counters of Rates, so the
    /// node window sorts them itself (see `NodeTable::sorted_by_rate`).
    Indexing,
    Search,
    /// Network traffic of the node (bytes per second and totals, received and sent): they come
    /// from the sampled counters of `nodenet`, so the node window sorts them itself.
    NetRx,
    NetTx,
    NetRxTotal,
    NetTxTotal,
    /// Time until the disk reaches its next watermark (from `nodefill`, sampled).
    Fill,
}

impl NodeSort {
    pub const ALL: [NodeSort; 21] = [
        Self::Name,
        Self::Ip,
        Self::Master,
        Self::Heap,
        Self::Ram,
        Self::Cpu,
        Self::Load,
        Self::Disk,
        Self::Shards,
        Self::Watermark,
        Self::Version,
        Self::Roles,
        Self::Zone,
        Self::Uptime,
        Self::Indexing,
        Self::Search,
        Self::NetRx,
        Self::NetTx,
        Self::NetRxTotal,
        Self::NetTxTotal,
        Self::Fill,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Ip => "ip",
            Self::Master => "master",
            Self::Heap => "heap",
            Self::Ram => "ram",
            Self::Cpu => "cpu",
            Self::Load => "load",
            Self::Disk => "disk",
            Self::Shards => "shards",
            Self::Watermark => "watermark",
            Self::Version => "version",
            Self::Roles => "roles",
            Self::Zone => "zone",
            Self::Uptime => "uptime",
            Self::Indexing => "indexing",
            Self::Search => "search",
            Self::NetRx => "net_rx",
            Self::NetTx => "net_tx",
            Self::NetRxTotal => "net_rx_total",
            Self::NetTxTotal => "net_tx_total",
            Self::Fill => "fill",
        }
    }

    pub fn parse(value: Option<&str>) -> Result<Self, QueryError> {
        match value.map(str::trim) {
            None | Some("") => Ok(Self::Name),
            Some(v) => Self::ALL
                .into_iter()
                .find(|f| f.as_str().eq_ignore_ascii_case(v))
                .ok_or_else(|| {
                    QueryError::BadRequest(format!(
                        "unknown sort field {v:?} (use name, ip, master, heap, ram, cpu, load, disk, shards, watermark, version, roles, zone, uptime, indexing, search, net_rx, net_tx, net_rx_total, net_tx_total, fill)"
                    ))
                }),
        }
    }
}

/// Row ids in name order plus the inverse (rank of each row), computed once per snapshot.
#[derive(Debug, Default)]
pub(crate) struct NameOrder {
    pub order: Box<[u32]>,
    pub rank: Box<[u32]>,
}

impl NameOrder {
    pub fn build(n: usize, mut cmp: impl FnMut(u32, u32) -> Ordering) -> Self {
        let mut order: Vec<u32> = (0..n as u32).collect();
        order.sort_unstable_by(|a, b| cmp(*a, *b).then(a.cmp(b)));
        let mut rank = vec![0u32; n];
        for (r, &id) in order.iter().enumerate() {
            rank[id as usize] = r as u32;
        }
        Self {
            order: order.into_boxed_slice(),
            rank: rank.into_boxed_slice(),
        }
    }

    pub fn perm(&self, dir: SortDir) -> Box<[u32]> {
        match dir {
            SortDir::Asc => self.order.clone(),
            SortDir::Desc => self.order.iter().rev().copied().collect(),
        }
    }
}

/// One lazily initialized permutation per (field, direction).
#[derive(Debug)]
pub(crate) struct SortCache {
    slots: Vec<OnceLock<Box<[u32]>>>,
}

impl SortCache {
    pub fn new(fields: usize) -> Self {
        Self {
            slots: (0..fields * 2).map(|_| OnceLock::new()).collect(),
        }
    }

    pub fn get(&self, field: usize, dir: SortDir, build: impl FnOnce() -> Box<[u32]>) -> &[u32] {
        let slot = field * 2 + dir as usize;
        match self.slots.get(slot) {
            Some(cell) => cell.get_or_init(build),
            // Unreachable for valid fields; an empty list is the harmless answer.
            None => &[],
        }
    }

    pub fn heap_bytes(&self) -> usize {
        self.slots
            .iter()
            .filter_map(|s| s.get())
            .map(|p| p.len() * 4)
            .sum()
    }
}

/// Sorts rows by `key` (`None` sorts last in both directions), ties by name.
pub(crate) fn perm_by_key(
    names: &NameOrder,
    dir: SortDir,
    key: impl Fn(usize) -> Option<u64>,
) -> Box<[u32]> {
    const MAX: u64 = u64::MAX;
    let mut pairs: Vec<(u64, u32)> = (0..names.rank.len())
        .map(|i| {
            let k = match key(i) {
                None => MAX,
                Some(v) => {
                    let v = v.min(MAX - 1);
                    match dir {
                        SortDir::Asc => v,
                        SortDir::Desc => (MAX - 1) - v,
                    }
                }
            };
            (k, names.rank[i])
        })
        .collect();
    pairs.sort_unstable();
    pairs
        .into_iter()
        .filter_map(|(_, rank)| names.order.get(rank as usize).copied())
        .collect()
}

/// Order-preserving map from `f64` to `u64` (NaN must be filtered by the caller).
pub(crate) fn f64_key(v: f64) -> u64 {
    let bits = v.to_bits();
    if bits >> 63 == 1 {
        !bits
    } else {
        bits | (1 << 63)
    }
}

/// Order-preserving map from `i64` to `u64`.
pub(crate) fn i64_key(v: i64) -> u64 {
    (v as u64) ^ (1 << 63)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_preserve_order() {
        let fs = [-1e9, -2.5, -0.0, 0.0, 0.1, 2.5, 1e9];
        for w in fs.windows(2) {
            assert!(f64_key(w[0]) <= f64_key(w[1]), "{w:?}");
        }
        assert!(i64_key(-5) < i64_key(-1));
        assert!(i64_key(-1) < i64_key(0));
        assert!(i64_key(0) < i64_key(7));
    }

    #[test]
    fn perm_ties_by_name_nulls_last() {
        // names (already in rank order): row i has name rank i.
        let names = NameOrder::build(5, |a, b| a.cmp(&b));
        let keys = [Some(2), Some(1), None, Some(2), Some(1)];
        let asc = perm_by_key(&names, SortDir::Asc, |i| keys[i]);
        assert_eq!(&*asc, &[1, 4, 0, 3, 2]);
        let desc = perm_by_key(&names, SortDir::Desc, |i| keys[i]);
        assert_eq!(&*desc, &[0, 3, 1, 4, 2]);
    }

    #[test]
    fn parses_fields_and_dirs() {
        assert_eq!(IndexSort::parse(Some("STORE")).ok(), Some(IndexSort::Store));
        assert!(IndexSort::parse(Some("bogus")).is_err());
        assert_eq!(IndexSort::parse(None).ok(), Some(IndexSort::Name));
        assert!(NodeSort::parse(Some("created")).is_err());
        assert_eq!(SortDir::parse(Some("DESC")).ok(), Some(SortDir::Desc));
        assert!(SortDir::parse(Some("up")).is_err());
    }
}
