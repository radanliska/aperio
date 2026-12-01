import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { EventSection } from '../api-types/EventSection';
import type { SseChange } from '../api-types/SseChange';
import type { SseHello } from '../api-types/SseHello';
import {
  ALL_SECTIONS,
  EventStreamClient,
  backoffDelay,
  probeUrl,
  type ConnectionState,
  type EventSourceLike,
  type ProbeResult,
  type StreamHandlers,
  type StreamReason,
} from './eventstream';

class FakeES implements EventSourceLike {
  static all: FakeES[] = [];
  readyState = 0;
  closed = false;
  private readonly listeners = new Map<string, Array<(e: Event) => void>>();
  constructor(readonly url: string) {
    FakeES.all.push(this);
  }
  addEventListener(type: string, l: (e: Event) => void): void {
    const arr = this.listeners.get(type) ?? [];
    arr.push(l);
    this.listeners.set(type, arr);
  }
  close(): void {
    this.closed = true;
    this.readyState = 2;
  }
  emit(type: string, data?: unknown): void {
    const e = new Event(type);
    if (data !== undefined) Object.assign(e, { data: JSON.stringify(data) });
    for (const l of this.listeners.get(type) ?? []) l(e);
  }
  open(): void {
    this.readyState = 1;
    this.emit('open');
  }
  hello(version: number | null, epoch = 1): void {
    this.emit('hello', { version, epoch, refresh_interval_ms: 1000 } satisfies SseHello);
  }
  invalidate(version: number, changed: EventSection[] = ['indices']): void {
    this.emit('invalidate', { version, changed });
  }
  change(version: number, name = 'idx'): void {
    this.emit('change', {
      version,
      taken_at: 1000 + version,
      events: [{ kind: 'index_deleted', name }],
      omitted: [],
    } satisfies SseChange);
  }
  /** The browser lost the connection; `closed` = it gave up instead of retrying. */
  connError(closed = false): void {
    this.readyState = closed ? 2 : 0;
    this.emit('error');
  }
}

interface Log {
  states: Array<[ConnectionState, StreamReason | null]>;
  invalidations: Array<{ sections: readonly EventSection[]; version: number | null; full: boolean }>;
  changes: Array<{ version: number; backlog: boolean }>;
  lost: string[];
  authLost: number;
  clusterAuthLost: number;
  firstHello: SseHello[];
}

function setup(probe?: (url: string) => Promise<ProbeResult>, random = () => 1) {
  FakeES.all = [];
  const log: Log = { states: [], invalidations: [], changes: [], lost: [], authLost: 0, clusterAuthLost: 0, firstHello: [] };
  const handlers: StreamHandlers = {
    onState: (s, r) => log.states.push([s, r]),
    onInvalidate: (sections, version, full) => log.invalidations.push({ sections, version, full }),
    onFirstHello: (h) => log.firstHello.push(h),
    onChange: (c, backlog) => log.changes.push({ version: c.version, backlog }),
    onHistoryLost: (r) => log.lost.push(r),
    onAuthLost: () => log.authLost++,
    onClusterAuthLost: () => log.clusterAuthLost++,
  };
  const client = new EventStreamClient(handlers, {
    url: 'http://x/api/c/a/events',
    createSource: (u) => new FakeES(u),
    probe: probe ?? (() => Promise.resolve({ status: 500 })),
    random,
  });
  const es = () => FakeES.all[FakeES.all.length - 1]!;
  return { client, log, es };
}

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe('backoffDelay', () => {
  it('doubles from 1 s up to the 30 s cap and jitters between half and full', () => {
    expect([0, 1, 2, 3, 4, 5, 6, 20].map((a) => backoffDelay(a, () => 1))).toEqual([
      1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000,
    ]);
    expect(backoffDelay(2, () => 0)).toBe(2000);
    expect(backoffDelay(0, () => 0.5)).toBe(750);
  });
});

describe('connecting and live', () => {
  it('goes connecting -> live on hello and reports the first hello once', () => {
    const { client, log, es } = setup();
    client.start();
    expect(client.state).toBe('connecting');
    es().open();
    es().hello(5);
    expect(client.state).toBe('live');
    expect(log.states.map((s) => s[0])).toEqual(['connecting', 'live']);
    expect(log.firstHello).toHaveLength(1);
    expect(log.invalidations).toEqual([]);
    expect(client.lastVersion).toBe(5);
  });

  it('start() is idempotent while open', () => {
    const { client } = setup();
    client.start();
    client.start();
    expect(FakeES.all).toHaveLength(1);
  });

  it('ignores events of a closed source and after stop()', () => {
    const { client, log, es } = setup();
    client.start();
    const first = es();
    first.hello(1);
    client.stop();
    expect(first.closed).toBe(true);
    expect(client.state).toBe('off');
    expect(client.reason).toBe('disabled');
    first.invalidate(2);
    expect(log.invalidations).toEqual([]);
  });
});

