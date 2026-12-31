import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ClustersResponse } from '../api-types/ClustersResponse';
import { ApiError } from './api';
import { CookieNotKeptError, clusterAuth, describeSignInError } from './clusterauth.svelte';
import { clusters } from './clusters.svelte';
import { storage } from './storage';
import { getTabCluster, getTabId, isNewborn, setTabCluster } from './tabid';
import { resetTabLinkForTests, setReferrerForTests, startTabLink, type ChannelLike } from './tabinherit';
import { errorBody, json, stubApi, stubLocation } from './testkit';

const LIST: ClustersResponse = {
  clusters: [
    { id: 'prod', name: 'Production', insecure: false, auth: 'basic', prefetch: true },
    { id: 'dev', name: 'Development', insecure: false, auth: 'none', prefetch: true },
    { id: 'corp', name: 'Corporate', insecure: false, auth: 'login', prefetch: true },
  ],
  safeguards: {} as ClustersResponse['safeguards'],
  login_required: true,
  login_forwards_credentials: true,
};

beforeEach(() => {
  stubLocation('#/c/prod/indices');
  clusters.data = LIST;
  for (const id of ['prod', 'dev', 'corp', 'm.tok', 'm.other', 'm.unknown']) clusterAuth.clear(id);
  clusterAuth.prefill = null;
  storage.remove('ap.clusterModes');
  storage.remove('ap.manualConnect');
});
afterEach(() => vi.unstubAllGlobals());

describe('the global 401 handler', () => {
  it('cluster_unauthenticated on a data call marks that cluster (and its list entry) as needing a sign-in', async () => {
    stubApi((c) => (c.path === 'api/c/prod/summary' ? errorBody('cluster_unauthenticated', 'Sign in', 401) : undefined));
    const { api } = await import('./api');
    await api.get('api/c/prod/summary').catch(() => undefined);
    expect(clusterAuth.needsSignIn('prod')).toBe(true);
    expect(clusterAuth.isSignedIn('prod')).toBe(false);
    expect(clusterAuth.needsSignIn('dev')).toBe(false);
  });

  it('never marks a mode login cluster (its 401s are the application login or an ES error)', () => {
    clusterAuth.mark('corp');
    expect(clusterAuth.needsSignIn('corp')).toBe(false);
  });

  it('marks a typed URL of unknown mode (treated like basic: the form shows the server message if wrong)', () => {
    clusterAuth.mark('m.unknown');
    expect(clusterAuth.needsSignIn('m.unknown')).toBe(true);
    clusterAuth.clear('m.unknown');
  });

  it('clear removes the mark and is idempotent', () => {
    clusterAuth.mark('prod');
    clusterAuth.clear('prod');
    clusterAuth.clear('prod');
    expect(clusterAuth.needsSignIn('prod')).toBe(false);
  });
});

