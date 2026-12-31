import type { Summary } from '../api-types/Summary';
import type { AnalyzeResponse } from '../api-types/AnalyzeResponse';
import { defaultAnalysisForm, type AnalysisForm } from './analysis';
import { defaultCreateState, type CreateState } from './createindex';
import { api, onDataState } from './api';
import { CatchUp, FRESH, type DataFreshness, type DataStateEvent } from './staleness';
import { SelectionStore } from './selection.svelte';
import { loadIndexRates, loadRefreshMs, saveRefreshMs } from './prefs';
import type { WindowedList } from './windowed.svelte';
import type { IndexQuery, NodeQuery } from './windows';
// --- stage 5: live events (SSE) ---
import type { EventSection } from '../api-types/EventSection';
import { ALL_SECTIONS, type StreamOptions } from './eventstream';
import { LiveEvents } from './events.svelte';
import { auth } from './auth.svelte';
import { clusterAuth } from './clusterauth.svelte';
import { access } from './access.svelte';

/** While the event stream is live the interval timer only runs as a safety net at this minimum. */
export const SAFETY_NET_MS = 60_000;
export type InvalidateHook = (changed: readonly string[]) => void;
// --- end stage 5 ---

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyList = WindowedList<any, any>;

/**
 * Everything that belongs to one connected cluster view: the summary, the refresh timer,
 * the lists that are on screen, and per-tab UI state. Created when the cluster route is
 * entered and stopped when it is left.
 */
export class ClusterContext {
  readonly id: string;
  summary = $state.raw<Summary | null>(null);
  /** Error of the last summary fetch, null when it succeeded. */
  error = $state.raw<unknown>(null);
  refreshMs = $state(loadRefreshMs());
  refreshing = $state(false);
  lastRefresh = $state<number | null>(null);
  /**
   * What the data on screen is: current, an older cached answer while the server refreshes, or an
   * older answer because the cluster cannot be reached (stale-while-revalidate, ARCHITECTURE 3.7).
   */
  freshness = $state.raw<DataFreshness>(FRESH);
  private readonly catchUp = new CatchUp(() => {
    if (this.running && !document.hidden && !this.blocked) void this.tick(true).then(() => this.schedule());
  });

  readonly indexSelection = new SelectionStore();
  indexView = $state<IndexQuery>({ sort: 'name', dir: 'asc', q: '', health: [], status: [], shardState: [], rates: loadIndexRates(), writing: false });
  nodeView = $state<NodeQuery>({ sort: 'name', dir: 'asc', q: '', role: [], roleMode: 'or', zone: [] });
  /** The Analysis screen's form and last answer: kept while the user visits other tabs; never stored. */
  analysisForm = $state<AnalysisForm>(defaultAnalysisForm());
  analysisResult = $state.raw<{ response: AnalyzeResponse; source: string } | null>(null);
  /** The Create index screen's form, mode, and step: kept while the user visits other tabs; never stored. */
  createState = $state<CreateState>(defaultCreateState());

  private readonly lists = new Set<AnyList>();
  private timer: ReturnType<typeof setTimeout> | undefined;
  private controller: AbortController | undefined;
  private running = false;

  // --- stage 5: live events (SSE); see web/README.md "Live updates" ---
  /** The event stream of this cluster: connection state, event log, unseen counter. */
  readonly live: LiveEvents;
  /** Snapshot version whose changes were applied (by the timer or by an event). */
  private handledVersion = 0;
  private readonly hooks = new Set<InvalidateHook>();
  private readonly listSections = new WeakMap<AnyList, readonly string[]>();
  // --- end stage 5 ---

