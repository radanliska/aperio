import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { auth, landingHash } from './auth.svelte';
import { clusters } from './clusters.svelte';
import { router } from './router.svelte';
import { errorBody, json, stubApi, stubLocation } from './testkit';

let loc: ReturnType<typeof stubLocation>;

const CLUSTERS = {
  clusters: [{ id: 'prod', name: 'Prod', insecure: false, auth: 'login' }],
  safeguards: { allow_custom_urls: true, allow_insecure: true, ca_bundles: [] },
  login_required: true,
};

beforeEach(() => {
  loc = stubLocation('#/c/prod/indices');
  router.route = { name: 'cluster', cluster: 'prod', tab: 'indices' };
  auth.state = 'unknown';
  auth.user = null;
  auth.loginRequired = true;
  auth.browse = false;
  clusters.data = null;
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

  it('a 401 with a public cluster list keeps the visitor on the cluster picker (browse)', async () => {
    loc = stubLocation('#/connect');
    router.route = { name: 'connect' };
    stubApi((c) =>
      c.path === 'api/auth/me'
        ? errorBody('unauthorized', 'Not signed in', 401)
        : c.path === 'api/clusters'
          ? json(CLUSTERS)
          : undefined,
    );
    await auth.init();
    expect(auth.state).toBe('anon');
    expect(auth.browse).toBe(true);
    expect(loc.hash()).toBe('#/connect');
    expect(clusters.data?.clusters).toHaveLength(1);
  });

  it('a 401 on the cluster list too (hidden list) goes to the login screen', async () => {
    stubApi((c) =>
      c.path === 'api/auth/me' || c.path === 'api/clusters'
        ? errorBody('unauthorized', 'Not signed in', 401)
        : undefined,
    );
    await auth.init();
    expect(auth.browse).toBe(false);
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
    // The list is asked for again after the logout: here it is hidden (no answer), so the login screen.
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual([
      'POST api/auth/login',
      'POST api/auth/logout',
      'GET api/clusters',
    ]);
    expect(auth.browse).toBe(false);
    expect(loc.hash()).toBe('#/login');
  });

  it('handleUnauthorized sends us to the login screen', () => {
    auth.state = 'authed';
    auth.handleUnauthorized();
    expect(auth.state).toBe('anon');
    expect(loc.hash()).toContain('#/login');
  });
});

describe('after a logout with a public cluster list', () => {
  it('returns to the cluster picker and forgets the signed-in list', async () => {
    stubApi(
      (c) => (c.path === 'api/auth/logout' ? new Response(null, { status: 204 }) : undefined),
      (c) => (c.path === 'api/clusters' ? json(CLUSTERS) : undefined),
    );
    auth.state = 'authed';
    auth.user = 'alice';
    await auth.logout();
    expect(auth.state).toBe('anon');
    expect(auth.browse).toBe(true);
    expect(loc.hash()).toBe('#/connect');
  });
});

describe('single sign-on', () => {
  beforeEach(() => {
    auth.loginInfo = null;
  });

  it('learns from the public ui settings that the login is a button', async () => {
    stubApi((c) =>
      c.path === 'api/ui'
        ? json({ theme: 'system', login: { kind: 'oidc', display_name: 'Acme SSO' } })
        : undefined,
    );
    await auth.loadLoginInfo();
    expect(auth.loginInfo).toEqual({ kind: 'oidc', display_name: 'Acme SSO' });
  });

  it('falls back to the password form when the ui settings cannot be read or are old', async () => {
    stubApi();
    await auth.loadLoginInfo();
    expect(auth.loginInfo?.kind).toBe('password');
    auth.loginInfo = null as typeof auth.loginInfo;
    stubApi((c) => (c.path === 'api/ui' ? json({ theme: 'system' }) : undefined));
    await auth.loadLoginInfo();
    expect(auth.loginInfo?.kind).toBe('password');
  });

  it('the button leaves through the server and carries only a safe return target', () => {
    auth.signInWithSso('#/c/prod/indices');
    expect(loc.assigned).toHaveLength(1);
    const url = new URL(loc.assigned[0] ?? '');
    expect(url.pathname).toBe('/api/auth/oidc/login');
    expect(url.searchParams.get('next')).toBe('#/c/prod/indices');
    auth.signInWithSso('https://evil.example/');
    expect(new URL(loc.assigned[1] ?? '').searchParams.has('next')).toBe(false);
    auth.signInWithSso('#/login?error=x');
    expect(new URL(loc.assigned[2] ?? '').searchParams.has('next')).toBe(false);
  });

  it('sign-out leaves for the provider when the server says so, and only for http(s) addresses', async () => {
    auth.state = 'authed';
    auth.user = 'alice';
    stubApi((c) =>
      c.path === 'api/auth/logout' ? json({ redirect_url: 'https://idp.example.com/logout?client_id=aperio' }) : undefined,
    );
    await auth.logout();
    expect(auth.state).toBe('anon');
    expect(loc.assigned).toEqual(['https://idp.example.com/logout?client_id=aperio']);

    loc.assigned.length = 0;
    auth.state = 'authed';
    stubApi((c) => (c.path === 'api/auth/logout' ? json({ redirect_url: 'javascript:alert(1)' }) : undefined));
    await auth.logout();
    expect(loc.assigned).toEqual([]);
    expect(loc.hash()).toContain('#/');
  });

  it('after the sign-in the landing page is the one asked for, else the last cluster, else the picker', () => {
    expect(landingHash('#/c/prod/nodes')).toBe('#/c/prod/nodes');
    expect(landingHash('https://evil.example')).toBe('#/connect');
    expect(landingHash(undefined)).toBe('#/connect');
  });
});

