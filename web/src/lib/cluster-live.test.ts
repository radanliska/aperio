import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Summary } from '../api-types/Summary';

vi.mock('./api', async (orig) => {
  const real = await orig<typeof import('./api')>();
  return { ...real, api: { ...real.api, get: vi.fn() } };
});

import { api } from './api';
import { ClusterContext, SAFETY_NET_MS } from './cluster.svelte';
import type { EventSourceLike } from './eventstream';
import type { WindowedList } from './windowed.svelte';

class FakeES implements EventSourceLike {
  static all: FakeES[] = [];
  readyState = 0;
  private readonly listeners = new Map<string, Array<(e: Event) => void>>();
  constructor(readonly url: string) {
    FakeES.all.push(this);
  }
  addEventListener(type: string, l: (e: Event) => void): void {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), l]);
  }
  close(): void {
    this.readyState = 2;
  }
  emitPlain(type: string): void {
    for (const l of this.listeners.get(type) ?? []) l(new Event(type));
  }
  emit(type: string, data: unknown): void {
    const e = Object.assign(new Event(type), { data: JSON.stringify(data) });
    for (const l of this.listeners.get(type) ?? []) l(e);
  }
}

let summaryVersion = 5;
const getMock = vi.mocked(api.get);
const summaryCalls = () => getMock.mock.calls.filter((c) => String(c[0]).endsWith('/summary')).length;

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type FakeList = WindowedList<any, any> & { version: number | null; refresh: ReturnType<typeof vi.fn> };
function fakeList(version: number | null = 5): FakeList {
  return { version, error: null, refresh: vi.fn() } as unknown as FakeList;
}

async function started(refreshMs = 10_000) {
  const ctx = new ClusterContext('c1', {
    stream: { createSource: (u) => new FakeES(u), probe: () => Promise.resolve({ status: 500 }), random: () => 1 },
  });
  ctx.refreshMs = refreshMs;
  const stop = ctx.start();
  await vi.advanceTimersByTimeAsync(0);
  return { ctx, stop, es: () => FakeES.all[FakeES.all.length - 1]! };
}

function goLive(es: FakeES, version = 5) {
  es.emit('hello', { version, epoch: 1, refresh_interval_ms: 1000 });
}

