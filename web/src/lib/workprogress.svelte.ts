/**
 * The client side of a long read with real progress: runs `requestWithProgress`, keeps the latest
 * server report and counts the elapsed seconds (measured here, in the browser). The report comes
 * from the server only; the bar is determinate when the server knows the total of the phase and
 * indeterminate (phase name and elapsed seconds) when it does not. Nothing is estimated.
 */
import { requestWithProgress, type RequestOptions, type WorkUpdate } from './api';

/** The percentage of a report, `null` for an indeterminate phase. Clamped to 0..100. */
export function percentOf(u: WorkUpdate | null): number | null {
  if (!u || u.total === null) return null;
  if (u.total === 0) return 100;
  return Math.min(100, Math.max(0, (Math.min(u.done, u.total) / u.total) * 100));
}

/** The line above the bar: the phase, and the unit counts when there are some. */
export function progressText(u: WorkUpdate | null, fallback: string): string {
  if (!u || u.phase === '') return fallback;
  return u.detail ? `${u.phase}: ${u.detail}` : u.phase;
}

/**
 * The report to show after `next`: inside the same phase the display never goes back. A restart on
 * the server (the first of two identical requests was dropped and the second began again) reports a
 * lower `done` for a moment; the bar keeps what it showed until the new run passes it.
 */
export function keepForward(shown: WorkUpdate | null, next: WorkUpdate): WorkUpdate {
  if (shown && shown.phase === next.phase && shown.total === next.total && next.done < shown.done) return shown;
  return next;
}

export class WorkLoad {
  /** The latest report; `null` until the server sends one (or when it answered from its cache). */
  update = $state.raw<WorkUpdate | null>(null);
  /** Whole seconds since `run` began. */
  elapsedSec = $state(0);
  active = $state(false);

  private timer: ReturnType<typeof setInterval> | undefined;
  private began = 0;
  private runs = 0;

  /** 0 to 100 or `null` (indeterminate). */
  get percent(): number | null {
    return percentOf(this.update);
  }

  text(fallback: string): string {
    return progressText(this.update, fallback);
  }

  /** Reads `path`; resolves with the result like `api.get`. A newer `run` supersedes this one's display. */
  async run<T>(path: string, query: RequestOptions['query'], signal: AbortSignal): Promise<T> {
    const mine = ++this.runs;
    this.stopTimer();
    this.update = null;
    this.elapsedSec = 0;
    this.active = true;
    this.began = performance.now();
    this.timer = setInterval(() => {
      this.elapsedSec = Math.floor((performance.now() - this.began) / 1000);
    }, 1000);
    try {
      return await requestWithProgress<T>(path, {
        query,
        signal,
        onProgress: (u) => {
          if (this.runs === mine) this.update = keepForward(this.update, u);
        },
      });
    } finally {
      if (this.runs === mine) {
        this.stopTimer();
        this.active = false;
      }
    }
  }

  stop(): void {
    this.runs++;
    this.stopTimer();
    this.active = false;
  }

  private stopTimer(): void {
    if (this.timer !== undefined) clearInterval(this.timer);
    this.timer = undefined;
  }
}
