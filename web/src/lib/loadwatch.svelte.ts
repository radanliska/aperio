/**
 * A loading text that tells the truth about a slow first load: how long it has been going on
 * (measured here, in the browser) and, for the cluster snapshot, which stage the server is in
 * (`GET snapshot/progress`, real events only). Nothing is estimated and there is no percentage:
 * when the server has nothing to report the text carries the elapsed time alone.
 */

import type { SnapshotProgress } from '../api-types/SnapshotProgress';
import { api } from './api';

const SOURCE_LABEL: Record<string, string> = {
  indices: 'indices',
  shards: 'shards',
  nodes: 'nodes',
  health: 'cluster health',
};

function list(names: string[]): string {
  return names.map((n) => SOURCE_LABEL[n] ?? n).join(', ');
}

/** What the server is doing, in one sentence; empty when it reports no build in flight. */
export function describePhase(p: SnapshotProgress | null): string {
  if (!p || !p.phase) return '';
  switch (p.phase) {
    case 'fetching': {
      const waiting = p.pending.length > 0 ? `Waiting for Elasticsearch: ${list(p.pending)}.` : 'Reading from Elasticsearch.';
      return p.done.length > 0 ? `${waiting} Received: ${list(p.done)}.` : waiting;
    }
    case 'details':
      return 'Reading node attributes and processor counts.';
    case 'assembling':
      return 'Building the cluster snapshot.';
    default:
      return '';
  }
}

/** The full loading text: `Loading the shard matrix… 12 s` and, when known, the stage. */
export function loadingText(what: string, elapsedSec: number, p: SnapshotProgress | null): string {
  const base = elapsedSec >= 1 ? `${what}… ${Math.floor(elapsedSec)} s` : `${what}…`;
  const phase = describePhase(p);
  return phase ? `${base} ${phase}` : base;
}

/** Polls the build progress and counts seconds while `start()`ed; `stop()` ends both. */
export class LoadWatch {
  /** Whole seconds since `start()`. */
  elapsedSec = $state(0);
  progress = $state.raw<SnapshotProgress | null>(null);

  private readonly path: string;
  private readonly everyMs: number;
  private timer: ReturnType<typeof setInterval> | undefined;
  private began = 0;
  private controller: AbortController | undefined;

  /** `apiBase` is the cluster's API prefix (`api/c/<id>`). */
  constructor(apiBase: string, everyMs = 1000) {
    this.path = `${apiBase}/snapshot/progress`;
    this.everyMs = everyMs;
  }

  get running(): boolean {
    return this.timer !== undefined;
  }

  start(): void {
    if (this.timer !== undefined) return;
    this.began = performance.now();
    this.elapsedSec = 0;
    this.progress = null;
    // The first poll comes right away: a build that is already running shows its stage at once.
    void this.poll();
    this.timer = setInterval(() => {
      this.elapsedSec = Math.floor((performance.now() - this.began) / 1000);
      void this.poll();
    }, this.everyMs);
  }

  stop(): void {
    if (this.timer !== undefined) clearInterval(this.timer);
    this.timer = undefined;
    this.controller?.abort();
    this.controller = undefined;
  }

  private async poll(): Promise<void> {
    this.controller?.abort();
    const controller = new AbortController();
    this.controller = controller;
    try {
      const p = await api.get<SnapshotProgress>(this.path, undefined, controller.signal);
      if (!controller.signal.aborted) this.progress = p;
    } catch {
      // The progress is a courtesy: a failed poll leaves the elapsed time alone on screen.
      if (!controller.signal.aborted) this.progress = null;
    }
  }
}
