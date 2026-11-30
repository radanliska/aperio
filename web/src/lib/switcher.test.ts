import { describe, expect, it } from 'vitest';
import { filterClusters, stepIndex, switchTarget, type SwitchTab } from './switcher';

const known: Record<string, SwitchTab> = {
  grid: {},
  nodes: {},
  indices: {},
  diagnostics: { debugOnly: true },
  index: { hidden: true, parent: 'indices' },
  node: { hidden: true, parent: 'nodes' },
};
const find = (id: string) => known[id];

describe('switchTarget', () => {
  it('keeps a top-level section', () => {
    expect(switchTarget('b', 'nodes', find, 'grid', false)).toBe('#/c/b/nodes');
  });
  it('falls back from a detail screen to its list', () => {
    expect(switchTarget('b', 'index', find, 'grid', false)).toBe('#/c/b/indices');
  });
  it('uses the default for unknown or debug-only sections', () => {
    expect(switchTarget('b', 'nope', find, 'grid', false)).toBe('#/c/b/grid');
    expect(switchTarget('b', 'diagnostics', find, 'grid', false)).toBe('#/c/b/grid');
    expect(switchTarget('b', 'diagnostics', find, 'grid', true)).toBe('#/c/b/diagnostics');
    expect(switchTarget('b x', undefined, find, 'grid', false)).toBe('#/c/b%20x/grid');
  });
});

describe('list helpers', () => {
  it('filters by name', () => {
    const l = [{ name: 'Prod' }, { name: 'staging' }];
    expect(filterClusters(l, ' PR ')).toEqual([{ name: 'Prod' }]);
    expect(filterClusters(l, '')).toHaveLength(2);
  });
  it('steps with wrap-around', () => {
    expect(stepIndex(-1, 3, 'ArrowDown')).toBe(0);
    expect(stepIndex(-1, 3, 'ArrowUp')).toBe(2);
    expect(stepIndex(2, 3, 'ArrowDown')).toBe(0);
    expect(stepIndex(0, 3, 'ArrowUp')).toBe(2);
    expect(stepIndex(0, 0, 'ArrowDown')).toBe(-1);
  });
});
