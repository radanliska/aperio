/**
 * Windowed store: holds pages of a server-side list, keyed by offset.
 *
 * - Pages are `pageSize` rows (default 200); at most `maxRows` rows are held (LRU eviction,
 *   pages covering the visible range are never evicted).
 * - The snapshot `version` of every response is compared with the held one: any difference
 *   (higher or lower) drops all held pages (ARCHITECTURE 5.2).
 * - Identical in-flight page fetches are shared; a query change aborts everything in flight.
 * - Reactive state for views: `rev` (bumped whenever held rows change), `matched`, `total`,
 *   `version`, `error`, `pending`, `resetCount` (bumped on each query reset).
 *   Read rows with `getRow(index)` inside a context that also reads `rev`.
 */

export interface WindowResult<Row> {
  version: number;
  total: number;
  matched: number;
  offset: number;
  rows: Row[];
}

export interface WindowedListOptions<Row, Q> {
  fetchPage: (query: Q, offset: number, limit: number, signal: AbortSignal) => Promise<WindowResult<Row>>;
  query: Q;
  pageSize?: number;
  maxRows?: number;
}

interface Page<Row> {
  rows: Row[];
  used: number;
}

interface InFlight {
  promise: Promise<void>;
  controller: AbortController;
}

export class WindowedList<Row, Q> {
  /** Bumped whenever the held rows or counts change. */
  rev = $state(0);
  /** Snapshot version of the held rows, null when nothing is held. */
  version = $state<number | null>(null);
  total = $state(0);
  /** Rows matching the current query, null until the first page of a query arrived. */
  matched = $state<number | null>(null);
  error = $state<unknown>(null);
  /** Number of page fetches in flight. */
  pending = $state(0);
  /** Bumped on every query reset (views scroll to the top). */
  resetCount = $state(0);
  /** The query being shown (applied), as opposed to a debounced pending one. */
  query = $state.raw<Q>(undefined as Q);

  readonly pageSize: number;
  readonly maxRows: number;

  private readonly fetchPage: WindowedListOptions<Row, Q>['fetchPage'];
  private readonly pages = new Map<number, Page<Row>>();
  private readonly inflight = new Map<number, InFlight>();
  private readonly pinned = new Set<number>();
  private generation = 0;
  private clock = 0;
  private visibleStart = 0;
  private visibleEnd = 0;
  private debounceTimer: ReturnType<typeof setTimeout> | undefined;
  private queryKey: string;
  private destroyed = false;

  constructor(options: WindowedListOptions<Row, Q>) {
    this.fetchPage = options.fetchPage;
    this.pageSize = options.pageSize ?? 200;
    this.maxRows = Math.max(options.maxRows ?? 2000, this.pageSize * 3);
    this.query = options.query;
    this.queryKey = JSON.stringify(options.query);
  }

  /** Number of rows the list currently has (for the virtualizer). */
  get count(): number {
    return this.matched ?? 0;
  }

  /** Rows held right now (tests and diagnostics). */
  get heldRows(): number {
    let n = 0;
    for (const p of this.pages.values()) n += p.rows.length;
    return n;
  }

  get heldPages(): number[] {
    return [...this.pages.keys()].sort((a, b) => a - b);
  }

  /** The row at `index`, or undefined while its page is not loaded. Marks the page as recently used. */
  getRow(index: number): Row | undefined {
    void this.rev; // makes callers (templates, derived values) reactive to row changes
    const pageIdx = Math.floor(index / this.pageSize);
    const page = this.pages.get(pageIdx);
    if (!page) return undefined;
    page.used = ++this.clock;
    return page.rows[index - pageIdx * this.pageSize];
  }

  /** Starts loading the pages that cover [start, end] (inclusive) and remembers it as the visible range. */
  ensureRange(start: number, end: number): void {
    if (this.destroyed) return;
    this.visibleStart = Math.max(0, start);
    this.visibleEnd = Math.max(this.visibleStart, end);
    if (this.error) return; // wait for retry(), never hammer a failing server
    const last = this.matched === null ? this.pageOf(this.visibleEnd) : Math.min(this.pageOf(this.visibleEnd), this.lastPage());
    for (let p = this.pageOf(this.visibleStart); p <= last; p++) {
      if (!this.pages.has(p)) void this.load(p);
    }
  }

  /**
   * Changes sort/filter. With `debounceMs > 0` the change is applied after the delay
   * (text typing); newer calls replace a pending one. Applying resets everything.
   */
  setQuery(query: Q, debounceMs = 0): void {
    if (this.destroyed) return;
    clearTimeout(this.debounceTimer);
    this.debounceTimer = undefined;
    if (JSON.stringify(query) === this.queryKey) return;
    if (debounceMs > 0) {
      this.debounceTimer = setTimeout(() => {
        this.debounceTimer = undefined;
        this.applyQuery(query);
      }, debounceMs);
    } else {
      this.applyQuery(query);
    }
  }

