import { beforeEach, describe, expect, it } from 'vitest';
import type { CatColumn } from '../api-types/CatColumn';
import type { CatWindow } from '../api-types/CatWindow';
import {
  catColumnDefs,
  catEmptyText,
  catParams,
  catCellText,
  catCellTitle,
  columnWidths,
  isCatSizeColumn,
  CAT_ACTIVE_ONLY_DEFAULT,
  clearLegacyCatActiveOnly,
  loadLastCatApi,
  nextCatSort,
  pickCatApi,
  saveLastCatApi,
  sameColumns,
} from './cat';
import { CatSource } from './cat.svelte';
import { storage } from './storage';

const cols: CatColumn[] = [
  { name: 'index', numeric: false },
  { name: 'docs', numeric: true },
];

describe('sort and params', () => {
  it('starts numeric columns descending and text ascending, then toggles', () => {
    expect(nextCatSort({ sort: '', dir: 'asc' }, cols[0]!)).toEqual({ sort: 'index', dir: 'asc' });
    expect(nextCatSort({ sort: 'index', dir: 'asc' }, cols[1]!)).toEqual({ sort: 'docs', dir: 'desc' });
    expect(nextCatSort({ sort: 'docs', dir: 'desc' }, cols[1]!)).toEqual({ sort: 'docs', dir: 'asc' });
    expect(nextCatSort({ sort: 'docs', dir: 'asc' }, cols[1]!)).toEqual({ sort: 'docs', dir: 'desc' });
  });
  it('leaves empty sort and filter out of the query', () => {
    expect(catParams({ api: 'shards', sort: '', dir: 'desc', q: '  ', activeOnly: false }, 400, 200)).toEqual({
      offset: 400,
      limit: 200,
      sort: undefined,
      dir: undefined,
      q: undefined,
    });
    expect(catParams({ api: 'shards', sort: 'store', dir: 'desc', q: ' logs ', activeOnly: false }, 0, 200)).toMatchObject({
      sort: 'store',
      dir: 'desc',
      q: 'logs',
    });
  });
});

describe('columns', () => {
  it('right-aligns numeric columns, sizes by content, and gives the last column the leftover space', () => {
    const widths = columnWidths(cols, [['logs-a-very-long-index-name-2026.10.29', '5'], ['x', '123456789012']]);
    expect(widths[0]!).toBeGreaterThan(widths[1]!);
    const defs = catColumnDefs(cols, widths);
    expect(defs.map((d) => [d.key, d.label, d.sort, d.align])).toEqual([
      ['0', 'index', 'index', undefined],
      ['1', 'docs', 'docs', 'right'],
    ]);
    expect(defs[0]!.width).toMatch(/^\d+px$/);
    expect(defs[1]!.width).toMatch(/^minmax\(\d+px, 1fr\)$/);
  });
  it('clamps widths', () => {
    const [a, b] = columnWidths(cols, [['x'.repeat(2000), '']]);
    expect(a).toBe(420);
    expect(b).toBeGreaterThanOrEqual(64);
  });
  it('compares column lists', () => {
    expect(sameColumns(cols, [...cols])).toBe(true);
    expect(sameColumns(cols, [cols[0]!, { name: 'docs', numeric: false }])).toBe(false);
  });
});

describe('remembered API', () => {
  beforeEach(() => storage.remove('ap.catApi'));
  it('picks the remembered one when offered, else indices, else the first', () => {
    const apis = ['aliases', 'indices', 'shards'];
    expect(pickCatApi(apis, 'shards')).toBe('shards');
    expect(pickCatApi(apis, 'gone')).toBe('indices');
    expect(pickCatApi(['health', 'nodes'], null)).toBe('health');
    expect(pickCatApi([], null)).toBeNull();
  });
  it('round-trips through storage', () => {
    expect(loadLastCatApi()).toBeNull();
    saveLastCatApi('recovery');
    expect(loadLastCatApi()).toBe('recovery');
  });
});

