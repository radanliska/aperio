import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Summary } from '../api-types/Summary';

vi.mock('./api', async (orig) => {
  const real = await orig<typeof import('./api')>();
  return { ...real, api: { ...real.api, get: vi.fn() } };
});

import { api } from './api';
import { ClusterContext } from './cluster.svelte';
import { clusterAuth } from './clusterauth.svelte';
import { clusters } from './clusters.svelte';
import type { EventSourceLike } from './eventstream';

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
  emit(type: string, data: unknown): void {
    const e = Object.assign(new Event(type), { data: JSON.stringify(data) });
    for (const l of this.listeners.get(type) ?? []) l(e);
  }
}

const getMock = vi.mocked(api.get);
const summaryCalls = () => getMock.mock.calls.filter((c) => String(c[0]).endsWith('/summary')).length;

function make() {
  const ctx = new ClusterContext('prod', {
    stream: { createSource: (u) => new FakeES(u), probe: () => Promise.resolve({ status: 500 }), random: () => 1 },
  });
  ctx.refreshMs = 10_000;
  return ctx;
}

beforeEach(() => {
  vi.useFakeTimers();
  FakeES.all = [];
  getMock.mockReset();
  getMock.mockResolvedValue({ version: 5, taken_at: 1, cluster_name: 'c' } as unknown as Summary);
  vi.stubGlobal('document', { hidden: false, baseURI: 'http://localhost/', addEventListener: vi.fn(), removeEventListener: vi.fn() });
  clusters.data = {
    clusters: [{ id: 'prod', name: 'Production', insecure: false, auth: 'basic', prefetch: true }],
    safeguards: {} as never,
    login_required: false,
    login_forwards_credentials: true,
  };
  clusterAuth.clear('prod');
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('ClusterContext and the cluster sign-in', () => {
  it('a stream error event cluster_unauthenticated marks the cluster, and the stream stays off', async () => {
    const ctx = make();
    const stop = ctx.start();
    await vi.advanceTimersByTimeAsync(0);
    FakeES.all[0]!.emit('hello', { version: 5, epoch: 1, refresh_interval_ms: 1000 });
    FakeES.all[0]!.emit('error', { kind: 'cluster_unauthenticated', message: 'Sign in' });
    expect(clusterAuth.needsSignIn('prod')).toBe(true);
    expect(ctx.blocked).toBe(true);
    expect(ctx.live.connection).toBe('off');
    expect(ctx.live.reason).toBe('cluster_unauthenticated');
    stop();
  });

  it('while blocked nothing is fetched and no stream is opened; resume refetches and reopens the stream', async () => {
    const ctx = make();
    const stop = ctx.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(summaryCalls()).toBe(1);
    expect(FakeES.all).toHaveLength(1);

    clusterAuth.mark('prod');
    ctx.suspend();
    expect(ctx.live.connection).toBe('off');
    await vi.advanceTimersByTimeAsync(120_000); // the timer must not fire
    expect(summaryCalls()).toBe(1);
    await ctx.refreshNow(); // even a manual refresh does not fetch or open a stream
    expect(summaryCalls()).toBe(1);
    expect(FakeES.all).toHaveLength(1);

    clusterAuth.clear('prod');
    await ctx.resume();
    expect(summaryCalls()).toBe(2);
    expect(FakeES.all).toHaveLength(2);
    expect(ctx.live.connection).toBe('connecting');
    expect(ctx.error).toBeNull();
    stop();
  });

  it('starting on a cluster that is already marked fetches nothing', async () => {
    clusterAuth.mark('prod');
    const ctx = make();
    const stop = ctx.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(summaryCalls()).toBe(0);
    expect(FakeES.all).toHaveLength(0);
    stop();
  });
});