  constructor(id: string, deps?: { stream?: Partial<StreamOptions> }) {
    this.id = id;
    // --- stage 5 ---
    this.live = new LiveEvents({
      apiBase: this.apiBase,
      onInvalidate: (sections, version, full) => this.applyInvalidation(sections, version, full),
      onFirstHello: (h) => {
        // The stream is ahead of what we hold: fetch, unless a fetch is already on its way.
        if (h.version !== null && h.version !== this.handledVersion && this.controller === undefined) {
          void this.tick(false).then(() => this.schedule());
        }
      },
      onState: () => this.schedule(),
      onAuthLost: () => auth.handleUnauthorized(),
      onClusterAuthLost: () => clusterAuth.mark(this.id),
      ...(deps?.stream ? { stream: deps.stream } : {}),
    });
    // --- end stage 5 ---
  }

  /** Base path of this cluster's API, e.g. `api/c/prod`. */
  get apiBase(): string {
    return `api/c/${encodeURIComponent(this.id)}`;
  }

  /**
   * Registers a list that is on screen; it is refreshed when the snapshot version moves.
   * `sections` (optional) limits event-driven refreshes to those parts of the data
   * (`summary`, `indices`, `nodes`, `grid`); without it the list refreshes on any change.
   */
  register(list: AnyList, sections?: readonly EventSection[]): () => void {
    this.lists.add(list);
    if (sections) this.listSections.set(list, sections);
    return () => this.lists.delete(list);
  }

  /**
   * Calls `hook(changed)` when cluster data changed: for every `invalidate` event with a
   * non-empty `changed`, after a full invalidation (all sections), and when the timer or a
   * manual refresh finds a newer snapshot version (all sections). Not called for versions that
   * were already handled. For views that fetch their own data (Cat, grid); returns the
   * unregister function.
   */
  onInvalidate(hook: InvalidateHook): () => void {
    this.hooks.add(hook);
    return () => this.hooks.delete(hook);
  }

  /** Starts the refresh loop (immediate tick). Returns the stop function. */
  start(): () => void {
    this.running = true;
    // Not before a required sign-in: no data call goes out first (`resume` loads it afterwards).
    if (!this.blocked) void access.load(this.id);
    const onVisibility = () => {
      if (document.hidden) {
        this.live.setHidden(true); // stage 5
        this.cancel();
      } else if (this.running) {
        // Back from the background: is the application session still there? Only then refetch
        // (and reopen the event stream); otherwise the login screen is already showing.
        void auth.checkSession().then((ok) => {
          if (!ok || !this.running || document.hidden) return;
          this.live.setHidden(false);
          return this.tick(false).then(() => this.schedule());
        });
      }
    };
    document.addEventListener('visibilitychange', onVisibility);
    const stopDataState = onDataState((e) => this.noteDataState(e));
    void this.tick(true).then(() => this.schedule());
    this.live.setHidden(document.hidden); // stage 5
    this.syncStream(); // stage 5
    return () => {
      this.running = false;
      document.removeEventListener('visibilitychange', onVisibility);
      stopDataState();
      this.catchUp.cancel();
      this.live.stop(); // stage 5
      this.cancel();
    };
  }

  /** The newest answer of this cluster says how old its data is; after `refreshing` ask again soon. */
  private noteDataState(e: DataStateEvent): void {
    if (e.clusterId !== this.id) return;
    this.freshness = e.state === 'fresh' ? FRESH : { state: e.state, ageSecs: e.ageSecs };
    this.catchUp.note(e.state);
  }

  /** The cluster needs a sign-in: its shell shows the form, so nothing is fetched meanwhile. */
  get blocked(): boolean {
    return clusterAuth.needsSignIn(this.id);
  }

  /** Stops the timer, the in-flight fetch, and the event stream until `resume()`. */
  suspend(): void {
    this.cancel();
    this.live.stop('cluster_unauthenticated');
  }

  /** After a successful cluster sign-in: refetch everything and reopen the event stream. */
  async resume(): Promise<void> {
    this.error = null;
    this.handledVersion = 0;
    void access.load(this.id);
    await this.refreshNow();
  }

