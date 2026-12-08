import type { PlannedMove } from '../api-types/PlannedMove';
import type { PlannedResponse } from '../api-types/PlannedResponse';
import type { PlannedSourceNode } from '../api-types/PlannedSourceNode';
import type { PlannedTargetNode } from '../api-types/PlannedTargetNode';
import type { RelocationNode } from '../api-types/RelocationNode';
import type { RelocationRow } from '../api-types/RelocationRow';
import type { RelocationSetting } from '../api-types/RelocationSetting';
import type { RelocationSummary } from '../api-types/RelocationSummary';
import type { RelocationsResponse } from '../api-types/RelocationsResponse';
import { api } from './api';
import type { ClusterContext } from './cluster.svelte';
import { moveParams, type MoveQuery } from './relocating';
import { WindowedList, type WindowResult } from './windowed.svelte';

type GetFn = <T>(path: string, query?: Record<string, string | number | boolean | undefined>, signal?: AbortSignal) => Promise<T>;

/** Rows per request: the server's default, small enough for pages under 50 KB. */
export const MOVE_PAGE_SIZE = 100;

const EMPTY_SUMMARY: RelocationSummary = { relocating: 0, other: 0, bytes_recovered: 0, bytes_to_copy: 0, bytes_remaining: 0 };

/**
 * The data side of the Active sub-tab: a `WindowedList` of recoveries (server-side paging, sort
 * and filter) plus the totals and the per-node counts of the latest answer. The list's `version`
 * is the fetch time of the server's table (a few seconds old at most), so every refresh replaces
 * the rows on screen: moves are short-lived and their progress changes all the time.
 */
export class RelocationSource {
  summary = $state.raw<RelocationSummary>(EMPTY_SUMMARY);
  nodes = $state.raw<RelocationNode[]>([]);
  /** Nodes with a move before the server's cap of 100 in `nodes`. */
  nodesTotal = $state(0);
  truncated = $state(false);
  /** Fetch time of the server's table (epoch ms). */
  takenAt = $state<number | null>(null);
  readonly list: WindowedList<RelocationRow, MoveQuery>;

  private readonly apiBase: string;
  private readonly get: GetFn;

  constructor(apiBase: string, query: MoveQuery, get: GetFn = api.get) {
    this.apiBase = apiBase;
    this.get = get;
    this.list = new WindowedList<RelocationRow, MoveQuery>({
      query,
      pageSize: MOVE_PAGE_SIZE,
      fetchPage: (q, offset, limit, signal) => this.fetchPage(q, offset, limit, signal),
    });
  }

  setQuery(query: MoveQuery, debounceMs = 0): void {
    this.list.setQuery(query, debounceMs);
  }

  destroy(): void {
    this.list.destroy();
  }

  private async fetchPage(query: MoveQuery, offset: number, limit: number, signal: AbortSignal): Promise<WindowResult<RelocationRow>> {
    const w = await this.get<RelocationsResponse>(`${this.apiBase}/relocations`, moveParams(query, offset, limit), signal);
    if (!signal.aborted) {
      this.summary = w.summary;
      this.nodes = w.nodes;
      this.nodesTotal = w.nodes_total;
      this.truncated = w.truncated;
      this.takenAt = w.taken_at;
    }
    return w;
  }
}

/** The data side of the Planned sub-tab. `available` is null until the first answer. */
export class PlannedSource {
  available = $state<boolean | null>(null);
  reason = $state<string | null>(null);
  esStatus = $state<number | null>(null);
  stats = $state.raw<PlannedResponse['stats']>(null);
  totalMoves = $state(0);
  truncated = $state(false);
  takenAt = $state<number | null>(null);
  /** Estimated bytes of ALL planned moves, and how many of them have an unknown size. */
  movesBytesTotal = $state(0);
  movesUnknown = $state(0);
  /** Target nodes with the most bytes first (at most 100) and the number of the rest. */
  targetNodes = $state.raw<PlannedTargetNode[]>([]);
  targetMore = $state(0);
  /** What the planned moves take from each source node (the input of the time estimate). */
  sourceNodes = $state.raw<PlannedSourceNode[]>([]);
  /**
   * The totals of the active recoveries, fetched next to every planned answer (the estimate counts
   * the running moves and measures their speed). Null when they could not be read; `activeAt` is
   * their `taken_at`.
   */
  active = $state.raw<RelocationSummary | null>(null);
  activeAt = $state<number | null>(null);
  readonly list: WindowedList<PlannedMove, MoveQuery>;

  private readonly apiBase: string;
  private readonly get: GetFn;
  private readonly onAvailable: ((available: boolean) => void) | undefined;

  constructor(apiBase: string, query: MoveQuery, get: GetFn = api.get, onAvailable?: (available: boolean) => void) {
    this.apiBase = apiBase;
    this.get = get;
    this.onAvailable = onAvailable;
    this.list = new WindowedList<PlannedMove, MoveQuery>({
      query,
      pageSize: MOVE_PAGE_SIZE,
      fetchPage: (q, offset, limit, signal) => this.fetchPage(q, offset, limit, signal),
    });
  }

  setQuery(query: MoveQuery, debounceMs = 0): void {
    this.list.setQuery(query, debounceMs);
  }

  destroy(): void {
    this.list.destroy();
  }

  private async fetchPage(query: MoveQuery, offset: number, limit: number, signal: AbortSignal): Promise<WindowResult<PlannedMove>> {
    // The active totals are best effort: an account that may not read recoveries still sees the plan.
    const active = this.get<RelocationsResponse>(`${this.apiBase}/relocations`, { offset: 0, limit: 1 }, signal).catch(() => null);
    const [w, a] = await Promise.all([
      this.get<PlannedResponse>(`${this.apiBase}/relocations/planned`, moveParams(query, offset, limit), signal),
      active,
    ]);
    if (!signal.aborted) {
      this.available = w.available;
      this.reason = w.reason;
      this.esStatus = w.es_status;
      this.stats = w.stats;
      this.totalMoves = w.total_moves;
      this.truncated = w.truncated;
      this.movesBytesTotal = w.moves_bytes_total;
      this.movesUnknown = w.moves_unknown_size;
      this.targetNodes = w.target_nodes;
      this.targetMore = w.target_nodes_more;
      this.sourceNodes = w.source_nodes;
      this.active = a ? a.summary : null;
      this.activeAt = a ? a.taken_at : null;
      // Last, so a reader that waits for the time of the answer sees all of the above.
      this.takenAt = w.taken_at;
      this.onAvailable?.(w.available);
    }
    return w;
  }
}

/** What the Relocating tab remembers while the user visits other tabs of the same cluster view. */
export interface RelocatingView {
  active: MoveQuery;
  planned: MoveQuery;
  /** False once the server said the internal API is missing; null while unknown. */
  plannedAvailable: boolean | null;
  /** The throttling settings the strip last read (the time estimate of the planned moves uses them); null until read. */
  settings: RelocationSetting[] | null;
}

const views = new WeakMap<ClusterContext, RelocatingView>();

export function relocatingViewFor(ctx: ClusterContext): RelocatingView {
  const existing = views.get(ctx);
  if (existing) return existing;
  const created = $state<RelocatingView>({
    active: { sort: 'index', dir: 'asc', q: '' },
    planned: { sort: 'index', dir: 'asc', q: '' },
    plannedAvailable: null,
    settings: null,
  });
  views.set(ctx, created);
  return created;
}
