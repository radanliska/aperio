/**
 * Client side of the shard grid: fetches the chunks that cover the viewport, holds them under
 * a budget, and answers the lookups the canvas and the tooltip need.
 *
 * - The view calls `setView(level, range)` on every scroll or zoom; fetching is throttled and
 *   requests that are not needed any more are aborted (AbortController per request).
 * - A cheap probe (1 row x 1 column) learns `matched` and the column count, which the view
 *   needs before it can compute the geometry.
 * - Chunks of the previous zoom level stay available for drawing (coarse placeholder) until
 *   the current level is complete, then they are dropped.
 * - A changed snapshot version marks everything stale; the visible chunks are refetched and
 *   replaced one by one, so the grid never blanks out. `refresh()` has the shape the
 *   `ClusterContext` refresh loop expects (`version`, `error`, `refresh()`).
 * - Browsers revalidate `ETag` responses on their own (`private, no-cache`), so refetching an
 *   unchanged chunk costs a 304.
 * - The rate layer (`metric: 'rate'`) changes with time, not with the snapshot version: every
 *   refresh first feeds the shared counter sample (`rates/indices?limit=1`, the same call and
 *   single-flight cache as the Rates screen), then re-probes, and held chunks of an older
 *   refresh count as stale (`rateGen`) so the visible ones are refetched in place.
 */

import type { GridResponse } from '../api-types/GridResponse';
import { api } from './api';
import {
  COL_CHUNK,
  chooseEvictions,
  chunkKey,
  chunkParams,
  decodeGrid,
  filterKey,
  neededChunks,
  probeParams,
  rowChunkSize,
  type Chunk,
  type ChunkRef,
  type GridFilter,
  type Level,
  type Range,
} from './grid';

interface Held {
  chunk: Chunk;
  levelKey: string;
  queryKey: string;
  used: number;
  /** Refresh counter of the rate layer when the chunk was requested (0 for the other layers). */
  rateGen: number;
}

const MAX_PARALLEL = 6;
const THROTTLE_MS = 90;

export class GridStore {
  /** Indices after the filter; null until the first probe answered. */
  matched = $state<number | null>(null);
  /** Indices in the snapshot. */
  total = $state(0);
  /** Columns in unit space: nodes plus the pseudo column. */
  nodeCols = $state(0);
  /** Latest snapshot version seen. */
  version = $state<number | null>(null);
  error = $state<unknown>(null);
  /** Requests in flight (probe included). */
  pending = $state(0);
  /** Rate layer only: whether the server had two fresh counter samples at the last probe; null otherwise. */
  rateReady = $state<boolean | null>(null);
  /** Rate layer only: seconds the rates are averaged over. */
  rateWindowS = $state<number | null>(null);

  private readonly apiBase: string;
  private readonly onChange: () => void;
  private filter: GridFilter;
  private qKey: string;
  private readonly held = new Map<string, Held>();
  private readonly inflight = new Map<string, AbortController>();
  private readonly failed = new Set<string>();
  private readonly nameMap = new Map<number, (string | null)[]>();
  private view: { level: Level; range: Range } | null = null;
  private clock = 0;
  private lastSync = 0;
  private syncTimer: ReturnType<typeof setTimeout> | undefined;
  private probeController: AbortController | undefined;
  private generation = 0;
  private rateGen = 0;
  private destroyed = false;

  constructor(apiBase: string, filter: GridFilter, onChange: () => void) {
    this.apiBase = apiBase;
    this.filter = filter;
    this.qKey = filterKey(filter);
    this.onChange = onChange;
    void this.probe();
  }

  /** Entries held right now (tests and diagnostics). */
  get heldTiles(): number {
    let n = 0;
    for (const h of this.held.values()) if (h.chunk.kind === 'agg') n += h.chunk.size;
    return n;
  }

  get heldCells(): number {
    let n = 0;
    for (const h of this.held.values()) if (h.chunk.kind === 'slice') n += h.chunk.size;
    return n;
  }

  get heldChunks(): number {
    return this.held.size;
  }

  /** Applies a new filter or sort: drops everything and probes again. */
  setFilter(filter: GridFilter): void {
    const key = filterKey(filter);
    if (key === this.qKey || this.destroyed) return;
    this.filter = filter;
    this.qKey = key;
    this.generation++;
    this.abortAll();
    this.held.clear();
    this.failed.clear();
    this.error = null;
    this.matched = null;
    this.rateReady = null;
    this.rateWindowS = null;
    this.onChange();
    void this.probe();
  }

  /** Tells the store what is on screen. */
  setView(level: Level, range: Range): void {
    this.view = { level, range };
    this.scheduleSync();
  }

