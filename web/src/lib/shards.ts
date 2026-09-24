/**
 * Shard listing of single indices (`GET shards?index=`) with a small cache for tooltips and the
 * side panel, plus the relocation and allocation calls (ARCHITECTURE 5.12 and 5.13).
 */

import type { AllocationRequest } from '../api-types/AllocationRequest';
import type { AllocationState } from '../api-types/AllocationState';
import type { RelocateRequest } from '../api-types/RelocateRequest';
import type { RelocateResponse } from '../api-types/RelocateResponse';
import type { ShardRow } from '../api-types/ShardRow';
import type { ShardsResponse } from '../api-types/ShardsResponse';
import { api } from './api';

const MAX_ENTRIES = 100;

/**
 * Per-index shard lists. Entries belong to one snapshot version: `invalidate()` (called when the
 * grid refreshes) drops them. In-flight requests are shared; failures are not cached.
 */
export class ShardsCache {
  private readonly apiBase: string;
  private readonly map = new Map<string, Promise<ShardsResponse>>();

  constructor(apiBase: string) {
    this.apiBase = apiBase;
  }

  get(index: string, signal?: AbortSignal): Promise<ShardsResponse> {
    const hit = this.map.get(index);
    if (hit) {
      // refresh LRU position
      this.map.delete(index);
      this.map.set(index, hit);
      return hit;
    }
    const p = api.get<ShardsResponse>(`${this.apiBase}/shards`, { index }, signal);
    this.map.set(index, p);
    p.catch(() => {
      if (this.map.get(index) === p) this.map.delete(index);
    });
    while (this.map.size > MAX_ENTRIES) {
      const oldest = this.map.keys().next().value as string;
      this.map.delete(oldest);
    }
    return p;
  }

  invalidate(index?: string): void {
    if (index === undefined) this.map.clear();
    else this.map.delete(index);
  }
}

/** The shards of a response that sit on `node` (`null` = unassigned); all of them when `node` is undefined. */
export function shardsOnNode(shards: readonly ShardRow[], node: string | null | undefined): ShardRow[] {
  if (node === undefined) return [...shards];
  return shards.filter((s) => s.node === node);
}

export function shardStateLabel(s: ShardRow): string {
  const state = s.state.toLowerCase();
  return `${s.primary ? 'primary' : 'replica'} ${state}`;
}

export function relocate(apiBase: string, req: RelocateRequest, signal?: AbortSignal): Promise<RelocateResponse> {
  return api.post<RelocateResponse>(`${apiBase}/shards/relocate`, req, signal);
}

export function getAllocation(apiBase: string, signal?: AbortSignal): Promise<AllocationState> {
  return api.get<AllocationState>(`${apiBase}/allocation`, undefined, signal);
}

export function setAllocation(apiBase: string, req: AllocationRequest, signal?: AbortSignal): Promise<AllocationState> {
  return api.put<AllocationState>(`${apiBase}/allocation`, req, signal);
}

export interface AllocationMode {
  /** Value sent to the API; null resets the setting to its default. */
  value: string | null;
  label: string;
  /** What the setting does to the cluster (shown in the confirm dialog). */
  effect: string;
  /** True when the mode stops some shard allocation. */
  restrictive: boolean;
}

export const ALLOCATION_MODES: readonly AllocationMode[] = [
  {
    value: 'all',
    label: 'all',
    effect: 'All shards (primaries and replicas) can be allocated. This is the normal setting.',
    restrictive: false,
  },
  {
    value: 'primaries',
    label: 'primaries',
    effect:
      'Only primary shards can be allocated. Replicas that are missing or lost are not created or rebuilt, so redundancy is not restored until you set it back to "all".',
    restrictive: true,
  },
  {
    value: 'new_primaries',
    label: 'new_primaries',
    effect:
      'Only primaries of newly created indices can be allocated. Existing unassigned shards and all replicas stay unassigned.',
    restrictive: true,
  },
  {
    value: 'none',
    label: 'none',
    effect:
      'No shard of any index can be allocated. Lost shards stay unassigned and new indices start red. A node that leaves its shards unassigned. Typical use: a short window around a rolling restart.',
    restrictive: true,
  },
  {
    value: null,
    label: 'reset to default',
    effect: 'Removes the persistent setting, so Elasticsearch uses its default ("all"). A transient value, if one exists, still wins.',
    restrictive: false,
  },
];

export function allocationMode(value: string | null): AllocationMode | undefined {
  return ALLOCATION_MODES.find((m) => m.value === value);
}