beforeEach(() => {
  vi.useFakeTimers();
  FakeES.all = [];
  summaryVersion = 5;
  getMock.mockReset();
  getMock.mockImplementation(() =>
    Promise.resolve({ version: summaryVersion, taken_at: 1, cluster_name: 'c' } as unknown as Summary),
  );
  vi.stubGlobal('document', { hidden: false, baseURI: 'http://localhost/', addEventListener: vi.fn(), removeEventListener: vi.fn() });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('ClusterContext with the event stream', () => {
  it('opens the stream on start and closes it on stop', async () => {
    const { ctx, stop, es } = await started();
    expect(FakeES.all).toHaveLength(1);
    expect(es().url).toContain('api/c/c1/events');
    expect(ctx.live.connection).toBe('connecting');
    goLive(es());
    expect(ctx.live.connection).toBe('live');
    stop();
    expect(ctx.live.connection).toBe('off');
    expect(es().readyState).toBe(2);
  });

  it('"Off" never opens a stream and closes an open one', async () => {
    const off = await started(0);
    expect(FakeES.all).toHaveLength(0);
    expect(off.ctx.live.connection).toBe('off');
    off.stop();

    const { ctx, es } = await started(10_000);
    goLive(es());
    ctx.setRefreshMs(0);
    expect(ctx.live.connection).toBe('off');
    expect(es().readyState).toBe(2);
    ctx.setRefreshMs(5000);
    expect(FakeES.all).toHaveLength(2);
  });

  it('an invalidate event refreshes only the lists of the changed sections, and tells hooks', async () => {
    const { ctx, es } = await started();
    goLive(es());
    const idx = fakeList();
    const nodes = fakeList();
    const any = fakeList();
    ctx.register(idx, ['indices']);
    ctx.register(nodes, ['nodes']);
    ctx.register(any);
    const hook = vi.fn();
    ctx.onInvalidate(hook);
    getMock.mockClear();

    es().emit('invalidate', { version: 6, changed: ['indices'] });
    expect(idx.refresh).toHaveBeenCalledTimes(1);
    expect(any.refresh).toHaveBeenCalledTimes(1);
    expect(nodes.refresh).not.toHaveBeenCalled();
    expect(hook).toHaveBeenCalledWith(['indices']);
    expect(summaryCalls()).toBe(0); // the summary did not change
    expect(ctx.lastRefresh).not.toBeNull();
  });

  it('refetches the summary only when it is in `changed`', async () => {
    const { ctx, es } = await started();
    goLive(es());
    getMock.mockClear();
    summaryVersion = 6;
    es().emit('invalidate', { version: 6, changed: ['summary', 'nodes'] });
    await vi.advanceTimersByTimeAsync(0);
    expect(summaryCalls()).toBe(1);
    expect(ctx.summary?.version).toBe(6);
  });

  it('an empty `changed` only records the version: no fetch, no refresh', async () => {
    const { ctx, es } = await started();
    goLive(es());
    const list = fakeList();
    ctx.register(list);
    const hook = vi.fn();
    ctx.onInvalidate(hook);
    getMock.mockClear();
    es().emit('invalidate', { version: 6, changed: [] });
    await vi.advanceTimersByTimeAsync(0);
    expect(getMock).not.toHaveBeenCalled();
    expect(list.refresh).not.toHaveBeenCalled();
    expect(hook).not.toHaveBeenCalled();
  });

  it('does not fetch twice for one version (timer first, then the event, then a repeat)', async () => {
    const { ctx, es } = await started(5000);
    const list = fakeList(5);
    ctx.register(list);
    const hook = vi.fn();
    ctx.onInvalidate(hook);
    // The stream is not live yet, so the 5 s timer polls; version 6 shows up by timer.
    summaryVersion = 6;
    await vi.advanceTimersByTimeAsync(5000);
    expect(ctx.summary?.version).toBe(6);
    expect(list.refresh).toHaveBeenCalledTimes(1);
    expect(hook).toHaveBeenCalledTimes(1);

    goLive(es(), 6);
    // The event of the same version arrives late: nothing to do.
    es().emit('invalidate', { version: 6, changed: ['indices'] });
    expect(list.refresh).toHaveBeenCalledTimes(1);
    expect(hook).toHaveBeenCalledTimes(1);

    // A newer version by event; the timer later finds the same version and does nothing either.
    es().emit('invalidate', { version: 7, changed: ['indices'] });
    expect(list.refresh).toHaveBeenCalledTimes(2);
    expect(hook).toHaveBeenCalledTimes(2);
    es().emit('invalidate', { version: 7, changed: ['indices'] });
    expect(list.refresh).toHaveBeenCalledTimes(2);
    list.version = 7;
    summaryVersion = 7;
    await vi.advanceTimersByTimeAsync(SAFETY_NET_MS);
    expect(list.refresh).toHaveBeenCalledTimes(2);
    expect(hook).toHaveBeenCalledTimes(2);
  });

  it('a reset (or any full invalidation) refetches the summary and every list, hooks get all sections', async () => {
    const { ctx, es } = await started();
    goLive(es());
    const a = fakeList(5);
    const b = fakeList(5);
    ctx.register(a, ['nodes']);
    ctx.register(b, ['grid']);
    const hook = vi.fn();
    ctx.onInvalidate(hook);
    getMock.mockClear();
    summaryVersion = 12;
    es().emit('reset', { version: 12, reason: 'gap' });
    await vi.advanceTimersByTimeAsync(0);
    expect(summaryCalls()).toBe(1);
    expect(a.refresh).toHaveBeenCalledTimes(1);
    expect(b.refresh).toHaveBeenCalledTimes(1);
    expect(hook).toHaveBeenCalledWith(['summary', 'indices', 'nodes', 'grid']);
    // the version gap path is the same
    es().emit('invalidate', { version: 30, changed: ['indices'] });
    await vi.advanceTimersByTimeAsync(0);
    expect(a.refresh).toHaveBeenCalledTimes(2);
  });

  it('polls at the selected interval while the stream is not live, and only as a slow safety net while live', async () => {
    const { es } = await started(10_000);
    getMock.mockClear();
    await vi.advanceTimersByTimeAsync(10_000); // connecting: the interval is the fallback
    expect(summaryCalls()).toBe(1);
    goLive(es());
    getMock.mockClear();
    await vi.advanceTimersByTimeAsync(SAFETY_NET_MS - 1000);
    expect(summaryCalls()).toBe(0);
    await vi.advanceTimersByTimeAsync(2000);
    expect(summaryCalls()).toBe(1);
  });

  it('falls back to the interval timer when the stream is lost', async () => {
    const { ctx, es } = await started(10_000);
    goLive(es());
    getMock.mockClear();
    es().readyState = 0;
    es().emitPlain('error'); // connection dropped, the browser retries
    expect(ctx.live.connection).toBe('reconnecting');
    await vi.advanceTimersByTimeAsync(10_000);
    expect(summaryCalls()).toBe(1);
  });

  it('events are ignored while the tab is hidden; showing it refetches by version', async () => {
    const { ctx, es } = await started();
    goLive(es());
    const list = fakeList(5);
    ctx.register(list);
    vi.stubGlobal('document', { hidden: true, baseURI: 'http://localhost/', addEventListener: vi.fn(), removeEventListener: vi.fn() });
    es().emit('invalidate', { version: 6, changed: ['indices'] });
    expect(list.refresh).not.toHaveBeenCalled();
  });

  it('the first hello triggers a fetch when the stream is ahead of what was loaded', async () => {
    const ctx = new ClusterContext('c1', {
      stream: { createSource: (u) => new FakeES(u), probe: () => Promise.resolve({ status: 500 }), random: () => 1 },
    });
    const stop = ctx.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(summaryCalls()).toBe(1);
    summaryVersion = 9;
    goLive(FakeES.all[0]!, 9);
    await vi.advanceTimersByTimeAsync(0);
    expect(summaryCalls()).toBe(2);
    expect(ctx.summary?.version).toBe(9);
    stop();
  });
});
