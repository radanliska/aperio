//! Compares two consecutive snapshots into events (ARCHITECTURE 3.4).
//!
//! Cost on 50k indices and several hundred thousand shards is a hash join of the index names
//! (one map of the old names, one lookup per new name) plus a per-index shard signature that
//! tells which indices need the detailed shard comparison: the signature of an index is the
//! wrapping sum of a hash over (shard number, role, state, node name, relocation target) of its
//! shards, so it is independent of row order and of table ids. It is computed once per snapshot
//! and cached with it, so each refresh pays for the new snapshot only. The shard-level work
//! (relocations and moves) is limited to indices whose signature changed.
//!
//! The number of detailed events is capped: node events, shard events, and index events have
//! their own budgets inside the total cap, and everything beyond a budget is only counted in
//! [`SnapshotDiff::omitted`] ("and N more"). Cluster-level events (health, master, shard totals)
//! are never dropped.

use std::collections::BTreeMap;
use std::hash::Hasher;

use ap_api::{ClusterEvent, CountChange, EventSection, OmittedEvents};
use rustc_hash::{FxHashMap, FxHasher};

use crate::snapshot::ClusterSnapshot;
use crate::tables::{NONE_ID, ShardState};

/// Default cap on detailed events of one diff.
pub const DEFAULT_MAX_EVENTS: usize = 500;

/// Which parts of the UI data differ between two snapshots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Changed {
    pub summary: bool,
    pub indices: bool,
    pub nodes: bool,
    pub grid: bool,
}

impl Changed {
    pub fn any(self) -> bool {
        self.summary || self.indices || self.nodes || self.grid
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            summary: self.summary || other.summary,
            indices: self.indices || other.indices,
            nodes: self.nodes || other.nodes,
            grid: self.grid || other.grid,
        }
    }

    pub fn sections(self) -> Vec<EventSection> {
        let mut out = Vec::new();
        for (on, s) in [
            (self.summary, EventSection::Summary),
            (self.indices, EventSection::Indices),
            (self.nodes, EventSection::Nodes),
            (self.grid, EventSection::Grid),
        ] {
            if on {
                out.push(s);
            }
        }
        out
    }
}

/// The result of comparing two snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnapshotDiff {
    pub changed: Changed,
    pub events: Vec<ClusterEvent>,
    /// Events beyond the caps, counted per kind (sorted by kind).
    pub omitted: Vec<OmittedEvents>,
}

#[derive(Clone, Copy)]
enum Class {
    Cluster,
    Node,
    Shard,
}

/// Index events, kept as cheap `(old id, new id)` pairs until the cap is applied, so a storm of
/// 50k changes allocates no strings for the events that are dropped.
const INDEX_KINDS: [&str; 5] = [
    "index_deleted",
    "index_added",
    "index_health_changed",
    "index_status_changed",
    "index_shards_changed",
];
const NONE: u32 = u32::MAX;

struct Collector {
    events: Vec<ClusterEvent>,
    omitted: BTreeMap<&'static str, u32>,
    /// Events kept per kind in the node and shard classes.
    kept: BTreeMap<&'static str, usize>,
    /// Cap per kind in the node and shard classes.
    side_cap: usize,
    /// Budget of index events, shared fairly between the kinds.
    index_budget: usize,
    pending: [Vec<(u32, u32)>; 5],
}

impl Collector {
    fn new(cap: usize) -> Self {
        let side = (cap / 5).min(100);
        Self {
            events: Vec::new(),
            omitted: BTreeMap::new(),
            kept: BTreeMap::new(),
            side_cap: (side / 2).max(1),
            index_budget: cap.saturating_sub(2 * side),
            pending: Default::default(),
        }
    }

