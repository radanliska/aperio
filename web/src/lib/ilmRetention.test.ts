import { describe, expect, it } from 'vitest';
import type { IlmPhaseSummary } from '../api-types/IlmPhaseSummary';
import type { IlmRetention } from '../api-types/IlmRetention';
import { EM_DASH } from './format';
import { ARROW, FOREVER, barSegments, cellTitle, deleteText, formatSpan, retentionText, retentionTitle, tierText } from './ilmRetention';

const DAY = 86_400_000;
const full: IlmRetention = {
  tiers: [
    { name: 'hot', duration_ms: 7 * DAY },
    { name: 'warm', duration_ms: 23 * DAY },
    { name: 'cold', duration_ms: 30 * DAY },
  ],
  delete_after_ms: 365 * DAY,
};
const keeps: IlmRetention = { tiers: [{ name: 'hot', duration_ms: 3 * DAY }, { name: 'warm', duration_ms: null }], delete_after_ms: null };
const deleteOnly: IlmRetention = { tiers: [], delete_after_ms: 30 * DAY };
const nothing: IlmRetention = { tiers: [], delete_after_ms: null };

const phase = (name: string, min_age: string): IlmPhaseSummary => ({ name, min_age, actions: [] });

describe('formatSpan', () => {
  it('picks the largest unit that fits and keeps one decimal', () => {
    expect(formatSpan(7 * DAY)).toBe('7d');
    expect(formatSpan(36 * 3_600_000)).toBe('1.5d');
    expect(formatSpan(12.5 * DAY)).toBe('12.5d');
    expect(formatSpan(6 * 3_600_000)).toBe('6h');
    expect(formatSpan(90 * 60_000)).toBe('1.5h');
    expect(formatSpan(45 * 60_000)).toBe('45m');
    expect(formatSpan(30_000)).toBe('30s');
    expect(formatSpan(250)).toBe('250ms');
    expect(formatSpan(1)).toBe('1ms');
  });

  it('shows 0 for nothing, negative, or broken values', () => {
    expect(formatSpan(0)).toBe('0');
    expect(formatSpan(-5 * DAY)).toBe('0');
    expect(formatSpan(Number.NaN)).toBe('0');
    expect(formatSpan(Number.POSITIVE_INFINITY)).toBe('0');
  });
});

describe('retention text', () => {
  it('lists the tier durations and the total age at deletion', () => {
    expect(retentionText(full)).toBe(`7d ${ARROW} 23d ${ARROW} 30d ${ARROW} 365d`);
  });

  it('ends with forever when nothing deletes, and shows only delete when there are no tiers', () => {
    expect(retentionText(keeps)).toBe(`3d ${ARROW} ${FOREVER}`);
    expect(retentionText(deleteOnly)).toBe('30d');
    expect(retentionText(nothing)).toBe(EM_DASH);
  });
});

describe('cells', () => {
  it('shows a dash for a missing phase and forever for a tier or delete without an end', () => {
    expect(tierText(full, 'hot')).toBe('7d');
    expect(tierText(full, 'frozen')).toBe(EM_DASH);
    expect(tierText(keeps, 'warm')).toBe(FOREVER);
    expect(deleteText(full)).toBe('365d');
    expect(deleteText(keeps)).toBe(FOREVER);
    expect(deleteText(nothing)).toBe(EM_DASH);
  });
});

describe('bar', () => {
  it('is proportional to the durations', () => {
    const s = barSegments(full);
    expect(s.map((x) => x.tier)).toEqual(['hot', 'warm', 'cold']);
    expect(s.map((x) => x.weight)).toEqual([7 * DAY, 23 * DAY, 30 * DAY]);
    expect(s.some((x) => x.open)).toBe(false);
  });

  it('gives the open tier a fixed share and the whole bar when it stands alone', () => {
    const s = barSegments(keeps);
    const total = s.reduce((a, x) => a + x.weight, 0);
    expect(s[1]?.open).toBe(true);
    expect((s[1]?.weight ?? 0) / total).toBeCloseTo(0.12, 5);
    expect(barSegments({ tiers: [{ name: 'hot', duration_ms: null }], delete_after_ms: null })).toEqual([{ tier: 'hot', weight: 1, open: true }]);
    expect(barSegments(deleteOnly)).toEqual([]);
  });

  it('keeps a tier that lasts no time at weight 0', () => {
    expect(barSegments({ tiers: [{ name: 'hot', duration_ms: 0 }, { name: 'warm', duration_ms: DAY }], delete_after_ms: null })[0]?.weight).toBe(0);
  });
});

describe('tooltips', () => {
  const phases = [phase('hot', '0ms'), phase('warm', '36h'), phase('delete', '30d')];
  const r: IlmRetention = { tiers: [{ name: 'hot', duration_ms: 36 * 3_600_000 }, { name: 'warm', duration_ms: 28.5 * DAY }], delete_after_ms: 30 * DAY };

  it('keeps the original min_age next to the converted duration', () => {
    const t = retentionTitle(r, phases);
    expect(t).toContain('hot: starts at 0ms, lasts 1.5d');
    expect(t).toContain('warm: starts at 36h, lasts 28.5d');
    expect(t).toContain('delete: starts at 30d');
    expect(t).toContain('rollover');
  });

  it('says so when there is no delete phase or no phase', () => {
    expect(retentionTitle(keeps, [phase('hot', '0ms'), phase('warm', '3d')])).toContain(`kept ${FOREVER}`);
    expect(retentionTitle(nothing, [])).toBe('The policy has no phases.');
    expect(cellTitle(full, [phase('hot', '0ms')], 'frozen')).toBe('The policy has no frozen phase.');
    expect(cellTitle(r, phases, 'warm')).toContain('starts at 36h');
  });
});