  /**
   * Refetches the pages on screen. Held pages stay visible until replaced; a changed
   * version drops everything else. Used by the refresh timer when the snapshot moved.
   */
  refresh(): void {
    if (this.destroyed) return;
    this.error = null;
    const last = this.pageOf(this.visibleEnd);
    for (let p = this.pageOf(this.visibleStart); p <= last; p++) void this.load(p);
    if (this.pages.size === 0 && this.inflight.size === 0) void this.load(0);
  }

  /** Clears the error and loads the visible pages again. */
  retry(): void {
    this.error = null;
    this.ensureRange(this.visibleStart, this.visibleEnd);
    if (this.pages.size === 0 && this.inflight.size === 0) void this.load(0);
  }

  /**
   * Loads and returns the rows [start, end] (inclusive, clamped to the list). The pages are
   * pinned against eviction meanwhile. Throws the fetch error.
   */
  async loadRange(start: number, end: number): Promise<Row[]> {
    const from = Math.max(0, start);
    const to = Math.min(end, this.count - 1);
    if (to < from) return [];
    const needed: number[] = [];
    for (let p = this.pageOf(from); p <= this.pageOf(to); p++) needed.push(p);
    needed.forEach((p) => this.pinned.add(p));
    try {
      await Promise.all(needed.map((p) => (this.pages.has(p) ? Promise.resolve() : this.load(p, true))));
      const rows: Row[] = [];
      for (let i = from; i <= to; i++) {
        const row = this.getRow(i);
        if (row === undefined) throw new Error('The list changed while loading; try again.');
        rows.push(row);
      }
      return rows;
    } finally {
      needed.forEach((p) => this.pinned.delete(p));
    }
  }

  /** Aborts everything in flight and stops timers. */
  destroy(): void {
    this.destroyed = true;
    clearTimeout(this.debounceTimer);
    this.generation++;
    this.abortAll();
  }

  private pageOf(index: number): number {
    return Math.floor(index / this.pageSize);
  }

  private lastPage(): number {
    return Math.max(0, Math.ceil((this.matched ?? 0) / this.pageSize) - 1);
  }

  private abortAll(): void {
    for (const f of this.inflight.values()) f.controller.abort();
    this.inflight.clear();
    this.pending = 0;
  }

  private applyQuery(query: Q): void {
    this.generation++;
    this.abortAll();
    this.pages.clear();
    this.query = query;
    this.queryKey = JSON.stringify(query);
    this.version = null;
    this.matched = null;
    this.error = null;
    this.resetCount++;
    this.visibleStart = 0;
    this.visibleEnd = 0;
    this.rev++;
    void this.load(0);
  }

  /** Fetches one page; identical in-flight fetches are shared. */
  private load(pageIdx: number, rethrow = false): Promise<void> {
    const existing = this.inflight.get(pageIdx);
    if (existing) return existing.promise;
    const gen = this.generation;
    const controller = new AbortController();
    const query = this.query;
    const promise = this.fetchPage(query, pageIdx * this.pageSize, this.pageSize, controller.signal).then(
      (w) => {
        this.finish(pageIdx, controller);
        if (gen === this.generation) this.accept(pageIdx, w);
      },
      (e: unknown) => {
        this.finish(pageIdx, controller);
        if (controller.signal.aborted || gen !== this.generation) return;
        this.error = e;
        this.rev++;
        if (rethrow) throw e;
      },
    );
    this.inflight.set(pageIdx, { promise, controller });
    this.pending = this.inflight.size;
    return promise;
  }

  private finish(pageIdx: number, controller: AbortController): void {
    // A newer fetch of the same page may have replaced this entry (after abort); leave it.
    if (this.inflight.get(pageIdx)?.controller === controller) {
      this.inflight.delete(pageIdx);
      this.pending = this.inflight.size;
    }
  }

  private accept(pageIdx: number, w: WindowResult<Row>): void {
    const versionChanged = this.version !== null && w.version !== this.version;
    if (versionChanged) this.pages.clear();
    this.version = w.version;
    this.total = w.total;
    this.matched = w.matched;
    this.error = null;
    this.pages.set(pageIdx, { rows: w.rows, used: ++this.clock });
    // The list may have shrunk: pages that start beyond the end are dead.
    for (const p of [...this.pages.keys()]) {
      if (p * this.pageSize >= Math.max(w.matched, 1) && p !== 0) this.pages.delete(p);
    }
    this.evict();
    this.rev++;
  }

  private evict(): void {
    let held = this.heldRows;
    if (held <= this.maxRows) return;
    const first = this.pageOf(this.visibleStart);
    const last = this.pageOf(this.visibleEnd);
    const candidates = [...this.pages.entries()]
      .filter(([p]) => !this.pinned.has(p) && !(p >= first && p <= last))
      .sort((a, b) => a[1].used - b[1].used);
    for (const [p, page] of candidates) {
      if (held <= this.maxRows) break;
      this.pages.delete(p);
      held -= page.rows.length;
    }
  }
}