    /// Records a cluster, node, or shard event; the closure only runs when the event is kept.
    /// Cluster events are never dropped; node and shard events are capped per kind.
    fn push(&mut self, class: Class, kind: &'static str, make: impl FnOnce() -> ClusterEvent) {
        if !matches!(class, Class::Cluster) {
            let kept = self.kept.entry(kind).or_default();
            if *kept >= self.side_cap {
                *self.omitted.entry(kind).or_default() += 1;
                return;
            }
            *kept += 1;
        }
        self.events.push(make());
    }

    fn index_event(&mut self, kind: usize, old: u32, new: u32) {
        self.pending[kind].push((old, new));
    }

    /// Applies the index budget (water-filling: kinds with few events keep all of them, the
    /// rest share what remains equally) and builds the kept events.
    fn finish_indices(&mut self, old: &ClusterSnapshot, new: &ClusterSnapshot) {
        let mut order: Vec<usize> = (0..INDEX_KINDS.len())
            .filter(|&k| !self.pending[k].is_empty())
            .collect();
        order.sort_by_key(|&k| self.pending[k].len());
        let mut left = self.index_budget;
        let mut take = [0usize; 5];
        for (i, &k) in order.iter().enumerate() {
            let share = left / (order.len() - i);
            take[k] = self.pending[k].len().min(share);
            left -= take[k];
        }
        for (k, kind) in INDEX_KINDS.iter().enumerate() {
            let dropped = self.pending[k].len() - take[k];
            if dropped > 0 {
                *self.omitted.entry(kind).or_default() +=
                    u32::try_from(dropped).unwrap_or(u32::MAX);
            }
            for &(o, n) in &self.pending[k][..take[k]] {
                let (oi, ni) = (o as usize, n as usize);
                let (ot, nt) = (&old.indices, &new.indices);
                self.events.push(match k {
                    0 => ClusterEvent::IndexDeleted {
                        name: ot.name(oi).to_owned(),
                    },
                    1 => ClusterEvent::IndexAdded {
                        name: nt.name(ni).to_owned(),
                        health: health_name(new, ni),
                        status: status_name(new, ni),
                        pri: nt.pri[ni],
                        rep: nt.rep[ni],
                    },
                    2 => ClusterEvent::IndexHealthChanged {
                        name: nt.name(ni).to_owned(),
                        from: health_name(old, oi),
                        to: health_name(new, ni),
                    },
                    3 => ClusterEvent::IndexStatusChanged {
                        name: nt.name(ni).to_owned(),
                        from: status_name(old, oi),
                        to: status_name(new, ni),
                    },
                    _ => ClusterEvent::IndexShardsChanged {
                        name: nt.name(ni).to_owned(),
                        pri_from: ot.pri[oi],
                        pri_to: nt.pri[ni],
                        rep_from: ot.rep[oi],
                        rep_to: nt.rep[ni],
                    },
                });
            }
        }
    }
}

fn mix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn hash_str(s: &str) -> u64 {
    let mut h = FxHasher::default();
    h.write(s.as_bytes());
    mix64(h.finish())
}

/// Per-index shard signatures of a snapshot (cached with the snapshot).
fn signatures(s: &ClusterSnapshot) -> &[u64] {
    s.shards.cached_sigs(|| {
        let node_hash: Vec<u64> = (0..s.nodes.len())
            .map(|i| hash_str(s.nodes.name(i)))
            .collect();
        let hash_of = |node: u32| {
            node_hash
                .get(node as usize)
                .copied()
                .filter(|_| node != NONE_ID)
                .unwrap_or(0x5151_5151)
        };
        let sh = &s.shards;
        let mut sigs = vec![0u64; s.indices.len()];
        for row in 0..sh.len() {
            let ix = sh.index[row] as usize;
            let Some(slot) = sigs.get_mut(ix) else {
                continue;
            };
            let mut h = hash_of(sh.node[row]);
            h = mix64(h ^ (u64::from(sh.shard[row]) << 8 | u64::from(sh.kind[row])));
            if sh.state(row) == ShardState::Relocating {
                h = mix64(h ^ sh.relocating_target(row).map_or(7, hash_of));
            }
            *slot = slot.wrapping_add(h);
        }
        sigs
    })
}

