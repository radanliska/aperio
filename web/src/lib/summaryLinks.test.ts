import { describe, expect, it } from 'vitest';
import { applyStripPreset, stripHref, stripLabel, type StripCtx } from './summaryLinks';

function ctx(): StripCtx & { cleared: number } {
  const c = {
    id: 'c1',
    cleared: 0,
    indexView: { sort: 'docs', dir: 'desc' as const, q: 'logs', health: ['red'], status: ['open'], shardState: ['relocating'] },
    nodeView: { sort: 'name', dir: 'asc' as const, q: 'hot-1', role: ['data'], roleMode: 'and' as const },
    indexSelection: { clear: () => void (c.cleared += 1) },
  };
  return c;
}

describe('summary strip links', () => {
  it('targets', () => {
    expect(stripHref('c1', 'relocating')).toBe('#/c/c1/relocating');
    expect(stripHref('c1', 'unassigned')).toBe('#/c/c1/grid');
    expect(stripHref('c1', 'initializing')).toBe('#/c/c1/grid');
    expect(stripHref('c1', 'nodes')).toBe('#/c/c1/nodes');
    expect(stripHref('c1', 'indices')).toBe('#/c/c1/indices');
    expect(stripHref('c1', 'closed')).toBe('#/c/c1/indices');
    expect(stripHref('a b', 'nodes')).toBe('#/c/a%20b/nodes');
  });

  it('unassigned presets exactly that state and clears the rest', () => {
    const c = ctx();
    applyStripPreset(c, 'unassigned');
    expect(c.indexView).toMatchObject({ q: '', health: [], status: [], shardState: ['unassigned'], sort: 'docs' });
    expect(c.nodeView).toMatchObject({ q: '', role: [], roleMode: 'or' });
    expect(c.cleared).toBe(1);
  });

  it('initializing replaces a previous state', () => {
    const c = ctx();
    applyStripPreset(c, 'initializing');
    expect(c.indexView.shardState).toEqual(['initializing']);
  });

  it('closed sets status close only', () => {
    const c = ctx();
    applyStripPreset(c, 'closed');
    expect(c.indexView).toMatchObject({ q: '', health: [], status: ['close'], shardState: [] });
    expect(c.nodeView.q).toBe('hot-1');
  });

  it('indices clears index filters, nodes clears node filters only', () => {
    const a = ctx();
    applyStripPreset(a, 'indices');
    expect(a.indexView).toMatchObject({ q: '', health: [], status: [], shardState: [] });
    expect(a.nodeView.q).toBe('hot-1');
    const b = ctx();
    applyStripPreset(b, 'nodes');
    expect(b.nodeView).toMatchObject({ q: '', role: [], roleMode: 'or' });
    expect(b.indexView.q).toBe('logs');
  });

  it('relocating changes no state', () => {
    const c = ctx();
    applyStripPreset(c, 'relocating');
    expect(c.indexView.q).toBe('logs');
    expect(c.nodeView.q).toBe('hot-1');
  });

  it('labels', () => {
    expect(stripLabel('unassigned', 614)).toBe('Show 614 unassigned shards in the overview');
    expect(stripLabel('unassigned', 1)).toBe('Show 1 unassigned shard in the overview');
    expect(stripLabel('nodes', 1200)).toBe('Show 1,200 nodes in the Nodes tab');
    expect(stripLabel('relocating', 0)).toBe('Show 0 relocating shards in the Relocating tab');
  });
});
