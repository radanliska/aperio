import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DebugStatus } from '../api-types/DebugStatus';
import { ApiError, api } from './api';
import { RELOAD_MIN_MS, bundleFilename, debug } from './debug.svelte';
import * as diag from './diag';
import { errorBody, json, stubApi, type Call } from './testkit';

const STATUS: DebugStatus = {
  enabled: false,
  level: 'off',
  configured_level: 'debug',
  allow_runtime_toggle: true,
  auto_off_minutes: 30,
  remaining_seconds: null,
  started_at: null,
  buffer_mb: 8,
  buffer_events: 0,
  buffer_bytes: 0,
  dropped_events: 0,
  browser_events: 0,
  uptime_seconds: 100,
  version: '0.1.0',
};
const ON: DebugStatus = { ...STATUS, enabled: true, level: 'debug', remaining_seconds: 1800, started_at: 1_700_000_000_000 };
const TRACE: DebugStatus = { ...ON, level: 'trace' };

let hour = 0;
let level: DebugStatus = STATUS;
const answer = (c: Call): Response | undefined => {
  if (c.path === 'api/debug' && c.method === 'GET') return json(level);
  if (c.path === 'api/debug' && c.method === 'PUT') {
    const b = c.body as { enabled: boolean; level: 'debug' | 'trace' | null };
    level = b.enabled ? { ...ON, level: b.level ?? 'debug' } : STATUS;
    return json(level);
  }
  if (c.path === 'api/debug/client') return json({ accepted: 1, dropped: 0 }, 200, debugHeader(level.enabled ? level.level : null));
  return undefined;
};
const debugHeader = (v: string | null) => (v ? { 'X-Aperio-Debug': v } : undefined);

beforeEach(() => {
  vi.useFakeTimers();
  hour += 3_600_000; // every test starts well after the 10 s reload debounce of the previous one
  vi.setSystemTime(1_700_000_000_000 + hour);
  level = STATUS;
  debug.reset();
});
afterEach(() => {
  debug.reset();
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('load', () => {
  it('stores the status; off keeps the recorder off', async () => {
    stubApi(answer);
    await debug.load();
    expect(debug.status).toEqual(STATUS);
    expect(debug.enabled).toBe(false);
    expect(diag.isOn()).toBe(false);
  });

  it('enabled switches the recorder on at the level of the status', async () => {
    level = TRACE;
    stubApi(answer);
    await debug.load();
    expect(debug.enabled).toBe(true);
    expect(diag.isOn()).toBe(true);
    expect(diag.level()).toBe('trace');
  });

  it('a later answer that says off switches the recorder off and clears its buffer', async () => {
    level = ON;
    stubApi(answer);
    await debug.load();
    diag.record('api', { path: 'api/x', status: 200 });
    expect(diag.pending()).toBeGreaterThan(0);
    level = STATUS;
    await debug.load();
    expect(diag.isOn()).toBe(false);
    expect(diag.pending()).toBe(0);
  });

  it.each([[403], [404], [500]])('a %i leaves the store empty and everything off, with no throw', async (status) => {
    stubApi(() => errorBody('forbidden', 'nope', status));
    await expect(debug.load()).resolves.toBeUndefined();
    expect(debug.status).toBeNull();
    expect(debug.error).toBeInstanceOf(ApiError);
    expect(diag.isOn()).toBe(false);
  });

  it('a network failure leaves the store empty', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => Promise.reject(new TypeError('down'))));
    await debug.load();
    expect(debug.status).toBeNull();
    expect(diag.isOn()).toBe(false);
  });

  it('concurrent loads share one request', async () => {
    const { calls } = stubApi(answer);
    await Promise.all([debug.load(), debug.load()]);
    expect(calls.filter((c) => c.path === 'api/debug')).toHaveLength(1);
  });
});

