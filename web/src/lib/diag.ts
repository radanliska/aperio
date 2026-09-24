/**
 * Browser event recorder of the extended debug mode (the "Diagnostics" screen).
 *
 * Framework free. While debug mode is OFF this module does nothing: `record` returns on its first
 * line, no timer runs, no listener is installed, nothing is buffered. While it is ON, events are
 * kept in a small bounded in-memory ring (never in localStorage, sessionStorage, or IndexedDB) and
 * posted in small batches to `api/debug/client`, so the diagnostic bundle of the server also holds
 * what the browser saw.
 *
 * What an event may hold: flat string / number / boolean / null values, at most 20 keys, strings cut
 * to 300 characters. Never a request or response body, a header, a cookie, a password, or the value
 * of a query-string parameter. Paths go through `routePath` first, which keeps the cluster id and
 * the endpoint name and replaces everything after them (index names, node names, repository names)
 * by `*`.
 *
 * Callers on a hot path guard with `isOn()` before they build the data object, so the off path
 * allocates nothing:  `if (isOn()) record('api', { ... })`.
 */
import type { ClientDebugAck } from '../api-types/ClientDebugAck';
import type { ClientDebugBatch } from '../api-types/ClientDebugBatch';
import type { ClientDebugEvent } from '../api-types/ClientDebugEvent';
import { parseHash } from './route';

export type DiagLevel = 'debug' | 'trace';
export type DiagKind = 'api' | 'sse' | 'worker_error' | 'error' | 'rejection' | 'route';
export type DiagValue = string | number | boolean | null;
export type DiagData = Record<string, DiagValue>;

export const LIMITS = {
  /** Events kept in the ring. */
  maxEvents: 500,
  /** Serialized size kept in the ring (JSON characters, about bytes). */
  maxBytes: 256 * 1024,
  /** One POST: at most this many events ... */
  batchEvents: 50,
  /** ... and about this many serialized bytes. */
  batchBytes: 32 * 1024,
  /** Wait before a pending buffer is sent. */
  flushMs: 10_000,
  /** Strings in an event are cut to this length. */
  maxString: 300,
  /** Keys per event. */
  maxKeys: 20,
} as const;

/** Keys that are never recorded, whatever they hold (a last line of defense; callers do not use them). */
const FORBIDDEN_KEY = /pass(word)?|secret|authorization|cookie|token|credential|header|body|query|stack/i;

// ----- sanitizing -----

/** Cuts a string to `LIMITS.maxString` characters. */
export function clip(s: string): string {
  return s.length > LIMITS.maxString ? s.slice(0, LIMITS.maxString) : s;
}

/** Flat, bounded copy of `data`: only string / number / boolean / null values, at most 20 keys. */
export function sanitize(data: Record<string, unknown>): DiagData {
  const out: DiagData = {};
  let n = 0;
  for (const key in data) {
    if (n >= LIMITS.maxKeys) break;
    if (!Object.prototype.hasOwnProperty.call(data, key) || FORBIDDEN_KEY.test(key)) continue;
    const v = data[key];
    let value: DiagValue;
    if (typeof v === 'string') value = clip(v);
    else if (typeof v === 'number') value = Number.isFinite(v) ? v : null;
    else if (typeof v === 'boolean' || v === null) value = v;
    else continue; // undefined, objects, functions, symbols, bigints
    out[clip(key)] = value;
    n++;
  }
  return out;
}

/** `m.<token>` of a typed URL shortened to `m.` + the first 6 characters + `...`; other ids unchanged. */
export function shortCluster(id: string): string {
  return id.startsWith('m.') ? `m.${id.slice(2, 8)}...` : id;
}

/**
 * A route-like form of a request URL or path: no origin, no query, no fragment, no sub-path before
 * `api`. For `api/c/<id>/<resource>/...` the cluster id is kept (a manual token shortened), the
 * resource is kept, and every segment after it is `*`. Other paths keep their first three
 * segments and replace the rest by `*`.
 */
