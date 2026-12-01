/**
 * SSE client for `GET api/c/{c}/events` (ARCHITECTURE 5.5): connection state machine,
 * reconnect with exponential backoff and jitter, and continuity tracking. Framework free
 * (no Svelte, no DOM beyond the injected EventSource), so it is unit tested with a fake
 * EventSource and fake timers.
 *
 * Reconnect strategy. EventSource retries by itself after a dropped connection and then sends
 * `Last-Event-ID`, so the server can replay exactly what was missed. We allow that browser
 * retry ONCE while the stream was live. If it fails (or the browser gives up), we close the
 * source and reconnect on our own schedule (1 s doubling to 30 s, with jitter). A new
 * EventSource cannot send `Last-Event-ID`, so continuity is then proven by the client from
 * `hello` (`epoch`, `version`): anything it cannot prove invalidates everything.
 *
 * EventSource hides HTTP statuses. When the browser gives up (readyState CLOSED: any non-200
 * answer such as 401 or 429) we ask the same URL once with fetch to learn the status.
 */
import type { EventSection } from '../api-types/EventSection';
import type { SseChange } from '../api-types/SseChange';
import type { SseError } from '../api-types/SseError';
import type { SseHello } from '../api-types/SseHello';
import type { SseInvalidate } from '../api-types/SseInvalidate';
import type { SseReset } from '../api-types/SseReset';
import { apiUrl, parseErrorBody } from './api';
import { getTabId } from './tabid';
import { isOn as diagOn, record as diagRecord, routePath } from './diag';

export type ConnectionState = 'connecting' | 'live' | 'reconnecting' | 'off';

/** Why the stream is `off` or why it is retrying (shown in the tooltip). */
export type StreamReason =
  | 'disabled'
  | 'hidden'
  | 'unauthorized'
  | 'cluster_unauthenticated'
  | 'forbidden'
  | 'session_expired'
  | 'too_many_streams'
  | 'unreachable'
  | 'history_lost';

export const ALL_SECTIONS: readonly EventSection[] = ['summary', 'indices', 'nodes', 'grid'];

/** The part of the browser EventSource that the client uses. */
export interface EventSourceLike {
  readonly readyState: number;
  close(): void;
  addEventListener(type: string, listener: (e: Event) => void): void;
}

export const ES_CONNECTING = 0;
export const ES_CLOSED = 2;

export interface ProbeResult {
  /** HTTP status; 0 when the server could not be reached. */
  status: number;
  retryAfterMs?: number | undefined;
  /** True for a 401 that carries `error.es`: Elasticsearch, not our session, said no. */
  es?: boolean | undefined;
  /** True for a 401 `cluster_unauthenticated`: the cluster (mode basic or none) needs credentials. */
  clusterUnauthenticated?: boolean | undefined;
  message?: string | undefined;
}

export interface StreamHandlers {
  onState(state: ConnectionState, reason: StreamReason | null): void;
  /**
   * Something changed: the sections that differ, or all of them when `full` (continuity could
   * not be proven). `version` is null when the server has no snapshot.
   */
  onInvalidate(sections: readonly EventSection[], version: number | null, full: boolean): void;
  /** First `hello` of this client: the caller may compare `version` with what it holds. */
  onFirstHello?(hello: SseHello): void;
  /** A `change` message that was not delivered before; `backlog` is true for the connect-time replay. */
  onChange(change: SseChange, backlog: boolean): void;
  /** Earlier events are gone (server restart or `reset`): the log may have a hole. */
  onHistoryLost(reason: string): void;
  /** Our own session is gone (401 without `es`, `session_expired`): go to the login screen. */
  onAuthLost(): void;
  /**
   * The cluster needs credentials (401 `cluster_unauthenticated`, or the in-stream error event of
   * that kind): the caller shows that cluster's sign-in form (or the "no authentication" notice).
   * The stream is off with reason `cluster_unauthenticated`; `start()` retries it.
   */
  onClusterAuthLost?(): void;
}

export interface StreamOptions {
  url: string;
  createSource?: (url: string) => EventSourceLike;
  probe?: (url: string) => Promise<ProbeResult>;
  random?: () => number;
  now?: () => number;
  baseDelayMs?: number;
  maxDelayMs?: number;
  /** Minimum wait after a 429. */
  tooManyStreamsMs?: number;
  /** Close the stream when the tab was hidden this long. */
  hiddenCloseMs?: number;
  /** After a connection loss this long, always invalidate everything on reconnect. */
  outageFullMs?: number;
  /** Time the browser's own retry gets before we take over. */
  nativeRetryMs?: number;
}

