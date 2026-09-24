import type { ApiError as WireError } from '../api-types/ApiError';
import { sectionError } from './units';

export type SectionStatus = 'idle' | 'loading' | 'ready' | 'error' | 'na';

export interface WireSection<T> {
  data?: T;
  error?: WireError;
}

/**
 * One independently loaded part of a detail view. A failure (a section error inside a
 * successful answer, or a failed request) stays in this section and never touches the others.
 * `load({silent: true})` keeps the old data on screen while it refetches (refresh ticks).
 */
export class Section<T> {
  status = $state<SectionStatus>('idle');
  data = $state.raw<T | null>(null);
  error = $state.raw<unknown>(null);
  /** True while a silent reload is running. */
  refreshing = $state(false);
  /** Epoch ms of the last successful load. */
  loadedAt = $state<number | null>(null);

  private controller: AbortController | undefined;
  private readonly fetcher: (signal: AbortSignal) => Promise<WireSection<T> | undefined>;

  constructor(fetcher: (signal: AbortSignal) => Promise<WireSection<T> | undefined>) {
    this.fetcher = fetcher;
  }

  get loaded(): boolean {
    return this.status !== 'idle';
  }

  async load(opts: { silent?: boolean } = {}): Promise<void> {
    this.controller?.abort();
    const controller = new AbortController();
    this.controller = controller;
    const silent = opts.silent === true && (this.status === 'ready' || this.status === 'na');
    if (silent) {
      this.refreshing = true;
    } else {
      this.status = 'loading';
      this.error = null;
    }
    try {
      const section = await this.fetcher(controller.signal);
      if (controller.signal.aborted) return;
      if (section?.error) {
        this.error = sectionError(section.error);
        this.status = 'error';
      } else if (section?.data !== undefined) {
        this.data = section.data;
        this.error = null;
        this.status = 'ready';
        this.loadedAt = Date.now();
      } else {
        this.data = null;
        this.error = null;
        this.status = 'na';
      }
    } catch (e) {
      if (controller.signal.aborted) return;
      this.error = e;
      this.status = 'error';
    } finally {
      if (this.controller === controller) {
        this.refreshing = false;
        this.controller = undefined;
      }
    }
  }

  /** Aborts a running load (view unmounted). */
  abort(): void {
    this.controller?.abort();
    this.controller = undefined;
  }
}
