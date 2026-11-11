import { describe, expect, it } from 'vitest';
import {
  emptyNodeShardsQuery,
  nextNodeShardsSort,
  nodeSectionHashSub,
  nodeSectionOf,
  nodeShardsParams,
} from './nodeShards';
import { clusterHash } from './route';

describe('nodeShardsParams', () => {
  it('leaves the defaults out', () => {
    expect(nodeShardsParams(emptyNodeShardsQuery(), 0, 200)).toEqual({
      view: undefined,
      offset: 0,
      limit: 200,
      sort: undefined,
      dir: undefined,
      q: undefined,
      state: undefined,
      copy: undefined,
    });
  });

  it('sends the filters of the shards view and drops them for the grouped view', () => {
    const q = { ...emptyNodeShardsQuery(), q: ' logs ', state: 'relocating' as const, copy: 'primary' as const, sort: 'size', dir: 'desc' as const };
    expect(nodeShardsParams(q, 200, 200)).toMatchObject({ q: 'logs', state: 'relocating', copy: 'primary', sort: 'size', dir: 'desc', offset: 200 });
    const g = nodeShardsParams({ ...q, view: 'indices' }, 0, 50);
    expect(g).toMatchObject({ view: 'indices', sort: 'size', dir: 'desc', state: undefined, copy: undefined });
  });

  it('falls back to the index order when the sort field belongs to the other view', () => {
    const q = { ...emptyNodeShardsQuery(), view: 'indices' as const, sort: 'docs' };
    expect(nodeShardsParams(q, 0, 10).sort).toBeUndefined();
    expect(nodeShardsParams({ ...emptyNodeShardsQuery(), sort: 'index', dir: 'desc' }, 0, 10)).toMatchObject({ dir: 'desc' });
  });
});

describe('nextNodeShardsSort', () => {
  it('flips the direction of the sorted column and starts others by their kind', () => {
    expect(nextNodeShardsSort({ sort: 'index', dir: 'asc' }, 'index')).toEqual({ sort: 'index', dir: 'desc' });
    expect(nextNodeShardsSort({ sort: 'index', dir: 'asc' }, 'size')).toEqual({ sort: 'size', dir: 'desc' });
    expect(nextNodeShardsSort({ sort: 'size', dir: 'desc' }, 'state')).toEqual({ sort: 'state', dir: 'asc' });
  });
});

describe('node sections', () => {
  it('maps the route argument to a section and back', () => {
    expect(nodeSectionOf(undefined)).toBe('overview');
    expect(nodeSectionOf('shards')).toBe('shards');
    expect(nodeSectionOf('bogus')).toBe('overview');
    expect(nodeSectionHashSub('overview')).toBeUndefined();
    expect(clusterHash('c', 'node', 'n1', nodeSectionHashSub('shards'))).toBe('#/c/c/node/n1/shards');
    expect(clusterHash('c', 'node', 'n1', nodeSectionHashSub('overview'))).toBe('#/c/c/node/n1');
  });
});
