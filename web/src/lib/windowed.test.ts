import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { WindowedList, type WindowResult } from './windowed.svelte';

interface Q {
  q: string;
}

interface Call {
  query: Q;
  offset: number;
  limit: number;
  signal: AbortSignal;
  resolve: (w: WindowResult<string>) => void;
  reject: (e: unknown) => void;
}

/** A fetchPage whose calls stay pending until the test resolves them. */
function harness(opts: { pageSize?: number; maxRows?: number; matched?: number } = {}) {
  const calls: Call[] = [];
  const matched = opts.matched ?? 1000;
  const list = new WindowedList<string, Q>({
    query: { q: '' },
    pageSize: opts.pageSize ?? 10,
    maxRows: opts.maxRows ?? 30,
    fetchPage: (query, offset, limit, signal) =>
      new Promise<WindowResult<string>>((resolve, reject) => {
        calls.push({ query, offset, limit, signal, resolve, reject });
        signal.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
      }),
  });
  const window = (offset: number, limit: number, version: number, m = matched): WindowResult<string> => ({
    version,
    total: m,
    matched: m,
    offset,
    rows: Array.from({ length: Math.max(0, Math.min(limit, m - offset)) }, (_, i) => `r${offset + i}@v${version}`),
  });
  const answer = async (call: Call, version: number, m = matched) => {
    call.resolve(window(call.offset, call.limit, version, m));
    await flush();
  };
  return { list, calls, answer };
}

const flush = () => new Promise<void>((r) => setTimeout(r, 0));

