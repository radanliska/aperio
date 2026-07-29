//! In-memory mutations of a generated [`Cluster`].

use crate::generator::{
    Candidates, Cluster, Fault, NO_NODE, Placer, Rng, ShardState, build_shards, mix,
};

impl Cluster {
    /// Removes the masked indices and their shards, keeping the shard table ordered.
    pub fn delete_indices(&mut self, mask: &[bool]) {
        let mut new_id = vec![u32::MAX; self.indices.len()];
        let mut next = 0u32;
        for (i, &del) in mask.iter().enumerate() {
            if !del {
                new_id[i] = next;
                next += 1;
            }
        }
        let mut i = 0;
        self.indices.retain(|_| {
            i += 1;
            !mask[i - 1]
        });
        self.shards.retain_mut(|s| {
            let id = new_id[s.index as usize];
            s.index = id;
            id != u32::MAX
        });
    }

    /// Closes the masked indices. Their shards disappear from the shard table.
    pub fn close_indices(&mut self, mask: &[bool]) {
        for (i, idx) in self.indices.iter_mut().enumerate() {
            if mask[i] {
                idx.closed = true;
                idx.health = None;
            }
        }
        let indices = &self.indices;
        self.shards.retain(|s| !indices[s.index as usize].closed);
    }

    /// Opens the masked closed indices and places fresh shards for them.
    pub fn open_indices(&mut self, mask: &[bool]) {
        let to_open: Vec<u32> = (0..self.indices.len() as u32)
            .filter(|&i| mask[i as usize] && self.indices[i as usize].closed)
            .collect();
        if to_open.is_empty() {
            return;
        }
        let cand = Candidates::new(&self.nodes);
        let mut placer = Placer::new(&cand, self.nodes.len());
        for s in &self.shards {
            for n in [s.node, s.target] {
                if n != NO_NODE {
                    placer.loads[n as usize] += 1;
                }
            }
        }
        let mut fresh = Vec::new();
        for &i in &to_open {
            let idx = &mut self.indices[i as usize];
            idx.closed = false;
            let mut rng = Rng::new(mix(self.seed ^ idx.uuid as u64));
            let idx = self.indices[i as usize].clone();
            build_shards(&idx, i, &Fault::None, &mut placer, &mut rng, &mut fresh);
        }
        self.shards.append(&mut fresh);
        self.shards.sort_by_key(|s| s.index);
        for &i in &to_open {
            self.refresh_index(i);
        }
    }

    /// Executes a `move` reroute command immediately.
    pub fn move_shard(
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
            .ok_or_else(|| format!("failed to resolve [{from}], no matching nodes"))?;
        let to_n = self
            .find_node(to)
            .ok_or_else(|| format!("failed to resolve [{to}], no matching nodes"))?;
        if !self.nodes[to_n as usize].is_data() {
            return Err(format!(
                "[move_allocation_command] can't move [{index}][{shard}], node [{to}] is not a data node"
            ));
        }
        let range = self.index_shards(id);
        let group: Vec<usize> = range.filter(|&p| self.shards[p].shard == shard).collect();
        let pos = group
            .iter()
            .copied()
            .find(|&p| self.shards[p].node == from_n && self.shards[p].state == ShardState::Started)
            .ok_or_else(|| {
                format!("[move_allocation_command] can't move [{index}][{shard}], failed to find it on node [{from}]")
            })?;
        if from_n == to_n || group.iter().any(|&p| self.shards[p].node == to_n) {
            return Err(format!(
                "[move_allocation_command] can't move [{index}][{shard}], from [{from}], to [{to}], since its not allowed, reason: [NO(a copy of this shard is already allocated to this node)]"
            ));
        }
        self.shards[pos].node = to_n;
        Ok(())
    }

    /// Assigns an unassigned replica of `index`/`shard` to `node`.
    pub fn allocate_replica(&mut self, index: &str, shard: u16, node: &str) -> Result<(), String> {
        let id = self
            .find_index(index)
            .ok_or_else(|| format!("no such index [{index}]"))?;
        let node_n = self
            .find_node(node)
            .ok_or_else(|| format!("failed to resolve [{node}], no matching nodes"))?;
        let range = self.index_shards(id);
        let group: Vec<usize> = range.filter(|&p| self.shards[p].shard == shard).collect();
        if group.is_empty() {
            return Err(format!(
                "[allocate_replica] failed to find [{index}][{shard}] on the list of unassigned shards"
            ));
        }
        if group.iter().any(|&p| self.shards[p].node == node_n) {
            return Err(format!(
                "[allocate_replica] allocation of [{index}][{shard}] on node [{node}] is not allowed, reason: [NO(a copy of this shard is already allocated to this node)]"
            ));
        }
        let pos = group
            .iter()
            .copied()
            .find(|&p| !self.shards[p].primary && self.shards[p].state == ShardState::Unassigned)
            .ok_or_else(|| format!("[allocate_replica] failed to find [{index}][{shard}] on the list of unassigned shards"))?;
        self.shards[pos].node = node_n;
        self.shards[pos].state = ShardState::Started;
        self.shards[pos].reason = None;
        self.refresh_index(id);
        Ok(())
    }
}
