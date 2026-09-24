import { describe, expect, it } from 'vitest';
import { ApiError } from './api';
import { esReason, formatCompact, formatDuration, ratioPercent, sectionError } from './units';

describe('units', () => {
  it('formats durations', () => {
    expect(formatDuration(450)).toBe('450 ms');
    expect(formatDuration(1500)).toBe('1.50 s');
    expect(formatDuration(125_000)).toBe('2m 05s');
    expect(formatDuration(3_725_000)).toBe('1h 02m');
    expect(formatDuration(5 * 86_400_000 + 3 * 3_600_000)).toBe('5d 3h');
    expect(formatDuration(null)).toBe('—');
  });
  it('formats compact counts', () => {
    expect(formatCompact(812)).toBe('812');
    expect(formatCompact(45_300)).toBe('45.3k');
    expect(formatCompact(1_234_567)).toBe('1.23M');
  });
  it('computes ratios safely', () => {
    expect(ratioPercent(1, 4)).toBe(25);
    expect(ratioPercent(5, 4)).toBe(100);
    expect(ratioPercent(1, 0)).toBeNull();
    expect(ratioPercent(null, 4)).toBeNull();
  });
  it('turns a failed section into an ApiError that carries the privilege', () => {
    const e = sectionError({
      kind: 'forbidden',
      message: 'no',
      es: { status: 403, type: 'security_exception', reason: 'action [x] is unauthorized', privilege: 'monitor' },
    });
    expect(e).toBeInstanceOf(ApiError);
    expect(e.isForbidden).toBe(true);
    expect(e.es?.privilege).toBe('monitor');
    expect(esReason(e)).toBe('action [x] is unauthorized');
  });
});
