import { afterEach, describe, expect, it, vi } from 'vitest';
import { TAB_HEADER, getTabId } from './tabid';
import {
  ApiError,
  CSRF_HEADER,
  apiUrl,
  isClusterPath,
  classifyUnauthorized,
  clusterIdOfPath,
  parseErrorBody,
  request,
  requestStream,
  resolveUrl,
  setClusterAuthHandler,
  setUnauthorizedHandler,
} from './api';

describe('URL resolution', () => {
  it('resolves relative to the base, keeping sub-paths', () => {
    expect(resolveUrl('api/healthz', 'https://h.example/aperio/')).toBe(
      'https://h.example/aperio/api/healthz',
    );
    expect(resolveUrl('api/healthz', 'http://localhost:5173/')).toBe('http://localhost:5173/api/healthz');
  });

  it('does not escape the base path with a leading slash', () => {
    expect(resolveUrl('/api/healthz', 'https://h.example/aperio/')).toBe(
      'https://h.example/aperio/api/healthz',
    );
  });

  it('ignores the current page file name via base directory', () => {
    expect(resolveUrl('api/x', 'https://h.example/app/index.html')).toBe('https://h.example/app/api/x');
  });

  it('adds query parameters and skips undefined ones', () => {
    expect(apiUrl('api/c/a/indices', { offset: 0, limit: 50, q: undefined, health: 'red' }, 'http://h/')).toBe(
      'http://h/api/c/a/indices?offset=0&limit=50&health=red',
    );
  });
});

describe('parseErrorBody', () => {
  it('parses Elasticsearch errors', () => {
    const body = JSON.stringify({
      error: { type: 'security_exception', reason: 'action [x] is unauthorized', root_cause: [] },
      status: 403,
    });
    expect(parseErrorBody(body)).toEqual({ message: 'action [x] is unauthorized', type: 'security_exception' });
  });

  it('parses our own error shapes and plain text', () => {
    expect(parseErrorBody('{"error":"boom"}')).toEqual({ message: 'boom' });
    expect(parseErrorBody('{"error":{"code":"bad","message":"nope"}}')).toEqual({ message: 'nope', type: 'bad' });
    expect(parseErrorBody('Bad Gateway')).toEqual({ message: 'Bad Gateway' });
    expect(parseErrorBody('')).toBeUndefined();
  });
});

