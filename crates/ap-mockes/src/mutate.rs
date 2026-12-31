//! Test helpers that change a generated [`Cluster`] the way a live cluster changes: indices
//! appear, nodes leave, shards get unassigned or relocate. Used through
//! [`crate::server::AppState::mutate`] to drive diff and event tests.

use crate::generator::{
    Candidates, Cluster, Fault, Index, NO_NODE, NOW_MS, Placer, Rng, ShardState, TIER_ANY,
    UnassignedReason, build_shards, mix,
};

impl Cluster {
    /// Adds an open index with `pri` primaries and `rep` replicas, placed on the current nodes.
    /// Returns its id (always the last one, so the shard table stays ordered by index).
    pub fn add_index(&mut self, name: &str, pri: u16, rep: u8) -> u32 {
        let id = self.indices.len() as u32;
        let seed = mix(self.seed ^ u64::from(id) ^ name.len() as u64);
        let idx = Index {
            name: name.to_owned(),
            uuid: u128::from(seed) << 64 | u128::from(mix(seed)),
            closed: false,
            pri,
            rep,
            tier: TIER_ANY,
            created_ms: NOW_MS,
            docs_base: 1000,
            bytes_per_doc: 500,
            health: None,
            docs: 0,
            store: 0,
            pri_store: 0,
        };
        let cand = Candidates::new(&self.nodes);
        let mut placer = Placer::new(&cand, self.nodes.len());
        for s in &self.shards {
            for n in [s.node, s.target] {
                if n != NO_NODE {
                    placer.loads[n as usize] += 1;
                }
            }
        }
        let mut rng = Rng::new(seed);
        let mut fresh = Vec::new();
        build_shards(&idx, id, &Fault::None, &mut placer, &mut rng, &mut fresh);
        self.indices.push(idx);
        self.shards.append(&mut fresh);
        self.refresh_index(id);
        id
    }

    /// Removes a node: its shards become unassigned (`NODE_LEFT`), relocations towards it are
    /// cancelled, and the master role moves to another master-eligible node when needed.
    pub fn remove_node(&mut self, name: &str) -> Result<(), String> {
        let n = self
            .find_node(name)
            .ok_or_else(|| format!("no such node [{name}]"))?;
        let was_master = self.nodes[n as usize].elected_master;
        for s in &mut self.shards {
            if s.node == n {
                s.state = ShardState::Unassigned;
                s.reason = Some(UnassignedReason::NodeLeft);
                s.node = NO_NODE;
                s.target = NO_NODE;
            } else if s.target == n {
                s.state = ShardState::Started;
                s.target = NO_NODE;
            }
        }
        self.nodes.remove(n as usize);
        for s in &mut self.shards {
            for id in [&mut s.node, &mut s.target] {
                if *id != NO_NODE && *id > n {
                    *id -= 1;
                }
            }
        }
        if was_master && let Some(next) = self.nodes.iter_mut().find(|x| x.master_eligible()) {
            next.elected_master = true;
        }
        self.refresh_all();
        Ok(())
    }

    /// Unassigns one copy of a shard (a replica or the primary), like a failed node would.
    pub fn unassign_shard(&mut self, index: &str, shard: u16, primary: bool) -> Result<(), String> {
        let id = self
            .find_index(index)
            .ok_or_else(|| format!("no such index [{index}]"))?;
        let range = self.index_shards(id);
        let pos = range
            .into_iter()
            .find(|&p| self.shards[p].shard == shard && self.shards[p].primary == primary)
            .ok_or_else(|| format!("no such shard [{index}][{shard}]"))?;
        let s = &mut self.shards[pos];
        s.state = ShardState::Unassigned;
        s.reason = Some(UnassignedReason::NodeLeft);
        s.node = NO_NODE;
        s.target = NO_NODE;
        self.refresh_index(id);
        Ok(())
    }