/** Equal-jitter exponential backoff: between half and all of `min(cap, base * 2^attempt)`. */
export function backoffDelay(attempt: number, random: () => number, base = 1000, cap = 30_000): number {
  const exp = Math.min(cap, base * 2 ** Math.min(attempt, 30));
  return Math.round(exp / 2 + random() * (exp / 2));
}

function parseRetryAfter(v: string | null): number | undefined {
  if (!v) return undefined;
  const s = Number(v);
  return Number.isFinite(s) && s >= 0 ? Math.min(s, 300) * 1000 : undefined;
}

/** Learns the HTTP status of the events URL after the browser gave up on it. */
export async function probeUrl(url: string): Promise<ProbeResult> {
  const controller = new AbortController();
  try {
    const res = await fetch(url, {
      credentials: 'same-origin',
      signal: controller.signal,
      headers: { Accept: 'text/event-stream' },
    });
    if (res.ok) {
      controller.abort(); // it works now; we only wanted the status
      return { status: res.status };
    }
    // An unreadable body cannot tell the kinds of 401 apart: treat it as unreachable, never as "session gone".
    const text = await res.text().then(
      (t) => t,
      () => null,
    );
    if (text === null) return { status: 0 };
    const parsed = parseErrorBody(text);
    return {
      status: res.status,
      retryAfterMs: parseRetryAfter(res.headers.get('retry-after')),
      es: parsed?.es !== undefined,
      clusterUnauthenticated: parsed?.serverKind === 'cluster_unauthenticated',
      message: parsed?.message,
    };
  } catch {
    return { status: 0 };
  }
}

function parseData<T>(e: Event): T | null {
  const data = (e as MessageEvent).data;
  if (typeof data !== 'string') return null;
  try {
    const v: unknown = JSON.parse(data);
    return typeof v === 'object' && v !== null ? (v as T) : null;
  } catch {
    return null;
  }
}

export class EventStreamClient {
  private readonly url: string;
  private readonly createSource: (url: string) => EventSourceLike;
  private readonly probe: (url: string) => Promise<ProbeResult>;
  private readonly random: () => number;
  private readonly now: () => number;
  private readonly base: number;
  private readonly cap: number;
  private readonly tooManyMs: number;
  private readonly hiddenCloseMs: number;
  private readonly outageFullMs: number;
  private readonly nativeRetryMs: number;

  private source: EventSourceLike | null = null;
  /** Bumped on every open/close so late callbacks of an old source are ignored. */
  private gen = 0;
  private wanted = false;
  private st: ConnectionState = 'off';
  private why: StreamReason | null = 'disabled';
  private attempt = 0;
  private retryTimer: ReturnType<typeof setTimeout> | undefined;
  private watchdog: ReturnType<typeof setTimeout> | undefined;
  private hiddenTimer: ReturnType<typeof setTimeout> | undefined;
  private hiddenClosed = false;
  private nativeRetried = false;
  /** The current EventSource object reconnects with Last-Event-ID (browser retry in progress). */
  private resumed = false;
  private awaitingReplay = false;
  private everLive = false;
  private lostSince: number | null = null;

  // continuity
  private epoch: number | null = null;
  private version: number | null = null;
  private changeVersion = 0;
  private helloVersion: number | null = null;
  private backlogMode = false;

  constructor(
    private readonly handlers: StreamHandlers,
    opts: StreamOptions,
  ) {
    this.url = opts.url;
    this.createSource = opts.createSource ?? ((u) => new EventSource(u, { withCredentials: false }));
    this.probe = opts.probe ?? probeUrl;
    this.random = opts.random ?? Math.random;
    this.now = opts.now ?? Date.now;
    this.base = opts.baseDelayMs ?? 1000;
    this.cap = opts.maxDelayMs ?? 30_000;
    this.tooManyMs = opts.tooManyStreamsMs ?? 15_000;
    this.hiddenCloseMs = opts.hiddenCloseMs ?? 120_000;
    this.outageFullMs = opts.outageFullMs ?? 60_000;
    this.nativeRetryMs = opts.nativeRetryMs ?? 10_000;
  }

  get state(): ConnectionState {
    return this.st;
  }
  get reason(): StreamReason | null {
    return this.why;
  }
  /** Latest snapshot version seen on the stream (null before the first). */
  get lastVersion(): number | null {
    return this.version;
  }

  /** Opens the stream. After an error stop (`unauthorized`, `forbidden`, ...) this tries again. */
  start(): void {
    if (this.wanted && this.st !== 'off') return;
    this.wanted = true;
    if (this.hiddenClosed) return; // reopens on setHidden(false)
    this.open();
  }

  /** Closes the stream for good until `start()`. */
  stop(reason: StreamReason = 'disabled'): void {
    this.wanted = false;
    this.teardown();
    clearTimeout(this.hiddenTimer);
    this.hiddenTimer = undefined;
    this.hiddenClosed = false;
    this.setState('off', reason);
  }

