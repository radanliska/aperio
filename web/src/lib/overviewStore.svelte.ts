/**
 * Data of the paged shard matrix: one page of `GET overview` (ARCHITECTURE 5.14). It holds the
 * decoded current page and nothing else; paging, a new filter, a resize, and a snapshot change
 * each fetch again. A refresh keeps showing the old page until the new one has arrived (no
 * flicker, the page does not reset), and a page that no longer exists clamps to the last one.
 */

import type { OverviewResponse } from '../api-types/OverviewResponse';
import { api } from './api';
import { clampOffset, decodeOverview, type OverviewModel } from './overview';
import { zoneParams } from './nodeZones';
import { type OverviewFilter } from './windows';

function copyOverviewQuery(q: OverviewFilter): OverviewFilter {
  return { ...q, health: [...q.health], status: [...q.status], shardState: [...q.shardState], role: q.role ? [...q.role] : undefined, zone: q.zone ? [...q.zone] : undefined };
}

export function fetchOverview(apiBase: string) {
  return (query: OverviewFilter, offset: number, limit: number, signal: AbortSignal): Promise<OverviewResponse> =>
    api.get<OverviewResponse>(
      `${apiBase}/overview`,
      {
        offset,
        limit,
        sort: query.sort,
        dir: query.dir,
        q: query.q.trim() || undefined,
        health: query.health.join(',') || undefined,
        status: query.status.join(',') || undefined,
        shard_state: query.shardState.join(',') || undefined,
        node: query.node?.trim() || undefined,
        role: query.role?.join(',') || undefined,
        // The mode only matters with at least two roles; `or` is the server default.
        role_mode: (query.role?.length ?? 0) > 1 && query.roleMode === 'and' ? 'and' : undefined,
        ...zoneParams(query.zone),
      },
      signal,
    );
}

export type OverviewFetch = ReturnType<typeof fetchOverview>;

/** Timings of the page loads, read by the e2e performance spec through `window.__apOverview`. */
export interface LoadStats {
  loads: number;
  lastMs: number;
  samples: number[];
}

export class OverviewStore {
  /** The page on screen; null until the first answer. */
  model = $state.raw<OverviewModel | null>(null);
  /** Error of the last load; the old page stays on screen. */
  error = $state.raw<unknown>(null);
  /** A request is in flight. */
  loading = $state(false);
  /** Offset of the page asked for (the model may still hold the previous one). */
  offset = $state(0);
  size = $state(20);
  readonly stats: LoadStats = { loads: 0, lastMs: 0, samples: [] };

  private query: OverviewFilter;
  private readonly fetcher: OverviewFetch;
  private controller: AbortController | undefined;
  private destroyed = false;

  constructor(fetcher: OverviewFetch, query: OverviewFilter, offset = 0, size = 20) {
    this.fetcher = fetcher;
    this.query = copyOverviewQuery(query);
    this.offset = offset;
    this.size = size;
  }

  /** A new filter or sort: back to the first page. */
  setQuery(query: OverviewFilter): void {
    this.query = copyOverviewQuery(query);
    this.offset = 0;
    void this.load();
  }

  /** The page size changed (resize): the first index of the page stays on the page. */
  setSize(size: number): void {
    if (size === this.size) return;
    this.size = size;
    this.offset = clampOffset(this.offset, this.model?.matched ?? Number.MAX_SAFE_INTEGER, size);
    void this.load();
  }

  goto(offset: number): void {
    if (offset === this.offset && this.model && this.model.offset === offset) return;
    this.offset = Math.max(0, offset);
    void this.load();
  }

  /** Fetches the current page again, in place. */
  refresh(): void {
    void this.load();
  }

  destroy(): void {
    this.destroyed = true;
    this.controller?.abort();
  }

  private async load(): Promise<void> {
    this.controller?.abort();
    const controller = new AbortController();
    this.controller = controller;
    this.loading = true;
    const t0 = performance.now();
    try {
      let r = await this.fetcher(this.query, this.offset, this.size, controller.signal);
      if (controller.signal.aborted || this.destroyed) return;
      // The page is gone (indices were deleted, or a filter matches less now): the last page.
      if (r.indices.length === 0 && r.matched > 0) {
        const fixed = clampOffset(this.offset, r.matched, this.size);
        if (fixed !== this.offset) {
          this.offset = fixed;
          r = await this.fetcher(this.query, fixed, this.size, controller.signal);
          if (controller.signal.aborted || this.destroyed) return;
        }
      }
      const model = decodeOverview(r);
      this.offset = model.offset;
      this.model = model;
      this.error = null;
      const ms = performance.now() - t0;
      this.stats.loads++;
      this.stats.lastMs = ms;
      if (this.stats.samples.length < 2000) this.stats.samples.push(ms);
    } catch (e) {
      if (controller.signal.aborted || this.destroyed) return;
      this.error = e;
    } finally {
      if (this.controller === controller) {
        this.loading = false;
        this.controller = undefined;
      }
    }
  }
}
