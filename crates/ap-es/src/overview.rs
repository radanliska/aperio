//! Data of the Cerebro-style paged overview (`GET overview`, ARCHITECTURE 5.14).
//!
//! The page is a window of the filtered, sorted index list (the same rows the Indices tab shows)
//! together with the individual shards of exactly those indices and every node of the cluster
//! sorted by name. Shards are compact arrays that refer to indices and nodes by position, so a
//! page of 40 indices is a few tens of KB. The work is O(shards of the page) after the selection.

use ap_api::{OverviewIndex, OverviewNode, OverviewQuery, OverviewResponse, OverviewShard};

use crate::query::{QueryError, node_row_mask, select};
use crate::snapshot::ClusterSnapshot;
use crate::sort::{NodeSort, SortDir};
use crate::tables::{NONE_ID, NULL_U64, ShardState};

pub const DEFAULT_LIMIT: u32 = 20;
pub const MAX_LIMIT: u32 = 60;

/// Shard state codes of the compact entries, the same as in the grid: 0 started, 1 relocating,
/// 2 initializing, 3 unassigned.
fn state_code(state: ShardState) -> u8 {
    match state {
        ShardState::Started => 0,
        ShardState::Relocating => 1,
        // An unknown state is treated as not-yet-started.
        ShardState::Initializing | ShardState::Unknown => 2,
        ShardState::Unassigned => 3,
    }
}