  /** Tab visibility. A tab hidden for `hiddenCloseMs` closes the stream; showing it reopens. */
  setHidden(hidden: boolean): void {
    clearTimeout(this.hiddenTimer);
    this.hiddenTimer = undefined;
    if (hidden) {
      if (this.wanted && this.st !== 'off') {
        this.hiddenTimer = setTimeout(() => {
          this.hiddenTimer = undefined;
          this.teardown();
          this.lostSince ??= this.now();
          this.hiddenClosed = true;
          this.setState('off', 'hidden');
        }, this.hiddenCloseMs);
      }
    } else if (this.hiddenClosed) {
      this.hiddenClosed = false;
      if (this.wanted) this.open();
    }
  }

  // ----- connection -----

  private open(): void {
    this.teardown();
    const gen = ++this.gen;
    this.resumed = false;
    this.nativeRetried = false;
    this.awaitingReplay = false;
    this.setState(this.everLive ? 'reconnecting' : 'connecting', null);
    let es: EventSourceLike;
    try {
      es = this.createSource(this.url);
    } catch {
      this.scheduleRetry('unreachable');
      return;
    }
    this.source = es;
    const on = (type: string, fn: (e: Event) => void) =>
      es.addEventListener(type, (e) => {
        if (gen === this.gen && this.source === es) fn(e);
      });
    on('open', () => {
      clearTimeout(this.watchdog);
      this.watchdog = undefined;
    });
    on('hello', (e) => {
      const d = parseData<SseHello>(e);
      if (d) this.onHello(d);
    });
    on('invalidate', (e) => {
      const d = parseData<SseInvalidate>(e);
      if (d) this.onInvalidate(d);
    });
    on('change', (e) => {
      const d = parseData<SseChange>(e);
      if (d) this.onChange(d);
    });
    on('reset', (e) => {
      const d = parseData<SseReset>(e);
      if (d) this.onReset(d);
    });
    on('error', (e) => {
      // The named `error` event of the protocol and the connection error share one name.
      if (typeof (e as MessageEvent).data === 'string') {
        const d = parseData<SseError>(e);
        if (d) this.onServerError(d);
      } else {
        this.onConnectionError(es);
      }
    });
  }

  private teardown(): void {
    this.gen++;
    clearTimeout(this.retryTimer);
    clearTimeout(this.watchdog);
    this.retryTimer = this.watchdog = undefined;
    const es = this.source;
    this.source = null;
    es?.close();
  }

  private setState(state: ConnectionState, reason: StreamReason | null): void {
    if (this.st === state && this.why === reason) return;
    this.st = state;
    this.why = reason;
    this.note({ event: 'state', state, reason });
    this.handlers.onState(state, reason);
  }

  /** Extended debug mode: an `sse` event (a no-op while it is off; the path has no query). */
  private note(data: Record<string, string | number | boolean | null>): void {
    if (!diagOn()) return;
    diagRecord('sse', { path: routePath(this.url), attempt: this.attempt, ...data });
  }

  private onConnectionError(es: EventSourceLike): void {
    this.note({ event: 'connection_error', ready_state: es.readyState });
    if (es.readyState === ES_CLOSED) {
      // The browser gave up: a non-200 answer or a wrong content type. Find out which.
      this.teardown();
      this.lostSince ??= this.now();
      this.setState('reconnecting', this.why);
      void this.diagnose();
      return;
    }
    // CONNECTING: the browser retries on its own (with Last-Event-ID). Allow that once while live.
    if (this.st === 'live' && !this.nativeRetried) {
      this.nativeRetried = true;
      this.resumed = true;
      this.lostSince = this.now();
      this.setState('reconnecting', null);
      clearTimeout(this.watchdog);
      this.watchdog = setTimeout(() => this.failOver('unreachable'), this.nativeRetryMs);
      return;
    }
    this.failOver('unreachable');
  }

  /** Close the current source and reconnect on our own schedule. */
  private failOver(reason: StreamReason): void {
    this.teardown();
    this.lostSince ??= this.now();
    this.scheduleRetry(reason);
  }

  private scheduleRetry(reason: StreamReason, minDelayMs = 0): void {
    if (!this.wanted) return;
    const delay = Math.max(minDelayMs, backoffDelay(this.attempt, this.random, this.base, this.cap));
    this.attempt++;
    this.setState('reconnecting', reason);
    clearTimeout(this.retryTimer);
    this.retryTimer = setTimeout(() => {
      this.retryTimer = undefined;
      if (this.wanted) this.open();
    }, delay);
  }

