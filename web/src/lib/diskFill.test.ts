import { describe, expect, it } from 'vitest';
import type { FillTarget } from '../api-types/FillTarget';
import type { NodeDiskFillResponse } from '../api-types/NodeDiskFillResponse';
import type { NodeDiskFillRow } from '../api-types/NodeDiskFillRow';
import { DiskFillTrackers, FILL_HINT, fillMap, fillView, formatGrowthPerHour } from './diskFill';
import { NO_ESTIMATE_TEXT } from './estimate';
import { EM_DASH } from './format';

const GB = 1_000_000_000;

const target = (name: string, margin: number, eta: number | null): FillTarget => ({
  name,
  threshold_free_bytes: 100 * GB,
  margin_bytes: margin,
  crossed: margin < 0,
  eta_s: eta,
});

/** A node with 40, 90, and 140 GB of room to the three watermarks, growing at `growth` bytes/s. */
function row(growth: number | null, over: Partial<NodeDiskFillRow> = {}): NodeDiskFillRow {
  const eta = (m: number) => (growth !== null && growth > 0 ? m / growth : null);
  return {
    node: 'hot-1',
    supported: true,
    reason: null,
    total_bytes: 1000 * GB,
    available_bytes: 190 * GB,
    growth_bytes_per_s: growth,
    targets: [target('low', 40 * GB, eta(40 * GB)), target('high', 90 * GB, eta(90 * GB)), target('flood', 140 * GB, eta(140 * GB))],
    headline: 'low',
    ...over,
  };
}

const answer = (takenAt: number, r: NodeDiskFillRow): NodeDiskFillResponse => ({ taken_at: takenAt, sample_count: 5, span_s: 60, nodes: [r] });

describe('the estimate needs three samples to give a range', () => {
  it('says "cannot estimate yet" for the first two answers and a range from the third', () => {
    const trackers = new DiskFillTrackers();
    const growth = 1_000_000; // 1 MB/s: 40 GB take 40,000 s (11 h)
    const text = (takenAt: number) => {
      const r = row(growth);
      trackers.update(answer(takenAt, r));
      return fillView(r, trackers, takenAt).text;
    };
    expect(text(1_000_000)).toBe(`low: ${NO_ESTIMATE_TEXT}`);
    expect(text(1_010_000)).toBe(`low: ${NO_ESTIMATE_TEXT}`);
    const third = text(1_020_000);
    expect(third).toMatch(/^low in /);
    expect(third).not.toContain(NO_ESTIMATE_TEXT);
    expect(third).toMatch(/\d+ h/);
  });

  it('widens the range when the estimates disagree', () => {
    const steady = new DiskFillTrackers();
    const jumpy = new DiskFillTrackers();
    for (let i = 0; i < 3; i++) {
      const at = 1_000_000 + i * 10_000;
      steady.update(answer(at, row(1_000_000)));
      jumpy.update(answer(at, row(i === 1 ? 4_000_000 : 1_000_000)));
    }
    const a = steady.rangeText('hot-1', 'low', 1_020_000);
    const b = jumpy.rangeText('hot-1', 'low', 1_020_000);
    expect(a).not.toBe(b);
    expect(b).toContain(' - ');
  });
});

describe('states that are stated instead of estimated', () => {
  const trackers = new DiskFillTrackers();

  it('is "not growing" for a flat or emptying disk', () => {
    expect(fillView(row(0), trackers, 0)).toMatchObject({ text: 'not growing', level: 'none' });
    const v = fillView(row(-5_000), trackers, 0);
    expect(v.text).toBe('not growing');
    expect(v.lines.at(-1)).toMatch(/down/);
  });

  it('says it cannot estimate before the growth is known', () => {
    const v = fillView(row(null), trackers, 0);
    expect(v.text).toContain(NO_ESTIMATE_TEXT);
    expect(v.lines).toHaveLength(3);
    expect(v.lines[0]).toContain(NO_ESTIMATE_TEXT);
  });

  it('names a crossed watermark and moves the headline to the next one', () => {
    const r = row(1_000_000, {
      targets: [target('low', -30 * GB, null), target('high', 20 * GB, 20_000), target('flood', 70 * GB, 70_000)],
      headline: 'high',
    });
    const t = new DiskFillTrackers();
    for (let i = 0; i < 3; i++) t.update(answer(1_000_000 + i * 10_000, r));
    const v = fillView(r, t, 1_020_000);
    expect(v.text).toMatch(/^above low; high in /);
    expect(v.level).toBe('crit');
    expect(v.lines[0]).toMatch(/^Above the low watermark, by /);
  });

  it('is critical above every watermark', () => {
    const r = row(1_000_000, {
      targets: [target('low', -3 * GB, null), target('high', -2 * GB, null), target('flood', -1 * GB, null)],
      headline: null,
    });
    expect(fillView(r, new DiskFillTrackers(), 0)).toMatchObject({ text: 'above the flood-stage watermark', level: 'crit' });
  });

  it('shows a dash with the reason for an unsupported node (frozen role)', () => {
    const r = row(null, { supported: false, reason: 'The node has the frozen role.', targets: [], headline: null });
    expect(fillView(r, new DiskFillTrackers(), 0)).toEqual({ text: EM_DASH, level: 'none', lines: ['The node has the frozen role.'] });
  });

  it('states the scope for frozen nodes in the hint and carries no disclaimer', () => {
    expect(FILL_HINT).toContain('Not calculated for frozen nodes');
    expect(FILL_HINT).not.toMatch(/not verified|not tested|unverified/i);
  });
});

describe('trackers', () => {
  it('start over when the disk stops growing, and forget nodes that left', () => {
    const t = new DiskFillTrackers();
    for (let i = 0; i < 3; i++) t.update(answer(1_000_000 + i * 10_000, row(1_000_000)));
    expect(t.rangeText('hot-1', 'low', 1_020_000)).not.toBe(NO_ESTIMATE_TEXT);
    t.update(answer(1_030_000, row(0)));
    expect(t.rangeText('hot-1', 'low', 1_030_000)).toBe(NO_ESTIMATE_TEXT);
    t.update({ taken_at: 1_040_000, sample_count: 1, span_s: 0, nodes: [] });
    expect(t.rangeText('hot-1', 'low', 1_040_000)).toBe(NO_ESTIMATE_TEXT);
  });

  it('keeps nodes apart and ignores a repeated sample time', () => {
    const t = new DiskFillTrackers();
    const other = row(2_000_000, { node: 'warm-1' });
    for (let i = 0; i < 3; i++) {
      const resp = answer(1_000_000 + i * 10_000, row(1_000_000));
      resp.nodes.push(other);
      t.update(resp);
      t.update(resp);
    }
    const a = t.rangeText('hot-1', 'low', 1_020_000);
    const b = t.rangeText('warm-1', 'low', 1_020_000);
    expect(a).not.toBe(NO_ESTIMATE_TEXT);
    expect(a).not.toBe(b);
  });
});

describe('helpers', () => {
  it('formats the growth per hour and keys rows by name', () => {
    expect(formatGrowthPerHour(1_000_000)).toBe('3.35 GB/h');
    expect(formatGrowthPerHour(null)).toBe(EM_DASH);
    expect(fillMap({ nodes: [row(1)] }).get('hot-1')?.node).toBe('hot-1');
    expect(fillMap(null).size).toBe(0);
  });
});