/// One shard copy of an index, with names resolved.
#[derive(Clone, Copy)]
struct ShardCopy<'a> {
    shard: u16,
    primary: bool,
    state: ShardState,
    node: &'a str,
    target: Option<&'a str>,
}

fn copies<'a>(s: &'a ClusterSnapshot, index: usize) -> Vec<ShardCopy<'a>> {
    let sh = &s.shards;
    sh.by_index(s.indices.len())
        .of(index)
        .iter()
        .filter_map(|&row| {
            let row = row as usize;
            let node = sh.node[row];
            if node == NONE_ID {
                return None;
            }
            let state = sh.state(row);
            let target = (state == ShardState::Relocating)
                .then(|| sh.relocating_target(row))
                .flatten()
                .filter(|&t| t != NONE_ID)
                .map(|t| s.nodes.name(t as usize));
            Some(ShardCopy {
                shard: sh.shard[row],
                primary: sh.is_primary(row),
                state,
                node: s.nodes.name(node as usize),
                target,
            })
        })
        .collect()
}

/// Relocations started and finished in one index between two snapshots.
fn shard_events(name: &str, old: &[ShardCopy<'_>], new: &[ShardCopy<'_>], out: &mut Collector) {
    for n in new.iter().filter(|c| c.state == ShardState::Relocating) {
        let was_relocating = old
            .iter()
            .any(|o| o.shard == n.shard && o.node == n.node && o.state == ShardState::Relocating);
        if !was_relocating {
            out.push(Class::Shard, "shard_relocating", || {
                ClusterEvent::ShardRelocating {
                    index: name.to_owned(),
                    shard: u32::from(n.shard),
                    primary: n.primary,
                    from_node: n.node.to_owned(),
                    to_node: n.target.map(str::to_owned),
                }
            });
        }
    }
    // Copies that left a node, matched with copies that appeared on another node of the same
    // shard (same role first): a finished move.
    let mut shards: Vec<u16> = old.iter().chain(new).map(|c| c.shard).collect();
    shards.sort_unstable();
    shards.dedup();
    for shard in shards {
        let gone: Vec<&ShardCopy<'_>> = old
            .iter()
            .filter(|o| {
                o.shard == shard && !new.iter().any(|n| n.shard == shard && n.node == o.node)
            })
            .collect();
        let mut arrived: Vec<Option<&ShardCopy<'_>>> = new
            .iter()
            .filter(|n| {
                n.shard == shard && !old.iter().any(|o| o.shard == shard && o.node == n.node)
            })
            .map(Some)
            .collect();
        for g in gone {
            let pick = arrived
                .iter()
                .position(|a| a.is_some_and(|a| a.primary == g.primary))
                .or_else(|| arrived.iter().position(Option::is_some));
            if let Some(a) = pick.and_then(|p| arrived[p].take()) {
                out.push(Class::Shard, "shard_moved", || ClusterEvent::ShardMoved {
                    index: name.to_owned(),
                    shard: u32::from(shard),
                    primary: g.primary,
                    from_node: g.node.to_owned(),
                    to_node: a.node.to_owned(),
                });
            }
        }
    }
}

fn float_differs(a: f64, b: f64) -> bool {
    a.to_bits() != b.to_bits()
}

fn summary_differs(old: &ClusterSnapshot, new: &ClusterSnapshot) -> bool {
    let (a, b) = (&old.health, &new.health);
    old.cluster_name != new.cluster_name
        || old.es_version != new.es_version
        || a.status != b.status
        || a.number_of_nodes != b.number_of_nodes
        || a.number_of_data_nodes != b.number_of_data_nodes
        || a.active_primary_shards != b.active_primary_shards
        || a.active_shards != b.active_shards
        || float_differs(a.active_shards_percent, b.active_shards_percent)
        || a.unassigned_shards != b.unassigned_shards
        || a.initializing_shards != b.initializing_shards
        || a.relocating_shards != b.relocating_shards
        || old.shards.counts != new.shards.counts
        || old.indices.len() != new.indices.len()
        || old.indices.closed_count != new.indices.closed_count
        || old.nodes.len() != new.nodes.len()
}