  private async diagnose(): Promise<void> {
    const gen = this.gen;
    const res = await this.probe(this.url);
    if (gen !== this.gen || !this.wanted) return;
    this.note({ event: 'probe', status: res.status, retry_after_ms: res.retryAfterMs ?? null });
    if (res.status === 401 && res.clusterUnauthenticated) {
      this.stop('cluster_unauthenticated');
      this.handlers.onClusterAuthLost?.();
    } else if (res.status === 401 && !res.es) {
      this.stop('unauthorized');
      this.handlers.onAuthLost();
    } else if (res.status === 401) {
      this.haltForError('unauthorized');
    } else if (res.status === 403) {
      this.haltForError('forbidden');
    } else if (res.status === 429) {
      this.scheduleRetry('too_many_streams', Math.max(res.retryAfterMs ?? 0, this.tooManyMs));
    } else {
      this.scheduleRetry('unreachable');
    }
  }

  /** Elasticsearch rejected the credentials: retrying cannot help until the user acts. */
  private haltForError(reason: 'unauthorized' | 'forbidden'): void {
    this.teardown();
    this.setState('off', reason);
  }

  private onServerError(d: SseError): void {
    this.note({ event: 'server_error', kind: d.kind });
    if (d.kind === 'session_expired') {
      this.stop('session_expired');
      this.handlers.onAuthLost();
    } else if (d.kind === 'cluster_unauthenticated') {
      // Modes basic and none: the cluster (not our session) needs credentials.
      this.stop('cluster_unauthenticated');
      this.handlers.onClusterAuthLost?.();
    } else if (d.kind === 'forbidden') {
      this.haltForError('forbidden');
    } else {
      this.haltForError('unauthorized');
    }
  }

  // ----- messages -----

  private onHello(h: SseHello): void {
    clearTimeout(this.watchdog);
    this.watchdog = undefined;
    const first = this.epoch === null;
    let full: 'epoch' | 'outage' | 'reconnect' | null = null;
    if (!first) {
      if (h.epoch !== this.epoch) full = 'epoch';
      else if (this.lostSince !== null && this.now() - this.lostSince > this.outageFullMs) full = 'outage';
      else if (!this.resumed && h.version !== this.version) full = 'reconnect';
    }
    this.lostSince = null;
    this.attempt = 0;
    this.nativeRetried = false;
    this.everLive = true;
    this.epoch = h.epoch;
    this.helloVersion = h.version;
    this.backlogMode = first || full === 'epoch';
    if (full === 'epoch') {
      this.changeVersion = 0;
      this.handlers.onHistoryLost('The server restarted or released its cache; earlier events are gone.');
    }
    if (full) {
      this.version = h.version;
      this.awaitingReplay = false;
    } else if (this.resumed && h.version !== this.version) {
      this.awaitingReplay = true; // a merged invalidate (or a reset) follows
    } else {
      this.awaitingReplay = false;
      if (h.version !== null) this.version = h.version;
    }
    this.resumed = false;
    this.setState('live', null);
    if (first) this.handlers.onFirstHello?.(h);
    if (full) this.handlers.onInvalidate(ALL_SECTIONS, h.version, true);
  }

  private onInvalidate(d: SseInvalidate): void {
    const last = this.version;
    if (last !== null && d.version === last && !this.awaitingReplay) return; // duplicate
    let full = false;
    if (last !== null && d.version < last) full = true;
    else if (last !== null && d.version > last + 1 && !this.awaitingReplay) full = true;
    this.awaitingReplay = false;
    this.version = d.version;
    if (full) this.handlers.onInvalidate(ALL_SECTIONS, d.version, true);
    else this.handlers.onInvalidate(d.changed, d.version, false);
  }

  private onChange(c: SseChange): void {
    if (c.version <= this.changeVersion) return; // replayed or duplicate
    this.changeVersion = c.version;
    const backlog = this.backlogMode && this.helloVersion !== null && c.version <= this.helloVersion;
    this.handlers.onChange(c, backlog);
  }

  private onReset(d: SseReset): void {
    this.awaitingReplay = false;
    this.version = d.version;
    this.changeVersion = Math.min(this.changeVersion, d.version - 1);
    this.note({ event: 'reset', reason: d.reason });
    this.handlers.onHistoryLost(`The event history was reset by the server (${d.reason}); some events may be missing.`);
    this.handlers.onInvalidate(ALL_SECTIONS, d.version, true);
  }
}

/** URL of the event stream of a cluster, resolved against the page base. */
export function eventsUrl(apiBase: string): string {
  // EventSource cannot set headers: the tab id travels as a query parameter (this route only).
  return apiUrl(`${apiBase}/events`, { tab: getTabId() });
}