describe('signIn (POST api/c/{c}/session)', () => {
  it('success: posts the credentials with the CSRF header, clears the mark, records the sign-in', async () => {
    const { calls } = stubApi((c) => (c.path === 'api/c/prod/session' ? json({ username: 'elastic' }) : undefined));
    clusterAuth.mark('prod');
    const info = await clusterAuth.signIn('prod', 'elastic', 'changeme');
    expect(info).toEqual({ username: 'elastic' });
    expect(calls.map((c) => c.method)).toEqual(['POST', 'GET']); // the sign-in, then the one check of the cookie
    expect(calls[0]).toMatchObject({ method: 'POST', path: 'api/c/prod/session', body: { username: 'elastic', password: 'changeme' } });
    expect(calls[0]?.headers['X-Requested-With']).toBe('aperio');
    expect(clusterAuth.needsSignIn('prod')).toBe(false);
    expect(clusterAuth.isSignedIn('prod')).toBe(true);
  });

  it('encodes the cluster token in the path', async () => {
    const { calls } = stubApi(() => json({ username: 'u' }));
    await clusterAuth.signIn('m.a/b', 'u', 'p');
    expect(calls[0]?.url).toContain('api/c/m.a%2Fb/session');
  });

  it('invalid_credentials: throws, keeps the mark, no global handler fires', async () => {
    stubApi(() => errorBody('invalid_credentials', 'bad', 401));
    clusterAuth.mark('prod');
    const err = await clusterAuth.signIn('prod', 'elastic', 'wrong').catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(describeSignInError(err)).toEqual({ kind: 'invalid', text: 'Wrong username or password for this cluster' });
    expect(clusterAuth.needsSignIn('prod')).toBe(true);
  });

  it('a 401 right after an accepted sign-in means the browser dropped the cookie: one hint, one probe, no loop', async () => {
    const { calls } = stubApi((c) => {
      if (c.path !== 'api/c/prod/session') return undefined;
      return c.method === 'POST' ? json({ username: 'elastic' }) : errorBody('cluster_unauthenticated', 'Sign in', 401);
    });
    const err = await clusterAuth.signIn('prod', 'elastic', 'changeme').catch((e: unknown) => e);
    expect(err).toBeInstanceOf(CookieNotKeptError);
    const f = describeSignInError(err);
    expect(f.kind).toBe('cookie');
    expect(f.text).toContain('did not keep the sign-in cookie');
    expect(f.text).toContain('http://localhost');
    expect(f.text).toContain('docs/GETTING-STARTED.md');
    expect(calls).toHaveLength(2);
    expect(clusterAuth.needsSignIn('prod')).toBe(true);
    expect(clusterAuth.isSignedIn('prod')).toBe(false);
  });

  it('429: carries the Retry-After wait', async () => {
    stubApi(() => errorBody('unavailable', 'Too many attempts', 429, { 'Retry-After': '12' }));
    const err = await clusterAuth.signIn('prod', 'u', 'p').catch((e: unknown) => e);
    const f = describeSignInError(err);
    expect(f.kind).toBe('throttled');
    expect(f.retryAfterMs).toBe(12_000);
    expect(f.text).toContain('12 seconds');
  });

  it('other errors show the server message', async () => {
    const msg = 'Elasticsearch has security disabled. Choose authentication mode "none" for this cluster.';
    stubApi(() => errorBody('es_error', msg, 502));
    const err = await clusterAuth.signIn('prod', 'u', 'p').catch((e: unknown) => e);
    expect(describeSignInError(err)).toEqual({ kind: 'other', text: msg });
    expect(clusterAuth.isSignedIn('prod')).toBe(false);
  });
});

describe('describeSignInError', () => {
  it('handles a missing Retry-After, a singular second, network failures and non-API errors', () => {
    const noHeader = new ApiError('http', 429, 'x');
    expect(describeSignInError(noHeader)).toMatchObject({ kind: 'throttled', retryAfterMs: 5000 });
    expect(describeSignInError(new ApiError('http', 429, 'x', undefined, { retryAfterMs: 500 })).text).toContain('1 second ');
    expect(describeSignInError(new ApiError('network', 0, 'Cannot reach the server.')).text).toContain('Cannot reach the server');
    expect(describeSignInError(new Error('boom'))).toEqual({ kind: 'other', text: 'Unexpected error.' });
  });
});

describe('signOut (DELETE api/c/{c}/session)', () => {
  it('calls DELETE with the CSRF header, then the cluster needs a sign-in again', async () => {
    const { calls } = stubApi((c) => (c.method === 'DELETE' ? new Response(null, { status: 204 }) : undefined));
    expect(clusterAuth.needsSignIn('prod')).toBe(false);
    await clusterAuth.signOut('prod');
    expect(calls[0]).toMatchObject({ method: 'DELETE', path: 'api/c/prod/session' });
    expect(calls[0]?.headers['X-Requested-With']).toBe('aperio');
    expect(clusterAuth.needsSignIn('prod')).toBe(true);
    expect(clusterAuth.isSignedIn('prod')).toBe(false);
  });

  it('a failed sign-out throws and does not show the form', async () => {
    stubApi(() => errorBody('internal', 'oops', 500));
    await expect(clusterAuth.signOut('prod')).rejects.toBeInstanceOf(ApiError);
    expect(clusterAuth.needsSignIn('prod')).toBe(false);
  });
});