/// Answers `GET overview` for one snapshot.
pub fn overview(s: &ClusterSnapshot, q: &OverviewQuery) -> Result<OverviewResponse, QueryError> {
    let selection = select(
        s,
        q.sort.as_deref(),
        q.dir.as_deref(),
        (
            q.q.as_deref(),
            q.health.as_deref(),
            q.status.as_deref(),
            q.shard_state.as_deref(),
        ),
    )?;
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    let (ids, matched) = selection.cut(offset, limit);

    // Nodes by name; `rank` maps a node id of the table to its position in that order.
    let keep = node_row_mask(
        s,
        q.node.as_deref(),
        q.role.as_deref(),
        q.role_mode.as_deref(),
        q.attr.as_deref(),
    )?;
    let order: Vec<u32> = s
        .nodes
        .sorted(NodeSort::Name, SortDir::Asc)
        .iter()
        .copied()
        .filter(|&id| keep.as_ref().is_none_or(|k| k[id as usize]))
        .collect();
    let mut rank = vec![u32::MAX; s.nodes.len()];
    for (pos, &id) in order.iter().enumerate() {
        rank[id as usize] = pos as u32;
    }
    // A shard on a known node that the node filter hides is left out (never shown as
    // unassigned) and counted instead.
    let hidden =
        |node: u32| keep.is_some() && node != NONE_ID && rank.get(node as usize) == Some(&u32::MAX);
    let mut hidden_node_shards = 0u32;
    let node_pos = |node: u32| -> Option<u32> {
        if node == NONE_ID {
            return None;
        }
        rank.get(node as usize).copied().filter(|&r| r != u32::MAX)
    };
    let nodes: Vec<OverviewNode> = order
        .iter()
        .map(|&id| {
            let row = s.nodes.row(id as usize);
            OverviewNode {
                name: row.name,
                ip: row.ip,
                roles: row.roles,
                master: row.master,
                heap_pct: row.heap_pct,
                cpu_pct: row.cpu_pct,
                disk_pct: row.disk_pct,
            }
        })
        .collect();

    let t = &s.indices;
    let by = s.shards.by_index(t.len());
    let sh = &s.shards;
    let opt = |v: u64| (v != NULL_U64).then_some(v);
    let mut indices = Vec::with_capacity(ids.len());
    let mut shards: Vec<OverviewShard> = Vec::new();
    let mut rows: Vec<u32> = Vec::new();
    for (pos, &id) in ids.iter().enumerate() {
        let i = id as usize;
        let closed = t.closed[i];
        indices.push(OverviewIndex {
            name: t.name(i).to_owned(),
            health: t.health_of(i).map(|h| h.as_str().to_owned()),
            status: if closed { "close" } else { "open" }.to_owned(),
            docs: t.docs_of(i),
            store_bytes: t.store_of(i),
            pri: t.pri[i],
            rep: t.rep[i],
            closed,
        });
        rows.clear();
        rows.extend_from_slice(by.of(i));
        rows.sort_unstable_by_key(|&r| (sh.shard[r as usize], !sh.is_primary(r as usize), r));
        for &r in &rows {
            let r = r as usize;
            let state = sh.state(r);
            if hidden(sh.node[r]) {
                hidden_node_shards += 1;
                continue;
            }
            shards.push((
                pos as u32,
                u32::from(sh.shard[r]),
                sh.is_primary(r),
                state_code(state),
                node_pos(sh.node[r]),
                opt(sh.docs[r]),
                opt(sh.store[r]),
                if state == ShardState::Relocating {
                    sh.relocating_target(r).and_then(node_pos)
                } else {
                    None
                },
            ));
        }
    }

    Ok(OverviewResponse {
        version: s.version,
        taken_at: s.taken_at,
        total: u32::try_from(t.len()).unwrap_or(u32::MAX),
        matched,
        offset,
        nodes,
        hidden_node_shards,
        indices,
        shards,
        limits: s.limits.to_option(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDICES: &str = r#"[
      {"index":"idx-c","uuid":"u3","health":"green","status":"open","pri":"1","rep":"1","docs.count":"5","store.size":"20","pri.store.size":"10","creation.date":"1"},
      {"index":"closed-1","uuid":"u0","health":null,"status":"close","pri":"1","rep":"1","docs.count":null,"store.size":null,"pri.store.size":null,"creation.date":"1"},
      {"index":"red-1","uuid":"u4","health":"red","status":"open","pri":"2","rep":"0","docs.count":"0","store.size":"0","pri.store.size":"0","creation.date":"1"},
      {"index":"idx-a","uuid":"u1","health":"green","status":"open","pri":"1","rep":"1","docs.count":"10","store.size":"40","pri.store.size":"20","creation.date":"1"},
      {"index":"idx-b","uuid":"u2","health":"yellow","status":"open","pri":"1","rep":"1","docs.count":"5","store.size":"20","pri.store.size":"10","creation.date":"1"}
    ]"#;

    const SHARDS: &str = r#"[
      {"index":"idx-a","shard":"0","prirep":"r","state":"RELOCATING","docs":"10","store":"20","node":"n1 -> 10.0.0.3 xyz n3","unassigned.reason":null},
      {"index":"idx-a","shard":"0","prirep":"p","state":"STARTED","docs":"10","store":"20","node":"n2","unassigned.reason":null},
      {"index":"idx-b","shard":"0","prirep":"p","state":"STARTED","docs":"5","store":"10","node":"n1","unassigned.reason":null},
      {"index":"idx-b","shard":"0","prirep":"r","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"NODE_LEFT"},
      {"index":"idx-c","shard":"0","prirep":"p","state":"STARTED","docs":"5","store":"10","node":"n3","unassigned.reason":null},
      {"index":"idx-c","shard":"0","prirep":"r","state":"STARTED","docs":"5","store":"10","node":"n1","unassigned.reason":null},
      {"index":"red-1","shard":"2","prirep":"p","state":"UNASSIGNED","docs":null,"store":null,"node":null,"unassigned.reason":"ALLOCATION_FAILED"},
      {"index":"red-1","shard":"1","prirep":"p","state":"INITIALIZING","docs":null,"store":null,"node":"n2","unassigned.reason":""},
      {"index":"gone","shard":"0","prirep":"p","state":"STARTED","docs":"1","store":"1","node":"n1","unassigned.reason":null},
      {"index":"idx-c","shard":"0","prirep":"r","state":"STARTED","docs":"5","store":"10","node":"ghost-node","unassigned.reason":null}
    ]"#;

    const NODES: &str = r#"[
      {"name":"n2","ip":"10.0.0.2","node.role":"dim","master":"-","heap.percent":"21","ram.percent":"1","cpu":"2","load_1m":"1","disk.used_percent":"22","version":"8.15.0"},
      {"name":"n1","ip":"10.0.0.1","node.role":"dim","master":"*","heap.percent":"11","ram.percent":"1","cpu":"1","load_1m":"1","disk.used_percent":"12","version":"8.15.0"},
      {"name":"n3","ip":"10.0.0.3","node.role":"dim","master":"-","heap.percent":null,"ram.percent":"1","cpu":"3","load_1m":"1","disk.used_percent":"32","version":"8.15.0"}
    ]"#;

    fn snapshot() -> ClusterSnapshot {
        ClusterSnapshot::from_bodies(
            INDICES.as_bytes(),
            SHARDS.as_bytes(),
            NODES.as_bytes(),
            br#"{"status":"red"}"#,
            false,
            1,
        )
        .expect("snapshot")
    }

    fn q() -> OverviewQuery {
        OverviewQuery::default()
    }

    // Index order by name: closed-1, idx-a, idx-b, idx-c, red-1. Nodes by name: n1, n2, n3.

    #[test]
    fn nodes_indices_and_shards_by_position() {
        let s = snapshot();
        let o = overview(&s, &q()).expect("overview");
        assert_eq!((o.total, o.matched, o.offset), (5, 5, 0));
        let nodes: Vec<_> = o.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(nodes, ["n1", "n2", "n3"]);
        assert!(o.nodes[0].master && !o.nodes[1].master);
        assert_eq!(o.nodes[0].heap_pct, Some(11.0));
        assert_eq!(o.nodes[2].heap_pct, None);
        assert_eq!(o.nodes[1].disk_pct, Some(22.0));
        let idx: Vec<_> = o.indices.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(idx, ["closed-1", "idx-a", "idx-b", "idx-c", "red-1"]);
        assert!(
            o.indices[0].closed && o.indices[0].health.is_none() && o.indices[0].docs.is_none()
        );
        assert_eq!(o.indices[0].status, "close");
        assert_eq!((o.indices[4].pri, o.indices[4].rep), (2, 0));
        assert_eq!(o.indices[1].docs, Some(10));
        assert_eq!(o.indices[1].store_bytes, Some(40));
        // [index_pos, shard, primary, state, node_pos, docs, store, relocating_to_pos]
        let expected: Vec<OverviewShard> = vec![
            // idx-a: shard 0, primary first
            (1, 0, true, 0, Some(1), Some(10), Some(20), None),
            (1, 0, false, 1, Some(0), Some(10), Some(20), Some(2)),
            (2, 0, true, 0, Some(0), Some(5), Some(10), None),
            (2, 0, false, 3, None, None, None, None),
            // idx-c: primary, then the replicas in table order; "ghost-node" is not a known node
            (3, 0, true, 0, Some(2), Some(5), Some(10), None),
            (3, 0, false, 0, Some(0), Some(5), Some(10), None),
            (3, 0, false, 0, None, Some(5), Some(10), None),
            // red-1: ordered by shard number
            (4, 1, true, 2, Some(1), None, None, None),
            (4, 2, true, 3, None, None, None, None),
        ];
        assert_eq!(o.shards, expected);
    }

    #[test]
    fn paging_filter_and_sort_match_the_index_list() {
        let s = snapshot();
        let o = overview(
            &s,
            &OverviewQuery {
                offset: Some(1),
                limit: Some(2),
                ..q()
            },
        )
        .expect("page");
        assert_eq!((o.matched, o.offset), (5, 1));
        let idx: Vec<_> = o.indices.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(idx, ["idx-a", "idx-b"]);
        assert!(o.shards.iter().all(|sh| sh.0 < 2));
        assert_eq!(o.shards.len(), 4);

        let o = overview(
            &s,
            &OverviewQuery {
                health: Some("yellow,red".into()),
                sort: Some("health".into()),
                dir: Some("desc".into()),
                ..q()
            },
        )
        .expect("filtered");
        let idx: Vec<_> = o.indices.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(idx, ["red-1", "idx-b"]);
        assert_eq!((o.matched, o.total), (2, 5));
        // every node is answered even when no shard of the page lives on it
        assert_eq!(o.nodes.len(), 3);

        // past the end: an empty page, not an error
        let o = overview(
            &s,
            &OverviewQuery {
                offset: Some(99),
                ..q()
            },
        )
        .expect("past the end");
        assert!(o.indices.is_empty() && o.shards.is_empty());
        assert_eq!(o.matched, 5);
    }

    fn names_of(o: &OverviewResponse) -> Vec<&str> {
        o.indices.iter().map(|i| i.name.as_str()).collect()
    }

    fn with_states(states: &str) -> OverviewQuery {
        OverviewQuery {
            shard_state: Some(states.into()),
            ..q()
        }
    }

    #[test]
    fn shard_state_filter_keeps_indices_with_all_their_shards() {
        let s = snapshot();
        // idx-b: unassigned replica; red-1: unassigned + initializing primaries.
        let o = overview(&s, &with_states("unassigned")).expect("unassigned");
        assert_eq!(names_of(&o), ["idx-b", "red-1"]);
        assert_eq!((o.matched, o.total), (2, 5));
        // matching indices keep their started shards too
        assert_eq!(
            o.shards.iter().filter(|sh| sh.0 == 0 && sh.3 == 0).count(),
            1
        );
        assert_eq!(o.shards.len(), 4);
        let o = overview(&s, &with_states("relocating")).expect("relocating");
        assert_eq!(names_of(&o), ["idx-a"]);
        assert_eq!(o.shards.len(), 2);
        let o = overview(&s, &with_states("initializing")).expect("initializing");
        assert_eq!(names_of(&o), ["red-1"]);
        // started: every index with a started shard (closed-1 has none)
        let o = overview(&s, &with_states("started")).expect("started");
        assert_eq!(names_of(&o), ["idx-a", "idx-b", "idx-c"]);
        // OR across states
        let o = overview(&s, &with_states("relocating, initializing")).expect("or");
        assert_eq!(names_of(&o), ["idx-a", "red-1"]);
        // combined with the other index filters (AND between filter kinds)
        let o = overview(
            &s,
            &OverviewQuery {
                health: Some("yellow".into()),
                ..with_states("unassigned,relocating")
            },
        )
        .expect("combined");
        assert_eq!(names_of(&o), ["idx-b"]);
        // empty list = no filter; unknown name = error
        assert_eq!(overview(&s, &with_states("")).expect("empty").matched, 5);
        assert!(overview(&s, &with_states("unassigned,lost")).is_err());
    }

    #[test]
    fn index_state_mask_is_built_with_the_snapshot() {
        let s = snapshot();
        let bits = |name: &str| {
            let i = (0..s.indices.len())
                .find(|&i| s.indices.name(i) == name)
                .expect("index");
            s.shards.index_states[i]
        };
        use crate::tables::{ShardState as S, state_bit as b};
        assert_eq!(bits("idx-a"), b(S::Relocating) | b(S::Started));
        assert_eq!(bits("idx-b"), b(S::Unassigned) | b(S::Started));
        assert_eq!(bits("idx-c"), b(S::Started));
        assert_eq!(bits("red-1"), b(S::Unassigned) | b(S::Initializing));
        assert_eq!(bits("closed-1"), 0);
    }

    #[test]
    fn node_filter_narrows_rows_and_counts_hidden_shards() {
        let s = snapshot();
        let node_q = |n: &str| OverviewQuery {
            node: Some(n.into()),
            ..q()
        };
        // substring, case-insensitive
        let o = overview(&s, &node_q("N1")).expect("n1");
        assert_eq!(
            o.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["n1"]
        );
        // the indices are not narrowed
        assert_eq!((o.matched, o.indices.len()), (5, 5));
        // n1 holds idx-a relocating source, idx-b primary, idx-c replica (3 shards, the
        // relocation target n3 is hidden -> no target); the unassigned shards stay.
        let reloc = o.shards.iter().find(|sh| sh.3 == 1).expect("relocating");
        assert_eq!((reloc.4, reloc.7), (Some(0), None));
        assert_eq!(o.shards.iter().filter(|sh| sh.3 == 3).count(), 2);
        // hidden: idx-a primary (n2), idx-c primary (n3), red-1 initializing (n2), the "gone"
        // index is not in the table (not counted); ghost-node has no node row (kept, no node).
        assert_eq!(o.hidden_node_shards, 3);
        assert!(o.shards.iter().all(|sh| sh.4.is_none_or(|p| p == 0)));
        assert_eq!(
            o.shards.len() as u32 + o.hidden_node_shards,
            overview(&s, &q()).expect("all").shards.len() as u32
        );
        // glob
        let o = overview(&s, &node_q("n*3")).expect("glob");
        assert_eq!(o.nodes.len(), 1);
        assert_eq!(o.nodes[0].name, "n3");
        // no match: no node rows, every assigned shard hidden, unassigned stay
        let o = overview(&s, &node_q("zzz")).expect("none");
        assert!(o.nodes.is_empty());
        assert!(o.shards.iter().all(|sh| sh.3 == 3 || sh.4.is_none()));
        // no filter: nothing hidden
        assert_eq!(overview(&s, &q()).expect("all").hidden_node_shards, 0);
    }

    #[test]
    fn role_filter_narrows_node_rows_like_the_nodes_tab() {
        let s = snapshot();
        let o = overview(
            &s,
            &OverviewQuery {
                role: Some("master".into()),
                ..q()
            },
        )
        .expect("role");
        assert_eq!(o.nodes.len(), 3, "all three test nodes carry the m role");
        assert!(
            overview(
                &s,
                &OverviewQuery {
                    role: Some("nonsense".into()),
                    ..q()
                }
            )
            .is_err()
        );
        let o = overview(
            &s,
            &OverviewQuery {
                role: Some("ingest".into()),
                role_mode: Some("and".into()),
                node: Some("n2".into()),
                ..q()
            },
        )
        .expect("both");
        assert_eq!(o.nodes.len(), 1);
    }

    #[test]
    fn attr_filter_narrows_node_rows() {
        let mut s = snapshot();
        let rows = vec![
            ("n1".to_owned(), "zone".to_owned(), "dc1".to_owned()),
            ("n2".to_owned(), "zone".to_owned(), "dc2".to_owned()),
        ];
        s.nodes.attrs = crate::snapshot::attrs_of(&s.nodes, &rows);
        let o = overview(
            &s,
            &OverviewQuery {
                attr: Some("zone:dc2".into()),
                ..q()
            },
        )
        .expect("attr");
        assert_eq!(o.nodes.len(), 1);
        assert!(
            overview(
                &s,
                &OverviewQuery {
                    attr: Some("zone".into()),
                    ..q()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn validation_and_limit_cap() {
        let s = snapshot();
        for bad in [
            OverviewQuery {
                sort: Some("nope".into()),
                ..q()
            },
            OverviewQuery {
                dir: Some("sideways".into()),
                ..q()
            },
            OverviewQuery {
                health: Some("purple".into()),
                ..q()
            },
            OverviewQuery {
                status: Some("ajar".into()),
                ..q()
            },
        ] {
            assert!(overview(&s, &bad).is_err());
        }
        let o = overview(
            &s,
            &OverviewQuery {
                limit: Some(9999),
                ..q()
            },
        )
        .expect("capped");
        assert_eq!(o.indices.len(), 5);
        let o = overview(
            &s,
            &OverviewQuery {
                limit: Some(0),
                ..q()
            },
        )
        .expect("zero");
        assert!(o.indices.is_empty());
        assert_eq!(o.matched, 5);
    }
}