describe('the X-Aperio-Debug header', () => {
  it('a header while the store thinks off enables the recorder and reloads the status once', async () => {
    level = ON;
    const { calls } = stubApi((c) => (c.path === 'api/c/x/summary' ? json({}, 200, debugHeader('debug')) : answer(c)));
    await debug.load(); // store: on
    debug.reset(); // forget it: the store thinks off
    expect(diag.isOn()).toBe(false);
    await vi.advanceTimersByTimeAsync(RELOAD_MIN_MS + 1); // the last load is old enough: the reload is immediate
    await api.get('api/c/x/summary');
    expect(diag.isOn()).toBe(true);
    await vi.advanceTimersByTimeAsync(1);
    expect(calls.filter((c) => c.path === 'api/debug')).toHaveLength(2);
    expect(debug.enabled).toBe(true);
    // consistent now: further answers reload nothing
    await api.get('api/c/x/summary');
    await api.get('api/c/x/summary');
    await vi.advanceTimersByTimeAsync(RELOAD_MIN_MS * 2);
    expect(calls.filter((c) => c.path === 'api/debug')).toHaveLength(2);
  });

  it('a trace header enables the recorder at trace', async () => {
    stubApi((c) => (c.path === 'api/c/x/summary' ? json({}, 200, debugHeader('trace')) : answer(c)));
    await api.get('api/c/x/summary');
    expect(diag.isOn()).toBe(true);
    expect(diag.level()).toBe('trace');
  });

  it('no header while the store thinks on reloads once, debounced to one per 10 s', async () => {
    level = ON;
    const { calls } = stubApi((c) => (c.path === 'api/c/x/summary' ? json({}) : answer(c)));
    await debug.load(); // a load at t0
    level = STATUS; // someone switched it off
    const loads = () => calls.filter((c) => c.path === 'api/debug').length;
    expect(loads()).toBe(1);
    await api.get('api/c/x/summary'); // header missing: mismatch, but the last load is recent
    await api.get('api/c/x/summary');
    await api.get('api/c/x/summary');
    expect(loads()).toBe(1);
    await vi.advanceTimersByTimeAsync(RELOAD_MIN_MS - 100);
    expect(loads()).toBe(1);
    await vi.advanceTimersByTimeAsync(200);
    expect(loads()).toBe(2); // exactly one reload, at the 10 s mark
    expect(debug.enabled).toBe(false);
    expect(diag.isOn()).toBe(false);
    await api.get('api/c/x/summary');
    await vi.advanceTimersByTimeAsync(RELOAD_MIN_MS * 3);
    expect(loads()).toBe(2);
  });

  it('a missing header while the store is off does nothing', async () => {
    const { calls } = stubApi((c) => (c.path === 'api/c/x/summary' ? json({}) : answer(c)));
    await debug.load();
    await api.get('api/c/x/summary');
    await vi.advanceTimersByTimeAsync(RELOAD_MIN_MS * 3);
    expect(calls.filter((c) => c.path === 'api/debug')).toHaveLength(1);
  });

  it('the answers of GET and PUT api/debug themselves trigger no extra reload', async () => {
    level = ON;
    const { calls } = stubApi((c) => {
      const r = answer(c);
      return r && c.path === 'api/debug' ? new Response(r.body, { status: 200, headers: { 'X-Aperio-Debug': level.enabled ? level.level : '' } }) : r;
    });
    await debug.load();
    await debug.setEnabled(false);
    await vi.advanceTimersByTimeAsync(RELOAD_MIN_MS * 3);
    expect(calls.filter((c) => c.method === 'GET' && c.path === 'api/debug')).toHaveLength(1);
  });

  it('a response without a readable headers object never breaks a request', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ({ ok: true, status: 200, headers: undefined, text: async () => '{"a":1}' })));
    await expect(api.get('api/c/x/summary')).resolves.toEqual({ a: 1 });
  });
});

describe('setEnabled', () => {
  it('switches on at the chosen level and enables the recorder', async () => {
    const { calls } = stubApi(answer);
    await debug.load();
    expect(await debug.setEnabled(true, 'trace')).toBe(true);
    expect(calls.find((c) => c.method === 'PUT')).toMatchObject({ path: 'api/debug', body: { enabled: true, level: 'trace' } });
    expect(calls.find((c) => c.method === 'PUT')?.headers['X-Requested-With']).toBe('aperio');
    expect(debug.status?.level).toBe('trace');
    expect(diag.isOn()).toBe(true);
    expect(diag.level()).toBe('trace');
  });

  it('without a level the configured one is sent', async () => {
    const { calls } = stubApi(answer);
    await debug.load();
    await debug.setEnabled(true);
    expect(calls.find((c) => c.method === 'PUT')?.body).toEqual({ enabled: true, level: 'debug' });
  });

  it('switching off disables the recorder and clears its buffer', async () => {
    stubApi(answer);
    await debug.setEnabled(true);
    diag.record('api', { path: 'a', status: 200 });
    expect(await debug.setEnabled(false)).toBe(true);
    expect(debug.enabled).toBe(false);
    expect(diag.isOn()).toBe(false);
    expect(diag.pending()).toBe(0);
  });

  it('a 403 keeps the status, leaves the recorder alone, and keeps the server message', async () => {
    stubApi((c) => (c.method === 'PUT' ? errorBody('forbidden', 'Runtime changes of debug mode are disabled on this server.', 403) : answer(c)));
    await debug.load();
    expect(await debug.setEnabled(true, 'debug')).toBe(false);
    expect(debug.error).toBeInstanceOf(ApiError);
    expect((debug.error as ApiError).kind).toBe('forbidden');
    expect((debug.error as ApiError).message).toBe('Runtime changes of debug mode are disabled on this server.');
    expect(debug.enabled).toBe(false);
    expect(diag.isOn()).toBe(false);
    expect(debug.busy).toBe(false);
  });
});

