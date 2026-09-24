import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { auth } from './auth.svelte';
import { router } from './router.svelte';
import { errorBody, json, stubApi, stubLocation } from './testkit';

let loc: ReturnType<typeof stubLocation>;

beforeEach(() => {
  loc = stubLocation('#/c/prod/indices');
  router.route = { name: 'cluster', cluster: 'prod', tab: 'indices' };
  auth.state = 'unknown';
  auth.user = null;
  auth.loginRequired = true;
});
afterEach(() => vi.unstubAllGlobals());

describe('auth.init (GET auth/me)', () => {
  it('signs in the user when an application login exists', async () => {
    stubApi((c) => (c.path === 'api/auth/me' ? json({ username: 'alice', login_required: true }) : undefined));
    await auth.init();
    expect(auth.state).toBe('authed');
    expect(auth.user).toBe('alice');
    expect(auth.loginRequired).toBe(true);
  });

  it('a 401 with an application login goes to the login screen and remembers where we were', async () => {
    stubApi((c) => (c.path === 'api/auth/me' ? errorBody('unauthorized', 'Not signed in', 401) : undefined));
    await auth.init();
    expect(auth.state).toBe('anon');
    expect(loc.hash()).toBe('#/login?next=' + encodeURIComponent('#/c/prod/indices'));
  });

  it('login_required false: anonymous but signed in, never redirected to the login route', async () => {
    stubApi((c) => (c.path === 'api/auth/me' ? json({ username: null, login_required: false }) : undefined));
    await auth.init();
    expect(auth.state).toBe('authed');
    expect(auth.user).toBeNull();
    expect(auth.loginRequired).toBe(false);
    expect(loc.hash()).toBe('#/c/prod/indices');
  });

  it('login_required false ignores any stray username', async () => {
    stubApi(() => json({ username: 'ghost', login_required: false }));
    await auth.init();
    expect(auth.user).toBeNull();
  });

  it('a network failure is an error state, not a sign-out', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new TypeError('failed'))));
    await auth.init();
    expect(auth.state).toBe('error');
  });
});

describe('without an application login', () => {
  beforeEach(async () => {
    stubApi((c) => (c.path === 'api/auth/me' ? json({ username: null, login_required: false }) : undefined));
    await auth.init();
  });

  it('handleUnauthorized does nothing: there is no login to go to', () => {
    auth.handleUnauthorized();
    expect(auth.state).toBe('authed');
    expect(loc.hash()).toBe('#/c/prod/indices');
  });

  it('logout makes no request and keeps the state', async () => {
    const { calls } = stubApi();
    await auth.logout();
    expect(calls).toHaveLength(0);
    expect(auth.state).toBe('authed');
  });
});

describe('with an application login', () => {
  it('login stores the user and logout returns to the login screen', async () => {
    const { calls } = stubApi(
      (c) => (c.path === 'api/auth/login' ? json({ username: 'alice', login_required: true }) : undefined),
      (c) => (c.path === 'api/auth/logout' ? new Response(null, { status: 204 }) : undefined),
    );
    await auth.login('alice', 'secret', '#/c/prod/nodes');
    expect(auth.state).toBe('authed');
    expect(auth.user).toBe('alice');
    expect(loc.hash()).toBe('#/c/prod/nodes');
    await auth.logout();
    expect(auth.state).toBe('anon');
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(['POST api/auth/login', 'POST api/auth/logout']);
    expect(loc.hash()).toBe('#/login');
  });

  it('handleUnauthorized sends us to the login screen', () => {
    auth.state = 'authed';
    auth.handleUnauthorized();
    expect(auth.state).toBe('anon');
    expect(loc.hash()).toContain('#/login');
  });
});