describe('modes of typed URLs and the Connect prefill', () => {
  it('modeOf reads the predefined list, then the remembered typed URLs', () => {
    expect(clusterAuth.modeOf('prod')).toBe('basic');
    expect(clusterAuth.modeOf('dev')).toBe('none');
    expect(clusterAuth.modeOf('m.tok')).toBeUndefined();
    clusterAuth.rememberManual('m.tok', 'none', { url: 'https://es:9200', insecure: true, ca_bundle: '' });
    expect(clusterAuth.modeOf('m.tok')).toBe('none');
  });

  it('persists nothing: not the modes, not the typed URLs, not a credential', () => {
    const set = vi.spyOn(storage, 'set');
    const setJson = vi.spyOn(storage, 'setJson');
    clusterAuth.rememberManual('m.tok', 'basic', { url: 'https://es.example:9200', insecure: false, ca_bundle: '' });
    expect(set).not.toHaveBeenCalled();
    expect(setJson).not.toHaveBeenCalled();
    expect(storage.get('ap.clusterModes')).toBeNull();
    set.mockRestore();
    setJson.mockRestore();
  });

  it('requestAccountForm prefills the URL of the typed cluster with mode basic; takePrefill is one-shot', () => {
    clusterAuth.rememberManual('m.tok', 'none', { url: 'https://es.example:9200', insecure: true, ca_bundle: 'corp' });
    clusterAuth.requestAccountForm('m.tok');
    expect(clusterAuth.takePrefill()).toEqual({ url: 'https://es.example:9200', insecure: true, ca_bundle: 'corp', auth: 'basic' });
    expect(clusterAuth.takePrefill()).toBeNull();
  });

  it('falls back to the last typed form when the token is unknown (page reload)', () => {
    storage.setJson('ap.manualConnect', { url: 'https://last:9200', insecure: false, ca_bundle: '' });
    clusterAuth.requestAccountForm('m.other');
    expect(clusterAuth.takePrefill()).toMatchObject({ url: 'https://last:9200', auth: 'basic' });
  });

  it('never holds a password in the prefill', () => {
    clusterAuth.requestAccountForm('m.other');
    expect(Object.keys(clusterAuth.takePrefill() ?? {}).sort()).toEqual(['auth', 'ca_bundle', 'insecure', 'url']);
  });
});

describe('enter: the entry check of a cluster (before any data call or stream)', () => {
  const session = (id: string, make: () => Response) => (c: { path: string; method: string }) =>
    c.path === `api/c/${id}/session` && c.method === 'GET' ? make() : undefined;
  const list = (c: { path: string }) => (c.path === 'api/clusters' ? json(LIST) : undefined);
  const paths = (calls: Array<{ path: string }>) => calls.map((c) => c.path);

  beforeEach(() => {
    clusters.data = null; // every case starts with the list not loaded
  });

  it('loads the clusters list first, then probes a basic cluster; 200 means signed in', async () => {
    const { calls } = stubApi(list, session('prod', () => json({ username: 'elastic' })));
    await expect(clusterAuth.enter('prod')).resolves.toBe('open');
    expect(paths(calls)).toEqual(['api/clusters', 'api/c/prod/session']);
    expect(clusterAuth.isSignedIn('prod')).toBe(true);
    expect(clusterAuth.needsSignIn('prod')).toBe(false);
  });

  it('401 cluster_unauthenticated: the form, and nothing but the list and the probe was requested', async () => {
    const { calls } = stubApi(list, session('prod', () => errorBody('cluster_unauthenticated', 'Sign in', 401)));
    await expect(clusterAuth.enter('prod')).resolves.toBe('signin');
    expect(paths(calls)).toEqual(['api/clusters', 'api/c/prod/session']);
    expect(clusterAuth.needsSignIn('prod')).toBe(true);
    expect(clusterAuth.isSignedIn('prod')).toBe(false);
  });

  it('predefined none and login clusters are not probed', async () => {
    const { calls } = stubApi(list);
    await expect(clusterAuth.enter('dev')).resolves.toBe('open');
    await expect(clusterAuth.enter('corp')).resolves.toBe('open');
    expect(paths(calls)).toEqual(['api/clusters']);
    expect(clusterAuth.needsSignIn('dev')).toBe(false);
  });

  it('a typed URL (unknown mode) is probed: 200 -> basic and signed in', async () => {
    const { calls } = stubApi(list, session('m.tok', () => json({ username: 'elastic' })));
    await expect(clusterAuth.enter('m.tok')).resolves.toBe('open');
    expect(paths(calls)).toEqual(['api/clusters', 'api/c/m.tok/session']);
    expect(clusterAuth.modeOf('m.tok')).toBe('basic');
    expect(clusterAuth.isSignedIn('m.tok')).toBe(true);
  });

  it('a typed URL: 401 cluster_unauthenticated -> form (mode basic, learned without any storage)', async () => {
    stubApi(list, session('m.tok', () => errorBody('cluster_unauthenticated', 'Sign in', 401)));
    await expect(clusterAuth.enter('m.tok')).resolves.toBe('signin');
    expect(clusterAuth.modeOf('m.tok')).toBe('basic');
    expect(clusterAuth.needsSignIn('m.tok')).toBe(true);
  });

  it('400 (no credentials of its own): proceeds as for none/login; a typed URL is remembered as none', async () => {
    stubApi(list, session('m.tok', () => errorBody('bad_request', 'this cluster has no credentials of its own', 400)));
    await expect(clusterAuth.enter('m.tok')).resolves.toBe('open');
    expect(clusterAuth.modeOf('m.tok')).toBe('none');
    expect(clusterAuth.needsSignIn('m.tok')).toBe(false);
    expect(clusterAuth.isSignedIn('m.tok')).toBe(false);
  });

  it('401 unauthorized: the application login (global handler) and the error is rethrown', async () => {
    const { setUnauthorizedHandler } = await import('./api');
    const app = vi.fn();
    setUnauthorizedHandler(app);
    stubApi(list, session('prod', () => errorBody('unauthorized', 'Not signed in', 401)));
    await expect(clusterAuth.enter('prod')).rejects.toMatchObject({ kind: 'unauthorized', status: 401 });
    expect(app).toHaveBeenCalledTimes(1);
    expect(clusterAuth.needsSignIn('prod')).toBe(false);
    setUnauthorizedHandler(undefined);
  });

  it('404, 5xx and network failures are thrown (the shell shows them with Retry), nothing is marked', async () => {
    stubApi(list, session('prod', () => errorBody('not_found', 'unknown cluster', 404)));
    await expect(clusterAuth.enter('prod')).rejects.toMatchObject({ status: 404 });
    stubApi(list, session('prod', () => errorBody('internal', 'oops', 500)));
    await expect(clusterAuth.enter('prod')).rejects.toMatchObject({ status: 500 });
    expect(clusterAuth.needsSignIn('prod')).toBe(false);
  });

  it('a clusters list that cannot be loaded fails the entry before any probe', async () => {
    const { calls } = stubApi(() => errorBody('unavailable', 'down', 503));
    await expect(clusterAuth.enter('prod')).rejects.toMatchObject({ status: 503 });
    expect(paths(calls)).toEqual(['api/clusters']);
  });

  it('signing out and in again keeps isSignedIn in step', async () => {
    stubApi(list, session('prod', () => json({ username: 'elastic' })), (c) => (c.method === 'DELETE' ? new Response(null, { status: 204 }) : undefined));
    await clusterAuth.enter('prod');
    expect(clusterAuth.isSignedIn('prod')).toBe(true);
    await clusterAuth.signOut('prod');
    expect(clusterAuth.isSignedIn('prod')).toBe(false);
    expect(clusterAuth.needsSignIn('prod')).toBe(true);
  });
});


