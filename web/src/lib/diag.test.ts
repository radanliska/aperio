import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ClientDebugBatch } from '../api-types/ClientDebugBatch';
import { ApiError, api } from './api';
import * as diag from './diag';
import { LIMITS, routePath, sanitize, shortCluster } from './diag';
import { json, stubApi, stubLocation } from './testkit';

/** A window stand-in: counts the listeners so "installs nothing while off" can be asserted. */
class FakeTarget extends EventTarget {
  added = 0;
  removed = 0;
  live = new Set<string>();
  override addEventListener(type: string, cb: EventListenerOrEventListenerObject | null, opts?: boolean | AddEventListenerOptions): void {
    this.added++;
    this.live.add(type);
    super.addEventListener(type, cb, opts);
  }
  override removeEventListener(type: string, cb: EventListenerOrEventListenerObject | null, opts?: boolean | EventListenerOptions): void {
    this.removed++;
    this.live.delete(type);
    super.removeEventListener(type, cb, opts);
  }
}

let sent: ClientDebugBatch[];
let target: FakeTarget;
let sendResult: () => Promise<{ accepted: number; dropped: number }>;

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(1_000_000);
  sent = [];
  target = new FakeTarget();
  sendResult = async () => ({ accepted: 1, dropped: 0 });
  diag.reset();
  diag.configure({
    send: async (b) => {
      sent.push(b);
      return sendResult();
    },
    target,
    getHash: () => '#/connect',
  });
});
afterEach(() => {
  diag.reset();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('while debug is off', () => {
  it('record buffers nothing, starts no timer, installs no listener, and sends nothing', async () => {
    const timers = vi.getTimerCount();
    const fetchSpy = vi.fn();
    vi.stubGlobal('fetch', fetchSpy);
    expect(diag.isOn()).toBe(false);
    for (let i = 0; i < 100; i++) diag.record('api', { path: 'api/x', status: 200 });
    await diag.flushNow();
    await vi.advanceTimersByTimeAsync(60_000);
    expect(diag.pending()).toBe(0);
    expect(diag.pendingBytes()).toBe(0);
    expect(vi.getTimerCount()).toBe(timers);
    expect(target.added).toBe(0);
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(sent).toEqual([]);
  });

  it('api requests record nothing and call no recorder timer', async () => {
    stubApi((c) => (c.path === 'api/c/x/summary' ? json({ ok: true }) : undefined));
    await api.get('api/c/x/summary');
    expect(diag.pending()).toBe(0);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('disable while off is harmless', () => {
    diag.disable();
    diag.disable();
    expect(target.removed).toBe(0);
  });
});

describe('enable and disable', () => {
  it('enable installs the three global listeners once, records the current route, and arms one timer', () => {
    diag.enable('debug');
    diag.enable('trace'); // a second call only changes the level
    expect(diag.isOn()).toBe(true);
    expect(diag.level()).toBe('trace');
    expect([...target.live].sort()).toEqual(['error', 'hashchange', 'unhandledrejection']);
    expect(target.added).toBe(3);
    expect(diag.pending()).toBe(1); // the route at the switch-on
    expect(vi.getTimerCount()).toBe(1);
  });

  it('disable clears the buffer, stops the timer, and removes the listeners', async () => {
    diag.enable('debug');
    diag.record('api', { path: 'api/x', status: 200 });
    expect(diag.pending()).toBeGreaterThan(1);
    diag.disable();
    expect(diag.isOn()).toBe(false);
    expect(diag.pending()).toBe(0);
    expect(diag.pendingBytes()).toBe(0);
    expect(vi.getTimerCount()).toBe(0);
    expect(target.live.size).toBe(0);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(sent).toEqual([]);
    diag.record('api', { path: 'api/x', status: 200 });
    expect(diag.pending()).toBe(0);
  });

  it('a flush in flight when debug goes off does not rearm the timer', async () => {
    let release: () => void = () => undefined;
    sendResult = () => new Promise((r) => (release = () => r({ accepted: 1, dropped: 0 })));
    diag.enable('debug');
    diag.record('api', { path: 'a', status: 200 });
    void vi.advanceTimersByTimeAsync(LIMITS.flushMs);
    await vi.advanceTimersByTimeAsync(LIMITS.flushMs);
    diag.disable();
    release();
    await vi.advanceTimersByTimeAsync(1);
    expect(vi.getTimerCount()).toBe(0);
  });
});

describe('the ring', () => {
  it('keeps at most 500 events, oldest dropped', () => {
    diag.configure({ send: undefined });
    diag.enable('debug');
    for (let i = 0; i < 700; i++) diag.record('api', { n: i });
    expect(diag.pending()).toBe(LIMITS.maxEvents);
    expect(diag.dropped()).toBe(700 + 1 - LIMITS.maxEvents); // + the route event of the switch-on
  });

  it('keeps at most about 256 KB of serialized events', () => {
    diag.configure({ send: undefined });
    diag.enable('debug');
    const big = 'x'.repeat(LIMITS.maxString);
    for (let i = 0; i < 400; i++) diag.record('api', { a: big, b: big, c: big, d: big });
    expect(diag.pendingBytes()).toBeLessThanOrEqual(LIMITS.maxBytes);
    expect(diag.pending()).toBeLessThan(400);
    expect(diag.pending()).toBeGreaterThan(50);
  });

  it('drops the oldest first', async () => {
    diag.enable('debug');
    for (let i = 0; i < 600; i++) diag.record('api', { n: i });
    await diag.flushNow();
    const all = sent.flatMap((b) => b.events);
    expect(all[0]?.data['n']).toBe(600 - LIMITS.maxEvents);
    expect(all.at(-1)?.data['n']).toBe(599);
  });
});

describe('sanitizing', () => {
  it('cuts strings to 300 characters', () => {
    expect((sanitize({ s: 'y'.repeat(1000) })['s'] as string).length).toBe(300);
  });

  it('keeps only strings, numbers, booleans, and null', () => {
    const out = sanitize({ a: 'x', b: 1, c: true, d: null, e: undefined, f: { z: 1 }, g: [1], h: () => 1, i: 10n, j: NaN });
    expect(out).toEqual({ a: 'x', b: 1, c: true, d: null, j: null });
  });

  it('keeps at most 20 keys', () => {
    const data: Record<string, number> = {};
    for (let i = 0; i < 50; i++) data[`k${i}`] = i;
    expect(Object.keys(sanitize(data))).toHaveLength(20);
  });

  it('never records keys that name a secret or a body', () => {
    const out = sanitize({ password: 'p', Authorization: 'a', cookie: 'c', token: 't', body: 'b', headers: 'h', query: 'q', stack: 's', ok: 'fine' });
    expect(out).toEqual({ ok: 'fine' });
  });

  it('record stores the sanitized copy with the kind and the time', () => {
    diag.configure({ send: undefined });
    diag.enable('debug');
    diag.record('api', { path: 'api/x', status: 200, junk: { a: 1 } });
    const events: unknown[] = [];
    diag.configure({ send: async (b) => (events.push(...b.events), { accepted: 1, dropped: 0 }) });
    return diag.flushNow().then(() => {
      expect(events.at(-1)).toEqual({ t: 1_000_000, kind: 'api', data: { path: 'api/x', status: 200 } });
    });
  });
});

describe('routePath', () => {
  it('drops the origin, the sub-path, the query, and the fragment', () => {
    expect(routePath('https://h.example:9100/aperio/api/clusters?x=1#f')).toBe('api/clusters');
    expect(routePath('/api/auth/me')).toBe('api/auth/me');
    expect(routePath('api/clusters?secret=1')).toBe('api/clusters');
  });

  it('keeps the cluster id and the resource, and replaces every later segment by *', () => {
    expect(routePath('api/c/prod/summary')).toBe('api/c/prod/summary');
    expect(routePath('api/c/prod/indices/logs-2026.01/settings')).toBe('api/c/prod/indices/*/*');
    expect(routePath('api/c/prod/nodes/node-1?foo=bar')).toBe('api/c/prod/nodes/*');
    expect(routePath('api/c/prod/snapshots/my-repo/snap-1/restore')).toBe('api/c/prod/snapshots/*/*/*');
  });

  it('shortens a manual cluster token to m. + 6 characters + ...', () => {
    expect(routePath('api/c/m.abcdefghijklmnop/summary')).toBe('api/c/m.abcdef.../summary');
    expect(routePath('api/c/m.abcdefghijklmnop/indices/secret-index')).toBe('api/c/m.abcdef.../indices/*');
    expect(shortCluster('m.abcdefghijkl')).toBe('m.abcdef...');
    expect(shortCluster('mock')).toBe('mock');
  });

  it('caps the other paths at three segments', () => {
    expect(routePath('api/debug/client/extra/more')).toBe('api/debug/client/*/*');
  });
});

describe('flushing', () => {
  it('sends nothing until the 10 s timer, then one batch, and only when there is something', async () => {
    diag.enable('debug');
    diag.record('api', { path: 'api/x', status: 200 });
    await vi.advanceTimersByTimeAsync(LIMITS.flushMs - 1);
    expect(sent).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(sent).toHaveLength(1);
    expect(sent[0]?.events.map((e) => e.kind)).toEqual(['route', 'api']);
    expect(diag.pending()).toBe(0);
    // nothing recorded: no timer, no further post
    expect(vi.getTimerCount()).toBe(0);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(sent).toHaveLength(1);
  });

  it('batches of at most 50 events', async () => {
    diag.enable('debug');
    for (let i = 0; i < 120; i++) diag.record('api', { n: i });
    await diag.flushNow();
    expect(sent.length).toBeGreaterThanOrEqual(3);
    for (const b of sent) expect(b.events.length).toBeLessThanOrEqual(LIMITS.batchEvents);
    expect(sent.flatMap((b) => b.events)).toHaveLength(121);
    expect(diag.pending()).toBe(0);
  });

  it('batches of at most about 32 KB', async () => {
    diag.enable('debug');
    const big = 'z'.repeat(LIMITS.maxString);
    for (let i = 0; i < 40; i++) diag.record('api', { a: big, b: big, c: big });
    await diag.flushNow();
    expect(sent.length).toBeGreaterThan(1);
    for (const b of sent) expect(JSON.stringify(b.events).length).toBeLessThanOrEqual(LIMITS.batchBytes + 100);
  });

  it('the periodic flush sends one batch per tick and rearms while events remain', async () => {
    diag.enable('debug');
    for (let i = 0; i < 120; i++) diag.record('api', { n: i });
    await vi.advanceTimersByTimeAsync(LIMITS.flushMs);
    expect(sent).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(LIMITS.flushMs);
    expect(sent).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(LIMITS.flushMs);
    expect(sent).toHaveLength(3);
    await vi.advanceTimersByTimeAsync(LIMITS.flushMs * 3);
    expect(sent).toHaveLength(3);
  });

  it('flushNow resolves after everything is sent', async () => {
    diag.enable('debug');
    diag.record('api', { path: 'api/x', status: 200 });
    await diag.flushNow();
    expect(sent.flatMap((b) => b.events)).toHaveLength(2);
    expect(diag.pending()).toBe(0);
  });

  it('flushNow stops at the first refused batch (accepted 0)', async () => {
    sendResult = async () => ({ accepted: 0, dropped: 50 });
    diag.enable('debug');
    for (let i = 0; i < 120; i++) diag.record('api', { n: i });
    await diag.flushNow();
    expect(sent).toHaveLength(1);
  });

  it('a failing send never throws, drops that batch, and does not retry in a loop', async () => {
    sendResult = async () => {
      throw new ApiError('http', 429, 'slow down');
    };
    diag.enable('debug');
    diag.record('api', { path: 'api/x', status: 200 });
    await expect(diag.flushNow()).resolves.toBeUndefined();
    expect(sent).toHaveLength(1);
    expect(diag.pending()).toBe(0);
    await vi.advanceTimersByTimeAsync(120_000);
    expect(sent).toHaveLength(1);
    // later events still go out
    diag.record('api', { path: 'api/y', status: 200 });
    await vi.advanceTimersByTimeAsync(LIMITS.flushMs);
    expect(sent).toHaveLength(2);
  });

  it('the flush request is not recorded: through the api wrapper, api/debug paths are skipped', async () => {
    const { calls } = stubApi((c) => (c.path.startsWith('api/debug') ? json({ accepted: 1, dropped: 0 }) : json({ ok: true })));
    diag.configure({
      send: (b) => api.post('api/debug/client', b, undefined, true),
    });
    diag.enable('debug');
    await api.get('api/c/prod/indices/some-index/stats?x=1');
    await diag.flushNow();
    expect(calls.map((c) => c.path)).toEqual(['api/c/prod/indices/some-index/stats', 'api/debug/client']);
    const batch = calls[1]?.body as ClientDebugBatch;
    const apiEvents = batch.events.filter((e) => e.kind === 'api');
    expect(apiEvents).toHaveLength(1);
    expect(apiEvents[0]?.data).toMatchObject({ method: 'GET', path: 'api/c/prod/indices/*/*', status: 200 });
    expect(typeof apiEvents[0]?.data['ms']).toBe('number');
    expect(JSON.stringify(batch)).not.toContain('some-index');
    expect(diag.pending()).toBe(0); // the post of the batch left nothing behind
  });
});

describe('api events', () => {
  it('records failures with status, error kind, server kind, and the ES status, never the message', async () => {
    stubApi(() =>
      json({ error: { kind: 'es_error', message: 'secret reason mentioning index-x', es: { status: 404, type: 'index_not_found_exception', reason: 'r' } } }, 502),
    );
    diag.enable('debug');
    await api.get('api/c/prod/indices/index-x/stats').catch(() => undefined);
    diag.configure({ send: undefined });
    const ev = await drainEvents();
    const e = ev.find((x) => x.kind === 'api');
    expect(e?.data).toMatchObject({ status: 502, error: 'http', server_kind: 'es_error', es_status: 404, path: 'api/c/prod/indices/*/*' });
    expect(JSON.stringify(ev)).not.toContain('secret reason');
    expect(JSON.stringify(ev)).not.toContain('index-x');
  });

  it('a network failure is status 0', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new TypeError('failed'))));
    diag.enable('debug');
    await api.get('api/c/prod/summary').catch(() => undefined);
    const e = (await drainEvents()).find((x) => x.kind === 'api');
    expect(e?.data).toMatchObject({ status: 0, error: 'network', path: 'api/c/prod/summary' });
  });

  it('the body and the query values never appear', async () => {
    stubApi(() => json({ ok: true }));
    diag.enable('debug');
    await api.post('api/c/prod/console', { path: '/_search', body: 'TOPSECRETBODY' });
    await api.get('api/c/prod/indices', { q: 'QUERYVALUE' });
    const text = JSON.stringify(await drainEvents());
    expect(text).not.toContain('TOPSECRETBODY');
    expect(text).not.toContain('QUERYVALUE');
  });
});