describe('continuity of invalidate messages', () => {
  it('passes consecutive versions through with their sections and drops duplicates', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    es().invalidate(6, ['indices', 'summary']);
    es().invalidate(6, ['indices']);
    es().invalidate(7, []);
    expect(log.invalidations).toEqual([
      { sections: ['indices', 'summary'], version: 6, full: false },
      { sections: [], version: 7, full: false },
    ]);
  });

  it('turns a version gap into a full invalidation', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    es().invalidate(8, ['nodes']);
    expect(log.invalidations).toEqual([{ sections: ALL_SECTIONS, version: 8, full: true }]);
  });

  it('turns a version regression into a full invalidation', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    es().invalidate(3);
    expect(log.invalidations).toEqual([{ sections: ALL_SECTIONS, version: 3, full: true }]);
  });

  it('a reset message invalidates everything and reports lost history', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    es().emit('reset', { version: 9, reason: 'nobody was listening' });
    expect(log.invalidations).toEqual([{ sections: ALL_SECTIONS, version: 9, full: true }]);
    expect(log.lost).toHaveLength(1);
    es().invalidate(10);
    expect(log.invalidations[1]).toEqual({ sections: ['indices'], version: 10, full: false });
  });

  it('a changed epoch in a later hello is treated like reset', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5, 1);
    es().connError(true); // browser gave up, then we reconnect ourselves
    return vi.advanceTimersByTimeAsync(0).then(async () => {
      await vi.advanceTimersByTimeAsync(2000);
      es().hello(2, 2);
      expect(log.invalidations).toEqual([{ sections: ALL_SECTIONS, version: 2, full: true }]);
      expect(log.lost).toHaveLength(1);
    });
  });
});

describe('change messages', () => {
  it('flags the connect-time replay as backlog and dedupes by version', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    es().change(3);
    es().change(5);
    es().change(5); // duplicate
    es().invalidate(6);
    es().change(6);
    expect(log.changes).toEqual([
      { version: 3, backlog: true },
      { version: 5, backlog: true },
      { version: 6, backlog: false },
    ]);
  });

  it('does not deliver replayed versions again after a reconnect', async () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    es().change(4);
    es().change(5);
    es().connError(true);
    await vi.advanceTimersByTimeAsync(3000);
    es().hello(7);
    es().change(5); // replayed
    es().change(6);
    es().change(7);
    expect(log.changes.map((c) => c.version)).toEqual([4, 5, 6, 7]);
    // versions after the first connect are not backlog (they happened while we were away)
    expect(log.changes.slice(2).every((c) => !c.backlog)).toBe(true);
  });
});

describe('reconnect', () => {
  it('lets the browser retry once (Last-Event-ID) and expects a merged invalidate', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    const source = es();
    source.connError(false); // CONNECTING: the browser retries by itself
    expect(client.state).toBe('reconnecting');
    expect(FakeES.all).toHaveLength(1);
    expect(source.closed).toBe(false);
    source.open();
    source.hello(8); // we missed 6..8
    source.change(7);
    source.change(8);
    source.invalidate(8, ['indices', 'nodes']); // merged: a jump is fine
    expect(client.state).toBe('live');
    expect(log.invalidations).toEqual([{ sections: ['indices', 'nodes'], version: 8, full: false }]);
    expect(log.changes.map((c) => c.version)).toEqual([7, 8]);
  });

  it('a browser retry that finds nothing missed needs no invalidation', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    es().connError(false);
    es().hello(5);
    expect(client.state).toBe('live');
    expect(log.invalidations).toEqual([]);
  });

  it('takes over with its own backoff when the browser retry fails too', async () => {
    const { client, log, es } = setup(undefined, () => 1);
    client.start();
    es().hello(5);
    const first = es();
    first.connError(false);
    first.connError(false); // the retry failed again
    expect(first.closed).toBe(true);
    expect(client.state).toBe('reconnecting');
    expect(FakeES.all).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(999);
    expect(FakeES.all).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(2);
    expect(FakeES.all).toHaveLength(2);
    // a new EventSource has no Last-Event-ID: a different version means full invalidation
    es().hello(9);
    expect(client.state).toBe('live');
    expect(log.invalidations).toEqual([{ sections: ALL_SECTIONS, version: 9, full: true }]);
  });

  it('takes over when the browser retry never answers', async () => {
    const { client, es } = setup();
    client.start();
    es().hello(5);
    es().connError(false);
    await vi.advanceTimersByTimeAsync(10_001);
    expect(FakeES.all[0]!.closed).toBe(true); // the watchdog gave up on the browser retry
    expect(FakeES.all).toHaveLength(1); // our own retry (1 s) has not fired yet
    await vi.advanceTimersByTimeAsync(1000);
    expect(FakeES.all).toHaveLength(2);
  });

  it('a short outage with the same epoch and version needs no invalidation', async () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    es().connError(true);
    await vi.advanceTimersByTimeAsync(2000);
    es().hello(5);
    expect(log.invalidations).toEqual([]);
    expect(client.state).toBe('live');
  });

  it('an outage longer than a minute always invalidates everything', async () => {
    const { client, log, es } = setup(undefined, () => 1);
    client.start();
    es().hello(5);
    es().connError(true);
    // keep failing for over a minute
    for (let i = 0; i < 6; i++) {
      await vi.advanceTimersByTimeAsync(31_000);
      if (FakeES.all.length > i + 1) es().connError(true);
    }
    await vi.advanceTimersByTimeAsync(31_000);
    es().hello(5);
    expect(log.invalidations).toEqual([{ sections: ALL_SECTIONS, version: 5, full: true }]);
    expect(client.state).toBe('live');
  });

  it('backs off exponentially up to the cap and resets after a hello', async () => {
    const { client, es } = setup(undefined, () => 1);
    client.start();
    es().hello(1);
    const attempts: number[] = [];
    es().connError(true);
    let last = FakeES.all.length;
    for (let i = 0; i < 8; i++) {
      let waited = 0;
      while (FakeES.all.length === last && waited < 40_000) {
        await vi.advanceTimersByTimeAsync(500);
        waited += 500;
      }
      attempts.push(waited);
      last = FakeES.all.length;
      es().connError(true);
    }
    expect(attempts).toEqual([1000, 2000, 4000, 8000, 16_000, 30_000, 30_000, 30_000]);
    // a successful hello resets the attempt counter
    await vi.advanceTimersByTimeAsync(30_000);
    es().hello(1);
    es().connError(true);
    const n = FakeES.all.length;
    await vi.advanceTimersByTimeAsync(1001);
    expect(FakeES.all.length).toBe(n + 1);
    void client;
  });
});

