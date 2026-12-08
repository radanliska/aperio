// A time estimate shown as a range ("5 h - 5 h 30 min") instead of one number. The range is the
// spread of the estimates actually measured: it is never narrower than that spread, and it
// narrows by itself as the successive estimates agree more closely. With too few samples there is
// no range and the text says so.

/** An estimated time left: both ends in milliseconds, `lowMs <= highMs`. */
export interface EstimateRange {
  lowMs: number;
  highMs: number;
}

/** Shown when no honest range can be given yet. */
export const NO_ESTIMATE_TEXT = 'cannot estimate yet';

/** Fewer samples than this give no range. */
export const MIN_SAMPLES = 3;

const SECOND = 1000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;

/** Rounding steps, ascending. The step used is the largest one that fits the width of the range. */
const STEPS = [SECOND, 2 * SECOND, 5 * SECOND, 10 * SECOND, 30 * SECOND, MINUTE, 2 * MINUTE, 5 * MINUTE, 10 * MINUTE, 30 * MINUTE, HOUR];

function pickStep(lowMs: number, highMs: number): number {
  // Rounding outwards moves each end by less than a step, so a step is at most a quarter of the width.
  const wanted = Math.max((highMs - lowMs) / 4, lowMs / 20);
  let step: number = SECOND;
  for (const s of STEPS) if (s <= wanted) step = s;
  return step;
}

/** `45 s`, `12 min`, `5 h`, `5 h 30 min`, `1 d 2 h`: a whole-unit duration for a range end. */
export function formatSpan(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '0 s';
  if (ms < MINUTE) return `${Math.round(ms / SECOND)} s`;
  if (ms < HOUR) {
    const min = Math.floor(ms / MINUTE);
    const s = Math.round((ms % MINUTE) / SECOND);
    return s === 0 ? `${min} min` : `${min} min ${s} s`;
  }
  const totalMin = Math.round(ms / MINUTE);
  const days = Math.floor(totalMin / (24 * 60));
  const hours = Math.floor((totalMin % (24 * 60)) / 60);
  const min = totalMin % 60;
  if (days > 0) return hours === 0 ? `${days} d` : `${days} d ${hours} h`;
  return min === 0 ? `${hours} h` : `${hours} h ${min} min`;
}

/**
 * The range as text: `5 h - 5 h 30 min`. The ends are rounded outwards (the low end down, the high
 * end up) to a step that fits the width of the range, so the shown range always contains the
 * measured one. When both ends round to the same value a single `about` figure is shown.
 */
export function formatRange(range: EstimateRange | null | undefined): string {
  if (!range || !Number.isFinite(range.lowMs) || !Number.isFinite(range.highMs)) return NO_ESTIMATE_TEXT;
  const low = Math.max(0, Math.min(range.lowMs, range.highMs));
  const high = Math.max(range.lowMs, range.highMs, 0);
  if (high < 5 * SECOND) return 'under 5 s';
  const step = pickStep(low, high);
  // A range far narrower than the display precision is one figure.
  if (high - low < step / 2) return `about ${formatSpan(Math.round((low + high) / 2 / step) * step)}`;
  const from = Math.floor(low / step) * step;
  const to = Math.ceil(high / step) * step;
  if (from === to) return `about ${formatSpan(to)}`;
  return `${formatSpan(from)} - ${formatSpan(to)}`;
}

/** The range from independent estimates of the same remaining time; null below `MIN_SAMPLES`. */
export function rangeFromSamples(samplesMs: readonly number[]): EstimateRange | null {
  const ok = samplesMs.filter((v) => Number.isFinite(v) && v >= 0);
  if (ok.length < MIN_SAMPLES) return null;
  return { lowMs: Math.min(...ok), highMs: Math.max(...ok) };
}

/**
 * Keeps recent estimates of the remaining time and turns them into a range. Each estimate is
 * stored as the moment it predicts the work to end, so the samples stay comparable while time
 * passes; the range is the earliest to the latest predicted end, measured from now. When the
 * successive estimates agree, the range narrows with every new sample; when they jump around, it
 * stays wide.
 */
export class EstimateTracker {
  private ends: { at: number; end: number; half: number }[] = [];

  constructor(
    /** Samples older than this are dropped. */
    private readonly windowMs = 10 * MINUTE,
    /** At most this many samples are kept. */
    private readonly maxSamples = 12,
  ) {}

  /** Adds an estimate taken at `takenAtMs` (epoch ms) that says `remainingMs` are left; null is ignored. */
  push(takenAtMs: number, remainingMs: number | null | undefined): void {
    if (remainingMs === null || remainingMs === undefined) return;
    this.pushRange(takenAtMs, remainingMs, remainingMs);
  }

  /**
   * Adds an estimate that carries its own margin: between `lowMs` and `highMs` are left, so the
   * estimate is their middle and the margin is half their distance. The range shown applies the
   * margin of the LATEST sample (it shrinks with the remaining time) to the spread of the middles of
   * all recent samples, so an old wide margin does not keep the range wide.
   */
  pushRange(takenAtMs: number, lowMs: number | null | undefined, highMs: number | null | undefined): void {
    if (lowMs === null || lowMs === undefined || highMs === null || highMs === undefined) return;
    if (!Number.isFinite(takenAtMs) || !Number.isFinite(lowMs) || !Number.isFinite(highMs)) return;
    if (lowMs < 0 || highMs < 0) return;
    const last = this.ends[this.ends.length - 1];
    if (last && takenAtMs <= last.at) return;
    this.ends.push({
      at: takenAtMs,
      end: takenAtMs + (lowMs + highMs) / 2,
      half: Math.abs(highMs - lowMs) / 2,
    });
    while (this.ends.length > this.maxSamples) this.ends.shift();
  }

  /** The range of the time left at `nowMs`, or null when there are too few recent samples. */
  range(nowMs: number): EstimateRange | null {
    const recent = this.ends.filter((s) => nowMs - s.at <= this.windowMs);
    if (recent.length < MIN_SAMPLES) return null;
    const half = recent[recent.length - 1]!.half;
    const ends = recent.map((s) => s.end);
    return {
      lowMs: Math.max(0, Math.min(...ends) - half - nowMs),
      highMs: Math.max(0, Math.max(...ends) + half - nowMs),
    };
  }

  reset(): void {
    this.ends = [];
  }
}