describe('with a proxy login (GET auth/me answers 200 with no user when the proxy sent no identity)', () => {
  const PROXY_ME = { username: null, login_required: true, provider: 'proxy', logout_url: '/oauth2/sign_out' };

  beforeEach(() => {
    auth.provider = null;
    auth.logoutUrl = null;
  });

  it('a request without an identity is anonymous, not an error, and goes to the login screen', async () => {
    stubApi((c) =>
      c.path === 'api/auth/me' ? json(PROXY_ME) : c.path === 'api/clusters' ? errorBody('unauthorized', 'no', 401) : undefined,
    );
    await auth.init();
    expect(auth.state).toBe('anon');
    expect(auth.provider).toBe('proxy');
    expect(auth.logoutUrl).toBe('/oauth2/sign_out');
    expect(auth.user).toBeNull();
    expect(loc.hash()).toBe('#/login?next=' + encodeURIComponent('#/c/prod/indices'));
  });

  it('with a public cluster list the visitor browses', async () => {
    loc = stubLocation('#/connect');
    router.route = { name: 'connect' };
    stubApi((c) => (c.path === 'api/auth/me' ? json(PROXY_ME) : c.path === 'api/clusters' ? json(CLUSTERS) : undefined));
    await auth.init();
    expect(auth.state).toBe('anon');
    expect(auth.browse).toBe(true);
    expect(loc.hash()).toBe('#/connect');
  });

  it('a user that the proxy sent is signed in', async () => {
    stubApi((c) => (c.path === 'api/auth/me' ? json({ ...PROXY_ME, username: 'alice' }) : undefined));
    await auth.init();
    expect(auth.state).toBe('authed');
    expect(auth.user).toBe('alice');
    expect(auth.provider).toBe('proxy');
  });

  it('a session check that finds no identity any more shows the login notice', async () => {
    auth.state = 'authed';
    auth.user = 'alice';
    stubApi((c) => (c.path === 'api/auth/me' ? json(PROXY_ME) : undefined));
    expect(await auth.checkSession()).toBe(false);
    expect(auth.state).toBe('anon');
    expect(auth.notice).toBe('session_ended_inactive');
  });

  it('sign out is the proxy: no request to Aperio, the browser goes to the logout address', async () => {
    auth.state = 'authed';
    auth.user = 'alice';
    auth.provider = 'proxy';
    auth.logoutUrl = '/oauth2/sign_out';
    const { calls } = stubApi();
    await auth.logout();
    expect(calls).toHaveLength(0);
    expect(loc.assigned).toEqual(['/oauth2/sign_out']);
    expect(auth.state).toBe('authed');
  });

  it('without a logout address sign out does nothing', async () => {
    auth.state = 'authed';
    auth.user = 'alice';
    auth.provider = 'proxy';
    const { calls } = stubApi();
    await auth.logout();
    expect(calls).toHaveLength(0);
    expect(auth.state).toBe('authed');
  });
});
