import { describe, expect, it, vi } from 'vitest';
import { api } from './api';
import { chunkParams, filterKey, probeParams, type GridFilter, type Level } from './grid';
import {
  emptyRoleSelection,
  hasRoleSelection,
  resetRoleSelection,
  roleParams,
  roleSummary,
} from './nodeRoleFilter';
import { fetchOverview } from './overviewStore.svelte';
import { applyStripPreset, type StripCtx } from './summaryLinks';
import { openLink } from './eventlinks';
import { copyOverviewFilter, type NodeQuery } from './windows';

describe('role selection helpers', () => {
  it('starts empty and reset clears the roles and the mode', () => {
    const v = { role: ['hot', 'master'], roleMode: 'and' as const };
    expect(hasRoleSelection(v)).toBe(true);
    resetRoleSelection(v);
    expect(v).toEqual(emptyRoleSelection());
    expect(hasRoleSelection(v)).toBe(false);
  });

  it('sends the mode only with two or more roles and AND', () => {
    expect(roleParams(undefined)).toEqual({});
    expect(roleParams({ role: [], roleMode: 'and' })).toEqual({});
    expect(roleParams({ role: ['hot'], roleMode: 'and' })).toEqual({ role: 'hot', role_mode: undefined });
    expect(roleParams({ role: ['hot', 'warm'], roleMode: 'or' })).toEqual({ role: 'hot,warm', role_mode: undefined });
    expect(roleParams({ role: ['hot', 'warm'], roleMode: 'and' })).toEqual({ role: 'hot,warm', role_mode: 'and' });
  });

  it('summarizes with / for OR and + for AND', () => {
    expect(roleSummary({ role: ['hot', 'warm'], roleMode: 'or' })).toBe('hot / warm');
    expect(roleSummary({ role: ['hot', 'master'], roleMode: 'and' })).toBe('hot + master');
  });
});

// The reset runs when a view is entered and left (NodeRoleFilter). It must touch the roles and
// nothing else: links set the index filter right before they switch tabs.
describe('reset on tab change keeps the other filters', () => {
  function ctx(): StripCtx & { nodeView: NodeQuery } {
    return {
      id: 'c1',
      indexView: { sort: 'name', dir: 'asc', q: 'logs', health: [], status: [], shardState: [] },
      nodeView: { sort: 'heap', dir: 'desc', q: 'warm', role: ['warm', 'cold'], roleMode: 'and' },
      indexSelection: { clear: () => undefined },
    };
  }

  it('a summary-strip link to the overview still lands with its shard-state filter', () => {
    const c = ctx();
    applyStripPreset(c, 'unassigned'); // the click: sets the filter, clears the node filters
    expect(c.indexView.shardState).toEqual(['unassigned']);
    // ... the Nodes tab goes away (reset), the density map or the matrix is entered (fresh selection)
    resetRoleSelection(c.nodeView);
    expect(c.indexView).toMatchObject({ q: '', shardState: ['unassigned'], health: [], status: [] });
    expect(c.nodeView).toMatchObject({ role: [], roleMode: 'or', sort: 'heap', dir: 'desc' });
  });

  it('resetting the roles keeps the node name box and the sort of the Nodes tab', () => {
    const c = ctx();
    resetRoleSelection(c.nodeView);
    expect(c.nodeView).toEqual({ sort: 'heap', dir: 'desc', q: 'warm', role: [], roleMode: 'or' });
    expect(c.indexView.q).toBe('logs');
  });

  it('an event link to a node filters by its name and starts without roles', () => {
    const c = ctx();
    // navigate() only sets the location hash
    vi.stubGlobal('location', { hash: '' });
    try {
      openLink(c as never, 'node', 'es9-hot-1');
    } finally {
      vi.unstubAllGlobals();
    }
    expect(c.nodeView).toMatchObject({ q: 'es9-hot-1', role: [], roleMode: 'or' });
  });
});

describe('density map requests', () => {
  const filter: GridFilter = { sort: 'name', dir: 'asc', q: '', health: [], status: [], shardState: [] };
  const level = { mode: 'slice', K: 1, M: 1, cols: 10, rows: 10, key: 'k' } as unknown as Level;

  it('sends no role parameters without a selection', () => {
    const p = probeParams({ ...filter, role: [], roleMode: 'and', showEmptyRows: true });
    expect(p['role']).toBeUndefined();
    expect(p['role_mode']).toBeUndefined();
    expect(p['show_empty_rows']).toBeUndefined();
  });

  it('sends the roles, the mode when AND, and show_empty_rows only with roles', () => {
    const f: GridFilter = { ...filter, role: ['warm', 'cold'], roleMode: 'and' };
    expect(probeParams(f)).toMatchObject({ role: 'warm,cold', role_mode: 'and' });
    expect(probeParams(f)['show_empty_rows']).toBeUndefined();
    expect(probeParams({ ...f, showEmptyRows: true })['show_empty_rows']).toBe('true');
    const c = chunkParams(level, { ...f, roleMode: 'or', showEmptyRows: true }, { rowChunk: 0, colChunk: 0 });
    expect(c).toMatchObject({ role: 'warm,cold', role_mode: undefined, show_empty_rows: 'true' });
  });

  it('the filter key tells role selections and the empty-rows switch apart, but ignores them when off', () => {
    const base = filterKey(filter);
    expect(filterKey({ ...filter, role: [], roleMode: 'and', showEmptyRows: true })).toBe(base);
    expect(filterKey({ ...filter, role: ['hot'] })).not.toBe(base);
    expect(filterKey({ ...filter, role: ['hot'], showEmptyRows: true })).not.toBe(filterKey({ ...filter, role: ['hot'] }));
    expect(filterKey({ ...filter, role: ['hot', 'warm'], roleMode: 'and' })).not.toBe(
      filterKey({ ...filter, role: ['hot', 'warm'], roleMode: 'or' }),
    );
    // the mode of a single role does not matter
    expect(filterKey({ ...filter, role: ['hot'], roleMode: 'and' })).toBe(filterKey({ ...filter, role: ['hot'], roleMode: 'or' }));
  });
});

describe('shard matrix request', () => {
  const view = { sort: 'name', dir: 'asc' as const, q: '', health: [], status: [], shardState: [] };

  it('uses its own role selection, not the one of the Nodes tab', async () => {
    const nodes = { q: 'n1', role: ['master'], roleMode: 'or' as const };
    const own = { role: ['warm', 'cold'], roleMode: 'and' as const };
    const f = copyOverviewFilter(view, nodes, own);
    expect(f).toMatchObject({ node: 'n1', role: ['warm', 'cold'], roleMode: 'and' });
    const get = vi.spyOn(api, 'get').mockResolvedValue({} as never);
    await fetchOverview('api/c/x')(f, 0, 20, new AbortController().signal);
    expect(get.mock.calls[0]![1]).toMatchObject({ node: 'n1', role: 'warm,cold', role_mode: 'and' });
    get.mockRestore();
    // without an override the node view's roles are used (as before)
    expect(copyOverviewFilter(view, nodes).role).toEqual(['master']);
  });
});
