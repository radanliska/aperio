import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { GridResponse } from '../api-types/GridResponse';
import { levelFor, visibleRange, type GridFilter } from './grid';

const calls: Array<{ url: string; params: Record<string, unknown> | undefined }> = [];

vi.mock('./api', () => ({
  api: {
    get: vi.fn(async (url: string, params?: Record<string, unknown>) => {
      calls.push({ url, params });
      if (url.endsWith('/rates/indices')) return { ready: true };
      const rate = params?.['metric'] === 'rate';
      const resp: GridResponse = {
        version: 1,
        taken_at: 1,
        total: 3,
        matched: 3,
        bucket: 1,
        offset: 0,
        cols: { offset: 0, total: 2, node_bucket: 1, names: ['n1', null] },
        mode: 'slice',
        rows: [
          { name: 'a', health: 'green', status: 'open' },
          { name: 'b', health: 'green', status: 'open' },
          { name: 'c', health: 'green', status: 'open' },
        ],
        cells: [0, 0, 8, 1, 0, 8],
        ...(rate ? { metric: 'rate', rate_ready: true, values: [1, 20] } : {}),
      } as GridResponse;
      return resp;
    }),
  },
}));

const { GridStore } = await import('./gridStore.svelte');

const filter: GridFilter = { sort: 'name', dir: 'asc', q: '', health: [], status: [] };
const settle = () => new Promise((r) => setTimeout(r, 30));
const gridCalls = () => calls.filter((c) => c.url.endsWith('/grid'));
const feeds = () => calls.filter((c) => c.url.endsWith('/rates/indices'));

async function opened(f: GridFilter) {
  const store = new GridStore('/api/c/x', f, () => {});
  await settle();
  const level = levelFor(1, { matched: 3, cols: 2, viewW: 400, viewH: 200 });
  store.setView(level, visibleRange(level, 0, 0, 400, 200));
  await settle();
  return { store, level };
}

describe('GridStore color layers', () => {
  beforeEach(() => {
    calls.length = 0;
  });

  it('the default layer never feeds the rate sample and refetches nothing on refresh at the same version', async () => {
    const { store } = await opened(filter);
    expect(feeds()).toHaveLength(0);
    const before = gridCalls().length;
    store.refresh();
    await settle();
    // only the probe: the held chunk is still of the current version
    expect(gridCalls().length).toBe(before + 1);
    expect(store.rateReady).toBeNull();
    store.destroy();
  });

  it('the rate layer feeds the counters before every probe and refetches the visible chunks in place', async () => {
    const { store, level } = await opened({ ...filter, metric: 'rate' });
    expect(feeds()).toHaveLength(1);
    // the feed comes before the first grid request and asks for one row only
    expect(calls[0]!.url.endsWith('/rates/indices')).toBe(true);
    expect(calls[0]!.params).toMatchObject({ limit: 1 });
    expect(store.rateReady).toBe(true);
    expect(store.complete).toBe(true);
    const chunkBefore = store.drawables(level)[0]!;
    expect(chunkBefore.steps).not.toBeNull();
    const before = gridCalls().length;
    store.refresh();
    await settle();
    expect(feeds()).toHaveLength(2);
    // a probe and the refetched visible chunk, although the snapshot version did not change
    expect(gridCalls().length).toBe(before + 2);
    expect(store.complete).toBe(true);
    expect(store.drawables(level)[0]).not.toBe(chunkBefore);
    store.destroy();
  });

  it('changing the layer drops the held chunks', async () => {
    const { store, level } = await opened(filter);
    expect(store.drawables(level)).toHaveLength(1);
    store.setFilter({ ...filter, metric: 'size' });
    expect(store.drawables(level)).toHaveLength(0);
    store.destroy();
  });
});
