/**
 * The reasons of the planned moves in view (ARCHITECTURE 5.16): fetched next to the planned answer,
 * best effort, never blocking the list. Only the moves that are on screen are asked about (at most
 * 30, debounced), moves explained in the last few seconds are not asked again (the server keeps its
 * answers for 10 seconds too), and a newer request replaces one still in flight.
 */
import type { AllocationRow } from '../api-types/AllocationRow';
import type { PlannedMove } from '../api-types/PlannedMove';
import type { PlannedReasonsResponse } from '../api-types/PlannedReasonsResponse';
import { api } from './api';
import { MAX_REASONS, moveKey, reasonView, reasonsParam, rowsByKey, type ReasonView } from './plannedReasons';

type GetFn = <T>(url: string, params?: Record<string, string | number | boolean | undefined>, signal?: AbortSignal) => Promise<T>;

/** How long an explanation counts as fresh: the server's cache lifetime. */
export const FRESH_MS = 10_000;
const DEBOUNCE_MS = 150;
const KEEP = 300;

export class PlannedReasons {
  /** The explained rows by move key. Replaced as a whole on every answer. */
  rows = $state.raw<Map<string, AllocationRow>>(new Map());
  /** True when Elasticsearch refused the explain API to this account. */
  denied = $state(false);
  /** Why the whole request failed (a transport error or a 4xx/5xx of the route), for the moves without an answer. */
  error = $state<string | null>(null);
  /** The explain calls of the last answer that failed (each row says why). */
  failed = $state(0);
  /** True while a request is in flight. */
  loading = $state(false);
  /** Bumped on every applied answer. */
  rev = $state(0);

  private readonly apiBase: string;
  private readonly get: GetFn;
  private readonly at = new Map<string, number>();
  private visible: PlannedMove[] = [];
  private timer: ReturnType<typeof setTimeout> | undefined;
  private controller: AbortController | undefined;
  private destroyed = false;

  constructor(apiBase: string, get: GetFn = api.get) {
    this.apiBase = apiBase;
    this.get = get;
  }

  /** The visible window changed: ask about its moves soon. */
  setVisible(moves: PlannedMove[], delay = DEBOUNCE_MS): void {
    this.visible = moves.slice(0, MAX_REASONS);
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.fetchStale(), delay);
  }

  /** The planned answer was refreshed: explanations older than {@link FRESH_MS} are asked again. */
  refresh(): void {
    clearTimeout(this.timer);
    void this.fetchStale();
  }

  destroy(): void {
    this.destroyed = true;
    clearTimeout(this.timer);
    this.controller?.abort();
  }

  /** What the cell of a move shows. */
  view(move: PlannedMove): ReasonView {
    const row = this.rows.get(moveKey(move));
    if (!row && this.error && !this.loading) return { state: 'failed', text: this.error, finding: null, raw: false };
    return reasonView(row, this.denied);
  }

  /** The explanation of a move, when there is one. */
  rowOf(move: PlannedMove): AllocationRow | undefined {
    return this.rows.get(moveKey(move));
  }

  /** The rows of the moves in view, for the notice about the `enable` settings. */
  visibleRows(): AllocationRow[] {
    const out: AllocationRow[] = [];
    for (const m of this.visible) {
      const r = this.rows.get(moveKey(m));
      if (r) out.push(r);
    }
    return out;
  }

  private async fetchStale(): Promise<void> {
    if (this.destroyed) return;
    const now = Date.now();
    const wanted = this.visible.filter((m) => now - (this.at.get(moveKey(m)) ?? 0) >= FRESH_MS);
    if (wanted.length === 0) return;
    this.controller?.abort();
    const ac = new AbortController();
    this.controller = ac;
    this.loading = true;
    try {
      const r = await this.get<PlannedReasonsResponse>(
        `${this.apiBase}/relocations/planned-reasons`,
        { moves: reasonsParam(wanted) },
        ac.signal,
      );
      if (ac.signal.aborted) return;
      const next = new Map(this.rows);
      const taken = Date.now();
      // An explain call that failed is asked again next time, not remembered as fresh.
      for (const [k, row] of rowsByKey(r)) {
        next.set(k, row);
        if (row.explained) this.at.set(k, taken);
        else this.at.delete(k);
      }
      while (next.size > KEEP) {
        const oldest = next.keys().next().value;
        if (oldest === undefined) break;
        next.delete(oldest);
        this.at.delete(oldest);
      }
      this.rows = next;
      this.denied = !r.explain.available;
      this.failed = r.explain.failed;
      this.error = null;
      this.rev += 1;
    } catch (e) {
      if (!ac.signal.aborted) this.error = e instanceof Error ? e.message : String(e);
    } finally {
      if (!ac.signal.aborted) this.loading = false;
    }
  }
}
