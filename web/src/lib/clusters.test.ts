import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ClustersResponse } from '../api-types/ClustersResponse';
import { clusters } from './clusters.svelte';
import { errorBody, json, stubApi } from './testkit';

const RESPONSE: ClustersResponse = {
  clusters: [
    { id: 'prod', name: 'Production', insecure: false, auth: 'basic', prefetch: true },
    { id: 'dev', name: 'Development', insecure: true, auth: 'none', prefetch: true },
    { id: 'corp', name: 'Corporate', insecure: false, auth: 'login', prefetch: true },
  ],
  safeguards: { allow_custom_urls: true, allow_insecure: true, ca_bundles: [] } as unknown as ClustersResponse['safeguards'],
  login_required: true,
  login_forwards_credentials: true,
};

beforeEach(() => {
  clusters.data = null;
  clusters.error = null;
});
afterEach(() => vi.unstubAllGlobals());

describe('clusters store', () => {
  it('keeps auth and the top-level login_required', async () => {
    stubApi((c) => (c.path === 'api/clusters' ? json(RESPONSE) : undefined));
    expect(clusters.loginRequired).toBeUndefined();
    await clusters.load();
    expect(clusters.loginRequired).toBe(true);
    expect(clusters.info('prod')).toMatchObject({ auth: 'basic' });
    expect(clusters.authOf('dev')).toBe('none');
    expect(clusters.authOf('corp')).toBe('login');
    expect(clusters.authOf('m.token')).toBeUndefined();
    expect(clusters.nameOf('dev')).toBe('Development');
  });

  it('reports login_required false', async () => {
    stubApi(() => json({ ...RESPONSE, login_required: false }));
    await clusters.load();
    expect(clusters.loginRequired).toBe(false);
  });

  it('has no sign-in state: the listing carries only the mode', async () => {
    stubApi(() => json(RESPONSE));
    await clusters.load();
    for (const c of clusters.data?.clusters ?? []) expect(c).not.toHaveProperty('signed_in');
    expect(Object.keys(clusters.info('prod') ?? {}).sort()).toEqual(['auth', 'id', 'insecure', 'name', 'prefetch']);
  });

  it('ensureLoaded loads once, shares a load in flight, and throws the load error', async () => {
    const { calls } = stubApi((c) => (c.path === 'api/clusters' ? json(RESPONSE) : undefined));
    await Promise.all([clusters.ensureLoaded(), clusters.ensureLoaded()]);
    expect(calls).toHaveLength(1);
    await clusters.ensureLoaded(); // already there
    expect(calls).toHaveLength(1);
    clusters.data = null;
    stubApi(() => errorBody('unavailable', 'down', 503));
    await expect(clusters.ensureLoaded()).rejects.toMatchObject({ status: 503 });
  });

  it('records a load error', async () => {
    stubApi(() => errorBody('unavailable', 'down', 503));
    await clusters.load();
    expect(clusters.error).toMatchObject({ status: 503 });
    expect(clusters.data).toBeNull();
  });
});