describe('CatSource paging', () => {
  const flush = () => new Promise<void>((r) => setTimeout(r, 0));
  const TOTAL = 1234;

  function fakeGet() {
    const calls: Array<{ path: string; query: Record<string, unknown> }> = [];
    const get = (async (path: string, query?: Record<string, unknown>) => {
      calls.push({ path, query: query ?? {} });
      const api = decodeURIComponent(path.split('/cat/')[1]!);
      const offset = Number(query?.['offset'] ?? 0);
      const limit = Number(query?.['limit'] ?? 200);
      const columns: CatColumn[] =
        api === 'health'
          ? [{ name: 'status', numeric: false }]
          : [
              { name: 'index', numeric: false },
              { name: 'docs', numeric: true },
            ];
      const matched = api === 'health' ? 1 : TOTAL;
      const rows = Array.from({ length: Math.max(0, Math.min(limit, matched - offset)) }, (_, i) =>
        api === 'health' ? ['green'] : [`idx-${offset + i}`, String((offset + i) * 7)],
      );
      const w: CatWindow = {
        api,
        version: 5,
        taken_at: 1000,
        columns,
        total: matched,
        matched,
        offset,
        truncated: api === 'recovery',
        rows,
      };
      return w;
    }) as unknown as ConstructorParameters<typeof CatSource>[2];
    return { calls, get };
  }

  it('pages with offset/limit, records columns and widths from the answers', async () => {
    const { calls, get } = fakeGet();
    const src = new CatSource('api/c/x', { api: 'shards', sort: '', dir: 'asc', q: '', activeOnly: false }, get);
    src.list.ensureRange(0, 5);
    await flush();
    expect(calls[0]).toMatchObject({ path: 'api/c/x/cat/shards', query: { offset: 0, limit: 200 } });
    expect(src.columns.map((c) => c.name)).toEqual(['index', 'docs']);
    expect(src.widths.length).toBe(2);
    expect(src.list.matched).toBe(TOTAL);
    expect(src.list.getRow(3)).toEqual(['idx-3', '21']);

    src.list.ensureRange(1100, 1110);
    await flush();
    expect(calls.at(-1)!.query['offset']).toBe(1000);
    expect(src.list.getRow(1105)).toEqual(['idx-1105', String(1105 * 7)]);
    src.destroy();
  });

  it('passes sort, direction and filter, and restarts at the top', async () => {
    const { calls, get } = fakeGet();
    const src = new CatSource('api/c/x', { api: 'shards', sort: '', dir: 'asc', q: '', activeOnly: false }, get);
    src.list.ensureRange(0, 5);
    await flush();
    src.setQuery({ api: 'shards', sort: 'docs', dir: 'desc', q: 'logs', activeOnly: false });
    await flush();
    expect(calls.at(-1)).toMatchObject({ query: { offset: 0, sort: 'docs', dir: 'desc', q: 'logs' } });
    expect(src.list.resetCount).toBeGreaterThan(0);
    src.destroy();
  });

  it('switching the API clears the columns at once and takes the new ones from the first answer', async () => {
    const { get } = fakeGet();
    const src = new CatSource('api/c/x', { api: 'shards', sort: '', dir: 'asc', q: '', activeOnly: false }, get);
    src.list.ensureRange(0, 0);
    await flush();
    expect(src.columns.length).toBe(2);
    src.setQuery({ api: 'health', sort: '', dir: 'asc', q: '', activeOnly: false });
    expect(src.columns).toEqual([]);
    await flush();
    expect(src.columns.map((c) => c.name)).toEqual(['status']);
    expect(src.list.matched).toBe(1);
    src.destroy();
  });

  it('surfaces the truncated flag', async () => {
    const { get } = fakeGet();
    const src = new CatSource('api/c/x', { api: 'recovery', sort: '', dir: 'asc', q: '', activeOnly: false }, get);
    src.list.ensureRange(0, 0);
    await flush();
    expect(src.truncated).toBe(true);
    src.setQuery({ api: 'shards', sort: '', dir: 'asc', q: '', activeOnly: false });
    expect(src.truncated).toBe(false);
    src.destroy();
  });
});

