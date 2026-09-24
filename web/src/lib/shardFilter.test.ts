import { describe, expect, it, vi } from 'vitest';
import { api } from './api';
import { fetchOverview } from './overviewStore.svelte';
import { describeFilter } from './ops';
import { hiddenShardsNote } from './overview';
import { chunkParams, filterKey, type GridFilter } from './grid';
import {
  SHARD_STATES,
  copyIndexQuery,
  copyOverviewFilter,
  fetchIndexWindow,
  hasIndexFilter,
  presetShardStateFilter,
  resetIndexFilter,
  toggleShardState,
  toggleHealth,
  toggleStatus,
  clickHealth,
  clickShardState,
  closedSelected,
  type IndexQuery,
  type NodeQuery,
} from './windows';

const iq = (over: Partial<IndexQuery> = {}): IndexQuery => ({ sort: 'name', dir: 'asc', q: '', health: [], status: [], shardState: [], ...over });
const nq = (over: Partial<NodeQuery> = {}): NodeQuery => ({ sort: 'name', dir: 'asc', q: '', role: [], roleMode: 'or', ...over });

describe('shard-state chips', () => {
  it('are single-select; the active chip clears', () => {
    expect(SHARD_STATES).toEqual(['unassigned', 'relocating', 'initializing', 'started']);
    let s = toggleShardState([], 'initializing');
    expect(s).toEqual(['initializing']);
    s = toggleShardState(s, 'unassigned');
    expect(s).toEqual(['unassigned']);
    expect(toggleShardState(s, 'unassigned')).toEqual([]);
    expect(toggleShardState([], 'started')).toEqual(['started']);
    expect(toggleShardState(['unassigned'], 'bogus')).toEqual(['unassigned']);
  });

  it('count as a filter and reset with the other index filters', () => {
    expect(hasIndexFilter(iq())).toBe(false);
    expect(hasIndexFilter(iq({ shardState: ['relocating'] }))).toBe(true);
    const v = iq({ q: 'x', health: ['red'], status: ['open'], shardState: ['unassigned'], sort: 'docs' });
    resetIndexFilter(v);
    expect(v).toEqual(iq({ sort: 'docs' }));
  });

  it('copies are independent', () => {
    const v = iq({ shardState: ['unassigned'] });
    const c = copyIndexQuery(v);
    v.shardState.push('relocating');
    expect(c.shardState).toEqual(['unassigned']);
  });

  it('presetShardStateFilter (one state) replaces every other index filter and clears the selection', () => {
    const clear = vi.fn();
    const ctx = { indexView: iq({ q: 'logs', health: ['green'], status: ['close'], sort: 'store', dir: 'desc' }), indexSelection: { clear } };
    presetShardStateFilter(ctx, ['initializing', 'unassigned']);
    expect(ctx.indexView).toEqual(iq({ sort: 'store', dir: 'desc', shardState: ['unassigned'] }));
    expect(clear).toHaveBeenCalledOnce();
  });
});

describe('query building', () => {
  function capture() {
    const calls: Array<{ path: string; params: Record<string, unknown> }> = [];
    vi.spyOn(api, 'get').mockImplementation(async (path: string, params?: Record<string, unknown>) => {
      calls.push({ path, params: params ?? {} });
      return {} as never;
    });
    return calls;
  }

  it('indices and overview send shard_state; overview also sends node and role', async () => {
    const calls = capture();
    const signal = new AbortController().signal;
    await fetchIndexWindow('api/c/x')(iq({ shardState: ['unassigned', 'relocating'] }), 0, 10, signal);
    expect(calls[0]?.params['shard_state']).toBe('unassigned,relocating');
    await fetchIndexWindow('api/c/x')(iq(), 0, 10, signal);
    expect(calls[1]?.params['shard_state']).toBeUndefined();

    const f = copyOverviewFilter(iq({ shardState: ['initializing'] }), nq({ q: ' warm ', role: ['hot', 'cold'], roleMode: 'and' }));
    await fetchOverview('api/c/x')(f, 0, 20, signal);
    expect(calls[2]?.path).toBe('api/c/x/overview');
    expect(calls[2]?.params).toMatchObject({ shard_state: 'initializing', node: 'warm', role: 'hot,cold', role_mode: 'and' });
    await fetchOverview('api/c/x')(copyOverviewFilter(iq(), nq({ role: ['hot'], roleMode: 'and' })), 0, 20, signal);
    expect(calls[3]?.params['role_mode']).toBeUndefined();
    expect(calls[3]?.params['node']).toBeUndefined();
    vi.restoreAllMocks();
  });

  it('the density map carries shard_state but never the node filter', () => {
    const f: GridFilter = { sort: 'name', dir: 'asc', q: '', health: [], status: [], shardState: ['unassigned'] };
    const p = chunkParams({ mode: 'slice', K: 1, M: 1, key: 'k' } as never, f, { rowChunk: 0, colChunk: 0 });
    expect(p['shard_state']).toBe('unassigned');
    expect(p['node']).toBeUndefined();
    expect(filterKey(f)).not.toBe(filterKey({ ...f, shardState: [] }));
  });

  it('bulk operations describe the shard-state part of a filter', () => {
    expect(describeFilter({ q: null, health: null, status: null, shard_state: 'unassigned,relocating' })).toContain('has a unassigned or relocating shard');
  });
});

describe('hiddenShardsNote', () => {
  it('is empty without hidden shards and singular or plural otherwise', () => {
    expect(hiddenShardsNote(0)).toBe('');
    expect(hiddenShardsNote(1)).toBe('1 shard is on nodes hidden by the node filter.');
    expect(hiddenShardsNote(1234)).toBe('1,234 shards are on nodes hidden by the node filter.');
  });
});

describe('exclusive chip groups and the close rule', () => {
  it('health is single-select', () => {
    expect(toggleHealth([], 'red')).toEqual(['red']);
    expect(toggleHealth(['red'], 'green')).toEqual(['green']);
    expect(toggleHealth(['green'], 'green')).toEqual([]);
    expect(toggleHealth([], 'purple')).toEqual([]);
  });

  it('status is single-select', () => {
    const v = iq();
    toggleStatus(v, 'open');
    expect(v.status).toEqual(['open']);
    toggleStatus(v, 'close');
    expect(v.status).toEqual(['close']);
    toggleStatus(v, 'close');
    expect(v.status).toEqual([]);
  });

  it('selecting close clears health and shard state', () => {
    const v = iq({ health: ['red'], shardState: ['unassigned'], status: ['open'] });
    toggleStatus(v, 'close');
    expect(v).toEqual(iq({ status: ['close'] }));
  });

  it('open or none keeps the groups usable; close blocks clicks', () => {
    const v = iq({ status: ['close'] });
    clickHealth(v, 'red');
    clickShardState(v, 'started');
    expect(v).toEqual(iq({ status: ['close'] }));
    expect(closedSelected(v)).toBe(true);
    toggleStatus(v, 'open');
    clickHealth(v, 'red');
    clickShardState(v, 'started');
    expect(v).toEqual(iq({ status: ['open'], health: ['red'], shardState: ['started'] }));
    toggleStatus(v, 'open');
    expect(closedSelected(v)).toBe(false);
    clickHealth(v, 'red');
    expect(v.health).toEqual([]);
  });

  it('summary presets set one value', () => {
    const ctx = { indexView: iq({ status: ['close'], health: [] }) };
    presetShardStateFilter(ctx, ['relocating']);
    expect(ctx.indexView.shardState).toEqual(['relocating']);
    expect(ctx.indexView.status).toEqual([]);
  });
});
