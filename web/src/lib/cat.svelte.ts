import type { CatColumn } from '../api-types/CatColumn';
import type { CatWindow } from '../api-types/CatWindow';
import { api } from './api';
import { catParams, columnWidths, sameColumns, type CatQuery } from './cat';
import type { ClusterContext } from './cluster.svelte';
import { WindowedList, type WindowResult } from './windowed.svelte';

type GetFn = <T>(path: string, query?: Record<string, string | number | boolean | undefined>, signal?: AbortSignal) => Promise<T>;

/**
 * The data side of one Cat view: a `WindowedList` of string rows (server-side paging, sort and
 * filter) plus what the dynamic columns need from the answers (column list, widths, truncation).
 * The list's `version` is the fetch time of the server's table, so a refresh refetches the rows
 * on screen (the server answers from its 5 second table cache and 304s unchanged tables). The
 * view registers the list with the `ClusterContext` (manual and timer refreshes) and, while the
 * event stream is live, runs its own timer at the selected interval.
 */
export class CatSource {
  columns = $state.raw<CatColumn[]>([]);
  widths = $state.raw<number[]>([]);
  truncated = $state(false);
  /** Fetch time of the server's table (epoch ms). */
  takenAt = $state<number | null>(null);
  readonly list: WindowedList<string[], CatQuery>;

  private readonly apiBase: string;
  private readonly get: GetFn;
  private currentApi: string;

  constructor(apiBase: string, query: CatQuery, get: GetFn = api.get) {
    this.apiBase = apiBase;
    this.get = get;
    this.currentApi = query.api;
    this.list = new WindowedList<string[], CatQuery>({
      query,
      fetchPage: (q, offset, limit, signal) => this.fetchPage(q, offset, limit, signal),
    });
  }

  /** Applies a new query; switching the API clears the columns so no stale header is shown. */
  setQuery(query: CatQuery, debounceMs = 0): void {
    if (query.api !== this.currentApi) {
      this.currentApi = query.api;
      this.columns = [];
      this.widths = [];
      this.truncated = false;
      this.takenAt = null;
    }
    this.list.setQuery(query, debounceMs);
  }

  destroy(): void {
    this.list.destroy();
  }

  private async fetchPage(
    query: CatQuery,
    offset: number,
    limit: number,
    signal: AbortSignal,
  ): Promise<WindowResult<string[]>> {
    const w = await this.get<CatWindow>(
      `${this.apiBase}/cat/${encodeURIComponent(query.api)}`,
      catParams(query, offset, limit),
      signal,
    );
    if (!signal.aborted && query.api === this.currentApi) this.accept(w);
    return w;
  }

  private accept(w: CatWindow): void {
    if (!sameColumns(this.columns, w.columns)) {
      this.columns = w.columns;
      this.widths = columnWidths(w.columns, w.rows.slice(0, 200), w.api);
    }
    this.truncated = w.truncated;
    this.takenAt = w.taken_at;
  }
}

/** What the Cat tab remembers while the user visits other tabs of the same cluster view. */
export interface CatView extends CatQuery {
  /** Whether the API list was applied already (the first load picks the remembered API). */
  initialized: boolean;
}

const views = new WeakMap<ClusterContext, CatView>();

export function catViewFor(ctx: ClusterContext, initial: () => CatView): CatView {
  const existing = views.get(ctx);
  if (existing) return existing;
  const created = $state<CatView>(initial());
  views.set(ctx, created);
  return created;
}