    /// Makes the cluster all green on purpose (`--healthy`): relocations and recoveries finish,
    /// and every unassigned copy is started on the least loaded data node that holds no other
    /// copy of the same shard. A copy for which no such node exists (more copies than data
    /// nodes) stays unassigned.
    pub fn make_healthy(&mut self) {
        self.finish_relocations();
        let data: Vec<u32> = (0..self.nodes.len() as u32)
            .filter(|&i| self.nodes[i as usize].is_data())
            .collect();
        let mut load = vec![0usize; self.nodes.len()];
        for s in &self.shards {
            if s.node != NO_NODE {
                load[s.node as usize] += 1;
            }
        }
        let mut lo = 0;
        while lo < self.shards.len() {
            let (index, shard) = (self.shards[lo].index, self.shards[lo].shard);
            let mut hi = lo;
            while hi < self.shards.len()
                && self.shards[hi].index == index
                && self.shards[hi].shard == shard
            {
                hi += 1;
            }
            for p in lo..hi {
                let s = self.shards[p];
                if s.state == ShardState::Initializing && s.node != NO_NODE {
                    self.shards[p].state = ShardState::Started;
                    self.shards[p].reason = None;
                } else if s.state == ShardState::Unassigned
                    && !self.indices[index as usize].closed
                    && let Some(n) = data
                        .iter()
                        .copied()
                        .filter(|&n| !self.shards[lo..hi].iter().any(|o| o.node == n))
                        .min_by_key(|&n| load[n as usize])
                {
                    load[n as usize] += 1;
                    let t = &mut self.shards[p];
                    t.state = ShardState::Started;
                    t.reason = None;
                    t.node = n;
                    t.target = NO_NODE;
                }
            }
            lo = hi;
        }
        self.refresh_all();
    }

    /// Makes the cluster unhealthy on purpose (`--broken`): a few hundred started copies become
    /// unassigned with a mix of reasons (a handful of them primaries, so the status is red), one
    /// data node is over the flood-stage watermark, three have a heap above 90 %, and the number
    /// of master-eligible nodes is even.
    pub fn make_broken(&mut self) {
        const REASONS: [UnassignedReason; 7] = [
            UnassignedReason::NodeLeft,
            UnassignedReason::AllocationFailed,
            UnassignedReason::IndexCreated,
            UnassignedReason::ReplicaAdded,
            UnassignedReason::ClusterRecovered,
            UnassignedReason::RerouteCancelled,
            UnassignedReason::IndexReopened,
        ];
        let open = |c: &Cluster, s: &crate::generator::Shard| {
            s.state == ShardState::Started && !c.indices[s.index as usize].closed
        };
        let replicas: Vec<usize> = (0..self.shards.len())
            .filter(|&p| !self.shards[p].primary && open(self, &self.shards[p]))
            .collect();
        let primaries: Vec<usize> = (0..self.shards.len())
            .filter(|&p| self.shards[p].primary && open(self, &self.shards[p]))
            .collect();
        let stride = |n: usize, want: usize| (n / want).max(1);
        let mut chosen: Vec<usize> = replicas
            .iter()
            .step_by(stride(replicas.len(), 300))
            .copied()
            .take(300)
            .collect();
        chosen.extend(
            primaries
                .iter()
                .step_by(stride(primaries.len(), 6))
                .copied()
                .take(6),
        );
        for (k, p) in chosen.into_iter().enumerate() {
            let s = &mut self.shards[p];
            s.state = ShardState::Unassigned;
            s.reason = Some(REASONS[k % REASONS.len()]);
            s.node = NO_NODE;
            s.target = NO_NODE;
        }
        let data: Vec<usize> = (0..self.nodes.len())
            .filter(|&i| self.nodes[i].is_data())
            .collect();
        if let Some(&full) = data.first() {
            self.nodes[full].disk_used_pct_x100 = 9_680;
        }
        for (k, &i) in data.iter().take(3).enumerate() {
            self.nodes[i].heap_percent = 91 + 2 * k as u8;
        }
        let masters = self.nodes.iter().filter(|n| n.master_eligible()).count();
        if masters % 2 == 1
            && let Some(n) = self
                .nodes
                .iter_mut()
                .find(|n| !n.master_eligible() && n.is_data())
        {
            n.roles = "dim";
        }
        self.refresh_all();
    }

