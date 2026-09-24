import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { auth } from './auth.svelte';
import { ClusterContext } from './cluster.svelte';
import { router } from './router.svelte';
import { errorBody, json, stubApi, stubLocation } from './testkit';

let loc: ReturnType<typeof stubLocation>;

const es401 = { status: 401, type: 'security_exception', reason: 'unable to authenticate', privilege: null };

beforeEach(() => {
  loc = stubLocation('#/c/prod/indices');
  router.route = { name: 'cluster', cluster: 'prod', tab: 'indices' };
  auth.state = 'authed';
  auth.user = 'alice';
  auth.loginRequired = true;
  auth.notice = null;
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('auth.checkSession (tab visible again)', () => {
  it('a live session resolves true and changes nothing', async () => {
    const { calls } = stubApi((c) => (c.path === 'api/auth/me' ? json({ username: 'alice', login_required: true }) : undefined));
    expect(await auth.checkSession()).toBe(true);
    expect(calls).toHaveLength(1);
    expect(auth.state).toBe('authed');
    expect(auth.notice).toBeNull();
  });

  it('a gone session shows the login with the notice and keeps the return route', async () => {
    stubApi((c) => (c.path === 'api/auth/me' ? errorBody('unauthorized', 'Not signed in', 401) : undefined));
    expect(await auth.checkSession()).toBe(false);
    expect(auth.state).toBe('anon');
    expect(auth.notice).toBe('session_ended_inactive');
    expect(loc.hash()).toBe('#/login?next=' + encodeURIComponent('#/c/prod/indices'));
  });

  it('an upstream Elasticsearch 401 is never a session loss', async () => {
    stubApi((c) =>
      c.path === 'api/auth/me' ? json({ error: { kind: 'unauthorized', message: 'rejected', es: es401 } }, 401) : undefined,
    );
    expect(await auth.checkSession()).toBe(true);
    expect(auth.state).toBe('authed');
    expect(auth.notice).toBeNull();
    expect(loc.hash()).toBe('#/c/prod/indices');
  });

  it('a network failure or a 5xx does not end the session', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new TypeError('failed'))));
    expect(await auth.checkSession()).toBe(true);
    stubApi(() => errorBody('internal', 'boom', 500));
    expect(await auth.checkSession()).toBe(true);
    expect(auth.state).toBe('authed');
  });

  it('concurrent checks share one request; without an application login there is none', async () => {
    const { calls } = stubApi(() => json({ username: 'alice', login_required: true }));
    await Promise.all([auth.checkSession(), auth.checkSession()]);
    expect(calls).toHaveLength(1);
    auth.loginRequired = false;
    expect(await auth.checkSession()).toBe(true);
    expect(calls).toHaveLength(1);
  });

  it('a later login clears the notice', async () => {
    auth.notice = 'session_ended_inactive';
    stubApi((c) => (c.path === 'api/auth/login' ? json({ username: 'alice' }) : undefined));
    await auth.login('alice', 'pw', '#/c/prod/indices');
    expect(auth.notice).toBeNull();
  });
});

describe('ClusterContext when the tab is shown again', () => {
  function setup(meResponse: () => Response) {
    let listener: (() => void) | undefined;
    const doc = {
      hidden: false,
      baseURI: 'http://localhost/',
      addEventListener: (_t: string, l: () => void) => {
        listener = l;
      },
      removeEventListener: vi.fn(),
    };
    vi.stubGlobal('document', doc);
    const { calls } = stubApi(
      (c) => (c.path === 'api/auth/me' ? meResponse() : undefined),
      (c) => (c.path.endsWith('/summary') ? json({ version: 1, taken_at: 1, cluster_name: 'c' }) : undefined),
    );
    const summaries = () => calls.filter((c) => c.path.endsWith('/summary')).length;
    const toggle = async (hidden: boolean) => {
      doc.hidden = hidden;
      listener?.();
      await vi.advanceTimersByTimeAsync(0);
    };
    return { calls, summaries, toggle };
  }

  it('checks the session first and refetches when it is alive', async () => {
    vi.useFakeTimers();
    const { calls, summaries, toggle } = setup(() => json({ username: 'alice', login_required: true }));
    const ctx = new ClusterContext('prod', { stream: { createSource: () => ({ readyState: 0, addEventListener: vi.fn(), close: vi.fn() }), probe: () => Promise.resolve({ status: 500 }), random: () => 1 } });
    ctx.refreshMs = 0;
    const stop = ctx.start();
    await vi.advanceTimersByTimeAsync(0);
    const before = summaries();
    await toggle(true);
    await toggle(false);
    const me = calls.findIndex((c) => c.path === 'api/auth/me');
    expect(me).toBeGreaterThanOrEqual(0);
    expect(summaries()).toBeGreaterThan(before);
    expect(calls.map((c) => c.path.endsWith('/summary')).lastIndexOf(true)).toBeGreaterThan(me);
    stop();
  });

  it('refetches nothing when the session is gone', async () => {
    vi.useFakeTimers();
    const { summaries, toggle } = setup(() => errorBody('unauthorized', 'Not signed in', 401));
    const ctx = new ClusterContext('prod', { stream: { createSource: () => ({ readyState: 0, addEventListener: vi.fn(), close: vi.fn() }), probe: () => Promise.resolve({ status: 500 }), random: () => 1 } });
    ctx.refreshMs = 0;
    const stop = ctx.start();
    await vi.advanceTimersByTimeAsync(0);
    const before = summaries();
    await toggle(true);
    await toggle(false);
    expect(summaries()).toBe(before);
    expect(auth.state).toBe('anon');
    expect(auth.notice).toBe('session_ended_inactive');
    stop();
  });
});
