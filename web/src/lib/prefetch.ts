/**
 * Background preloading of the cheap list screens of the current cluster, so the server cache is warm
 * when the user opens them. Low priority: two requests at most, one cluster at a time, it backs off on
 * 429/5xx/slow answers, and it stops on any user navigation, when the tab is hidden, or when idle.
 * Only the first window with each screen's default query is fetched. Heavy screens are never listed.
 */
import { api, ApiError } from './api';

export interface PrefetchTask {
  id: string;
  path: string;
  query?: Record<string, string | number | boolean | undefined>;
}

export type PrefetchFetch = (task: PrefetchTask, signal: AbortSignal) => Promise<unknown>;

export interface PrefetchOptions {
  concurrency?: number;
  /** Stop after this long without user activity (ms). */
  idleMs?: number;
  /** An answer slower than this slows the queue down (ms). */
  slowMs?: number;
  /** First back-off delay (ms); doubles up to `maxBackoffMs`. */
  backoffMs?: number;
  maxBackoffMs?: number;
  now?: () => number;
  isHidden?: () => boolean;
}

const FIRST_WINDOW = { offset: 0, limit: 100 };

/** Cheap list endpoints in priority order: nodes, indices, ILM policies, data streams, templates, aliases, snapshots. */
export function prefetchTasks(apiBase: string): PrefetchTask[] {
  return [
    { id: 'nodes', path: `${apiBase}/nodes`, query: { ...FIRST_WINDOW, sort: 'name', dir: 'asc' } },
    { id: 'indices', path: `${apiBase}/indices`, query: { ...FIRST_WINDOW, sort: 'name', dir: 'asc' } },
    { id: 'ilm', path: `${apiBase}/ilm/policies`, query: { ...FIRST_WINDOW } },
    { id: 'data-streams', path: `${apiBase}/data-streams`, query: { ...FIRST_WINDOW } },
    { id: 'templates', path: `${apiBase}/templates/composable`, query: { ...FIRST_WINDOW } },
    { id: 'aliases', path: `${apiBase}/aliases`, query: { ...FIRST_WINDOW } },
    { id: 'snapshots', path: `${apiBase}/repositories` },
  ];
}

export class PrefetchScheduler {
  private readonly queue: PrefetchTask[];
  private readonly run: PrefetchFetch;
  private readonly o: Required<PrefetchOptions>;
  private running = 0;
  private stopped = false;
  private pausedUntil = 0;
  private delay: number;
  private lastActivity: number;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private abort = new AbortController();

  constructor(tasks: PrefetchTask[], run: PrefetchFetch, options: PrefetchOptions = {}) {
    this.queue = [...tasks];
    this.run = run;
    this.o = {
      concurrency: options.concurrency ?? 2,
      idleMs: options.idleMs ?? 10 * 60_000,
      slowMs: options.slowMs ?? 3000,
      backoffMs: options.backoffMs ?? 2000,
      maxBackoffMs: options.maxBackoffMs ?? 60_000,
      now: options.now ?? (() => Date.now()),
      isHidden: options.isHidden ?? (() => typeof document !== 'undefined' && document.hidden),
    };
    this.delay = this.o.backoffMs;
    this.lastActivity = this.o.now();
  }

  get pending(): number {
    return this.queue.length;
  }

  get active(): boolean {
    return !this.stopped;
  }

  /** The user did something: the idle clock restarts. */
  touch(): void {
    this.lastActivity = this.o.now();
  }

  start(): void {
    this.pump();
  }

  /** Drops everything queued and aborts what is in flight (user navigation or click). */
  cancel(): void {
    this.stopped = true;
    this.queue.length = 0;
    this.abort.abort();
    if (this.timer !== undefined) clearTimeout(this.timer);
    this.timer = undefined;
  }

  private pump(): void {
    if (this.stopped) return;
    if (this.o.now() - this.lastActivity > this.o.idleMs) return this.cancel();
    if (this.timer !== undefined) return;
    const wait = Math.max(0, this.pausedUntil - this.o.now());
    if (wait > 0 || this.o.isHidden()) {
      // Hidden tab: keep the queue and look again later; nothing runs meanwhile.
      this.timer = setTimeout(() => {
        this.timer = undefined;
        this.pump();
      }, wait > 0 ? wait : 1000);
      return;
    }
    while (this.running < this.o.concurrency && this.queue.length > 0) {
      const task = this.queue.shift() as PrefetchTask;
      this.running++;
      void this.exec(task);
    }
  }

  private async exec(task: PrefetchTask): Promise<void> {
    const t0 = this.o.now();
    try {
      await this.run(task, this.abort.signal);
      if (this.o.now() - t0 > this.o.slowMs) this.backOff(undefined);
      else this.delay = this.o.backoffMs;
    } catch (e) {
      if (this.stopped) return;
      if (e instanceof ApiError) {
        if (e.status === 429 || e.status >= 500 || e.kind === 'network') this.backOff(e.retryAfterMs);
        // 401/403/400: not prefetchable here; the task is dropped.
        if (e.status === 401) return this.cancel();
      }
    } finally {
      this.running--;
      this.pump();
    }
  }

  private backOff(retryAfterMs: number | undefined): void {
    const wait = retryAfterMs ?? this.delay;
    this.delay = Math.min(this.delay * 2, this.o.maxBackoffMs);
    this.pausedUntil = Math.max(this.pausedUntil, this.o.now() + wait);
  }
}

/** The effective switch: the server's per-cluster value, with a local `ap.prefetch=off` override. */
export function prefetchEnabled(serverValue: boolean | undefined): boolean {
  try {
    if (localStorage.getItem('ap.prefetch') === 'off') return false;
  } catch {
    // storage unavailable
  }
  return serverValue !== false;
}

type IdleScheduler = (cb: () => void) => () => void;

const whenIdle: IdleScheduler = (cb) => {
  if (typeof requestIdleCallback === 'function') {
    const h = requestIdleCallback(cb, { timeout: 3000 });
    return () => cancelIdleCallback(h);
  }
  const t = setTimeout(cb, 1000);
  return () => clearTimeout(t);
};

/**
 * Starts prefetching for one cluster during idle time; returns the stop function. Clicks on the nav
 * tabs, keys, and a hidden tab cancel or pause it.
 */
export function startPrefetch(cluster: string, serverValue: boolean | undefined): () => void {
  if (!prefetchEnabled(serverValue) || typeof document === 'undefined') return () => {};
  const apiBase = `api/c/${encodeURIComponent(cluster)}`;
  const sched = new PrefetchScheduler(prefetchTasks(apiBase), (t, signal) => api.prefetch(t.path, t.query, signal));
  const cancelIdle = whenIdle(() => sched.start());
  const onClick = (ev: Event) => {
    const el = ev.target instanceof Element ? ev.target.closest('nav, [role="tablist"], [role="tab"], a[href^="#"]') : null;
    if (el) sched.cancel();
    else sched.touch();
  };
  const onKey = () => sched.touch();
  document.addEventListener('click', onClick, true);
  document.addEventListener('keydown', onKey, true);
  return () => {
    cancelIdle();
    sched.cancel();
    document.removeEventListener('click', onClick, true);
    document.removeEventListener('keydown', onKey, true);
  };
}
