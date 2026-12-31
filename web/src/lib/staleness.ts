/**
 * Stale-while-revalidate on the client (ARCHITECTURE 3.7).
 *
 * The server answers list reads from its cache at once, even when the cache is past its refresh
 * interval, and refreshes in the background. Every such answer carries `X-Aperio-Data-State`:
 *
 * - `fresh`: the data is current.
 * - `refreshing`: an older cached answer, a refresh is running; ask again in a moment.
 * - `unreachable`: an older cached answer and the last refresh failed (cluster not reachable).
 *
 * The screens keep showing what they hold (no loader) and swap in the new rows when they arrive.
 * This module holds the pure parts: the header parsing, the notice texts, and the catch-up timer
 * that asks again after a `refreshing` answer.
 */

export type DataState = 'fresh' | 'refreshing' | 'unreachable';

export interface DataStateEvent {
  clusterId: string | undefined;
  state: DataState;
  /** Whole seconds the data is old (0 when it was fetched for the request). */
  ageSecs: number;
}

/** What the data on screen is: the state and its age. */
export interface DataFreshness {
  state: DataState;
  ageSecs: number;
}

export const FRESH: DataFreshness = { state: 'fresh', ageSecs: 0 };

/** The state in a header value; null for anything unknown (a server without the header). */
export function parseDataState(value: string | null | undefined): DataState | null {
  return value === 'fresh' || value === 'refreshing' || value === 'unreachable' ? value : null;
}

/** Whole seconds of the `X-Aperio-Data-Age` header value (0 when it is missing or not a number). */
export function parseAgeSecs(value: string | null | undefined): number {
  if (!value) return 0;
  const n = Number(value);
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : 0;
}

/** "45 s", "3 min", "2 h": the age in the largest whole unit that is at least 1. */
export function formatAge(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min`;
  return `${Math.floor(s / 3600)} h`;
}

export interface StaleNotice {
  /** Short text of the top bar. */
  label: string;
  /** Longer text for the tooltip and assistive technology. */
  detail: string;
  /** `warn` when the cluster could not be reached. */
  level: 'info' | 'warn';
}

/** The notice for stale data, or null when the data is current (or only a second old). */
export function staleNotice(f: DataFreshness): StaleNotice | null {
  if (f.state === 'unreachable') {
    return {
      label: `Cluster unreachable, data is ${formatAge(f.ageSecs)} old`,
      detail:
        'Aperio could not refresh the data from Elasticsearch, so it shows the last answer it has. It keeps trying and updates the screen when the cluster answers.',
      level: 'warn',
    };
  }
  if (f.state === 'refreshing') {
    return {
      label: `Refreshing, data from ${formatAge(f.ageSecs)} ago`,
      detail: 'Showing the last answer while Aperio fetches the new one from Elasticsearch; the screen updates when it arrives.',
      level: 'info',
    };
  }
  return null;
}

/** Waits before the 1st, 2nd, ... catch-up request after a `refreshing` answer. */
export const CATCH_UP_DELAYS_MS: readonly number[] = [800, 1500, 2500, 4000, 6000, 10000];

export interface CatchUpTimers {
  set: (fn: () => void, ms: number) => unknown;
  clear: (handle: unknown) => void;
}

const REAL_TIMERS: CatchUpTimers = {
  set: (fn, ms) => setTimeout(fn, ms),
  clear: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
};

/**
 * Asks for the data again after a `refreshing` answer, with growing waits, until an answer is
 * `fresh` or the waits run out (then the normal refresh timer and the event stream carry on). An
 * `unreachable` answer stops it: asking faster does not help, the normal pace does.
 */
export class CatchUp {
  private attempt = 0;
  private handle: unknown = undefined;
  private scheduled = false;

  constructor(
    private readonly run: () => void,
    private readonly timers: CatchUpTimers = REAL_TIMERS,
    private readonly delays: readonly number[] = CATCH_UP_DELAYS_MS,
  ) {}

  /** A fresh answer, an unreachable one, or a refreshing one arrived. */
  note(state: DataState): void {
    if (state === 'refreshing') {
      if (this.scheduled) return;
      const wait = this.delays[this.attempt];
      if (wait === undefined) return; // out of waits: the normal timer takes over
      this.attempt++;
      this.scheduled = true;
      this.handle = this.timers.set(() => {
        this.scheduled = false;
        this.handle = undefined;
        this.run();
      }, wait);
      return;
    }
    if (state === 'fresh') this.attempt = 0;
    this.cancel();
  }

  /** Drops a pending request (the view is left, or the tab is hidden). */
  cancel(): void {
    if (this.handle !== undefined) this.timers.clear(this.handle);
    this.handle = undefined;
    this.scheduled = false;
  }

  /** True while a catch-up request is waiting. */
  get pending(): boolean {
    return this.scheduled;
  }
}