describe('request', () => {
  afterEach(() => vi.unstubAllGlobals());

  function stubFetch(make: () => Response) {
    const fn = vi.fn(async (_url: string, _init?: RequestInit) => make());
    vi.stubGlobal('fetch', fn);
    return fn;
  }

  it('sends the CSRF header on non-GET requests only', async () => {
    const fn = stubFetch(() => new Response('{}', { status: 200 }));
    await request('api/x', { base: 'http://h/' });
    await request('api/x', { method: 'POST', body: { a: 1 }, base: 'http://h/' });
    const get = fn.mock.calls[0]?.[1]?.headers as Record<string, string>;
    const post = fn.mock.calls[1]?.[1]?.headers as Record<string, string>;
    expect(get[CSRF_HEADER]).toBeUndefined();
    expect(post[CSRF_HEADER]).toBe('aperio');
  });

  it('sends the tab id on cluster paths only (fetch and stream)', async () => {
    const fn = stubFetch(() => new Response('{}', { status: 200 }));
    await request('api/c/prod/summary', { base: 'http://h/' });
    await request('api/c/prod/session/inherit', { method: 'POST', body: {}, base: 'http://h/' });
    await request('api/clusters', { base: 'http://h/' });
    await request('api/auth/me', { base: 'http://h/' });
    await requestStream('api/c/prod/bulk', { base: 'http://h/' });
    await requestStream('api/other', { base: 'http://h/' });
    const h = (i: number) => fn.mock.calls[i]?.[1]?.headers as Record<string, string>;
    expect(h(0)[TAB_HEADER]).toBe(getTabId());
    expect(h(1)[TAB_HEADER]).toBe(getTabId());
    expect(h(2)[TAB_HEADER]).toBeUndefined();
    expect(h(3)[TAB_HEADER]).toBeUndefined();
    expect(h(4)[TAB_HEADER]).toBe(getTabId());
    expect(h(5)[TAB_HEADER]).toBeUndefined();
    expect(isClusterPath('/api/c/x')).toBe(true);
    expect(isClusterPath('api/clusters')).toBe(false);
  });

  it('maps 401 and 403 to distinct error kinds', async () => {
    stubFetch(() => new Response('', { status: 401 }));
    await expect(request('api/x', { base: 'http://h/' })).rejects.toMatchObject({ kind: 'unauthorized', status: 401 });
    stubFetch(() => new Response('{"error":{"type":"security_exception","reason":"denied"}}', { status: 403 }));
    const err = await request('api/x', { base: 'http://h/' }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(err).toMatchObject({ kind: 'forbidden', message: 'denied', type: 'security_exception' });
  });

  it('exposes the server error kind and the ES privilege', async () => {
    const body = {
      error: {
        kind: 'forbidden',
        message: 'missing privilege',
        es: { status: 403, type: 'security_exception', reason: 'denied', privilege: 'indices:admin/delete' },
      },
    };
    stubFetch(() => new Response(JSON.stringify(body), { status: 403 }));
    const err = await request('api/x', { base: 'http://h/' }).catch((e: unknown) => e);
    expect(err).toMatchObject({
      kind: 'forbidden',
      serverKind: 'forbidden',
      type: 'security_exception',
      es: { privilege: 'indices:admin/delete' },
    });
  });

  it('calls the unauthorized handler on 401 unless opted out', async () => {
    const handler = vi.fn();
    setUnauthorizedHandler(handler);
    stubFetch(() => new Response('', { status: 401 }));
    await request('api/x', { base: 'http://h/' }).catch(() => undefined);
    expect(handler).toHaveBeenCalledTimes(1);
    await request('api/x', { base: 'http://h/', noAuthRedirect: true }).catch(() => undefined);
    expect(handler).toHaveBeenCalledTimes(1);
    setUnauthorizedHandler(undefined);
  });

  it('does not treat an Elasticsearch 401 as an expired session', async () => {
    const handler = vi.fn();
    setUnauthorizedHandler(handler);
    const body = {
      error: {
        kind: 'unauthorized',
        message: 'Elasticsearch rejected the credentials',
        es: { status: 401, type: 'security_exception', reason: 'unable to authenticate', privilege: null },
      },
    };
    stubFetch(() => new Response(JSON.stringify(body), { status: 401 }));
    await expect(request('api/x', { base: 'http://h/' })).rejects.toMatchObject({ kind: 'unauthorized', es: { status: 401 } });
    expect(handler).not.toHaveBeenCalled();
    setUnauthorizedHandler(undefined);
  });

  it('reports network failures', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new TypeError('failed'))));
    await expect(request('api/x', { base: 'http://h/' })).rejects.toMatchObject({ kind: 'network', status: 0 });
  });
});