fn health_name(s: &ClusterSnapshot, i: usize) -> Option<String> {
    s.indices.health_of(i).map(|h| h.as_str().to_owned())
}

fn status_name(s: &ClusterSnapshot, i: usize) -> String {
    if s.indices.closed[i] { "close" } else { "open" }.to_owned()
}

/// Compares `old` with `new` (the next snapshot). CPU-bound: run it on the blocking pool.
pub fn diff(old: &ClusterSnapshot, new: &ClusterSnapshot, max_events: usize) -> SnapshotDiff {
    let mut out = Collector::new(max_events);
    let mut changed = Changed {
        summary: summary_differs(old, new),
        ..Changed::default()
    };

    // ---- cluster level
    if old.health.status != new.health.status {
        out.push(Class::Cluster, "cluster_health_changed", || {
            ClusterEvent::ClusterHealthChanged {
                from: old.health.status.clone(),
                to: new.health.status.clone(),
            }
        });
    }
    let master = |s: &ClusterSnapshot| s.nodes.master_index().map(|i| s.nodes.name(i).to_owned());
    let (old_master, new_master) = (master(old), master(new));
    if old_master != new_master {
        out.push(Class::Cluster, "master_changed", || {
            ClusterEvent::MasterChanged {
                from: old_master,
                to: new_master,
            }
        });
    }
    let (oc, nc) = (old.shards.counts, new.shards.counts);
    if (oc.unassigned, oc.initializing, oc.relocating)
        != (nc.unassigned, nc.initializing, nc.relocating)
    {
        let change = |from, to| CountChange { from, to };
        out.push(Class::Cluster, "shard_counts_changed", || {
            ClusterEvent::ShardCountsChanged {
                unassigned: change(oc.unassigned, nc.unassigned),
                initializing: change(oc.initializing, nc.initializing),
                relocating: change(oc.relocating, nc.relocating),
            }
        });
    }

    // ---- nodes
    {
        let mut old_ids: FxHashMap<&str, usize> = FxHashMap::default();
        for i in 0..old.nodes.len() {
            old_ids.entry(old.nodes.name(i)).or_insert(i);
        }
        let mut seen = vec![false; old.nodes.len()];
        for ni in 0..new.nodes.len() {
            match old_ids.get(new.nodes.name(ni)) {
                None => {
                    changed.nodes = true;
                    changed.grid = true;
                    out.push(Class::Node, "node_joined", || ClusterEvent::NodeJoined {
                        name: new.nodes.name(ni).to_owned(),
                        ip: new.nodes.ips.get(ni).to_owned(),
                    });
                }
                Some(&oi) => {
                    seen[oi] = true;
                    let (a, b) = (&old.nodes, &new.nodes);
                    if a.master[oi] != b.master[ni]
                        || a.ips.get(oi) != b.ips.get(ni)
                        || a.roles.get(oi) != b.roles.get(ni)
                        || a.versions.get(oi) != b.versions.get(ni)
                        || float_differs(a.heap[oi], b.heap[ni])
                        || float_differs(a.ram[oi], b.ram[ni])
                        || float_differs(a.cpu[oi], b.cpu[ni])
                        || float_differs(a.load[oi], b.load[ni])
                        || float_differs(a.disk[oi], b.disk[ni])
                    {
                        changed.nodes = true;
                    }
                }
            }
        }
        for (oi, was_seen) in seen.iter().enumerate() {
            if !was_seen {
                changed.nodes = true;
                changed.grid = true;
                out.push(Class::Node, "node_left", || ClusterEvent::NodeLeft {
                    name: old.nodes.name(oi).to_owned(),
                });
            }
        }
    }

    // ---- indices and shards
    let (old_sigs, new_sigs) = (signatures(old), signatures(new));
    let mut old_ids: FxHashMap<&str, u32> =
        FxHashMap::with_capacity_and_hasher(old.indices.len(), Default::default());
    for i in 0..old.indices.len() {
        old_ids.insert(old.indices.name(i), i as u32);
    }
    let mut seen = vec![false; old.indices.len()];
    let (ot, nt) = (&old.indices, &new.indices);
    let mut shard_candidates: Vec<(usize, usize)> = Vec::new();
    #[allow(clippy::needless_range_loop)] // `ni` indexes many columns of two tables
    for ni in 0..nt.len() {
        let name = nt.name(ni);
        let Some(&oi) = old_ids.get(name) else {
            changed.indices = true;
            changed.grid |= new_sigs[ni] != 0;
            out.index_event(1, NONE, ni as u32);
            continue;
        };
        let oi = oi as usize;
        seen[oi] = true;
        if ot.health[oi] != nt.health[ni] {
            changed.indices = true;
            out.index_event(2, oi as u32, ni as u32);
        }
        if ot.closed[oi] != nt.closed[ni] {
            changed.indices = true;
            out.index_event(3, oi as u32, ni as u32);
        }
        if ot.pri[oi] != nt.pri[ni] || ot.rep[oi] != nt.rep[ni] {
            changed.indices = true;
            out.index_event(4, oi as u32, ni as u32);
        }
        if ot.docs[oi] != nt.docs[ni]
            || ot.store[oi] != nt.store[ni]
            || ot.pri_store[oi] != nt.pri_store[ni]
            || ot.uuids.get(oi) != nt.uuids.get(ni)
            || ot.created[oi] != nt.created[ni]
        {
            changed.indices = true;
        }
        if old_sigs[oi] != new_sigs[ni] {
            changed.grid = true;
            shard_candidates.push((oi, ni));
        }
    }
    for (oi, was_seen) in seen.iter().enumerate() {
        if !was_seen {
            changed.indices = true;
            changed.grid |= old_sigs[oi] != 0;
            out.index_event(0, oi as u32, NONE);
        }
    }
    out.finish_indices(old, new);
    for (oi, ni) in shard_candidates {
        let (before, after) = (copies(old, oi), copies(new, ni));
        shard_events(nt.name(ni), &before, &after, &mut out);
    }

    SnapshotDiff {
        changed,
        events: out.events,
        omitted: out
            .omitted
            .into_iter()
            .map(|(kind, count)| OmittedEvents {
                kind: kind.to_owned(),
                count,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        indices: Vec<String>,
        shards: Vec<String>,
        nodes: Vec<String>,
        status: &'static str,
    }

    fn index(name: &str, health: Option<&str>, pri: u32, rep: u32, docs: u64) -> String {
        let (status, health, docs) = match health {
            Some(h) => ("open", format!("\"{h}\""), docs.to_string()),
            None => ("close", "null".to_owned(), "null".to_owned()),
        };
        format!(
            r#"{{"index":"{name}","uuid":"u-{name}","health":{health},"status":"{status}","pri":"{pri}","rep":"{rep}","docs.count":{d},"store.size":{d},"pri.store.size":{d},"creation.date":"1"}}"#,
            d = if docs == "null" {
                docs
            } else {
                format!("\"{docs}\"")
            }
        )
    }

    fn shard(index: &str, n: u32, primary: bool, state: &str, node: Option<&str>) -> String {
        let node = node.map_or("null".to_owned(), |n| format!("\"{n}\""));
        format!(
            r#"{{"index":"{index}","shard":"{n}","prirep":"{}","state":"{state}","docs":"1","store":"1","node":{node},"unassigned.reason":null}}"#,
            if primary { "p" } else { "r" }
        )
    }

    fn node(name: &str, master: bool, heap: u32) -> String {
        format!(
            r#"{{"name":"{name}","ip":"10.0.0.{}","node.role":"dim","master":"{}","heap.percent":"{heap}","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"}}"#,
            name.len(),
            if master { "*" } else { "-" }
        )
    }

    fn build(f: &Fixture) -> ClusterSnapshot {
        let join = |v: &[String]| format!("[{}]", v.join(","));
        ClusterSnapshot::from_bodies(
            join(&f.indices).as_bytes(),
            join(&f.shards).as_bytes(),
            join(&f.nodes).as_bytes(),
            format!(r#"{{"status":"{}"}}"#, f.status).as_bytes(),
            false,
            1,
        )
        .expect("snapshot")
    }

    fn base() -> Fixture {
        Fixture {
            indices: vec![
                index("a", Some("green"), 1, 1, 10),
                index("b", Some("green"), 1, 0, 10),
            ],
            shards: vec![
                shard("a", 0, true, "STARTED", Some("n1")),
                shard("a", 0, false, "STARTED", Some("n2")),
                shard("b", 0, true, "STARTED", Some("n1")),
            ],
            nodes: vec![node("n1", true, 10), node("n2", false, 10)],
            status: "green",
        }
    }

    fn d(old: &Fixture, new: &Fixture) -> SnapshotDiff {
        diff(&build(old), &build(new), DEFAULT_MAX_EVENTS)
    }

    #[test]
    fn identical_snapshots_produce_nothing() {
        let r = d(&base(), &base());
        assert_eq!(r, SnapshotDiff::default());
        assert!(!r.changed.any());
    }

    #[test]
    fn index_added_and_deleted() {
        let mut new = base();
        new.indices.remove(1);
        new.shards.remove(2);
        new.indices.push(index("c", Some("yellow"), 2, 1, 5));
        new.shards.push(shard("c", 0, true, "STARTED", Some("n1")));
        let r = d(&base(), &new);
        assert!(
            r.events
                .contains(&ClusterEvent::IndexDeleted { name: "b".into() })
        );
        assert!(r.events.contains(&ClusterEvent::IndexAdded {
            name: "c".into(),
            health: Some("yellow".into()),
            status: "open".into(),
            pri: 2,
            rep: 1,
        }));
        assert_eq!(r.events.len(), 2, "{:?}", r.events);
        assert!(r.changed.indices && r.changed.grid);
        assert!(!r.changed.nodes);
    }

    #[test]
    fn index_health_status_and_shard_count_changes() {
        let mut new = base();
        new.indices[0] = index("a", Some("yellow"), 1, 1, 10);
        new.indices[1] = index("b", None, 3, 2, 10);
        let r = d(&base(), &new);
        assert!(r.events.contains(&ClusterEvent::IndexHealthChanged {
            name: "a".into(),
            from: Some("green".into()),
            to: Some("yellow".into()),
        }));
        assert!(r.events.contains(&ClusterEvent::IndexStatusChanged {
            name: "b".into(),
            from: "open".into(),
            to: "close".into(),
        }));
        assert!(r.events.contains(&ClusterEvent::IndexShardsChanged {
            name: "b".into(),
            pri_from: 1,
            pri_to: 3,
            rep_from: 0,
            rep_to: 2,
        }));
        // "b" went from green to closed: health changed too
        assert!(r.events.contains(&ClusterEvent::IndexHealthChanged {
            name: "b".into(),
            from: Some("green".into()),
            to: None,
        }));
        assert!(r.changed.indices);
        assert!(!r.changed.grid && !r.changed.nodes);
    }

    #[test]
    fn document_count_changes_only_flag_indices() {
        let mut new = base();
        new.indices[0] = index("a", Some("green"), 1, 1, 11);
        let r = d(&base(), &new);
        assert!(r.events.is_empty());
        assert!(r.changed.indices);
        assert!(!r.changed.summary && !r.changed.grid && !r.changed.nodes);
    }

    #[test]
    fn nodes_joined_left_master_and_stats() {
        let mut new = base();
        new.nodes = vec![node("n2", true, 10), node("n3", false, 10)];
        let r = d(&base(), &new);
        assert!(
            r.events
                .contains(&ClusterEvent::NodeLeft { name: "n1".into() })
        );
        assert!(r.events.contains(&ClusterEvent::NodeJoined {
            name: "n3".into(),
            ip: "10.0.0.2".into(),
        }));
        assert!(r.events.contains(&ClusterEvent::MasterChanged {
            from: Some("n1".into()),
            to: Some("n2".into()),
        }));
        assert!(r.changed.nodes && r.changed.grid);

        // only a heap change: no event, but the nodes window is stale
        let mut new = base();
        new.nodes[0] = node("n1", true, 55);
        let r = d(&base(), &new);
        assert!(r.events.is_empty());
        assert!(r.changed.nodes && !r.changed.indices && !r.changed.grid);
    }

    #[test]
    fn cluster_health_and_shard_totals() {
        let mut new = base();
        new.status = "yellow";
        new.shards[1] = shard("a", 0, false, "UNASSIGNED", None);
        let r = d(&base(), &new);
        assert!(r.events.contains(&ClusterEvent::ClusterHealthChanged {
            from: "green".into(),
            to: "yellow".into(),
        }));
        assert!(r.events.contains(&ClusterEvent::ShardCountsChanged {
            unassigned: CountChange { from: 0, to: 1 },
            initializing: CountChange { from: 0, to: 0 },
            relocating: CountChange { from: 0, to: 0 },
        }));
        assert!(r.changed.summary && r.changed.grid);
        // an unassigned replica is not a move
        assert!(
            !r.events
                .iter()
                .any(|e| matches!(e, ClusterEvent::ShardMoved { .. }))
        );
    }

    #[test]
    fn relocation_start_and_finish() {
        let mut mid = base();
        mid.shards[1] = shard("a", 0, false, "RELOCATING", Some("n2 -> 10.0.0.9 id n3"));
        mid.nodes.push(node("n3", false, 10));
        let mut before = base();
        before.nodes.push(node("n3", false, 10));
        let r = d(&before, &mid);
        assert!(r.events.contains(&ClusterEvent::ShardRelocating {
            index: "a".into(),
            shard: 0,
            primary: false,
            from_node: "n2".into(),
            to_node: Some("n3".into()),
        }));
        assert!(r.events.contains(&ClusterEvent::ShardCountsChanged {
            unassigned: CountChange { from: 0, to: 0 },
            initializing: CountChange { from: 0, to: 0 },
            relocating: CountChange { from: 0, to: 1 },
        }));
        assert!(
            !r.events
                .iter()
                .any(|e| matches!(e, ClusterEvent::ShardMoved { .. }))
        );
        assert!(r.changed.grid);

        // finished: the replica now started on n3
        let mut after = base();
        after.nodes.push(node("n3", false, 10));
        after.shards[1] = shard("a", 0, false, "STARTED", Some("n3"));
        let r = d(&mid, &after);
        assert!(r.events.contains(&ClusterEvent::ShardMoved {
            index: "a".into(),
            shard: 0,
            primary: false,
            from_node: "n2".into(),
            to_node: "n3".into(),
        }));
        // an instant move (never seen relocating) is reported as a move too
        let r = d(&before, &after);
        assert!(r.events.iter().any(|e| matches!(
            e,
            ClusterEvent::ShardMoved { from_node, to_node, .. } if from_node == "n2" && to_node == "n3"
        )));
    }

    #[test]
    fn swapped_roles_on_the_same_nodes_are_not_moves() {
        let mut new = base();
        new.shards[0] = shard("a", 0, false, "STARTED", Some("n1"));
        new.shards[1] = shard("a", 0, true, "STARTED", Some("n2"));
        let r = d(&base(), &new);
        assert!(!r.events.iter().any(|e| matches!(
            e,
            ClusterEvent::ShardMoved { .. } | ClusterEvent::ShardRelocating { .. }
        )));
        assert!(r.changed.grid);
    }

    #[test]
    fn row_order_does_not_matter() {
        let mut shuffled = base();
        shuffled.shards.reverse();
        shuffled.indices.reverse();
        shuffled.nodes.reverse();
        let r = d(&base(), &shuffled);
        assert_eq!(r, SnapshotDiff::default());
    }

    #[test]
    fn event_storms_are_capped_and_counted() {
        let mut old = base();
        let mut new = base();
        for i in 0..1200 {
            old.indices
                .push(index(&format!("gone-{i}"), Some("green"), 1, 0, 1));
            new.indices
                .push(index(&format!("new-{i}"), Some("green"), 1, 0, 1));
        }
        new.status = "yellow";
        new.nodes.push(node("n9", false, 1));
        let r = diff(&build(&old), &build(&new), 500);
        // cluster-level and node events survive the storm
        assert!(
            r.events
                .iter()
                .any(|e| matches!(e, ClusterEvent::ClusterHealthChanged { .. }))
        );
        assert!(
            r.events
                .iter()
                .any(|e| matches!(e, ClusterEvent::NodeJoined { .. }))
        );
        assert!(r.events.len() <= 501, "{}", r.events.len());
        let count = |kind: &str| {
            r.omitted
                .iter()
                .find(|o| o.kind == kind)
                .map_or(0, |o| o.count)
        };
        let kept_added = r
            .events
            .iter()
            .filter(|e| matches!(e, ClusterEvent::IndexAdded { .. }))
            .count() as u32;
        let kept_deleted = r
            .events
            .iter()
            .filter(|e| matches!(e, ClusterEvent::IndexDeleted { .. }))
            .count() as u32;
        // nothing is lost: kept + omitted equals the real number
        assert_eq!(kept_added + count("index_added"), 1200);
        assert_eq!(kept_deleted + count("index_deleted"), 1200);
        assert!(count("index_added") > 0 || count("index_deleted") > 0);
        // the omitted list is sorted by kind
        assert!(r.omitted.windows(2).all(|w| w[0].kind < w[1].kind));
    }

    #[test]
    fn a_storm_of_one_kind_does_not_starve_the_others() {
        let mut old = base();
        let mut new = base();
        for i in 0..900 {
            old.indices
                .push(index(&format!("flip-{i}"), Some("green"), 1, 0, 1));
            new.indices
                .push(index(&format!("flip-{i}"), Some("yellow"), 1, 0, 1));
        }
        new.indices
            .push(index("only-one-new", Some("green"), 1, 0, 1));
        old.indices
            .push(index("only-one-gone", Some("green"), 1, 0, 1));
        let r = diff(&build(&old), &build(&new), 500);
        let has = |pred: fn(&ClusterEvent) -> bool| r.events.iter().any(pred);
        assert!(has(
            |e| matches!(e, ClusterEvent::IndexAdded { name, .. } if name == "only-one-new")
        ));
        assert!(has(
            |e| matches!(e, ClusterEvent::IndexDeleted { name } if name == "only-one-gone")
        ));
        let health = r
            .events
            .iter()
            .filter(|e| matches!(e, ClusterEvent::IndexHealthChanged { .. }))
            .count();
        // the big kind got everything the small ones left over
        assert_eq!(health, 300 - 2);
        assert_eq!(
            r.omitted
                .iter()
                .find(|o| o.kind == "index_health_changed")
                .map(|o| o.count),
            Some(900 - 298)
        );
    }

    #[test]
    fn changed_sections_are_listed_in_a_stable_order() {
        let c = Changed {
            summary: true,
            indices: false,
            nodes: true,
            grid: true,
        };
        assert_eq!(
            c.sections(),
            [
                EventSection::Summary,
                EventSection::Nodes,
                EventSection::Grid
            ]
        );
        assert!(!Changed::default().any());
        assert!(
            c.union(Changed {
                indices: true,
                ..Changed::default()
            })
            .indices
        );
    }
}
