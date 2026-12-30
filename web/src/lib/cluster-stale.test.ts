/**
 * Stale-while-revalidate in the cluster context: an answer marked `refreshing` shows the age and is
 * followed by a catch-up request that swaps in the new data; `unreachable` shows the warning, keeps
 * the data, and does not hammer the server; a fresh answer clears the notice.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ClusterContext } from './cluster.svelte';
import type { EventSourceLike } from './eventstream';
import { staleNotice } from './staleness';
import { json, stubApi } from './testkit';

class FakeES implements EventSourceLike {
  readyState = 0;
  constructor(readonly url: string) {}
  addEventListener(): void {}
  close(): void {
    this.readyState = 2;
  }
}

const summary = (version: number) => ({ version, taken_at: 1, cluster_name: 'c' });
const withState = (version: number, state: string, age: number) =>
  json(summary(version), 200, { 'x-aperio-data-state': state, 'x-aperio-data-age': String(age) });

async function started() {
  const ctx = new ClusterContext('c1', {
    stream: { createSource: (u) => new FakeES(u), probe: () => Promise.resolve({ status: 500 }), random: () => 1 },
  });
  ctx.refreshMs = 0; // no timer: only the catch-up may cause further requests
  const stop = ctx.start();
  await vi.advanceTimersByTimeAsync(0);
  return { ctx, stop };
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('document', { hidden: false, baseURI: 'http://localhost/', addEventListener: vi.fn(), removeEventListener: vi.fn() });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('data state of the answers', () => {
  it('a refreshing answer shows the age and a catch-up request brings the fresh data', async () => {
    let calls = 0;
    const { calls: log } = stubApi((c) => {
      if (!c.path.endsWith('/summary')) return undefined;
      calls++;
      return calls === 1 ? withState(5, 'refreshing', 12) : withState(6, 'fresh', 0);
    });
    const { ctx, stop } = await started();
    expect(ctx.summary?.version).toBe(5);
    expect(ctx.freshness).toEqual({ state: 'refreshing', ageSecs: 12 });
    expect(staleNotice(ctx.freshness)?.label).toBe('Refreshing, data from 12 s ago');

    // The screen keeps its data; shortly after, the catch-up asks again and the new data lands.
    await vi.advanceTimersByTimeAsync(900);
    expect(log.filter((c) => c.path.endsWith('/summary'))).toHaveLength(2);
    expect(ctx.summary?.version).toBe(6);
    expect(ctx.freshness.state).toBe('fresh');
    expect(staleNotice(ctx.freshness)).toBeNull();

    // Nothing more is asked for.
    await vi.advanceTimersByTimeAsync(60_000);
    expect(log.filter((c) => c.path.endsWith('/summary'))).toHaveLength(2);
    stop();
  });

  it('keeps asking with growing waits while the server is still refreshing, then stops', async () => {
    const { calls: log } = stubApi((c) => (c.path.endsWith('/summary') ? withState(5, 'refreshing', 3) : undefined));
    const { ctx, stop } = await started();
    await vi.advanceTimersByTimeAsync(120_000);
    const n = log.filter((c) => c.path.endsWith('/summary')).length;
    expect(n).toBeGreaterThan(2);
    expect(n).toBeLessThanOrEqual(8); // bounded: the normal timer and the stream take over
    expect(ctx.summary?.version).toBe(5); // the data on screen was never dropped
    stop();
  });

  it('an unreachable cluster shows the warning with the age and is not hammered', async () => {
    const { calls: log } = stubApi((c) => (c.path.endsWith('/summary') ? withState(5, 'unreachable', 190) : undefined));
    const { ctx, stop } = await started();
    expect(ctx.freshness).toEqual({ state: 'unreachable', ageSecs: 190 });
    expect(staleNotice(ctx.freshness)).toMatchObject({ level: 'warn', label: 'Cluster unreachable, data is 3 min old' });
    await vi.advanceTimersByTimeAsync(60_000);
    expect(log.filter((c) => c.path.endsWith('/summary'))).toHaveLength(1);
    expect(ctx.summary?.version).toBe(5);
    stop();
  });

  it('answers of another cluster, and answers without the header, do not change the state', async () => {
    stubApi((c) => (c.path.endsWith('/summary') ? json(summary(5)) : undefined));
    const { ctx, stop } = await started();
    expect(ctx.freshness.state).toBe('fresh');
    // An answer of another cluster that says "unreachable" is not this cluster's business.
    const other = (await import('./api')).request;
    stubApi(() => withState(1, 'unreachable', 99));
    await other('api/c/other/summary', { base: 'http://localhost/' });
    expect(ctx.freshness.state).toBe('fresh');
    stop();
  });
});
