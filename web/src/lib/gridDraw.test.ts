import { describe, expect, it } from 'vitest';
import { rampStep, truncateMono, wrapLabel } from './gridDraw';

describe('rampStep', () => {
  it('puts an average tile in the middle and stays within 0..7', () => {
    const ref = 0.033;
    const pairs = 552;
    const avg = rampStep(ref * pairs, pairs, ref);
    expect(avg).toBeGreaterThanOrEqual(3);
    expect(avg).toBeLessThanOrEqual(4);
    expect(rampStep(1, pairs, ref)).toBeLessThan(avg);
    expect(rampStep(ref * pairs * 20, pairs, ref)).toBe(7);
    expect(rampStep(0, pairs, ref)).toBe(0);
  });

  it('is monotone in the shard count', () => {
    let last = -1;
    for (let total = 0; total <= 400; total += 10) {
      const s = rampStep(total, 100, 0.5);
      expect(s).toBeGreaterThanOrEqual(last);
      last = s;
    }
  });

  it('does not depend on the bucket size for the same density', () => {
    expect(rampStep(5, 10, 0.5)).toBe(rampStep(500, 1000, 0.5));
  });
});

describe('truncateMono', () => {
  it('keeps short text and cuts long text with an ellipsis', () => {
    expect(truncateMono('abc', 100, 6)).toBe('abc');
    const out = truncateMono('abcdefghijklmnopqrstuvwxyz', 60, 6);
    expect(out.endsWith('…')).toBe(true);
    expect(out.length).toBe(10);
  });
  it('returns nothing when there is no room', () => {
    expect(truncateMono('abc', 5, 6)).toBe('');
  });
});

describe('wrapLabel', () => {
  it('keeps short names on one line', () => {
    expect(wrapLabel('logs-a', 20)).toEqual(['logs-a', '']);
  });
  it('breaks after a separator when there is one', () => {
    expect(wrapLabel('logs-k8s-ledger-polar-2026.09.24', 28)).toEqual(['logs-k8s-ledger-polar-', '2026.09.24']);
    expect(wrapLabel('abcdefghij.klmnopqrstuvwxyz', 12)).toEqual(['abcdefghij.', 'klmnopqrstuvwxyz']);
  });
  it('cuts hard when no separator is near the end of the line', () => {
    expect(wrapLabel('abcdefghijklmnopqrstuvwxyz', 10)).toEqual(['abcdefghij', 'klmnopqrstuvwxyz']);
  });
});
