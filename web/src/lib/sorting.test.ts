import { describe, expect, it } from 'vitest';
import { ariaSortOf, defaultDirFor, nextSortState, sortRows } from './sorting';
import { resolveSub } from './subtabs';

describe('sorting', () => {
  it('starts text ascending and numbers descending', () => {
    expect(defaultDirFor('text')).toBe('asc');
    expect(defaultDirFor('number')).toBe('desc');
    expect(nextSortState({ sort: 'a', dir: 'asc' }, 'size', 'number')).toEqual({ sort: 'size', dir: 'desc' });
    expect(nextSortState({ sort: 'a', dir: 'desc' }, 'name', 'text')).toEqual({ sort: 'name', dir: 'asc' });
  });

  it('flips the direction of the sorted column', () => {
    expect(nextSortState({ sort: 'size', dir: 'desc' }, 'size', 'number')).toEqual({ sort: 'size', dir: 'asc' });
    expect(nextSortState({ sort: 'size', dir: 'asc' }, 'size', 'number')).toEqual({ sort: 'size', dir: 'desc' });
  });

  it('reports aria-sort for the sorted column only', () => {
    expect(ariaSortOf({ sort: 'a', dir: 'asc' }, 'a')).toBe('ascending');
    expect(ariaSortOf({ sort: 'a', dir: 'desc' }, 'a')).toBe('descending');
    expect(ariaSortOf({ sort: 'a', dir: 'desc' }, 'b')).toBe('none');
  });

  it('sorts rows in the browser: case-insensitive text, natural numbers, missing last, stable ties', () => {
    const rows = [
      { n: 'b2', v: 5 },
      { n: 'B10', v: null },
      { n: 'a', v: 5 },
      { n: 'b1', v: 9 },
    ];
    const val = (r: (typeof rows)[number], k: string) => (k === 'n' ? r.n : r.v);
    expect(sortRows(rows, { sort: 'n', dir: 'asc' }, val).map((r) => r.n)).toEqual(['a', 'b1', 'b2', 'B10']);
    expect(sortRows(rows, { sort: 'n', dir: 'desc' }, val).map((r) => r.n)).toEqual(['B10', 'b2', 'b1', 'a']);
    // Missing values are last in both directions; the tie (5, 5) is broken by name.
    expect(sortRows(rows, { sort: 'v', dir: 'desc' }, val, (r) => r.n).map((r) => r.n)).toEqual(['b1', 'a', 'b2', 'B10']);
    expect(sortRows(rows, { sort: 'v', dir: 'asc' }, val, (r) => r.n).map((r) => r.n)).toEqual(['a', 'b2', 'b1', 'B10']);
  });
});

describe('sub-tab resolution', () => {
  const ids = ['nodes', 'indices'] as const;
  it('prefers the route, then the remembered one, then the fallback', () => {
    expect(resolveSub(ids, 'indices', 'nodes', 'nodes')).toBe('indices');
    expect(resolveSub(ids, undefined, 'indices', 'nodes')).toBe('indices');
    expect(resolveSub(ids, 'bogus', 'indices', 'nodes')).toBe('indices');
    expect(resolveSub(ids, undefined, 'bogus', 'nodes')).toBe('nodes');
    expect(resolveSub(ids, undefined, null, 'nodes')).toBe('nodes');
  });
});
