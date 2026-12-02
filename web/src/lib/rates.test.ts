import { describe, expect, it } from 'vitest';
import type { RatesPoint } from '../api-types/RatesPoint';
import { EM_DASH } from './format';
import {
  BUSIEST_LIMIT,
  buildBusiestQuery,
  buildNodesQuery,
  busiestPath,
  initialNodeRatesState,
  resolveRatesSub,
  compactCount,
  deviationWord,
  formatDeleteRate,
  formatDeviation,
  formatDocsRate,
  formatGetRate,
  formatQueryRate,
  formatRateUnit,
  formatShare,
  indexRatePath,
  initialBusiestState,
  maxRate,
  rateBarWidth,
  rateSparkText,
  rateSparkline,
  sampleNote,
  seriesOf,
  WAIT_NOTE,
  windowText,
} from './rates';

describe('compactCount', () => {
  it('uses k and M suffixes', () => {
    expect(compactCount(950)).toBe('950');
    expect(compactCount(1234)).toBe('1.2k');
    expect(compactCount(12_400)).toBe('12k');
    expect(compactCount(3_400_000)).toBe('3.4M');
    expect(compactCount(25_000_000)).toBe('25M');
  });
});

describe('rate formatting', () => {
  it('returns a dash for unknown or invalid values', () => {
    expect(formatRateUnit(null, 'docs')).toBe(EM_DASH);
    expect(formatRateUnit(undefined, 'docs')).toBe(EM_DASH);
    expect(formatRateUnit(NaN, 'docs')).toBe(EM_DASH);
    expect(formatRateUnit(-1, 'docs')).toBe(EM_DASH);
  });

  it('handles none, trickle, small and large rates', () => {
    expect(formatRateUnit(0, 'docs')).toBe('0 docs/s');
    expect(formatRateUnit(0.04, 'docs')).toBe('<0.1 docs/s');
    expect(formatRateUnit(2.46, 'docs')).toBe('2.5 docs/s');
    expect(formatRateUnit(1200, 'docs')).toBe('1.2k docs/s');
  });

  it('has a wrapper per unit', () => {
    expect(formatDocsRate(5)).toBe('5.0 docs/s');
    expect(formatQueryRate(5)).toBe('5.0 queries/s');
    expect(formatGetRate(5)).toBe('5.0 gets/s');
    expect(formatDeleteRate(null)).toBe(EM_DASH);
  });

  it('formats deviations with a sign', () => {
    expect(formatDeviation(25.4)).toBe('+25%');
    expect(formatDeviation(-10)).toBe('-10%');
    expect(formatDeviation(0.2)).toBe('0%');
    expect(formatDeviation(null)).toBe(EM_DASH);
  });

  it('formats shares', () => {
    expect(formatShare(4.26)).toBe('4.3%');
    expect(formatShare(55.5)).toBe('56%');
    expect(formatShare(undefined)).toBe(EM_DASH);
  });

  it('describes deviations in words', () => {
    expect(deviationWord(null)).toBe('unknown');
    expect(deviationWord(80)).toBe('well above the average');
    expect(deviationWord(20)).toBe('above the average');
    expect(deviationWord(0)).toBe('about the average');
    expect(deviationWord(-20)).toBe('below the average');
    expect(deviationWord(-60)).toBe('well below the average');
  });
});

describe('bars and maximum', () => {
  it('computes and clamps bar widths', () => {
    expect(rateBarWidth(50, 200)).toBe(25);
    expect(rateBarWidth(500, 200)).toBe(100);
    expect(rateBarWidth(null, 200)).toBe(0);
    expect(rateBarWidth(5, 0)).toBe(0);
  });

  it('finds the largest known value', () => {
    expect(maxRate([])).toBe(0);
    expect(maxRate([null, 3, undefined, 9, NaN])).toBe(9);
  });
});