describe('failures that EventSource cannot describe (probe)', () => {
  it('401 without es: tells the app the session is gone and stays off', async () => {
    const { client, log, es } = setup(() => Promise.resolve({ status: 401 }));
    client.start();
    es().connError(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(log.authLost).toBe(1);
    expect(client.state).toBe('off');
    expect(client.reason).toBe('unauthorized');
    await vi.advanceTimersByTimeAsync(60_000);
    expect(FakeES.all).toHaveLength(1);
  });

  it('401 with es / 403: off with a reason, no retry, no login redirect; start() tries again', async () => {
    let status = 401;
    const { client, log, es } = setup(() => Promise.resolve({ status, es: status === 401 }));
    client.start();
    es().connError(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(log.authLost).toBe(0);
    expect(client.state).toBe('off');
    expect(client.reason).toBe('unauthorized');
    await vi.advanceTimersByTimeAsync(60_000);
    expect(FakeES.all).toHaveLength(1);
    client.start();
    expect(FakeES.all).toHaveLength(2);
    status = 403;
    es().connError(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(client.reason).toBe('forbidden');
  });

  it('429: shows too_many_streams and waits at least 15 s (or Retry-After)', async () => {
    let retryAfterMs: number | undefined;
    const { client, es } = setup(() => Promise.resolve({ status: 429, retryAfterMs }), () => 0);
    client.start();
    es().connError(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(client.state).toBe('reconnecting');
    expect(client.reason).toBe('too_many_streams');
    await vi.advanceTimersByTimeAsync(14_000);
    expect(FakeES.all).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1500);
    expect(FakeES.all).toHaveLength(2);
    retryAfterMs = 40_000;
    es().connError(true);
    await vi.advanceTimersByTimeAsync(0);
    await vi.advanceTimersByTimeAsync(39_000);
    expect(FakeES.all).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(1500);
    expect(FakeES.all).toHaveLength(3);
  });

  it('5xx or unreachable: plain backoff', async () => {
    const { client, es } = setup(() => Promise.resolve({ status: 503 }), () => 1);
    client.start();
    es().connError(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(client.state).toBe('reconnecting');
    expect(client.reason).toBe('unreachable');
    await vi.advanceTimersByTimeAsync(1001);
    expect(FakeES.all).toHaveLength(2);
  });

  it('a probe answer that arrives after stop() is ignored', async () => {
    let resolve!: (r: ProbeResult) => void;
    const { client, log, es } = setup(() => new Promise((r) => (resolve = r)));
    client.start();
    es().connError(true);
    client.stop();
    resolve({ status: 401 });
    await vi.advanceTimersByTimeAsync(0);
    expect(log.authLost).toBe(0);
  });
});

describe('server error messages', () => {
  it('session_expired ends the stream and signals the login flow', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(1);
    es().emit('error', { kind: 'session_expired', message: 'x' });
    expect(client.state).toBe('off');
    expect(client.reason).toBe('session_expired');
    expect(log.authLost).toBe(1);
    expect(es().closed).toBe(true);
  });

  it('unauthorized from ES stops the stream without a login redirect', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(1);
    es().emit('error', { kind: 'unauthorized', message: 'x' });
    expect(client.state).toBe('off');
    expect(client.reason).toBe('unauthorized');
    expect(log.authLost).toBe(0);
  });
});

describe('cluster_unauthenticated (modes basic and none)', () => {
  it('the in-stream error event stops the stream and asks for the cluster sign-in, not the application login', () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(1);
    es().emit('error', { kind: 'cluster_unauthenticated', message: 'Sign in to the cluster.' });
    expect(client.state).toBe('off');
    expect(client.reason).toBe('cluster_unauthenticated');
    expect(log.clusterAuthLost).toBe(1);
    expect(log.authLost).toBe(0);
    expect(es().closed).toBe(true);
  });

  it('a 401 cluster_unauthenticated probe answer does the same and does not retry; start() tries again', async () => {
    const { client, log, es } = setup(() => Promise.resolve({ status: 401, es: false, clusterUnauthenticated: true }));
    client.start();
    es().connError(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(client.state).toBe('off');
    expect(client.reason).toBe('cluster_unauthenticated');
    expect(log.clusterAuthLost).toBe(1);
    expect(log.authLost).toBe(0);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(FakeES.all).toHaveLength(1);
    client.start();
    expect(FakeES.all).toHaveLength(2);
  });

  it('wins over `es` when ES rejected the cluster credentials (basic mode)', async () => {
    const { client, log, es } = setup(() => Promise.resolve({ status: 401, es: true, clusterUnauthenticated: true }));
    client.start();
    es().connError(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(client.reason).toBe('cluster_unauthenticated');
    expect(log.clusterAuthLost).toBe(1);
  });

  it('the default probe reads the kind of the error body', async () => {
    const body = JSON.stringify({ error: { kind: 'cluster_unauthenticated', message: 'x' } });
    vi.stubGlobal('fetch', vi.fn(async () => new Response(body, { status: 401 })));
    const res = await probeUrl('http://x/api/c/a/events');
    vi.unstubAllGlobals();
    expect(res).toMatchObject({ status: 401, clusterUnauthenticated: true });
  });
});

describe('hidden tabs', () => {
  it('closes the stream after 2 minutes hidden and reopens on show', async () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    const first = es();
    client.setHidden(true);
    await vi.advanceTimersByTimeAsync(119_000);
    expect(client.state).toBe('live');
    await vi.advanceTimersByTimeAsync(2000);
    expect(client.state).toBe('off');
    expect(client.reason).toBe('hidden');
    expect(first.closed).toBe(true);
    client.setHidden(false);
    expect(FakeES.all).toHaveLength(2);
    es().hello(5);
    // nothing happened while the stream was closed: the same version proves continuity
    expect(log.invalidations).toEqual([]);
    expect(client.state).toBe('live');
  });

  it('reopening after the tab was away shows a full invalidation when the version moved', async () => {
    const { client, log, es } = setup();
    client.start();
    es().hello(5);
    client.setHidden(true);
    await vi.advanceTimersByTimeAsync(130_000);
    client.setHidden(false);
    es().hello(9);
    expect(log.invalidations).toEqual([{ sections: ALL_SECTIONS, version: 9, full: true }]);
  });

  it('a short hide keeps the stream', async () => {
    const { client, es } = setup();
    client.start();
    es().hello(5);
    client.setHidden(true);
    await vi.advanceTimersByTimeAsync(60_000);
    client.setHidden(false);
    await vi.advanceTimersByTimeAsync(120_000);
    expect(client.state).toBe('live');
    expect(FakeES.all).toHaveLength(1);
  });

  it('stays closed while hidden-closed even if start() is called again', async () => {
    const { client } = setup();
    client.start();
    client.setHidden(true);
    await vi.advanceTimersByTimeAsync(121_000);
    client.start();
    expect(FakeES.all).toHaveLength(1);
    client.setHidden(false);
    expect(FakeES.all).toHaveLength(2);
  });
});

describe('eventsUrl', () => {
  it('adds the tab id as the query parameter `tab` (EventSource cannot set headers)', async () => {
    const { eventsUrl } = await import('./eventstream');
    const { getTabId } = await import('./tabid');
    const u = new URL(eventsUrl('api/c/prod'), 'http://x/');
    expect(u.pathname).toMatch(/api\/c\/prod\/events$/);
    expect(u.searchParams.get('tab')).toBe(getTabId());
    expect([...u.searchParams.keys()]).toEqual(['tab']);
  });
});