describe('global listeners', () => {
  const errorEvent = (props: Record<string, unknown>) => Object.assign(new Event('error'), props);

  it('records window errors with message, file, line, and column, no stack', async () => {
    diag.enable('debug');
    target.dispatchEvent(errorEvent({ message: 'Boom ' + 'x'.repeat(500), filename: 'http://h/assets/app.js?v=secret', lineno: 12, colno: 3, error: new Error('with stack') }));
    const e = (await drainEvents()).find((x) => x.kind === 'error');
    expect((e?.data['message'] as string).length).toBe(300);
    expect(e?.data).toMatchObject({ filename: 'http://h/assets/app.js', line: 12, col: 3 });
    expect(Object.keys(e?.data ?? {})).not.toContain('stack');
  });

  it('records unhandled rejections with a truncated message', async () => {
    diag.enable('debug');
    target.dispatchEvent(Object.assign(new Event('unhandledrejection'), { reason: new TypeError('r'.repeat(900)) }));
    target.dispatchEvent(Object.assign(new Event('unhandledrejection'), { reason: { secret: 'object' } }));
    const events = (await drainEvents()).filter((x) => x.kind === 'rejection');
    expect((events[0]?.data['message'] as string).length).toBe(300);
    expect(events[0]?.data['type']).toBe('TypeError');
    expect(events[1]?.data['message']).toBe('non-error rejection');
  });

  it('records route changes: name, shortened cluster, tab; never the argument or a query', async () => {
    let hash = '#/c/m.abcdefghijkl/index/secret-index-name?token=1';
    diag.configure({ getHash: () => hash });
    diag.enable('debug');
    hash = '#/c/prod/indices';
    target.dispatchEvent(new Event('hashchange'));
    hash = '#/login?next=%23%2Fc%2Fprod%2Findex%2Fsecret';
    target.dispatchEvent(new Event('hashchange'));
    const routes = (await drainEvents()).filter((x) => x.kind === 'route').map((x) => x.data);
    expect(routes).toEqual([
      { route: 'cluster', cluster: 'm.abcdef...', tab: 'index', has_arg: true },
      { route: 'cluster', cluster: 'prod', tab: 'indices', has_arg: false },
      { route: 'login' },
    ]);
    expect(JSON.stringify(routes)).not.toContain('secret');
  });

  it('events after disable are ignored', () => {
    diag.enable('debug');
    diag.disable();
    target.dispatchEvent(errorEvent({ message: 'late' }));
    expect(diag.pending()).toBe(0);
  });
});