    /// Starts relocating the copy of `index`/`shard` that lives on `from` towards `to`; it stays
    /// `RELOCATING` until [`Cluster::finish_relocations`].
    pub fn start_relocation(
        &mut self,
        index: &str,
        shard: u16,
        from: &str,
        to: &str,
    ) -> Result<(), String> {
        let id = self
            .find_index(index)
            .ok_or_else(|| format!("no such index [{index}]"))?;
        let from_n = self
            .find_node(from)
            .ok_or_else(|| format!("no such node [{from}]"))?;
        let to_n = self
            .find_node(to)
            .ok_or_else(|| format!("no such node [{to}]"))?;
        let range = self.index_shards(id);
        let pos = range
            .into_iter()
            .find(|&p| self.shards[p].shard == shard && self.shards[p].node == from_n)
            .ok_or_else(|| format!("shard [{index}][{shard}] is not on [{from}]"))?;
        self.shards[pos].state = ShardState::Relocating;
        self.shards[pos].target = to_n;
        Ok(())
    }

    /// Completes every running relocation: the copies now live on their targets.
    pub fn finish_relocations(&mut self) {
        for s in &mut self.shards {
            if s.state == ShardState::Relocating && s.target != NO_NODE {
                s.node = s.target;
                s.target = NO_NODE;
                s.state = ShardState::Started;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generator::{GenOptions, generate};

    fn cluster() -> Cluster {
        generate(&GenOptions {
            indices: 200,
            nodes: 10,
            seed: 3,
            es_version: "8.15.0".to_owned(),
            shard_factor: 1,
        })
    }

    #[test]
    fn add_index_keeps_the_shard_table_ordered() {
        let mut c = cluster();
        let before = c.shards.len();
        let id = c.add_index("fresh-index", 3, 1);
        assert_eq!(id as usize, c.indices.len() - 1);
        assert_eq!(c.shards.len(), before + 6);
        assert_eq!(c.index_shards(id).len(), 6);
        assert!(c.shards.windows(2).all(|w| w[0].index <= w[1].index));
        assert!(c.indices[id as usize].health.is_some());
    }

    #[test]
    fn remove_node_unassigns_its_shards_and_remaps_ids() {
        let mut c = cluster();
        let victim = c.nodes[2].name.clone();
        let on_victim = c.shards.iter().filter(|s| s.node == 2).count();
        let unassigned_before = c.counts().unassigned;
        let nodes = c.nodes.len();
        c.remove_node(&victim).expect("remove");
        assert_eq!(c.nodes.len(), nodes - 1);
        assert!(c.find_node(&victim).is_none());
        assert!(c.counts().unassigned >= unassigned_before + on_victim as u64);
        assert!(
            c.shards
                .iter()
                .all(|s| s.node == NO_NODE || (s.node as usize) < c.nodes.len())
        );
        assert!(c.remove_node("nope").is_err());
    }

    #[test]
    fn master_moves_when_the_master_leaves() {
        let mut c = cluster();
        let master = c.elected_master().name.clone();
        c.remove_node(&master).expect("remove");
        assert_eq!(c.nodes.iter().filter(|n| n.elected_master).count(), 1);
        assert_ne!(c.elected_master().name, master);
    }

    #[test]
    fn relocation_start_and_finish() {
        let mut c = cluster();
        let id = c.find_index(&c.indices[50].name.clone()).expect("index");
        let s = c.shards[c.index_shards(id).start];
        let from = c.nodes[s.node as usize].name.clone();
        let to = (0..c.nodes.len() as u32)
            .find(|&n| {
                c.nodes[n as usize].is_data() && c.index_shards(id).all(|p| c.shards[p].node != n)
            })
            .map(|n| c.nodes[n as usize].name.clone())
            .expect("a free node");
        let name = c.indices[id as usize].name.clone();
        let relocating = c.counts().relocating;
        c.start_relocation(&name, s.shard, &from, &to)
            .expect("start");
        assert_eq!(c.counts().relocating, relocating + 1);
        c.finish_relocations();
        assert_eq!(c.counts().relocating, 0);
        let moved = c.shards[c.index_shards(id).start];
        assert_eq!(c.nodes[moved.node as usize].name, to);
        assert!(c.start_relocation(&name, 99, &from, &to).is_err());
    }

    #[test]
    fn unassigning_a_primary_turns_the_index_red() {
        let mut c = cluster();
        let id = (0..c.indices.len() as u32)
            .find(|&i| !c.indices[i as usize].closed && c.indices[i as usize].health.is_some())
            .expect("an open index");
        let name = c.indices[id as usize].name.clone();
        c.unassign_shard(&name, 0, true).expect("unassign");
        assert_eq!(
            c.indices[id as usize].health.map(|h| h.as_str()),
            Some("red")
        );
    }
}