describe('WindowedList', () => {
  it('loads pages covering the range and exposes rows', async () => {
    const { list, calls, answer } = harness();
    list.ensureRange(0, 14);
    expect(calls.map((c) => c.offset)).toEqual([0, 10]);
    await answer(calls[0]!, 1);
    await answer(calls[1]!, 1);
    expect(list.count).toBe(1000);
    expect(list.version).toBe(1);
    expect(list.getRow(0)).toBe('r0@v1');
    expect(list.getRow(14)).toBe('r14@v1');
    expect(list.getRow(25)).toBeUndefined();
  });

  it('de-duplicates in-flight page fetches', async () => {
    const { list, calls, answer } = harness();
    list.ensureRange(0, 5);
    list.ensureRange(2, 8);
    list.ensureRange(0, 9);
    expect(calls).toHaveLength(1);
    expect(list.pending).toBe(1);
    await answer(calls[0]!, 1);
    expect(list.pending).toBe(0);
    list.ensureRange(0, 9); // held now: no new fetch
    expect(calls).toHaveLength(1);
  });

  it('drops everything when the version differs, higher or lower', async () => {
    for (const next of [6, 2]) {
      const { list, calls, answer } = harness();
      list.ensureRange(0, 29);
      for (const c of calls.splice(0)) await answer(c, 4);
      expect(list.heldPages).toEqual([0, 1, 2]);
      list.ensureRange(0, 9);
      list.refresh();
      expect(calls).toHaveLength(1);
      await answer(calls[0]!, next);
      expect(list.version).toBe(next);
      expect(list.heldPages).toEqual([0]);
      expect(list.getRow(0)).toBe(`r0@v${next}`);
      expect(list.getRow(15)).toBeUndefined();
    }
  });

  it('keeps old rows visible while refreshing and refetches only visible pages', async () => {
    const { list, calls, answer } = harness();
    list.ensureRange(0, 29);
    for (const c of calls.splice(0)) await answer(c, 1);
    list.ensureRange(10, 19);
    list.refresh();
    expect(calls.map((c) => c.offset)).toEqual([10]);
    expect(list.getRow(10)).toBe('r10@v1');
    await answer(calls[0]!, 1);
    expect(list.getRow(10)).toBe('r10@v1');
  });

  it('evicts least recently used pages above the cap but never visible ones', async () => {
    const { list, calls, answer } = harness({ maxRows: 30 });
    for (const start of [0, 10, 20, 30]) {
      list.ensureRange(start, start + 9);
      await answer(calls[calls.length - 1]!, 1);
    }
    expect(list.heldRows).toBeLessThanOrEqual(30);
    expect(list.heldPages).toEqual([1, 2, 3]); // page 0 was the least recently used
    list.getRow(10); // touch page 1, so page 2 is now the oldest
    list.ensureRange(40, 49);
    await answer(calls[calls.length - 1]!, 1);
    expect(list.heldPages).toEqual([1, 3, 4]);
    list.ensureRange(0, 9);
    await answer(calls[calls.length - 1]!, 1);
    expect(list.heldPages).toContain(0);
    expect(list.heldRows).toBeLessThanOrEqual(30);
  });

  it('aborts in-flight fetches and resets on a query change', async () => {
    const { list, calls, answer } = harness();
    list.ensureRange(0, 19);
    const [a, b] = calls.splice(0);
    list.setQuery({ q: 'x' });
    expect(a!.signal.aborted).toBe(true);
    expect(b!.signal.aborted).toBe(true);
    expect(list.resetCount).toBe(1);
    expect(list.matched).toBeNull();
    expect(calls).toHaveLength(1); // page 0 of the new query
    expect(calls[0]!.query).toEqual({ q: 'x' });
    await answer(calls[0]!, 1, 7);
    expect(list.count).toBe(7);
    expect(list.error).toBeNull();
  });

  it('ignores late answers of a superseded query', async () => {
    const { list, calls, answer } = harness();
    list.ensureRange(0, 9);
    const stale = calls.splice(0)[0]!;
    list.setQuery({ q: 'x' });
    // A well-behaved fetch rejects on abort, but even a late resolve must not land.
    stale.resolve({ version: 9, total: 5, matched: 5, offset: 0, rows: ['stale'] });
    await flush();
    expect(list.version).toBeNull();
    await answer(calls[0]!, 2, 3);
    expect(list.getRow(0)).toBe('r0@v2');
  });

  describe('debounce', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('applies only the last text query after the delay', () => {
      const { list, calls } = harness();
      list.setQuery({ q: 'a' }, 250);
      vi.advanceTimersByTime(100);
      list.setQuery({ q: 'ab' }, 250);
      vi.advanceTimersByTime(249);
      expect(calls).toHaveLength(0);
      expect(list.resetCount).toBe(0);
      vi.advanceTimersByTime(1);
      expect(calls).toHaveLength(1);
      expect(calls[0]!.query).toEqual({ q: 'ab' });
      expect(list.resetCount).toBe(1);
    });

    it('an immediate change cancels a pending debounced one', () => {
      const { list, calls } = harness();
      list.setQuery({ q: 'a' }, 250);
      list.setQuery({ q: 'b' });
      vi.advanceTimersByTime(500);
      expect(calls).toHaveLength(1);
      expect(calls[0]!.query).toEqual({ q: 'b' });
    });
  });

  it('records errors, does not retry on its own, and recovers with retry()', async () => {
    const { list, calls, answer } = harness();
    list.ensureRange(0, 9);
    calls[0]!.reject(new Error('boom'));
    await flush();
    expect(list.error).toBeInstanceOf(Error);
    list.ensureRange(0, 9);
    expect(calls).toHaveLength(1);
    list.retry();
    expect(list.error).toBeNull();
    expect(calls).toHaveLength(2);
    await answer(calls[1]!, 1);
    expect(list.getRow(0)).toBe('r0@v1');
  });

  it('loadRange returns rows across pages and pins them against eviction', async () => {
    const { list, calls, answer } = harness({ maxRows: 30 });
    list.ensureRange(0, 9);
    await answer(calls[0]!, 1);
    const p = list.loadRange(5, 24);
    await flush();
    for (const c of calls.slice(1)) await answer(c, 1);
    const rows = await p;
    expect(rows).toHaveLength(20);
    expect(rows[0]).toBe('r5@v1');
    expect(rows[19]).toBe('r24@v1');
  });

  it('drops pages beyond the end when the list shrinks', async () => {
    const { list, calls, answer } = harness();
    list.ensureRange(0, 29);
    for (const c of calls.splice(0)) await answer(c, 1, 1000);
    list.ensureRange(0, 9);
    list.refresh();
    await answer(calls[0]!, 1, 12);
    expect(list.count).toBe(12);
    expect(list.heldPages).toEqual([0, 1]);
  });

  it('destroy aborts everything', () => {
    const { list, calls } = harness();
    list.ensureRange(0, 19);
    list.destroy();
    expect(calls.every((c) => c.signal.aborted)).toBe(true);
    list.ensureRange(0, 100);
    expect(calls).toHaveLength(2);
  });
});
