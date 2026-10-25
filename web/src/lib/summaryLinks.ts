import { clusterHash } from './route';
import {
  presetShardStateFilter,
  resetIndexFilter,
  resetNodeFilter,
  type IndexQuery,
  type NodeQuery,
} from './windows';

/** The counters of the summary strip that are links. Primaries and shards stay plain text. */
export type StripKey = 'indices' | 'closed' | 'nodes' | 'unassigned' | 'initializing' | 'relocating';

/** The part of `ClusterContext` that a counter link touches. */
export interface StripCtx {
  id: string;
  indexView: IndexQuery;
  nodeView: NodeQuery;
  indexSelection?: { clear(): void };
}

/** Target hash of a counter. */
export function stripHref(clusterId: string, key: StripKey): string {
  switch (key) {
    case 'indices':
    case 'closed':
      return clusterHash(clusterId, 'indices');
    case 'nodes':
      return clusterHash(clusterId, 'nodes');
    case 'relocating':
      return clusterHash(clusterId, 'relocating');
    case 'unassigned':
    case 'initializing':
      return clusterHash(clusterId, 'grid');
  }
}

/**
 * Sets the shared view state that the target tab reads when it mounts, so it fetches once with the
 * preset. Call it before the hash changes.
 * - unassigned / initializing: Overview with exactly that shard state; name, health and status
 *   filters and the node name/role filter are cleared, so every index with such a shard shows.
 * - closed: Indices tab with status `close` only (everything else cleared).
 * - indices: Indices tab with all index filters cleared.
 * - nodes: Nodes tab with name and role filters cleared.
 * - relocating: no state (the tab has no filters).
 */
export function applyStripPreset(ctx: StripCtx, key: StripKey): void {
  switch (key) {
    case 'unassigned':
    case 'initializing':
      presetShardStateFilter(ctx, [key]);
      resetNodeFilter(ctx.nodeView);
      break;
    case 'closed':
      resetIndexFilter(ctx.indexView);
      ctx.indexView.status = ['close'];
      ctx.indexSelection?.clear();
      break;
    case 'indices':
      resetIndexFilter(ctx.indexView);
      ctx.indexSelection?.clear();
      break;
    case 'nodes':
      resetNodeFilter(ctx.nodeView);
      break;
    case 'relocating':
      break;
  }
}

/** Accessible label, e.g. "Show 614 unassigned shards in the overview". */
export function stripLabel(key: StripKey, value: number): string {
  const n = value.toLocaleString('en-US');
  switch (key) {
    case 'indices':
      return `Show ${n} ${value === 1 ? 'index' : 'indices'} in the Indices tab`;
    case 'closed':
      return `Show ${n} closed ${value === 1 ? 'index' : 'indices'} in the Indices tab`;
    case 'nodes':
      return `Show ${n} ${value === 1 ? 'node' : 'nodes'} in the Nodes tab`;
    case 'unassigned':
      return `Show ${n} unassigned ${value === 1 ? 'shard' : 'shards'} in the overview`;
    case 'initializing':
      return `Show ${n} initializing ${value === 1 ? 'shard' : 'shards'} in the overview`;
    case 'relocating':
      return `Show ${n} relocating ${value === 1 ? 'shard' : 'shards'} in the Relocating tab`;
  }
}
