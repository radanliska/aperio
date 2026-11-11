import { describe, expect, it } from 'vitest';
import type { Watermarks } from '../api-types/Watermarks';
import { markLevel, markPositions, markTitle, nextMark, toMarkText, watermarkSource } from './watermarks';

const GB = 1024 ** 3;
const marks = { low: 850 * GB, high: 900 * GB, flood: 950 * GB };

const wm = (over: Partial<Watermarks> = {}): Watermarks => ({
  enabled: true,
  source: 'cluster',
  note: null,
  low: { raw: '85%', kind: 'percent', percent: 85, bytes: null, max_headroom_bytes: 200 * GB },
  high: { raw: '90%', kind: 'percent', percent: 90, bytes: null, max_headroom_bytes: null },
  flood: { raw: '95%', kind: 'percent', percent: 95, bytes: null, max_headroom_bytes: null },
  ...over,
});

describe('distance to the next watermark', () => {
  it('walks low, high, flood stage', () => {
    expect(nextMark(838 * GB, marks)).toEqual({ name: 'low', bytes: 12 * GB, passed: 0 });
    expect(nextMark(850 * GB, marks)).toEqual({ name: 'high', bytes: 50 * GB, passed: 1 });
    expect(nextMark(899 * GB, marks)).toEqual({ name: 'high', bytes: GB, passed: 1 });
    expect(nextMark(900 * GB, marks)).toEqual({ name: 'flood', bytes: 50 * GB, passed: 2 });
    expect(nextMark(950 * GB, marks)).toEqual({ name: 'flood', bytes: 0, passed: 3 });
    expect(nextMark(960 * GB, marks)).toEqual({ name: 'flood', bytes: -10 * GB, passed: 3 });
  });

  it('has no answer without figures', () => {
    expect(nextMark(null, marks)).toBeNull();
    expect(nextMark(100, null)).toBeNull();
    expect(nextMark(Number.NaN, marks)).toBeNull();
  });
});

describe('text and level', () => {
  it('says what is left and what is passed', () => {
    expect(toMarkText(nextMark(838 * GB, marks))).toBe('12.0 GB to low');
    expect(toMarkText(nextMark(870 * GB, marks))).toBe('over low, 30.0 GB to high');
    expect(toMarkText(nextMark(920 * GB, marks))).toBe('over high, 30.0 GB to flood stage');
    expect(toMarkText(nextMark(951 * GB, marks))).toBe('over flood stage');
    expect(toMarkText(null)).toBe('—');
  });

  it('colors by the marks reached', () => {
    expect(markLevel(nextMark(100 * GB, marks))).toBe('ok');
    expect(markLevel(nextMark(860 * GB, marks))).toBe('warn');
    expect(markLevel(nextMark(910 * GB, marks))).toBe('crit');
    expect(markLevel(nextMark(990 * GB, marks))).toBe('crit');
    expect(markLevel(null)).toBe('ok');
  });
});

describe('marks on the bar', () => {
  it('places the ticks as shares of the disk', () => {
    const p = markPositions(1000 * GB, marks);
    expect(p.map((x) => x.name)).toEqual(['low', 'high', 'flood']);
    expect(p.map((x) => Math.round(x.pct * 10) / 10)).toEqual([85, 90, 95]);
    expect(markPositions(0, marks)).toEqual([]);
    expect(markPositions(null, marks)).toEqual([]);
    expect(markPositions(1000, null)).toEqual([]);
    // A mark beyond the disk is pinned to the end.
    expect(markPositions(100 * GB, marks).every((x) => x.pct === 100)).toBe(true);
  });

  it('explains a tick', () => {
    expect(markTitle('low', wm(), 850 * GB)).toContain('85% used, or 200 GB free on big disks');
    const bytes = wm({ low: { raw: '500gb', kind: 'bytes', percent: null, bytes: 500 * GB, max_headroom_bytes: null } });
    expect(markTitle('low', bytes, 500 * GB)).toContain('500 GB free');
    expect(markTitle('flood', null, GB)).toBe('flood stage watermark (reached at 1.00 GB used)');
  });
});

describe('where the values come from', () => {
  it('names the source', () => {
    expect(watermarkSource(wm())).toBe('Disk watermarks read from the cluster settings: low 85%, high 90%, flood stage 95%.');
    expect(watermarkSource(wm({ source: 'default', note: 'this account may not read the cluster settings' }))).toContain(
      'Default disk watermarks assumed',
    );
    expect(watermarkSource(wm({ enabled: false }))).toContain('switched off');
    expect(watermarkSource(null)).toBeNull();
  });
});