describe('one signed-in cluster per tab', () => {
  const session = (id: string, method: string, make: () => Response) => (c: { path: string; method: string }) =>
    c.path === `api/c/${id}/session` && c.method === method ? make() : undefined;
  const list = (c: { path: string }) => (c.path === 'api/clusters' ? json(LIST) : undefined);

  beforeEach(() => {
    clusters.data = null;
    clusterAuth.resetEntryForTests();
    setTabCluster(null);
  });

  it('keeps at most one signed-in cluster in memory: signing in to B replaces A', async () => {
    stubApi(list, () => json({ username: 'u' }));
    await clusterAuth.signIn('prod', 'u', 'p');
    expect(clusterAuth.isSignedIn('prod')).toBe(true);
    expect(getTabCluster()).toBe('prod');
    await clusterAuth.signIn('m.tok', 'u', 'p');
    expect(clusterAuth.isSignedIn('m.tok')).toBe(true);
    expect(clusterAuth.isSignedIn('prod')).toBe(false);
    expect(getTabCluster()).toBe('m.tok');
  });

  it('a 401 for the cluster the tab remembered, and a sign-out, forget it; the note names the other cluster', async () => {
    clusters.data = LIST;
    stubApi(list, () => json({ username: 'u' }));
    await clusterAuth.signIn('prod', 'u', 'p');
    expect(clusterAuth.noteFor('prod')).toBeNull();
    expect(clusterAuth.noteFor('dev')).toBe('In this tab you are signed in to Production. Signing in here signs you out of it in this tab.');
    clusterAuth.mark('prod');
    expect(getTabCluster()).toBeNull();
    expect(clusterAuth.noteFor('dev')).toBeNull();
    await clusterAuth.signIn('prod', 'u', 'p');
    stubApi(session('prod', 'DELETE', () => new Response(null, { status: 204 })));
    await clusterAuth.signOut('prod');
    expect(getTabCluster()).toBeNull();
  });

  describe('inheritance on the first cluster route of a newborn tab', () => {
    function startChannel(replies: (cluster: string | null) => unknown[]): void {
      resetTabLinkForTests();
      // The page was opened from a link of this origin (the inheritance needs a same-origin referrer).
      Object.assign(location, { origin: 'http://app.test' });
      setReferrerForTests('http://app.test/');
      const listeners: ((e: { data: unknown }) => void)[] = [];
      const ch: ChannelLike = {
        postMessage: (m) => {
          const d = m as { t: string; nonce: string; cluster: string | null };
          if (d.t !== 'hello') return;
          for (const r of replies(d.cluster)) for (const l of listeners) l({ data: { t: 'here', nonce: d.nonce, ...(r as object) } });
        },
        addEventListener: (_t, l) => listeners.push(l),
      };
      startTabLink(() => ch);
    }
    afterEach(() => {
      resetTabLinkForTests();
      setReferrerForTests(null);
    });

    it('is a newborn tab here (the id was made in this page load)', () => {
      expect(isNewborn()).toBe(true);
    });

    it('401, an origin answers: one inherit call from that tab, then a second probe signs in', async () => {
      startChannel((c) => [{ tab: 'origin-tab-id-0123456789', cluster: c, last: Date.now() }]);
      let probes = 0;
      const { calls } = stubApi(
        list,
        session('prod', 'GET', () => (probes++ === 0 ? errorBody('cluster_unauthenticated', 'Sign in', 401) : json({ username: 'elastic' }))),
                (c) => (c.path === 'api/c/prod/session/inherit' ? json({}) : undefined),
      );
      await expect(clusterAuth.enter('prod')).resolves.toBe('open');
      const inherit = calls.filter((c) => c.path.endsWith('/inherit'));
      expect(inherit).toHaveLength(1);
      expect(inherit[0]).toMatchObject({ method: 'POST', body: { from_tab: 'origin-tab-id-0123456789' } });
      expect(inherit[0]?.headers['X-Aperio-Tab']).toBe(getTabId());
      expect(inherit[0]?.headers['X-Requested-With']).toBe('aperio');
      expect(clusterAuth.isSignedIn('prod')).toBe(true);
      expect(getTabCluster()).toBe('prod');
    });

    it('a refused inherit (401) falls through to the sign-in form, and a second entry does not try again', async () => {
      startChannel((c) => [{ tab: 'origin-tab-id-0123456789', cluster: c, last: Date.now() }]);
      const { calls } = stubApi(
        list,
        (c) => (c.path === 'api/c/prod/session/inherit' ? errorBody('cluster_unauthenticated', 'Sign in', 401) : undefined),
        (c) => (c.path === 'api/c/prod/session' ? errorBody('cluster_unauthenticated', 'Sign in', 401) : undefined),
      );
      await expect(clusterAuth.enter('prod')).resolves.toBe('signin');
      await expect(clusterAuth.enter('prod')).resolves.toBe('signin');
      expect(calls.filter((c) => c.path.endsWith('/inherit'))).toHaveLength(1);
    });

    it('no origin (nobody answers for this cluster, or only a stale tab): no inherit call, the form shows', async () => {
      startChannel((c) => [
        { tab: 'other-cluster-tab-0123456', cluster: c === 'prod' ? 'dev' : 'prod', last: Date.now() },
        { tab: 'stale-tab-0123456789012', cluster: c, last: Date.now() - 60_000 },
      ]);
      const { calls } = stubApi(list, (c) => (c.path === 'api/c/prod/session' ? errorBody('cluster_unauthenticated', 'Sign in', 401) : undefined));
      await expect(clusterAuth.enter('prod')).resolves.toBe('signin');
      expect(calls.some((c) => c.path.endsWith('/inherit'))).toBe(false);
    });

    it('a typed address (empty referrer) never inherits, even when a tab of the cluster was just used', async () => {
      startChannel((c) => [{ tab: 'origin-tab-id-0123456789', cluster: c, last: Date.now() }]);
      setReferrerForTests('');
      const { calls } = stubApi(list, (c) => (c.path === 'api/c/prod/session' ? errorBody('cluster_unauthenticated', 'Sign in', 401) : undefined));
      await expect(clusterAuth.enter('prod')).resolves.toBe('signin');
      expect(calls.some((c) => c.path.endsWith('/inherit'))).toBe(false);
    });

    it('never for a cluster without credentials of its own: first route consumed by a none cluster', async () => {
      startChannel((c) => [{ tab: 'origin-tab-id-0123456789', cluster: c, last: Date.now() }]);
      const { calls } = stubApi(list, (c) => (c.path === 'api/c/prod/session' ? errorBody('cluster_unauthenticated', 'Sign in', 401) : undefined));
      await expect(clusterAuth.enter('dev')).resolves.toBe('open');
      await expect(clusterAuth.enter('prod')).resolves.toBe('signin'); // a later route: no handshake, no inherit
      expect(calls.some((c) => c.path.endsWith('/inherit'))).toBe(false);
    });
  });
});