  /** Probes again and refetches the visible chunks when the snapshot moved (or on error). */
  refresh(): void {
    if (this.destroyed) return;
    this.failed.clear();
    this.error = null;
    void this.probe();
  }

  /** Aborts everything in flight and stops timers. */
  destroy(): void {
    this.destroyed = true;
    clearTimeout(this.syncTimer);
    this.generation++;
    this.abortAll();
    this.held.clear();
  }

  /**
   * Chunks to draw at `level`: chunks of other levels first (placeholders), then the current
   * level on top. Cheap: the caller clips against the viewport.
   */
  drawables(level: Level): Chunk[] {
    const other: Chunk[] = [];
    const current: Chunk[] = [];
    for (const h of this.held.values()) {
      if (h.queryKey !== this.qKey) continue;
      (h.levelKey === level.key ? current : other).push(h.chunk);
    }
    return other.concat(current);
  }

  /** The held chunk that has displayed cell (r, d) of `level`, or undefined. */
  chunkAt(level: Level, r: number, d: number): Chunk | undefined {
    const ref: ChunkRef = { rowChunk: Math.floor(r / rowChunkSize(level)), colChunk: Math.floor(d / COL_CHUNK) };
    const h = this.held.get(chunkKey(level, this.qKey, ref));
    if (h) h.used = ++this.clock;
    return h?.chunk;
  }

  /** The chunk that holds the row labels of displayed row `r` (any column chunk of that row chunk). */
  rowChunk(level: Level, r: number, preferColChunk: number): Chunk | undefined {
    const rowChunk = Math.floor(r / rowChunkSize(level));
    const prefer = this.held.get(chunkKey(level, this.qKey, { rowChunk, colChunk: preferColChunk }));
    if (prefer) return prefer.chunk;
    return this.held.get(chunkKey(level, this.qKey, { rowChunk, colChunk: 0 }))?.chunk;
  }

  /** Name of displayed column `d` at node bucket `m` (null = the unassigned pseudo column), undefined while unknown. */
  colName(m: number, d: number): string | null | undefined {
    return this.nameMap.get(m)?.[d];
  }

  /** True when every chunk the current view needs is held and fresh. */
  get complete(): boolean {
    const v = this.view;
    if (!v) return false;
    return neededChunks(v.level, v.range).every((ref) => {
      const h = this.held.get(chunkKey(v.level, this.qKey, ref));
      return h !== undefined && this.isFresh(h);
    });
  }

  /** A held chunk is current when it is of the latest snapshot and, for the rate layer, of the latest refresh. */
  private isFresh(h: Held): boolean {
    return h.chunk.version === this.version && h.rateGen === this.rateGen;
  }

  // ---------------------------------------------------------------------------------------

  private abortAll(): void {
    this.probeController?.abort();
    this.probeController = undefined;
    for (const c of this.inflight.values()) c.abort();
    this.inflight.clear();
    this.pending = 0;
  }

  private async probe(): Promise<void> {
    this.probeController?.abort();
    const controller = new AbortController();
    this.probeController = controller;
    const gen = this.generation;
    this.pending++;
    try {
      if (this.filter.metric === 'rate') await this.feedRates(controller.signal);
      const resp = await api.get<GridResponse>(`${this.apiBase}/grid`, probeParams(this.filter), controller.signal);
      if (gen !== this.generation || controller.signal.aborted) return;
      this.error = null;
      if (this.filter.metric === 'rate') this.rateGen++;
      this.accept(resp, undefined);
      this.scheduleSync(true);
    } catch (e) {
      if (controller.signal.aborted || gen !== this.generation) return;
      this.error = e;
      this.onChange();
    } finally {
      if (this.probeController === controller) this.probeController = undefined;
      if (gen === this.generation) this.pending = Math.max(0, this.pending - 1);
      else if (!this.destroyed) this.pending = this.inflight.size;
    }
  }

  /**
   * Offers a fresh counter sample to the server before a rate probe: the grid itself never calls
   * Elasticsearch. A failure (no right to read the counters) is not an error here; the grid then
   * answers "not ready" and the default colors stay.
   */
  private async feedRates(signal: AbortSignal): Promise<void> {
    try {
      await api.get(`${this.apiBase}/rates/indices`, { limit: 1 }, signal);
    } catch {
      /* the grid answers rate_ready: false */
    }
  }