describe('watchWorker', () => {
  it('records error and messageerror of a worker while on, nothing while off', async () => {
    const w = new EventTarget();
    diag.watchWorker(w, 'grid');
    w.dispatchEvent(Object.assign(new Event('error'), { message: 'off', filename: 'w.js', lineno: 1 }));
    expect(diag.pending()).toBe(0);
    diag.enable('debug');
    w.dispatchEvent(Object.assign(new Event('error'), { message: 'bad', filename: 'http://h/w.js?x=1', lineno: 7 }));
    w.dispatchEvent(new Event('messageerror'));
    const ev = (await drainEvents()).filter((x) => x.kind === 'worker_error');
    expect(ev[0]?.data).toMatchObject({ worker: 'grid', message: 'bad', filename: 'http://h/w.js', line: 7 });
    expect(ev[1]?.data).toMatchObject({ worker: 'grid', type: 'messageerror' });
  });
});

describe('route helpers used by the router', () => {
  it('stubLocation based default hash reader works without a target override', () => {
    stubLocation('#/connect');
    diag.configure({ getHash: () => location.hash });
    diag.enable('debug');
    expect(diag.pending()).toBe(1);
  });
});

/** Takes everything the recorder holds, through a capturing sender. */
async function drainEvents() {
  const events: ClientDebugBatch['events'] = [];
  diag.configure({
    send: async (b) => {
      events.push(...b.events);
      return { accepted: b.events.length, dropped: 0 };
    },
  });
  await diag.flushNow();
  return events;
}
