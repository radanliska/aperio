//! The shards held by one node, cut out of the snapshot (`GET nodes/{name}/shards`).
//!
//! One pass over the shard table's node column picks the rows of the node (a sequential scan of
//! 4 bytes per shard copy, no extra Elasticsearch call); filtering, sorting, and the window are
//! then done on those rows only, so the work follows the size of the node, not of the cluster.

use std::cmp::Ordering;

use ap_api::{NodeIndexRow, NodeShardRow, NodeShardsQuery, NodeShardsWindow};
use rustc_hash::FxHashMap;
use serde::Serialize;

use crate::query::{DEFAULT_LIMIT, MAX_LIMIT, QueryError, parse_shard_states};
use crate::search::{Terms, values_lower};
use crate::snapshot::ClusterSnapshot;
use crate::sort::SortDir;
use crate::tables::{NONE_ID, NULL_U64, ShardState, state_bit};

/// The answer of one of the two views.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum NodeShardsAnswer {
    Shards(NodeShardsWindow<NodeShardRow>),
    Indices(NodeShardsWindow<NodeIndexRow>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShardSort {
    Index,
    Shard,
    Copy,
    State,
    Docs,
    Size,
    /// The node a relocating shard moves to; shards that do not relocate are last.
    Target,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexSort {
    Index,
    Shards,
    Primaries,
    Replicas,
    Size,
}

fn bad(what: &str, value: &str, allowed: &str) -> QueryError {
    QueryError::BadRequest(format!("unknown {what} {value:?} (use {allowed})"))
}

fn clamp(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn known(v: u64) -> Option<u64> {
    (v != NULL_U64).then_some(v)
}

/// Shard states that can sit on a node (an unassigned copy has none).
fn parse_states(value: Option<&str>) -> Result<Option<u8>, QueryError> {
    let states = parse_shard_states(value)?;
    if states.is_some_and(|bits| bits & state_bit(ShardState::Unassigned) != 0) {
        return Err(QueryError::BadRequest(
            "an unassigned shard has no node (use started, initializing, relocating)".to_owned(),
        ));
    }
    Ok(states)
}

/// Shards or indices of node `node`; `Ok(None)` when the snapshot has no such node.
pub fn node_shards(
    s: &ClusterSnapshot,
    node: &str,
    q: &NodeShardsQuery,
) -> Result<Option<NodeShardsAnswer>, QueryError> {
    let by_index_view = match q.view.as_deref().map(str::trim) {
        None | Some("" | "shards") => false,
        Some("indices") => true,
        Some(other) => return Err(bad("view", other, "shards, indices")),
    };
    let dir = SortDir::parse(q.dir.as_deref())?;
    let sort_name = q.sort.as_deref().map(str::trim).unwrap_or("");
    let shard_sort = match sort_name {
        "" | "index" => ShardSort::Index,
        "shard" => ShardSort::Shard,
        "copy" => ShardSort::Copy,
        "state" => ShardSort::State,
        "docs" => ShardSort::Docs,
        "size" => ShardSort::Size,
        "target" => ShardSort::Target,
        other if !by_index_view => {
            return Err(bad(
                "sort field",
                other,
                "index, shard, copy, state, docs, size, target",
            ));
        }
        _ => ShardSort::Index,
    };
    let index_sort = match sort_name {
        "" | "index" => IndexSort::Index,
        "shards" => IndexSort::Shards,
        "primaries" => IndexSort::Primaries,
        "replicas" => IndexSort::Replicas,
        "size" => IndexSort::Size,
        other if by_index_view => {
            return Err(bad(
                "sort field",
                other,
                "index, shards, primaries, replicas, size",
            ));
        }
        _ => IndexSort::Index,
    };
    let terms = Terms::new(q.q.as_deref());
    let states = parse_states(q.state.as_deref())?;
    let copy = match q.copy.as_deref().map(str::trim) {
        None | Some("") => None,
        Some("primary") => Some(true),
        Some("replica") => Some(false),
        Some(other) => return Err(bad("copy", other, "primary, replica")),
    };
    let offset = q.offset.unwrap_or(0) as usize;
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT) as usize;

    let Some(node_id) = (0..s.nodes.len()).find(|&i| s.nodes.name(i) == node) else {
        return Ok(None);
    };
    let node_id = u32::try_from(node_id).unwrap_or(NONE_ID);
    let sh = &s.shards;
    let t = &s.indices;

    // Every shard copy on the node whose index is known.
    let all: Vec<u32> = (0..sh.len())
        .filter(|&r| sh.node[r] == node_id && sh.index[r] != NONE_ID)
        .map(|r| r as u32)
        .collect();
    let total = clamp(all.len());
    let rows: Vec<u32> = all
        .into_iter()
        .filter(|&r| {
            let r = r as usize;
            states.is_none_or(|bits| bits & state_bit(sh.state(r)) != 0)
                && copy.is_none_or(|c| sh.is_primary(r) == c)
        })
        .collect();
    // The shard row as the screen shows it (index, shard, copy, state, documents, size, target).
    let shard_row = |r: usize| {
        let state = sh.state(r);
        NodeShardRow {
            index: t.names.get(sh.index[r] as usize).to_owned(),
            shard: u32::from(sh.shard[r]),
            primary: sh.is_primary(r),
            state: state.as_str().to_owned(),
            docs: known(sh.docs[r]),
            store_bytes: known(sh.store[r]),
            relocating_to: if state == ShardState::Relocating {
                sh.relocating_target(r)
                    .and_then(|n| (n != NONE_ID).then(|| s.nodes.name(n as usize).to_owned()))
            } else {
                None
            },
        }
    };
    // In the shards view the free-text filter keeps the shard copies that match; in the indices
    // view it keeps the indices whose row matches (below), so the counts stay those of the index.
    let rows: Vec<u32> = if terms.is_any() || by_index_view {
        rows
    } else {
        rows.into_iter()
            .filter(|&r| {
                let row = shard_row(r as usize);
                let mut text = values_lower(&row);
                if !row.primary {
                    text.push(crate::search::SEP);
                    text.push_str("replica");
                }
                terms.matches(&text)
            })
            .collect()
    };

    let base = |a: u32, b: u32| {
        let (ia, ib) = (sh.index[a as usize] as usize, sh.index[b as usize] as usize);
        t.names_lc
            .get(ia)
            .cmp(t.names_lc.get(ib))
            .then_with(|| t.names.get(ia).cmp(t.names.get(ib)))
            .then_with(|| sh.shard[a as usize].cmp(&sh.shard[b as usize]))
            .then_with(|| sh.is_primary(b as usize).cmp(&sh.is_primary(a as usize)))
    };
    let directed = |o: Ordering| if dir == SortDir::Desc { o.reverse() } else { o };
    let name = |node: u32| (node != NONE_ID).then(|| s.nodes.name(node as usize).to_owned());

    if !by_index_view {
        let mut rows = rows;
        let matched = clamp(rows.len());
        // Missing numbers sort first ascending, like zero.
        let num = |v: &[u64], r: u32| known(v[r as usize]).unwrap_or(0);
        // The node a shard is moving to, or none when it stays (those come last in both directions).
        let target_of = |r: u32| -> Option<String> {
            let r = r as usize;
            if sh.state(r) == ShardState::Relocating {
                sh.relocating_target(r)
                    .and_then(name)
                    .map(|n| n.to_lowercase())
            } else {
                None
            }
        };
        rows.sort_unstable_by(|&a, &b| {
            if shard_sort == ShardSort::Target {
                return match (target_of(a), target_of(b)) {
                    (Some(x), Some(y)) => directed(x.cmp(&y)).then_with(|| base(a, b)),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => base(a, b),
                }
                .then(a.cmp(&b));
            }
            let key = match shard_sort {
                ShardSort::Index => Ordering::Equal,
                ShardSort::Shard => sh.shard[a as usize].cmp(&sh.shard[b as usize]),
                ShardSort::Copy => sh.is_primary(b as usize).cmp(&sh.is_primary(a as usize)),
                ShardSort::State => (sh.kind[a as usize] & 7).cmp(&(sh.kind[b as usize] & 7)),
                ShardSort::Docs => num(&sh.docs, a).cmp(&num(&sh.docs, b)),
                ShardSort::Size => num(&sh.store, a).cmp(&num(&sh.store, b)),
                ShardSort::Target => Ordering::Equal,
            };
            let key = if shard_sort == ShardSort::Index {
                directed(base(a, b))
            } else {
                directed(key).then_with(|| base(a, b))
            };
            key.then(a.cmp(&b))
        });
        let page = rows
            .iter()
            .skip(offset)
            .take(limit)
            .map(|&r| shard_row(r as usize));
        return Ok(Some(NodeShardsAnswer::Shards(NodeShardsWindow {
            version: s.version,
            taken_at: s.taken_at,
            node: s.nodes.name(node_id as usize).to_owned(),
            view: "shards".to_owned(),
            total,
            matched,
            offset: clamp(offset),
            rows: page.collect(),
        })));
    }

    // One row per index: the counts of the shard copies that passed the filters.
    #[derive(Default)]
    struct Agg {
        shards: u32,
        primaries: u32,
        store: u64,
    }
    let mut groups: FxHashMap<u32, Agg> = FxHashMap::default();
    for &r in &rows {
        let r = r as usize;
        let g = groups.entry(sh.index[r]).or_default();
        g.shards += 1;
        g.primaries += u32::from(sh.is_primary(r));
        g.store = g.store.saturating_add(known(sh.store[r]).unwrap_or(0));
    }
    let mut groups: Vec<(u32, Agg)> = groups.into_iter().collect();
    if !terms.is_any() {
        groups.retain(|(i, g)| {
            terms.matches(&values_lower(&NodeIndexRow {
                index: t.names.get(*i as usize).to_owned(),
                shards: g.shards,
                primaries: g.primaries,
                replicas: g.shards - g.primaries,
                store_bytes: g.store,
            }))
        });
    }
    let matched = clamp(groups.len());
    groups.sort_unstable_by(|(a, x), (b, y)| {
        let by_name = || {
            let (a, b) = (*a as usize, *b as usize);
            t.names_lc
                .get(a)
                .cmp(t.names_lc.get(b))
                .then_with(|| t.names.get(a).cmp(t.names.get(b)))
        };
        match index_sort {
            IndexSort::Index => directed(by_name()),
            IndexSort::Shards => directed(x.shards.cmp(&y.shards)).then_with(by_name),
            IndexSort::Primaries => directed(x.primaries.cmp(&y.primaries)).then_with(by_name),
            IndexSort::Replicas => {
                directed((x.shards - x.primaries).cmp(&(y.shards - y.primaries))).then_with(by_name)
            }
            IndexSort::Size => directed(x.store.cmp(&y.store)).then_with(by_name),
        }
    });
    let page = groups
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(i, g)| NodeIndexRow {
            index: t.names.get(*i as usize).to_owned(),
            shards: g.shards,
            primaries: g.primaries,
            replicas: g.shards - g.primaries,
            store_bytes: g.store,
        });
    Ok(Some(NodeShardsAnswer::Indices(NodeShardsWindow {
        version: s.version,
        taken_at: s.taken_at,
        node: s.nodes.name(node_id as usize).to_owned(),
        view: "indices".to_owned(),
        total,
        matched,
        offset: clamp(offset),
        rows: page.collect(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDICES: &str = r#"[
      {"index":"idx-a","uuid":"u1","health":"green","status":"open","pri":"2","rep":"1","docs.count":"10","store.size":"40","pri.store.size":"20","creation.date":"1"},
      {"index":"Idx-B","uuid":"u2","health":"yellow","status":"open","pri":"1","rep":"1","docs.count":"5","store.size":"20","pri.store.size":"10","creation.date":"1"},
      {"index":"idx-c","uuid":"u3","health":"green","status":"open","pri":"1","rep":"1","docs.count":"5","store.size":"20","pri.store.size":"10","creation.date":"1"}
    ]"#;

    const SHARDS: &str = r#"[
      {"index":"idx-a","shard":"1","prirep":"p","state":"STARTED","docs":"7","store":"300","node":"n1","unassigned.reason":null},
      {"index":"idx-a","shard":"0","prirep":"r","state":"RELOCATING","docs":"10","store":"20","node":"n1 -> 10.0.0.3 xyz n3","unassigned.reason":null},
      {"index":"idx-a","shard":"0","prirep":"r","state":"INITIALIZING","docs":null,"store":null,"node":"n3","unassigned.reason":null},
      {"index":"idx-a","shard":"0","prirep":"p","state":"STARTED","docs":"10","store":"20","node":"n2","unassigned.reason":null},
      {"index":"Idx-B","shard":"0","prirep":"p","state":"STARTED","docs":"5","store":"10","node":"n1","unassigned.reason":null},
      {"index":"Idx-B","shard":"0","prirep":"r","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"NODE_LEFT"},
      {"index":"idx-c","shard":"0","prirep":"r","state":"STARTED","docs":"5","store":"10","node":"n1","unassigned.reason":null},
      {"index":"gone","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"1","node":"n1","unassigned.reason":null}
    ]"#;

    const NODES: &str = r#"[
      {"name":"n1","ip":"10.0.0.1","node.role":"dim","master":"*","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"},
      {"name":"n2","ip":"10.0.0.2","node.role":"dim","master":"-","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"},
      {"name":"n3","ip":"10.0.0.3","node.role":"dim","master":"-","heap.percent":"1","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"1","version":"8.15.0"}
    ]"#;

    fn snapshot() -> ClusterSnapshot {
        ClusterSnapshot::from_bodies(
            INDICES.as_bytes(),
            SHARDS.as_bytes(),
            NODES.as_bytes(),
            br#"{"status":"green"}"#,
            false,
            1,
        )
        .expect("snapshot")
    }

    fn shards(q: &NodeShardsQuery) -> NodeShardsWindow<NodeShardRow> {
        match node_shards(&snapshot(), "n1", q)
            .expect("query")
            .expect("node")
        {
            NodeShardsAnswer::Shards(w) => w,
            NodeShardsAnswer::Indices(_) => panic!("shards view expected"),
        }
    }

    fn indices(q: &NodeShardsQuery) -> NodeShardsWindow<NodeIndexRow> {
        let q = NodeShardsQuery {
            view: Some("indices".to_owned()),
            ..q.clone()
        };
        match node_shards(&snapshot(), "n1", &q)
            .expect("query")
            .expect("node")
        {
            NodeShardsAnswer::Indices(w) => w,
            NodeShardsAnswer::Shards(_) => panic!("indices view expected"),
        }
    }

    fn keys(w: &NodeShardsWindow<NodeShardRow>) -> Vec<String> {
        w.rows
            .iter()
            .map(|r| {
                format!(
                    "{}/{}{}",
                    r.index,
                    r.shard,
                    if r.primary { "p" } else { "r" }
                )
            })
            .collect()
    }

    #[test]
    fn lists_the_shards_of_the_node_in_index_order() {
        let w = shards(&NodeShardsQuery::default());
        // Shards of an index missing from the index table and copies on other nodes are left out.
        assert_eq!((w.total, w.matched), (4, 4));
        assert_eq!(w.node, "n1");
        assert_eq!(keys(&w), ["idx-a/0r", "idx-a/1p", "Idx-B/0p", "idx-c/0r"]);
        assert_eq!(w.rows[0].state, "RELOCATING");
        assert_eq!(w.rows[0].relocating_to.as_deref(), Some("n3"));
        assert_eq!(w.rows[1].relocating_to, None);
        assert_eq!(w.rows[1].store_bytes, Some(300));
    }

    #[test]
    fn free_text_searches_every_column() {
        let run = |text: &str| {
            keys(&shards(&NodeShardsQuery {
                q: Some(text.to_owned()),
                ..Default::default()
            }))
        };
        // State word, copy word, target node, documents, size, shard number.
        assert_eq!(run("relocating"), ["idx-a/0r"]);
        assert_eq!(run("RELOCATING n3"), ["idx-a/0r"]);
        assert_eq!(run("replica"), ["idx-a/0r", "idx-c/0r"]);
        assert_eq!(run("primary started"), ["idx-a/1p", "Idx-B/0p"]);
        assert_eq!(run("300"), ["idx-a/1p"]);
        assert_eq!(run("idx-a primary"), ["idx-a/1p"]);
        assert!(run("zzz").is_empty());
        assert!(run("idx-a idx-c").is_empty());
        assert_eq!(run("idx-*").len(), 4);
        // The indices view keeps the counts of the index and filters by the row it shows.
        let w = indices(&NodeShardsQuery {
            q: Some("idx-a 2".to_owned()),
            ..Default::default()
        });
        assert_eq!(w.matched, 1);
        assert_eq!(w.rows[0].index, "idx-a");
        assert_eq!(w.rows[0].shards, 2);
        let w = indices(&NodeShardsQuery {
            q: Some("idx-a 5".to_owned()),
            ..Default::default()
        });
        assert_eq!(w.matched, 0);
    }

    #[test]
    fn sorts_filters_and_pages() {
        let size_desc = NodeShardsQuery {
            sort: Some("size".to_owned()),
            dir: Some("desc".to_owned()),
            ..Default::default()
        };
        assert_eq!(keys(&shards(&size_desc))[0], "idx-a/1p");
        let copy = NodeShardsQuery {
            sort: Some("copy".to_owned()),
            ..Default::default()
        };
        assert_eq!(keys(&shards(&copy))[0], "idx-a/1p");
        // The target of a relocation: only idx-a/0r moves (to n3), the others are last in both directions.
        for dir in ["asc", "desc"] {
            let target = NodeShardsQuery {
                sort: Some("target".to_owned()),
                dir: Some(dir.to_owned()),
                ..Default::default()
            };
            let w = shards(&target);
            assert_eq!(keys(&w)[0], "idx-a/0r", "{dir}");
            assert_eq!(w.rows[0].relocating_to.as_deref(), Some("n3"));
        }
        let page = NodeShardsQuery {
            offset: Some(1),
            limit: Some(2),
            ..Default::default()
        };
        let w = shards(&page);
        assert_eq!((w.total, w.matched, w.offset), (4, 4, 1));
        assert_eq!(keys(&w), ["idx-a/1p", "Idx-B/0p"]);
        let q = NodeShardsQuery {
            q: Some("IDX-B".to_owned()),
            ..Default::default()
        };
        let w = shards(&q);
        assert_eq!((w.total, w.matched), (4, 1));
        let q = NodeShardsQuery {
            copy: Some("replica".to_owned()),
            state: Some("started".to_owned()),
            ..Default::default()
        };
        assert_eq!(keys(&shards(&q)), ["idx-c/0r"]);
    }

    #[test]
    fn groups_the_shards_by_index() {
        let w = indices(&NodeShardsQuery::default());
        assert_eq!((w.total, w.matched), (4, 3));
        let a = &w.rows[0];
        assert_eq!(
            (
                a.index.as_str(),
                a.shards,
                a.primaries,
                a.replicas,
                a.store_bytes
            ),
            ("idx-a", 2, 1, 1, 320)
        );
        let q = NodeShardsQuery {
            sort: Some("size".to_owned()),
            dir: Some("desc".to_owned()),
            ..Default::default()
        };
        assert_eq!(indices(&q).rows[0].index, "idx-a");
        let q = NodeShardsQuery {
            sort: Some("shards".to_owned()),
            limit: Some(1),
            ..Default::default()
        };
        let w = indices(&q);
        assert_eq!((w.matched, w.rows.len()), (3, 1));
        assert_eq!(w.rows[0].shards, 1);
    }

    #[test]
    fn unknown_node_and_bad_parameters() {
        let s = snapshot();
        assert!(
            node_shards(&s, "nope", &NodeShardsQuery::default())
                .unwrap()
                .is_none()
        );
        for q in [
            NodeShardsQuery {
                view: Some("x".into()),
                ..Default::default()
            },
            NodeShardsQuery {
                sort: Some("shards".into()),
                ..Default::default()
            },
            NodeShardsQuery {
                dir: Some("up".into()),
                ..Default::default()
            },
            NodeShardsQuery {
                copy: Some("x".into()),
                ..Default::default()
            },
            NodeShardsQuery {
                state: Some("unassigned".into()),
                ..Default::default()
            },
        ] {
            assert!(node_shards(&s, "n1", &q).is_err());
        }
        let q = NodeShardsQuery {
            view: Some("indices".into()),
            sort: Some("docs".into()),
            ..Default::default()
        };
        assert!(node_shards(&s, "n1", &q).is_err());
    }
}
