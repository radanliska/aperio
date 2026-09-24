import { describe, expect, it } from 'vitest';
import type { OverviewResponse } from '../api-types/OverviewResponse';
import { OverviewStore, type OverviewFetch } from './overviewStore.svelte';
import type { IndexQuery } from './windows';

const QUERY: IndexQuery = { sort: 'name', dir: 'asc', q: '', health: [], status: [], shardState: [] };

/** A fake server with `total` indices named i0000...; answers like `GET overview`. */
function fakeServer(total: () => number) {
  const calls: Array<{ offset: number; limit: number; q: string }> = [];
  const fetcher: OverviewFetch = async (query, offset, limit) => {
    calls.push({ offset, limit, q: query.q });
    const n = total();
    const names = Array.from({ length: Math.max(0, Math.min(limit, n - offset)) }, (_, i) => `i${String(offset + i).padStart(4, '0')}`);
    const r: OverviewResponse = {
      version: calls.length,
      taken_at: 0,
      total: n,
      matched: n,
      offset,
      hidden_node_shards: 0,
      nodes: [{ name: 'n1', ip: '10.0.0.1', roles: 'dim', master: true, heap_pct: 1, cpu_pct: 1, disk_pct: 1 }],
      indices: names.map((name) => ({ name, health: 'green', status: 'open', docs: 1, store_bytes: 1, pri: 1, rep: 0, closed: false })),
      shards: names.map((_, i) => [i, 0, true, 0, 0, 1, 1, null] as OverviewResponse['shards'][number]),
    };
    return r;
  };
  return { calls, fetcher };
}

const settle = () => new Promise((r) => setTimeout(r, 0));

describe('OverviewStore', () => {
  it('loads a page and decodes it', async () => {
    const s = fakeServer(() => 100);
    const store = new OverviewStore(s.fetcher, QUERY, 0, 20);
    store.refresh();
    await settle();
    expect(store.model?.indices).toHaveLength(20);
    expect(store.model?.shardCount).toBe(20);
    expect(store.loading).toBe(false);
    expect(store.stats.loads).toBe(1);
  });

  it('pages with goto and resets to the first page on a new query', async () => {
    const s = fakeServer(() => 100);
    const store = new OverviewStore(s.fetcher, QUERY, 0, 20);
    store.goto(40);
    await settle();
    expect(store.model?.offset).toBe(40);
    expect(store.model?.indices[0]?.name).toBe('i0040');
    store.setQuery({ ...QUERY, q: 'x' });
    await settle();
    expect(store.offset).toBe(0);
    expect(s.calls.at(-1)).toEqual({ offset: 0, limit: 20, q: 'x' });
  });

  it('keeps the first index on the page when the page size changes', async () => {
    const s = fakeServer(() => 100);
    const store = new OverviewStore(s.fetcher, QUERY, 0, 20);
    store.goto(60);
    await settle();
    store.setSize(25);
    await settle();
    expect(s.calls.at(-1)).toEqual({ offset: 50, limit: 25, q: '' });
    expect(store.model?.offset).toBe(50);
    store.setSize(25); // same size: no request
    const n = s.calls.length;
    await settle();
    expect(s.calls.length).toBe(n);
  });

  it('refreshes the same page in place and keeps showing it meanwhile', async () => {
    const s = fakeServer(() => 100);
    const store = new OverviewStore(s.fetcher, QUERY, 0, 20);
    store.goto(20);
    await settle();
    const before = store.model;
    store.refresh();
    expect(store.model).toBe(before); // not cleared while the request is in flight
    expect(store.loading).toBe(true);
    await settle();
    expect(store.model).not.toBe(before);
    expect(store.model?.offset).toBe(20);
  });

  it('clamps to the last page when the page it showed no longer exists', async () => {
    let total = 100;
    const s = fakeServer(() => total);
    const store = new OverviewStore(s.fetcher, QUERY, 0, 20);
    store.goto(80);
    await settle();
    expect(store.model?.offset).toBe(80);
    total = 45; // indices were deleted
    store.refresh();
    await settle();
    expect(store.model?.offset).toBe(40);
    expect(store.model?.indices).toHaveLength(5);
    expect(store.offset).toBe(40);
  });

  it('shows an empty page, not an error, when nothing matches', async () => {
    const s = fakeServer(() => 0);
    const store = new OverviewStore(s.fetcher, QUERY, 0, 20);
    store.goto(20);
    await settle();
    expect(store.model?.indices).toHaveLength(0);
    expect(store.model?.matched).toBe(0);
    expect(store.error).toBeNull();
  });

  it('keeps the old page and reports the error when a load fails', async () => {
    const s = fakeServer(() => 100);
    let fail = false;
    const store = new OverviewStore(
      async (q, o, l, sig) => {
        if (fail) throw new Error('boom');
        return s.fetcher(q, o, l, sig);
      },
      QUERY,
      0,
      20,
    );
    store.refresh();
    await settle();
    fail = true;
    store.refresh();
    await settle();
    expect(store.model?.indices).toHaveLength(20);
    expect(store.error).toBeInstanceOf(Error);
    fail = false;
    store.refresh();
    await settle();
    expect(store.error).toBeNull();
  });

  it('ignores the answer of a request that was superseded', async () => {
    const resolvers: Array<() => void> = [];
    const s = fakeServer(() => 100);
    const store = new OverviewStore(
      (q, o, l, sig) =>
        new Promise((resolve, reject) => {
          sig.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
          resolvers.push(() => void s.fetcher(q, o, l, sig).then(resolve));
        }),
      QUERY,
      0,
      20,
    );
    store.goto(20);
    store.goto(40);
    resolvers.forEach((r) => r());
    await settle();
    expect(store.model?.offset).toBe(40);
  });
});
