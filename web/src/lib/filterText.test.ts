import { beforeEach, describe, expect, it, vi } from 'vitest';
import { FILTER_COLUMNS, FILTER_RULES, filterHint, filterPlaceholder, type FilterPage } from './filterText';
import { copyNodeQuery, fetchNodeWindow, type NodeQuery } from './windows';

const calls: Array<{ url: string; params: Record<string, unknown> | undefined }> = [];

vi.mock('./api', () => ({
  api: {
    get: vi.fn(async (url: string, params?: Record<string, unknown>) => {
      calls.push({ url, params });
      return { rows: [], total: 0, matched: 0, offset: 0 };
    }),
  },
}));

const PAGES = Object.keys(FILTER_COLUMNS) as FilterPage[];

describe('filter field text', () => {
  it('has a placeholder and a hint for every page', () => {
    expect(PAGES.length).toBeGreaterThanOrEqual(17);
    for (const page of PAGES) {
      expect(filterPlaceholder(page)).toMatch(/^Filter by /);
      expect(filterPlaceholder(page)).toContain('any column');
      expect(filterHint(page)).toContain(FILTER_COLUMNS[page]);
      expect(filterHint(page)).toContain(FILTER_RULES);
    }
  });

  it('keeps the words the Indices and Nodes filter was found by', () => {
    expect(filterPlaceholder('indices')).toMatch(/Filter by name/);
    expect(filterPlaceholder('nodes')).toMatch(/Filter by name/);
  });

  it('names the real columns of the pages that show sampled figures', () => {
    expect(FILTER_COLUMNS.nodes).toContain('IP');
    expect(FILTER_COLUMNS.nodes).toContain('version');
    expect(FILTER_COLUMNS.nodes).toContain('disk full in');
    expect(FILTER_COLUMNS.indices).toContain('UUID');
    expect(FILTER_COLUMNS.indices).toContain('primary size');
    expect(FILTER_COLUMNS.dataStreams).toContain('retention');
    expect(FILTER_COLUMNS.snapshots).toContain('duration');
  });

  it('explains the pattern syntax and the shown forms', () => {
    expect(FILTER_RULES).toContain('*');
    expect(FILTER_RULES).toContain('1.5 GB');
    expect(FILTER_RULES).toContain('2026-03-01');
  });
});

describe('node window request', () => {
  beforeEach(() => {
    calls.length = 0;
  });

  const base = (): NodeQuery => ({ sort: 'name', dir: 'asc', q: '', role: [], roleMode: 'or' });
  const ask = async (q: NodeQuery) => {
    await fetchNodeWindow('/api/c')(q, 0, 50, new AbortController().signal);
    return calls[0]!.params!;
  };

  it('sends the sampled column groups only with a filter text', async () => {
    expect((await ask({ ...base(), with: 'rates,net' }))['with']).toBeUndefined();
    calls.length = 0;
    expect((await ask({ ...base(), q: '  ', with: 'rates' }))['with']).toBeUndefined();
    calls.length = 0;
    const p = await ask({ ...base(), q: '10.0', with: 'rates,net,fill' });
    expect(p['with']).toBe('rates,net,fill');
    expect(p['q']).toBe('10.0');
  });

  it('keeps `with` in a copy of the query', () => {
    expect(copyNodeQuery({ ...base(), q: 'a', with: 'fill' }).with).toBe('fill');
    expect(copyNodeQuery(base()).with).toBeUndefined();
  });
});
