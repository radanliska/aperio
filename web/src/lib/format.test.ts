import { describe, expect, it } from 'vitest';
import { EM_DASH, formatBytes, formatDateTime, formatInt, formatMmSs, formatPercent, formatUptime, percentLevel } from './format';

describe('format', () => {
  it('formats a node uptime', () => {
    expect(formatUptime(null)).toBe(EM_DASH);
    expect(formatUptime(-1)).toBe(EM_DASH);
    expect(formatUptime(40_000)).toBe('40s');
    expect(formatUptime(12 * 60_000)).toBe('12m');
    expect(formatUptime(5 * 3_600_000 + 12 * 60_000)).toBe('5h 12m');
    expect(formatUptime(86_400_000 * 3 + 3_600_000 * 4 + 59 * 60_000)).toBe('3d 4h');
  });

  it('formats bytes', () => {
    expect(formatBytes(null)).toBe(EM_DASH);
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(1023)).toBe('1023 B');
    expect(formatBytes(1536)).toBe('1.50 KB');
    expect(formatBytes(1024 ** 3 * 12.34)).toBe('12.3 GB');
    expect(formatBytes(1024 ** 4 * 250)).toBe('250 TB');
  });

  it('formats numbers and nulls', () => {
    expect(formatInt(1234567)).toBe('1,234,567');
    expect(formatInt(null)).toBe(EM_DASH);
    expect(formatPercent(null)).toBe(EM_DASH);
    expect(formatPercent(74.6)).toBe('75%');
    expect(formatDateTime(undefined)).toBe(EM_DASH);
    expect(formatDateTime(0)).toMatch(/^19(69|70)-\d\d-\d\d \d\d:\d\d$/);
  });

  it('classifies percentages', () => {
    expect(percentLevel(74.9)).toBe('ok');
    expect(percentLevel(75)).toBe('warn');
    expect(percentLevel(89.9)).toBe('warn');
    expect(percentLevel(90)).toBe('crit');
  });
});

describe('formatMmSs', () => {
  it('shows m:ss', () => {
    expect(formatMmSs(0)).toBe('0:00');
    expect(formatMmSs(9)).toBe('0:09');
    expect(formatMmSs(125)).toBe('2:05');
    expect(formatMmSs(1800)).toBe('30:00');
    expect(formatMmSs(59.9)).toBe('0:59');
  });
  it('treats negative and invalid values as 0', () => {
    expect(formatMmSs(-5)).toBe('0:00');
    expect(formatMmSs(Number.NaN)).toBe('0:00');
  });
});