describe('active_only for recovery', () => {
  const base = { sort: '', dir: 'asc', q: '' } as const;
  it('is sent only for recovery with the box ticked', () => {
    expect(catParams({ ...base, api: 'recovery', activeOnly: true }, 0, 200)['active_only']).toBe(true);
    expect(catParams({ ...base, api: 'recovery', activeOnly: false }, 0, 200)['active_only']).toBeUndefined();
    // The server answers 400 for any other API, so a remembered box must never leak into them.
    expect(catParams({ ...base, api: 'shards', activeOnly: true }, 0, 200)['active_only']).toBeUndefined();
  });
  it('is on by default and nothing is remembered; the old stored key is removed', () => {
    expect(CAT_ACTIVE_ONLY_DEFAULT).toBe(true);
    storage.set('ap.catActiveOnly', '1');
    clearLegacyCatActiveOnly();
    expect(storage.get('ap.catActiveOnly')).toBeNull();
    clearLegacyCatActiveOnly();
  });
  it('explains an empty table', () => {
    expect(catEmptyText({ ...base, api: 'recovery', activeOnly: true })).toBe('No active recoveries.');
    expect(catEmptyText({ ...base, api: 'recovery', activeOnly: false })).toBe('_cat/recovery returned no rows.');
    expect(catEmptyText({ ...base, api: 'recovery', activeOnly: true, q: 'x' })).toBe('No rows match the filter.');
    expect(catEmptyText({ ...base, api: 'shards', activeOnly: true })).toBe('_cat/shards returned no rows.');
  });
  it('a toggle refetches from the first page with the parameter, and an empty answer has no columns', async () => {
    const calls: Array<Record<string, unknown>> = [];
    const get = (async (path: string, query?: Record<string, unknown>) => {
      calls.push({ path, ...query });
      const active = query?.['active_only'] === true;
      const w: CatWindow = {
        api: 'recovery',
        version: 1,
        taken_at: 1,
        columns: active ? [] : cols,
        total: active ? 0 : 3,
        matched: active ? 0 : 3,
        offset: 0,
        truncated: false,
        rows: active ? [] : [['a', '1'], ['b', '2'], ['c', '3']],
      };
      return w;
    }) as unknown as ConstructorParameters<typeof CatSource>[2];
    const src = new CatSource('api/c/x', { api: 'recovery', sort: '', dir: 'asc', q: '', activeOnly: false }, get);
    src.list.ensureRange(0, 0);
    await new Promise<void>((r) => setTimeout(r, 0));
    expect(src.columns.length).toBe(2);
    src.setQuery({ api: 'recovery', sort: '', dir: 'asc', q: '', activeOnly: true });
    await new Promise<void>((r) => setTimeout(r, 0));
    expect(calls.at(-1)).toMatchObject({ path: 'api/c/x/cat/recovery', offset: 0, active_only: true });
    expect(src.list.matched).toBe(0);
    expect(src.columns).toEqual([]);
    src.setQuery({ api: 'recovery', sort: '', dir: 'asc', q: '', activeOnly: false });
    await new Promise<void>((r) => setTimeout(r, 0));
    expect(calls.at(-1)!['active_only']).toBeUndefined();
    expect(src.columns.length).toBe(2);
    src.destroy();
  });
});

describe('size columns', () => {
  it('knows the byte columns of each API', () => {
    expect(isCatSizeColumn('fielddata', 'size')).toBe(true);
    expect(isCatSizeColumn('shards', 'store')).toBe(true);
    expect(isCatSizeColumn('shards', 'docs')).toBe(false);
    expect(isCatSizeColumn('indices', 'pri.store.size')).toBe(true);
    expect(isCatSizeColumn('indices', 'segments.memory')).toBe(true);
    expect(isCatSizeColumn('segments', 'size')).toBe(true);
    expect(isCatSizeColumn('segments', 'size.memory')).toBe(true);
    expect(isCatSizeColumn('allocation', 'disk.used')).toBe(true);
    expect(isCatSizeColumn('allocation', 'shards')).toBe(false);
    expect(isCatSizeColumn('nodes', 'heap.max')).toBe(true);
    expect(isCatSizeColumn('recovery', 'bytes_recovered')).toBe(true);
    expect(isCatSizeColumn('thread_pool', 'size')).toBe(false);
    expect(isCatSizeColumn('unknown', 'size')).toBe(false);
  });

  it('shows a unit and the exact bytes in the tooltip', () => {
    expect(catCellText('fielddata', 'size', '1572864')).toBe('1.50 MB');
    expect(catCellTitle('fielddata', 'size', '1572864')).toBe('1,572,864 B (1.50 MB)');
    expect(catCellText('shards', 'store', '0')).toBe('0 B');
  });

  it('leaves empty, missing, and other columns alone', () => {
    expect(catCellText('shards', 'store', '')).toBe('');
    expect(catCellText('shards', 'store', '-')).toBe('-');
    expect(catCellText('shards', 'docs', '1572864')).toBe('1572864');
    expect(catCellTitle('shards', 'docs', '1572864')).toBe('1572864');
  });

  it('sizes the column by the displayed text', () => {
    const [w] = columnWidths([{ name: 'size', numeric: true }], [['123456789012345']], 'fielddata');
    const [raw] = columnWidths([{ name: 'size', numeric: true }], [['123456789012345']], 'thread_pool');
    expect(w).toBeLessThan(raw!);
  });
});
