import { describe, expect, it } from 'vitest';
import { EstimateTracker, NO_ESTIMATE_TEXT, formatRange, formatSpan, rangeFromSamples } from './estimate';

const MIN = 60_000;
const H = 60 * MIN;

describe('formatSpan', () => {
  it('uses whole units', () => {
    expect(formatSpan(45_000)).toBe('45 s');
    expect(formatSpan(12 * MIN)).toBe('12 min');
    expect(formatSpan(5 * H)).toBe('5 h');
    expect(formatSpan(5 * H + 30 * MIN)).toBe('5 h 30 min');
    expect(formatSpan(26 * H)).toBe('1 d 2 h');
  });
});

describe('formatRange', () => {
  it('shows a range like 5 h - 5 h 30 min', () => {
    expect(formatRange({ lowMs: 5 * H + 3 * MIN, highMs: 5 * H + 27 * MIN })).toBe('5 h - 5 h 30 min');
  });
  it('never shows a range narrower than the measured one', () => {
    const lowMs = 5 * H + 10 * MIN;
    const highMs = 5 * H + 40 * MIN;
    const text = formatRange({ lowMs, highMs });
    const [a, b] = text.split(' - ');
    // Rounded outwards to a step of at most a quarter of the width (30 min / 4 = 7.5 min: 5 min).
    expect(a).toBe('5 h 10 min');
    expect(b).toBe('5 h 40 min');
    // A range that is not on a step is widened, never narrowed.
    expect(formatRange({ lowMs: 5 * H + 12 * MIN, highMs: 5 * H + 38 * MIN })).toBe('5 h 10 min - 5 h 40 min');
  });
  it('collapses to one figure when both ends round alike', () => {
    expect(formatRange({ lowMs: 10 * MIN + 1000, highMs: 10 * MIN + 2000 })).toMatch(/^about /);
  });
  it('says so when there is no range', () => {
    expect(formatRange(null)).toBe(NO_ESTIMATE_TEXT);
    expect(formatRange({ lowMs: NaN, highMs: 1 })).toBe(NO_ESTIMATE_TEXT);
  });
  it('handles a tiny remainder', () => {
    expect(formatRange({ lowMs: 0, highMs: 2000 })).toBe('under 5 s');
  });
});

describe('rangeFromSamples', () => {
  it('needs enough samples', () => {
    expect(rangeFromSamples([1, 2])).toBeNull();
    expect(rangeFromSamples([10, 30, 20])).toEqual({ lowMs: 10, highMs: 30 });
    expect(rangeFromSamples([10, Number.NaN, -5, 20])).toBeNull();
  });
});

describe('EstimateTracker', () => {
  it('has no range before three samples', () => {
    const t = new EstimateTracker();
    t.push(0, 100 * MIN);
    t.push(30_000, 99 * MIN);
    expect(t.range(30_000)).toBeNull();
  });

  it('narrows as the estimates agree and stays wide when they jump', () => {
    const steady = new EstimateTracker();
    const jumpy = new EstimateTracker();
    // True end at 100 min. The steady tracker is consistent; the jumpy one is off by +-20 min.
    for (let i = 0; i < 6; i++) {
      const at = i * MIN;
      steady.push(at, 100 * MIN - at + (i % 2) * 30_000);
      jumpy.push(at, 100 * MIN - at + (i % 2 ? 20 : -20) * MIN);
    }
    const now = 5 * MIN;
    const a = steady.range(now)!;
    const b = jumpy.range(now)!;
    expect(a.highMs - a.lowMs).toBeLessThan(MIN);
    expect(b.highMs - b.lowMs).toBeGreaterThan(30 * MIN);
  });

  it('keeps the range ordered and drops stale and invalid samples', () => {
    const t = new EstimateTracker(5 * MIN);
    t.push(0, 10 * MIN);
    t.push(MIN, null);
    t.push(MIN, -1);
    t.push(2 * MIN, 9 * MIN);
    t.push(3 * MIN, 8 * MIN);
    t.push(3 * MIN, 1); // same timestamp: ignored
    const r = t.range(3 * MIN)!;
    expect(r.lowMs).toBeLessThanOrEqual(r.highMs);
    // After the window the samples are stale.
    expect(t.range(20 * MIN)).toBeNull();
  });

  it('applies the margin of the latest sample to the spread of the successive estimates', () => {
    const t = new EstimateTracker();
    // Every sample is "100 min left, +-10 %", all agreeing on the end: the range is the margin.
    for (let i = 0; i < 3; i++) t.pushRange(i * 30_000, 90 * MIN - i * 30_000, 110 * MIN - i * 30_000);
    const r = t.range(60_000)!;
    expect(r.lowMs).toBe(90 * MIN - 60_000);
    expect(r.highMs).toBe(110 * MIN - 60_000);
    // A later sample predicts a later end (110 min left, +-15) and has the latest margin: the spread of
    // the ends (100 to 110 min) is widened by 15 min on each side.
    t.pushRange(90_000, 95 * MIN, 125 * MIN);
    const w = t.range(90_000)!;
    expect(w.lowMs).toBe(85 * MIN - 90_000);
    expect(w.highMs).toBe(125 * MIN);
    // An old wide margin does not keep the range wide: a narrow latest margin replaces it.
    for (let i = 0; i < 3; i++) t.pushRange(120_000 + i * 30_000, 109.5 * MIN - i * 30_000, 110.5 * MIN - i * 30_000);
    const n = t.range(180_000)!;
    expect(n.highMs - n.lowMs).toBeLessThan(15 * MIN + MIN);
    // Swapped or invalid ends are normalized or dropped.
    t.pushRange(200_000, 50 * MIN, 40 * MIN);
    t.pushRange(210_000, Number.NaN, 1);
    t.pushRange(220_000, -1, 1);
    expect(t.range(200_000)!.lowMs).toBeLessThanOrEqual(t.range(200_000)!.highMs);
  });
});