export function routePath(urlOrPath: string): string {
  let p = urlOrPath;
  const scheme = /^[a-z][a-z0-9+.-]*:\/\/[^/?#]*/i.exec(p);
  if (scheme) p = p.slice(scheme[0].length);
  const cut = p.search(/[?#]/);
  if (cut >= 0) p = p.slice(0, cut);
  let segs = p.split('/').filter((s) => s.length > 0);
  const api = segs.indexOf('api');
  if (api > 0) segs = segs.slice(api);
  if (segs[0] === 'api' && segs[1] === 'c' && segs.length >= 3) {
    segs = segs.map((s, i) => (i === 2 ? shortCluster(safeDecode(s)) : i >= 4 ? '*' : s));
  } else {
    segs = segs.map((s, i) => (i >= 3 ? '*' : s));
  }
  return segs.join('/');
}

function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

// ----- state -----

interface Stored {
  event: ClientDebugEvent;
  size: number;
}

export interface DiagConfig {
  /** Posts one batch (through the api wrapper, not recorded, no redirect on 401). */
  send?: ((batch: ClientDebugBatch) => Promise<ClientDebugAck>) | undefined;
  now?: (() => number) | undefined;
  setTimer?: ((fn: () => void, ms: number) => unknown) | undefined;
  clearTimer?: ((handle: unknown) => void) | undefined;
  /** Where the global `error`, `unhandledrejection`, and `hashchange` listeners go (default `window`). */
  target?: EventTargetLike | undefined;
  /** Current hash, for `route` events (default `location.hash`). */
  getHash?: (() => string) | undefined;
}

export interface EventTargetLike {
  addEventListener(type: string, listener: (e: Event) => void): void;
  removeEventListener(type: string, listener: (e: Event) => void): void;
}

let on = false;
let currentLevel: DiagLevel = 'debug';
let ring: Stored[] = [];
let ringBytes = 0;
let droppedLocal = 0;
let timer: unknown = null;
let chain: Promise<void> = Promise.resolve();
let epoch = 0; // bumped on disable, so a flush in flight does not continue into a new session

let send: DiagConfig['send'];
let nowFn: () => number = () => Date.now();
let setTimer: (fn: () => void, ms: number) => unknown = (fn, ms) => setTimeout(fn, ms);
let clearTimer: (handle: unknown) => void = (h) => clearTimeout(h as ReturnType<typeof setTimeout>);
let targetOverride: EventTargetLike | undefined;
let getHash: () => string = () => (typeof location === 'undefined' ? '' : location.hash);

/** Test and wiring hook: replaces the injectable parts (omitted keys keep their value). */
export function configure(cfg: DiagConfig): void {
  if ('send' in cfg) send = cfg.send;
  if (cfg.now) nowFn = cfg.now;
  if (cfg.setTimer) setTimer = cfg.setTimer;
  if (cfg.clearTimer) clearTimer = cfg.clearTimer;
  if ('target' in cfg) targetOverride = cfg.target;
  if (cfg.getHash) getHash = cfg.getHash;
}

/** Switches the recorder off and restores the defaults (tests). */
export function reset(): void {
  disable();
  send = undefined;
  nowFn = () => Date.now();
  setTimer = (fn, ms) => setTimeout(fn, ms);
  clearTimer = (h) => clearTimeout(h as ReturnType<typeof setTimeout>);
  targetOverride = undefined;
  getHash = () => (typeof location === 'undefined' ? '' : location.hash);
  chain = Promise.resolve();
}

export function isOn(): boolean {
  return on;
}

export function level(): DiagLevel {
  return currentLevel;
}

/** Milliseconds clock for durations (the same clock as the event timestamps). */
export function now(): number {
  return nowFn();
}

/** Events held in the ring right now (the Diagnostics screen and the tests). */
export function pending(): number {
  return ring.length;
}

export function pendingBytes(): number {
  return ringBytes;
}

/** Events the ring pushed out because it was full, since the switch-on. */
export function dropped(): number {
  return droppedLocal;
}

// ----- enable / disable -----

export function enable(lvl: DiagLevel = 'debug'): void {
  currentLevel = lvl;
  if (on) return;
  on = true;
  droppedLocal = 0;
  installListeners();
  recordRoute();
}

/** Switches off: the buffer is cleared, the timer stopped, the listeners removed. */
export function disable(): void {
  if (!on && ring.length === 0 && timer === null) return;
  on = false;
  epoch++;
  removeListeners();
  if (timer !== null) {
    clearTimer(timer);
    timer = null;
  }
  ring = [];
  ringBytes = 0;
  droppedLocal = 0;
}

// ----- recording -----

/** Records one event. An absolute no-op while debug mode is off. */
export function record(kind: DiagKind, data: Record<string, unknown>): void {
  if (!on) return;
  try {
    const event: ClientDebugEvent = { t: nowFn(), kind, data: sanitize(data) };
    const size = JSON.stringify(event).length;
    ring.push({ event, size });
    ringBytes += size;
    while (ring.length > LIMITS.maxEvents || (ringBytes > LIMITS.maxBytes && ring.length > 1)) {
      const old = ring.shift();
      if (!old) break;
      ringBytes -= old.size;
      droppedLocal++;
    }
    schedule();
  } catch {
    // the recorder must never break the app
  }
}

// ----- flushing -----

function schedule(): void {
  if (timer !== null || !on || !send || ring.length === 0) return;
  timer = setTimer(() => {
    timer = null;
    if (!on) return;
    chain = chain.then(() => drain(false));
  }, LIMITS.flushMs);
}

/** Takes the next batch (at most 50 events and about 32 KB) off the front of the ring. */
function takeBatch(): ClientDebugEvent[] {
  let n = 0;
  let bytes = 0;
  while (n < ring.length && n < LIMITS.batchEvents) {
    const size = ring[n]?.size ?? 0;
    if (n > 0 && bytes + size > LIMITS.batchBytes) break;
    bytes += size;
    n++;
  }
  const taken = ring.splice(0, n);
  for (const s of taken) ringBytes -= s.size;
  return taken.map((s) => s.event);
}

/**
 * Sends one batch (`all` false: the periodic flush) or every pending batch one after the other
 * (`all` true: before a download). A failed batch is dropped, never retried: the recorder must not
 * hammer a server that refuses it. Never throws.
 */
async function drain(all: boolean): Promise<void> {
  const session = epoch;
  try {
    while (on && session === epoch && ring.length > 0 && send) {
      const events = takeBatch();
      const ack = await send({ events });
      if (!all || ack.accepted === 0) break; // refused or rate limited: stop here
    }
  } catch {
    // swallowed: the events of that batch are gone
  } finally {
    if (on && session === epoch) schedule();
  }
}

/**
 * Sends everything that is buffered (several batches if needed) and resolves when done, so a
 * diagnostic bundle downloaded right after holds the newest browser events. Never rejects.
 */
export function flushNow(): Promise<void> {
  if (!on) return Promise.resolve();
  if (timer !== null) {
    clearTimer(timer);
    timer = null;
  }
  chain = chain.then(() => drain(true));
  return chain;
}

// ----- global listeners (only while on) -----

function target(): EventTargetLike | undefined {
  if (targetOverride) return targetOverride;
  return typeof window === 'undefined' ? undefined : window;
}

function onError(e: Event): void {
  const ev = e as Partial<ErrorEvent>;
  record('error', {
    message: typeof ev.message === 'string' ? ev.message : 'error',
    filename: typeof ev.filename === 'string' ? stripQuery(ev.filename) : null,
    line: typeof ev.lineno === 'number' ? ev.lineno : null,
    col: typeof ev.colno === 'number' ? ev.colno : null,
  });
}

function onRejection(e: Event): void {
  const reason = (e as Partial<PromiseRejectionEvent>).reason as unknown;
  record('rejection', { message: reasonMessage(reason), type: reason instanceof Error ? reason.name : typeof reason });
}

function onHashChange(): void {
  recordRoute();
}

function reasonMessage(reason: unknown): string {
  if (reason instanceof Error) return reason.message;
  if (typeof reason === 'string') return reason;
  return 'non-error rejection';
}

function stripQuery(url: string): string {
  const i = url.search(/[?#]/);
  return i < 0 ? url : url.slice(0, i);
}

function installListeners(): void {
  const t = target();
  if (!t) return;
  t.addEventListener('error', onError);
  t.addEventListener('unhandledrejection', onRejection);
  t.addEventListener('hashchange', onHashChange);
}

function removeListeners(): void {
  const t = target();
  if (!t) return;
  t.removeEventListener('error', onError);
  t.removeEventListener('unhandledrejection', onRejection);
  t.removeEventListener('hashchange', onHashChange);
}

/** Records the current hash route: its name, the (shortened) cluster id, and the tab; never the argument or a query. */
function recordRoute(): void {
  let hash = '';
  try {
    hash = getHash();
  } catch {
    // no location
  }
  const r = parseHash(hash);
  if (r.name === 'cluster') record('route', { route: 'cluster', cluster: shortCluster(r.cluster), tab: r.tab, has_arg: r.arg !== undefined });
  else record('route', { route: r.name });
}

/**
 * Attaches the error listeners to a Web Worker the app created; only the message, file name,
 * and line are recorded. Cheap and safe to call always: the handlers are no-ops while debug is off.
 */
export function watchWorker(worker: EventTargetLike, name: string): void {
  worker.addEventListener('error', (e) => {
    if (!on) return;
    const ev = e as Partial<ErrorEvent>;
    record('worker_error', {
      worker: name,
      type: 'error',
      message: typeof ev.message === 'string' ? ev.message : 'worker error',
      filename: typeof ev.filename === 'string' ? stripQuery(ev.filename) : null,
      line: typeof ev.lineno === 'number' ? ev.lineno : null,
    });
  });
  worker.addEventListener('messageerror', () => {
    if (on) record('worker_error', { worker: name, type: 'messageerror', message: 'a message could not be deserialized' });
  });
}