  setRefreshMs(ms: number): void {
    this.refreshMs = ms;
    saveRefreshMs(ms);
    this.syncStream(); // stage 5
    this.schedule();
  }

  /** Manual refresh: refetches the summary and the visible windows regardless of the version. */
  async refreshNow(): Promise<void> {
    this.syncStream(); // stage 5: also retries a stream that stopped on an error
    await this.tick(true);
    this.schedule();
  }

  private cancel(): void {
    clearTimeout(this.timer);
    this.timer = undefined;
    this.controller?.abort();
    this.controller = undefined;
    this.refreshing = false;
    this.catchUp.cancel();
  }

  private schedule(): void {
    clearTimeout(this.timer);
    this.timer = undefined;
    if (!this.running || this.refreshMs <= 0 || document.hidden || this.blocked) return;
    this.timer = setTimeout(() => {
      void this.tick(false).then(() => this.schedule());
    }, this.pollMs());
  }

  // --- stage 5: live events ---
  /** Timer period: the selected interval, or only a slow safety net while the stream is live. */
  private pollMs(): number {
    return this.live.connection === 'live' ? Math.max(this.refreshMs, SAFETY_NET_MS) : this.refreshMs;
  }

  /** "Off" closes the stream; any other interval keeps it open (the timer is its fallback). */
  private syncStream(): void {
    if (this.blocked) this.live.stop('cluster_unauthenticated');
    else if (this.running && this.refreshMs > 0) this.live.start();
    else this.live.stop('disabled');
  }

  private fire(changed: readonly string[]): void {
    for (const h of [...this.hooks]) h(changed);
  }

  /** An `invalidate` event (or a full invalidation) from the stream. */
  private applyInvalidation(sections: readonly EventSection[], version: number | null, full: boolean): void {
    if (full) {
      // Continuity cannot be proven: forget what we handled and refetch everything on screen.
      this.handledVersion = 0;
      void this.tick(true).then(() => this.schedule());
      return;
    }
    if (version !== null) {
      if (version <= this.handledVersion) return; // the timer (or an earlier event) had it
      if (typeof document !== 'undefined' && document.hidden) return; // refetched on show by version
      this.handledVersion = version;
    }
    this.lastRefresh = Date.now(); // heartbeat: the data is current as of this version
    if (sections.length === 0) return;
    for (const list of this.lists) {
      const only = this.listSections.get(list);
      if (!only || only.some((x) => sections.includes(x as EventSection))) list.refresh();
    }
    if (sections.includes('summary')) void this.refreshSummary();
    this.fire(sections);
  }

  /** Refetches only the summary (an event said it changed). Never replaces a newer one. */
  private async refreshSummary(): Promise<void> {
    try {
      const s = await api.get<Summary>(`${this.apiBase}/summary`);
      if (this.summary === null || s.version >= this.summary.version) {
        this.summary = s;
        this.error = null;
      }
    } catch (e) {
      this.error = e;
    }
  }
  // --- end stage 5 ---

  private async tick(force: boolean): Promise<void> {
    if (this.blocked) return;
    this.controller?.abort();
    const controller = new AbortController();
    this.controller = controller;
    this.refreshing = true;
    try {
      const s = await api.get<Summary>(`${this.apiBase}/summary`, undefined, controller.signal);
      if (controller.signal.aborted) return;
      this.summary = s;
      this.error = null;
      this.lastRefresh = Date.now();
      for (const list of this.lists) {
        if (force || list.version !== s.version || list.error) list.refresh();
      }
      // stage 5: tell views that fetch their own data, once per version
      const changed = force || s.version !== this.handledVersion;
      this.handledVersion = s.version;
      if (changed) this.fire(ALL_SECTIONS);
    } catch (e) {
      if (controller.signal.aborted) return;
      this.error = e;
    } finally {
      if (this.controller === controller) {
        this.refreshing = false;
        this.controller = undefined;
      }
    }
  }
}