describe('remainingSeconds', () => {
  it('is the value of the fetch while no ticker runs, null without one', async () => {
    expect(debug.remainingSeconds).toBeNull();
    level = ON;
    stubApi(answer);
    await debug.load();
    expect(debug.remainingSeconds).toBe(1800);
    await vi.advanceTimersByTimeAsync(5000);
    expect(debug.remainingSeconds).toBe(1800); // no permanent ticker
    expect(vi.getTimerCount()).toBe(1); // only the recorder's flush timer
  });

  it('counts down with the ticker and the ticker stops with the last screen', async () => {
    level = { ...ON, remaining_seconds: 90 };
    stubApi(answer);
    await debug.load();
    const timersBefore = vi.getTimerCount();
    const stop = debug.startTicker();
    const stop2 = debug.startTicker();
    expect(vi.getTimerCount()).toBe(timersBefore + 1);
    await vi.advanceTimersByTimeAsync(3000);
    expect(debug.remainingSeconds).toBe(87);
    stop();
    expect(vi.getTimerCount()).toBe(timersBefore + 1);
    stop2();
    stop2();
    expect(vi.getTimerCount()).toBe(timersBefore);
  });

  it('asks the server once when the countdown reaches 0', async () => {
    level = { ...ON, remaining_seconds: 2 };
    const { calls } = stubApi(answer);
    await debug.load();
    level = STATUS; // the server switched off by itself
    const stop = debug.startTicker();
    await vi.advanceTimersByTimeAsync(2000);
    expect(debug.remainingSeconds).toBe(0);
    await vi.advanceTimersByTimeAsync(RELOAD_MIN_MS + 1000);
    stop();
    expect(calls.filter((c) => c.path === 'api/debug')).toHaveLength(2);
    expect(debug.enabled).toBe(false);
  });
});

describe('bundleFilename', () => {
  it('reads the file name of Content-Disposition, plain and RFC 5987', () => {
    expect(bundleFilename('attachment; filename="aperio-diagnostics-20261108-120000.json"')).toBe('aperio-diagnostics-20261108-120000.json');
    expect(bundleFilename("attachment; filename*=UTF-8''aperio-diagnostics-1.json")).toBe('aperio-diagnostics-1.json');
    expect(bundleFilename('attachment; filename=plain.json')).toBe('plain.json');
  });
  it('falls back to a default and never lets a path through', () => {
    expect(bundleFilename(null)).toBe('aperio-diagnostics.json');
    expect(bundleFilename('attachment')).toBe('aperio-diagnostics.json');
    expect(bundleFilename('attachment; filename="../../etc/passwd"')).toBe('_.._etc_passwd');
  });
});

describe('download', () => {
  function stubDom() {
    const click = vi.fn();
    const anchor: { href: string; download: string; rel: string; click: () => void; remove: () => void } = { href: '', download: '', rel: '', click, remove: vi.fn() };
    vi.stubGlobal('document', { baseURI: 'http://localhost/', createElement: () => anchor, body: { appendChild: vi.fn() } });
    const created: Blob[] = [];
    vi.spyOn(URL, 'createObjectURL').mockImplementation((b) => (created.push(b as Blob), 'blob:fake'));
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    return { anchor, click, created };
  }

  it('flushes the browser events first, then downloads the bundle under the server file name', async () => {
    const dom = stubDom();
    const { calls } = stubApi(answer, (c) =>
      c.path === 'api/debug/bundle'
        ? new Response('{"summary":{},"server_events":[],"browser_events":[]}', {
            headers: { 'Content-Disposition': 'attachment; filename="aperio-diagnostics-20261108.json"', 'Content-Type': 'application/json' },
          })
        : undefined,
    );
    await debug.setEnabled(true);
    diag.record('api', { path: 'api/c/x/summary', status: 200 });
    const name = await debug.download();
    expect(name).toBe('aperio-diagnostics-20261108.json');
    const order = calls.map((c) => `${c.method} ${c.path}`);
    expect(order.indexOf('POST api/debug/client')).toBeGreaterThan(-1);
    expect(order.indexOf('POST api/debug/client')).toBeLessThan(order.indexOf('GET api/debug/bundle'));
    expect(dom.anchor.download).toBe('aperio-diagnostics-20261108.json');
    expect(dom.anchor.href).toBe('blob:fake');
    expect(dom.click).toHaveBeenCalledOnce();
    expect(await dom.created[0]?.text()).toContain('server_events');
    expect(debug.downloading).toBe(false);
  });

  it('a refused bundle sets the error and downloads nothing', async () => {
    const dom = stubDom();
    stubApi(answer, (c) => (c.path === 'api/debug/bundle' ? errorBody('forbidden', 'Not allowed.', 403) : undefined));
    expect(await debug.download()).toBeNull();
    expect((debug.error as ApiError).message).toBe('Not allowed.');
    expect(dom.click).not.toHaveBeenCalled();
    expect(debug.downloading).toBe(false);
  });

  it('bundleUrl resolves against the page base', () => {
    vi.stubGlobal('document', { baseURI: 'https://h.example/aperio/' });
    expect(debug.bundleUrl).toBe('https://h.example/aperio/api/debug/bundle');
  });
});
