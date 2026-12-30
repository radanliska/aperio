import { describe, expect, it } from 'vitest';
import { ariaSortOf, compareVersions, defaultDirFor, displayNumber, nextSortState, sortRows, type SortKind } from './sorting';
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

describe('typed sort kinds', () => {
  const rows = (cells: Array<string | number | null>) => cells.map((v, i) => ({ v, n: `r${i}` }));
  const run = (kind: SortKind, cells: Array<string | number | null>, dir: 'asc' | 'desc' = 'asc'): Array<string | number | null> =>
    sortRows(rows(cells), { sort: 'c', dir }, (r) => r.v, (r) => r.n, { c: kind }).map((r) => r.v);

  it('starts every numeric kind descending, text and versions ascending', () => {
    for (const k of ['number', 'bytes', 'duration', 'percent', 'date'] as const) expect(defaultDirFor(k)).toBe('desc');
    for (const k of ['text', 'version'] as const) expect(defaultDirFor(k)).toBe('asc');
  });

  it('sorts 1, 10, 2, 3 as numbers, also when the cells are strings', () => {
    expect(run('number', ['10', '2', '1', '3'])).toEqual(['1', '2', '3', '10']);
    expect(run('number', [10, 2, 1, 3], 'desc')).toEqual([10, 3, 2, 1]);
    expect(run('number', ['1,000', '999'])).toEqual(['999', '1,000']);
  });

  it('sorts sizes by byte value, not by the display string', () => {
    expect(run('bytes', ['1gb', '999mb', '1.5kb', '12b', '2tb'])).toEqual(['12b', '1.5kb', '999mb', '1gb', '2tb']);
    expect(run('bytes', ['1gb', '999mb', '512kib'], 'desc')).toEqual(['1gb', '999mb', '512kib']);
  });

  it('sorts durations by milliseconds', () => {
    expect(run('duration', ['2s', '500ms', '1m', '1h', '-1', '3micros'])).toEqual(['-1', '3micros', '500ms', '2s', '1m', '1h']);
  });

  it('sorts percents and dates by value', () => {
    expect(run('percent', ['9.5%', '10%', '100%', '2%'])).toEqual(['2%', '9.5%', '10%', '100%']);
    expect(run('date', ['2026-12-01T10:00:00Z', '2026-02-01T10:00:00Z', 1_700_000_000_000])).toEqual([1_700_000_000_000, '2026-02-01T10:00:00Z', '2026-12-01T10:00:00Z']);
  });

  it('compares versions part by part', () => {
    expect(compareVersions('8.9.0', '8.13.0')).toBeLessThan(0);
    expect(compareVersions('9.0', '8.19.4')).toBeGreaterThan(0);
    expect(compareVersions('8.1', '8.1.0')).toBe(0);
    expect(run('version', ['8.13.4', '8.9.0', '9.0.0', '8.9.10', '8.9.2'])).toEqual(['8.9.0', '8.9.2', '8.9.10', '8.13.4', '9.0.0']);
  });

  it('puts nulls, dashes and text that is no number last in both directions', () => {
    expect(run('bytes', ['2gb', null, '-', '1gb', 'n/a'])).toEqual(['1gb', '2gb', null, '-', 'n/a']);
    expect(run('bytes', ['2gb', null, '-', '1gb'], 'desc')).toEqual(['2gb', '1gb', null, '-']);
    expect(run('number', [3, null, 1], 'desc')).toEqual([3, 1, null]);
  });

  it('breaks ties by the name given', () => {
    const r = [{ v: '1gb', n: 'b' }, { v: '1000mb', n: 'c' }, { v: '1gb', n: 'a' }];
    expect(sortRows(r, { sort: 'c', dir: 'desc' }, (x) => x.v, (x) => x.n, { c: 'bytes' }).map((x) => x.n)).toEqual(['a', 'b', 'c']);
  });

  it('reads display numbers with units', () => {
    expect(displayNumber('1.2gb')).toBe(1.2e9);
    expect(displayNumber('12 GiB')).toBe(12 * 1024 ** 3);
    expect(displayNumber('abc')).toBeNull();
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