describe('401 classification', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    setUnauthorizedHandler(undefined);
    setClusterAuthHandler(undefined);
  });

  const body = (error: Record<string, unknown>) => JSON.stringify({ error });
  const es401 = { status: 401, type: 'security_exception', reason: 'unable to authenticate', privilege: null };

  it('classifies by server kind and es', () => {
    expect(classifyUnauthorized({ serverKind: 'unauthorized' })).toBe('application');
    expect(classifyUnauthorized(undefined)).toBe('application');
    expect(classifyUnauthorized({ serverKind: 'cluster_unauthenticated' })).toBe('cluster');
    expect(classifyUnauthorized({ serverKind: 'cluster_unauthenticated', es: es401 })).toBe('cluster');
    expect(classifyUnauthorized({ serverKind: 'invalid_credentials' })).toBe('invalid_credentials');
    expect(classifyUnauthorized({ serverKind: 'unauthorized', es: es401 })).toBe('elasticsearch');
  });

  it('reads the cluster id out of a data path', () => {
    expect(clusterIdOfPath('api/c/prod/summary')).toBe('prod');
    expect(clusterIdOfPath('/api/c/m.abc%2Bdef/session')).toBe('m.abc+def');
    expect(clusterIdOfPath('api/clusters')).toBeUndefined();
    expect(clusterIdOfPath('api/auth/me')).toBeUndefined();
  });

  it('(a) unauthorized without es goes to the application login only', async () => {
    const app = vi.fn();
    const cluster = vi.fn();
    setUnauthorizedHandler(app);
    setClusterAuthHandler(cluster);
    vi.stubGlobal('fetch', vi.fn(async () => new Response(body({ kind: 'unauthorized', message: 'no session' }), { status: 401 })));
    const err = await request('api/c/prod/summary', { base: 'http://h/' }).catch((e: unknown) => e);
    expect(err).toMatchObject({ kind: 'unauthorized', serverKind: 'unauthorized' });
    expect(app).toHaveBeenCalledTimes(1);
    expect(cluster).not.toHaveBeenCalled();
  });

  it('(b) cluster_unauthenticated goes to the cluster flow with the cluster id, never to the application login', async () => {
    const app = vi.fn();
    const cluster = vi.fn();
    setUnauthorizedHandler(app);
    setClusterAuthHandler(cluster);
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(body({ kind: 'cluster_unauthenticated', message: 'Sign in to the cluster.' }), { status: 401 })),
    );
    const err = await request('api/c/prod/indices', { base: 'http://h/' }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(err).toMatchObject({ kind: 'cluster_unauthenticated', status: 401, isClusterUnauthenticated: true });
    expect(app).not.toHaveBeenCalled();
    expect(cluster).toHaveBeenCalledWith('prod');
    // The streaming client (bulk operations) classifies the same way.
    await requestStream('api/c/other/ops', { base: 'http://h/' }).catch(() => undefined);
    expect(cluster).toHaveBeenLastCalledWith('other');
    expect(app).not.toHaveBeenCalled();
  });

  it('(b) also when the answer carries es (ES rejected the cluster credentials)', async () => {
    const app = vi.fn();
    const cluster = vi.fn();
    setUnauthorizedHandler(app);
    setClusterAuthHandler(cluster);
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(body({ kind: 'cluster_unauthenticated', message: 'rejected', es: es401 }), { status: 401 })),
    );
    await request('api/c/prod/summary', { base: 'http://h/' }).catch(() => undefined);
    expect(app).not.toHaveBeenCalled();
    expect(cluster).toHaveBeenCalledWith('prod');
  });

  it('(c) invalid_credentials reaches no global handler, even without noAuthRedirect', async () => {
    const app = vi.fn();
    const cluster = vi.fn();
    setUnauthorizedHandler(app);
    setClusterAuthHandler(cluster);
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(body({ kind: 'invalid_credentials', message: 'Wrong username or password' }), { status: 401 })),
    );
    const err = await request('api/c/prod/session', { method: 'POST', body: {}, base: 'http://h/' }).catch((e: unknown) => e);
    expect(err).toMatchObject({ kind: 'invalid_credentials', isInvalidCredentials: true, status: 401 });
    expect(app).not.toHaveBeenCalled();
    expect(cluster).not.toHaveBeenCalled();
  });

  it('noAuthRedirect silences the cluster handler too', async () => {
    const cluster = vi.fn();
    setClusterAuthHandler(cluster);
    vi.stubGlobal('fetch', vi.fn(async () => new Response(body({ kind: 'cluster_unauthenticated', message: 'x' }), { status: 401 })));
    await request('api/c/prod/summary', { base: 'http://h/', noAuthRedirect: true }).catch(() => undefined);
    expect(cluster).not.toHaveBeenCalled();
  });

  it('exposes Retry-After (seconds) of a 429 in milliseconds', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => new Response(body({ kind: 'unavailable', message: 'Too many attempts' }), { status: 429, headers: { 'Retry-After': '7' } })),
    );
    const err = await request('api/c/prod/session', { method: 'POST', base: 'http://h/' }).catch((e: unknown) => e);
    expect(err).toMatchObject({ status: 429, retryAfterMs: 7000 });
  });

  it('parses the new error kinds', () => {
    expect(parseErrorBody(body({ kind: 'cluster_unauthenticated', message: 'm' }))).toEqual({
      message: 'm',
      serverKind: 'cluster_unauthenticated',
    });
    expect(parseErrorBody(body({ kind: 'invalid_credentials', message: 'm' }))?.serverKind).toBe('invalid_credentials');
  });
});
