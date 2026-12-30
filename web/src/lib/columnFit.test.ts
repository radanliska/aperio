import { describe, expect, it } from 'vitest';
import { CUT_TOLERANCE, MAX_FIT, fitRequest, mergeGrow } from './columnFit';

describe('column fit', () => {
  it('ignores rounding cuts', () => {
    expect(fitRequest(100, 0)).toBeNull();
    expect(fitRequest(100, 1)).toBeNull();
    expect(fitRequest(100, CUT_TOLERANCE)).toBeNull();
  });
  it('asks for the content width of a real cut', () => {
    expect(fitRequest(100, 30)).toBe(130);
  });
  it('is bounded', () => {
    expect(fitRequest(400, 500)).toBe(MAX_FIT);
  });
  it('does not grow while scrolling: the same cut asks for the same width', () => {
    let width: number | undefined;
    const base = 100;
    for (let pass = 0; pass < 50; pass += 1) {
      const drawn = Math.max(base, width ?? 0);
      // A value 120 px wide in a cell drawn `drawn` wide is cut by the difference (plus 1 px of rounding noise).
      const cut = Math.max(0, 120 - drawn) + 1;
      const grown = mergeGrow(width, fitRequest(drawn, cut), base);
      if (grown !== null) width = grown;
    }
    expect(width).toBeLessThanOrEqual(121);
  });
});
