import { describe, expect, it } from 'vitest';
import { cpuCoresUsed, formatCpuCores, formatUsedOfMax, pctOf, trimmedNumber } from './nodeUnits';
import { loadNodeUnits, saveNodeUnits } from './prefs';
import { storage } from './storage';

const GB = 1024 ** 3;

describe('trimmedNumber', () => {
  it('keeps up to two decimals below 10, one below 100, none above, without trailing zeros', () => {
    expect(trimmedNumber(8)).toBe('8');
    expect(trimmedNumber(3.2)).toBe('3.2');
    expect(trimmedNumber(0.206)).toBe('0.21');
    expect(trimmedNumber(28.84)).toBe('28.8');
    expect(trimmedNumber(931.3)).toBe('931');
    expect(trimmedNumber(0)).toBe('0');
  });
});

describe('formatUsedOfMax', () => {
  it('uses one unit, chosen by the capacity', () => {
    expect(formatUsedOfMax(3.2 * GB, 8 * GB)).toBe('3.2 / 8 GB');
    expect(formatUsedOfMax(28.8 * GB, 32 * GB)).toBe('28.8 / 32 GB');
    expect(formatUsedOfMax(205_000_000_000, 1_000_000_000_000)).toBe('191 / 931 GB');
    expect(formatUsedOfMax(1.5 * 1024 * GB, 4 * 1024 * GB)).toBe('1.5 / 4 TB');
    expect(formatUsedOfMax(147_459_608, 402_653_184)).toBe('141 / 384 MB');
    expect(formatUsedOfMax(0, 8 * GB)).toBe('0 / 8 GB');
    expect(formatUsedOfMax(100, 500)).toBe('100 / 500 B');
  });
  it('is null (an em dash in the cell) when a figure is missing or the capacity is not positive', () => {
    expect(formatUsedOfMax(null, 8 * GB)).toBeNull();
    expect(formatUsedOfMax(3 * GB, null)).toBeNull();
    expect(formatUsedOfMax(undefined, undefined)).toBeNull();
    expect(formatUsedOfMax(1, 0)).toBeNull();
    expect(formatUsedOfMax(Number.NaN, GB)).toBeNull();
  });
});

describe('CPU in cores', () => {
  it('is the percentage times the cores', () => {
    expect(cpuCoresUsed(30, 4)).toBeCloseTo(1.2);
    expect(formatCpuCores(30, 4)).toBe('1.2 of 4 cores');
    expect(formatCpuCores(100, 4)).toBe('4 of 4 cores');
    expect(formatCpuCores(0, 16)).toBe('0 of 16 cores');
    expect(formatCpuCores(25, 1)).toBe('0.25 of 1 core');
    expect(formatCpuCores(62.5, 32)).toBe('20 of 32 cores');
  });
  it('is null when the percentage or the core count is unknown', () => {
    expect(formatCpuCores(null, 4)).toBeNull();
    expect(formatCpuCores(30, null)).toBeNull();
    expect(formatCpuCores(30, 0)).toBeNull();
    expect(cpuCoresUsed(undefined, 4)).toBeNull();
  });
});

describe('pctOf', () => {
  it('derives a bar value from the byte figures and caps it at 100', () => {
    expect(pctOf(2 * GB, 8 * GB)).toBe(25);
    expect(pctOf(9 * GB, 8 * GB)).toBe(100);
    expect(pctOf(null, 8 * GB)).toBeNull();
    expect(pctOf(1, 0)).toBeNull();
  });
});

describe('remembered choice', () => {
  it('defaults to percent and remembers absolute', () => {
    storage.remove('ap.nodeUnits');
    expect(loadNodeUnits()).toBe('percent');
    saveNodeUnits('absolute');
    expect(loadNodeUnits()).toBe('absolute');
    saveNodeUnits('percent');
    expect(loadNodeUnits()).toBe('percent');
  });
  it('ignores junk', () => {
    storage.set('ap.nodeUnits', '"bytes"');
    expect(loadNodeUnits()).toBe('percent');
    storage.set('ap.nodeUnits', 'not json');
    expect(loadNodeUnits()).toBe('percent');
    storage.remove('ap.nodeUnits');
  });
});