describe('notes', () => {
  it('shows the waiting note until two samples exist', () => {
    expect(sampleNote(1)).toBe(WAIT_NOTE);
    expect(sampleNote(2)).toBe('');
    expect(windowText(null)).toBe(WAIT_NOTE);
    expect(windowText(0)).toBe(WAIT_NOTE);
    expect(windowText(28.4)).toBe('Averaged over about 28 s.');
  });
});

describe('node rows and sections', () => {
  it('builds the node query and leaves an empty filter out', () => {
    expect(buildNodesQuery(initialNodeRatesState())).toEqual({ sort: 'indexing', dir: 'desc' });
    expect(buildNodesQuery({ sort: 'name', dir: 'asc', q: ' hot-* ' })).toEqual({ sort: 'name', dir: 'asc', q: 'hot-*' });
    expect(resolveRatesSub(undefined, null)).toBe('nodes');
    expect(resolveRatesSub('indices', 'nodes')).toBe('indices');
    expect(resolveRatesSub(undefined, 'indices')).toBe('indices');
  });
});

describe('query building', () => {
  it('leaves an empty name filter out', () => {
    expect(buildBusiestQuery(initialBusiestState())).toEqual({ sort: 'indexing', dir: 'desc', limit: BUSIEST_LIMIT });
    expect(buildBusiestQuery({ scope: 'indices', sort: 'search', dir: 'asc', q: '  logs-* ' })).toEqual({ sort: 'search', dir: 'asc', limit: BUSIEST_LIMIT, q: 'logs-*' });
    expect(buildBusiestQuery({ scope: 'datastreams', sort: 'name', dir: 'asc', q: '' })).toEqual({ sort: 'name', dir: 'asc', limit: BUSIEST_LIMIT });
  });

  it('builds routes', () => {
    expect(busiestPath('indices')).toBe('rates/indices');
    expect(busiestPath('datastreams')).toBe('rates/datastreams');
    expect(indexRatePath('a b/c')).toBe('rates/index/a%20b%2Fc');
  });
});

describe('sparkline', () => {
  const s = (...v: Array<number | null>) => v.map((x, i) => ({ t: i * 10, v: x }));

  it('extracts one series from the history', () => {
    const h: RatesPoint[] = [
      { t: 1, indexing_per_s: 5, search_per_s: null, fetch_per_s: null, get_per_s: null, delete_per_s: null },
      { t: 2, indexing_per_s: null, search_per_s: 1, fetch_per_s: null, get_per_s: null, delete_per_s: null },
    ];
    expect(seriesOf(h, 'indexing_per_s')).toEqual([
      { t: 1, v: 5 },
      { t: 2, v: null },
    ]);
  });

  it('is empty when no value is known', () => {
    expect(rateSparkline(s(null, null), 100, 20)).toEqual({ lines: [], dots: [], max: 0 });
  });

  it('draws one line for a continuous run', () => {
    const r = rateSparkline(s(0, 10), 104, 24);
    expect(r.lines).toEqual(['2.0,22.0 102.0,2.0']);
    expect(r.dots).toEqual([]);
    expect(r.max).toBe(10);
  });

  it('splits lines at gaps and draws an isolated value as a dot', () => {
    const r = rateSparkline(s(1, 2, null, 3, null, 4, 4), 104, 24);
    expect(r.lines).toHaveLength(2);
    expect(r.dots).toHaveLength(1);
  });

  it('draws a lone trailing value as a dot', () => {
    const r = rateSparkline(s(1, null, 2), 104, 24);
    expect(r.lines).toEqual([]);
    expect(r.dots).toHaveLength(2);
  });

  it('describes the history in text', () => {
    expect(rateSparkText('Indexing', s(1, null), 'docs')).toBe('Indexing history: not enough samples yet');
    expect(rateSparkText('Indexing', s(1, 5, null), 'docs')).toBe('Indexing history: now ' + EM_DASH + ', highest 5.0 docs/s');
  });
});