  /** Records matched/columns/version of an answer; `held` is the chunk when it carries data. */
  private accept(resp: GridResponse, chunk: Chunk | undefined): void {
    if (this.version !== null && resp.version !== this.version) {
      // A different snapshot: everything held is stale until replaced; drop what is not on screen.
      this.dropInvisible();
    }
    this.version = resp.version;
    this.total = resp.total;
    this.matched = resp.matched;
    this.nodeCols = resp.cols.total;
    if (resp.metric === 'rate') {
      this.rateReady = resp.rate_ready === true;
      this.rateWindowS = resp.rate_window_s ?? null;
    }
    if (chunk) {
      let names = this.nameMap.get(chunk.nodeBucket);
      if (!names) {
        names = [];
        this.nameMap.set(chunk.nodeBucket, names);
        if (this.nameMap.size > 4) this.nameMap.delete(this.nameMap.keys().next().value as number);
      }
      for (let i = 0; i < chunk.names.length; i++) names[chunk.colStart + i] = chunk.names[i] ?? null;
    }
    this.onChange();
  }

  private dropInvisible(): void {
    const v = this.view;
    const keep = new Set<string>();
    if (v) for (const ref of neededChunks(v.level, v.range)) keep.add(chunkKey(v.level, this.qKey, ref));
    for (const key of [...this.held.keys()]) if (!keep.has(key)) this.held.delete(key);
  }

  private scheduleSync(immediate = false): void {
    if (this.destroyed) return;
    const now = performance.now();
    const wait = immediate ? 0 : Math.max(0, this.lastSync + THROTTLE_MS - now);
    if (wait === 0) {
      clearTimeout(this.syncTimer);
      this.syncTimer = undefined;
      this.sync();
    } else if (this.syncTimer === undefined) {
      this.syncTimer = setTimeout(() => {
        this.syncTimer = undefined;
        this.sync();
      }, wait);
    }
  }

  private sync(): void {
    const v = this.view;
    if (!v || this.destroyed || this.matched === null) return;
    this.lastSync = performance.now();
    const { level, range } = v;
    const refs = neededChunks(level, range);
    const wanted = new Map<string, ChunkRef>();
    for (const ref of refs) wanted.set(chunkKey(level, this.qKey, ref), ref);

    // Requests nobody needs any more.
    for (const [key, controller] of this.inflight) {
      if (!wanted.has(key)) {
        controller.abort();
        this.inflight.delete(key);
      }
    }
    this.pending = this.inflight.size + (this.probeController ? 1 : 0);

    if (this.error) return; // wait for refresh(): never hammer a failing server

    for (const [key, ref] of wanted) {
      if (this.inflight.size >= MAX_PARALLEL) break;
      if (this.inflight.has(key) || this.failed.has(key)) continue;
      const h = this.held.get(key);
      if (h && this.isFresh(h)) {
        h.used = ++this.clock;
        continue;
      }
      void this.fetchChunk(level, ref, key);
    }
    this.pending = this.inflight.size + (this.probeController ? 1 : 0);
    this.tidy(wanted);
  }

  private async fetchChunk(level: Level, ref: ChunkRef, key: string): Promise<void> {
    const controller = new AbortController();
    this.inflight.set(key, controller);
    const gen = this.generation;
    const qKey = this.qKey;
    const rateGen = this.rateGen;
    try {
      const resp = await api.get<GridResponse>(
        `${this.apiBase}/grid`,
        chunkParams(level, this.filter, ref),
        controller.signal,
      );
      if (gen !== this.generation || controller.signal.aborted) return;
      const chunk = decodeGrid(resp, key);
      this.accept(resp, chunk);
      this.held.set(key, { chunk, levelKey: level.key, queryKey: qKey, used: ++this.clock, rateGen });
      this.onChange();
    } catch (e) {
      if (controller.signal.aborted || gen !== this.generation) return;
      this.failed.add(key);
      this.error = e;
      this.onChange();
    } finally {
      if (this.inflight.get(key) === controller) this.inflight.delete(key);
      if (gen === this.generation) {
        this.pending = this.inflight.size + (this.probeController ? 1 : 0);
        this.scheduleSync(true);
      }
    }
  }

  /** Drops placeholders of other levels once the current one is complete, then enforces the budgets. */
  private tidy(wanted: Map<string, ChunkRef>): void {
    const v = this.view;
    if (!v) return;
    let complete = wanted.size > 0;
    for (const key of wanted.keys()) {
      const h = this.held.get(key);
      if (!h || !this.isFresh(h)) complete = false;
    }
    if (complete) {
      for (const [key, h] of [...this.held]) {
        if (h.levelKey !== v.level.key || h.queryKey !== this.qKey) this.held.delete(key);
      }
    }
    const ordered = [...this.held.entries()].sort((a, b) => a[1].used - b[1].used);
    const victims = chooseEvictions(
      ordered.map(([key, h]) => ({ kind: h.chunk.kind, size: h.chunk.size, key })),
      (c) => wanted.has(c.key),
    );
    for (const c of victims) this.held.delete(c.key);
  }
}
