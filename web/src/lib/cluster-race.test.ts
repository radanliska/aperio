/**
 * The deep-link race (e2e 6c): the user opens `#/c/<basic cluster>/...` behind an application login,
 * signs in, and lands on the cluster BEFORE the clusters list is loaded. Several requests go out at once;
 * the first one answers 401 `cluster_unauthenticated`, the cluster shell reacts by suspending the
 * context, which aborts the other in-flight requests while their 401 bodies are still being read.
 * An aborted body used to count as "a 401 without a kind" = "the application session is gone" and threw
 * the user back to the application login. A 401 `cluster_unauthenticated` must never lead there.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError, request, setUnauthorizedHandler } from './api';
import { auth } from './auth.svelte';
import { ClusterContext } from './cluster.svelte';
import { clusterAuth } from './clusterauth.svelte';
import { clusters } from './clusters.svelte';
import type { EventSourceLike } from './eventstream';
import { router } from './router.svelte';
import { errorBody, stubLocation } from './testkit';

const CLUSTER_UNAUTH = { error: { kind: 'cluster_unauthenticated', message: 'this cluster needs credentials' } };

/** A 401 whose body arrives only when `release()` is called, and which errors when the request is aborted. */
function slowAnswer(init: RequestInit | undefined, status: number, body: unknown) {
  let release: () => void = () => {};
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      release = () => {
        controller.enqueue(new TextEncoder().encode(JSON.stringify(body)));
        controller.close();
      };
      init?.signal?.addEventListener('abort', () => controller.error(new DOMException('The operation was aborted.', 'AbortError')));
    },
  });
  return { response: new Response(stream, { status }), release };
}

let loc: ReturnType<typeof stubLocation>;

beforeEach(() => {
  loc = stubLocation('#/c/dbl-basic/grid');
  router.route = { name: 'cluster', cluster: 'dbl-basic', tab: 'grid' };
  auth.state = 'authed';
  auth.loginRequired = true;
  auth.user = 'alice';
  clusters.data = null; // the list is NOT loaded yet
  setUnauthorizedHandler(() => auth.handleUnauthorized()); // the real wiring of auth.svelte.ts
  clusterAuth.clear('dbl-basic');
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('a 401 whose body cannot be read', () => {
  it('an aborted request throws AbortError and reaches no 401 handler', async () => {
    vi.stubGlobal('fetch', vi.fn(async (_u: string, init?: RequestInit) => slowAnswer(init, 401, CLUSTER_UNAUTH).response));
    const handler = vi.fn();
    setUnauthorizedHandler(handler);
    const controller = new AbortController();
    const p = request('api/c/dbl-basic/summary', { signal: controller.signal, base: 'http://h/' }).catch((e: unknown) => e);
    await new Promise((r) => setTimeout(r, 0)); // headers arrived, the body is pending
    controller.abort();
    const err = await p;
    expect(err).toBeInstanceOf(DOMException);
    expect((err as DOMException).name).toBe('AbortError');
    expect(handler).not.toHaveBeenCalled();
  });

  it('a body that fails for another reason is "kind unknown": no application login either', async () => {
    const bad = new ReadableStream<Uint8Array>({
      start(c) {
        c.error(new TypeError('network error'));
      },
    });
    vi.stubGlobal('fetch', vi.fn(async () => new Response(bad, { status: 401 })));
    const err = await api.get('api/c/dbl-basic/summary').catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(auth.state).toBe('authed');
    expect(loc.hash()).toBe('#/c/dbl-basic/grid');
  });
});

describe('the deep-link race: list not loaded, cluster_unauthenticated from a data call, the stream, and aborted siblings', () => {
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
    /** The browser gave up on the stream (it answered 401): a connection error with the source CLOSED. */
    fail(): void {
      this.readyState = 2;
      for (const l of this.listeners.get('error') ?? []) l(new Event('error'));
    }
  }

  it('never ends in the application login, whatever answers first', async () => {
    vi.useFakeTimers();
    FakeES.all = [];
    vi.stubGlobal('document', { hidden: false, baseURI: 'http://h/', addEventListener: vi.fn(), removeEventListener: vi.fn() });
    const slow: Array<() => void> = [];
    vi.stubGlobal(
      'fetch',
      vi.fn(async (url: string, init?: RequestInit) => {
        if (url.includes('/allocation')) return errorBody('cluster_unauthenticated', 'this cluster needs credentials', 401);
        if (url.includes('/events')) return errorBody('cluster_unauthenticated', 'this cluster needs credentials', 401);
        const a = slowAnswer(init, 401, CLUSTER_UNAUTH); // summary: still arriving when the shell suspends the context
        slow.push(a.release);
        return a.response;
      }),
    );
    // The app handler is the real one (auth constructs it): reaching it would navigate to #/login.
    const ctx = new ClusterContext('dbl-basic', {
      stream: { createSource: (u) => new FakeES(u), probe: (u) => import('./eventstream').then((m) => m.probeUrl(u)), random: () => 1 },
    });
    ctx.refreshMs = 10_000;
    const stop = ctx.start(); // summary tick + stream, with no knowledge of the mode
    await vi.advanceTimersByTimeAsync(0);

    // The first data call (the Overview tab's allocation call) answers cluster_unauthenticated: the shell marks and suspends.
    await api.get('api/c/dbl-basic/allocation').catch(() => undefined);
    expect(clusterAuth.needsSignIn('dbl-basic')).toBe(true);
    ctx.suspend(); // aborts the summary request while its 401 body is being read
    // The browser gives up on the stream with a 401: the probe says cluster_unauthenticated.
    FakeES.all[0]?.fail();
    await vi.advanceTimersByTimeAsync(50);
    for (const r of slow) {
      try {
        r();
      } catch {
        /* already errored by the abort */
      }
    }
    await vi.advanceTimersByTimeAsync(50);

    expect(auth.state).toBe('authed');
    expect(auth.user).toBe('alice');
    expect(loc.hash()).toBe('#/c/dbl-basic/grid'); // never #/login?next=...
    expect(ctx.blocked).toBe(true);
    stop();
  });

  it('with the list unloaded, a plain cluster_unauthenticated data call marks the cluster and leaves the application session alone', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => errorBody('cluster_unauthenticated', 'this cluster needs credentials', 401)));
    expect(clusters.data).toBeNull();
    await expect(api.get('api/c/dbl-basic/overview')).rejects.toMatchObject({ kind: 'cluster_unauthenticated' });
    expect(clusterAuth.needsSignIn('dbl-basic')).toBe(true);
    expect(auth.state).toBe('authed');
    expect(loc.hash()).toBe('#/c/dbl-basic/grid');
  });

  it('a genuine application 401 still goes to the login (control)', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => errorBody('unauthorized', 'authentication required', 401)));
    await api.get('api/c/dbl-basic/overview').catch(() => undefined);
    expect(auth.state).toBe('anon');
    expect(loc.hash()).toContain('#/login');
  });
});
