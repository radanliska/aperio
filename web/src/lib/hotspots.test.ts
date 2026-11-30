import { describe, expect, it } from 'vitest';
import { EM_DASH } from './format';
import {
  DEFAULT_SHARD_LIMIT,
  barPercent,
  buildShardsQuery,
  buildSkewQuery,
  coverageText,
  factorOf,
  formatRatio,
  markerPosition,
  maxOf,
  placementNote,
  shardKind,
  skewBarText,
  skewInputProblem,
  sourceLabel,
  sourceText,
  tierDeviationWord,
  tierHeading,
  tierLabel,
  waitingText,
  windowNote,
} from './hotspots';

describe('tier wording', () => {
  it('maps tier roles to short labels', () => {
    expect(tierLabel('data_hot')).toBe('hot');
    expect(tierLabel('data_warm')).toBe('warm');
    expect(tierLabel('data_cold')).toBe('cold');
    expect(tierLabel('data_frozen')).toBe('frozen');
    expect(tierLabel('data_content')).toBe('content');
    expect(tierLabel('data')).toBe('data');
    expect(tierLabel('whatever')).toBe('data');
  });

  it('builds group headings', () => {
    expect(tierHeading('data_hot')).toBe('Hot tier');
    expect(tierHeading('data_frozen')).toBe('Frozen tier');
    expect(tierHeading('data')).toBe('Data nodes without a tier role');
  });

  it('describes deviation from the tier average', () => {
    expect(tierDeviationWord(null)).toBe('no comparison yet');
    expect(tierDeviationWord(150)).toBe('at least double the tier average');
    expect(tierDeviationWord(30)).toBe('above the tier average');
    expect(tierDeviationWord(0)).toBe('about the tier average');
    expect(tierDeviationWord(-30)).toBe('below the tier average');
    expect(tierDeviationWord(-60)).toBe('well below the tier average');
  });
});

describe('ratios', () => {
  it('formats ratios', () => {
    expect(formatRatio(null)).toBe(EM_DASH);
    expect(formatRatio(NaN)).toBe(EM_DASH);
    expect(formatRatio(3.14)).toBe('3.1x');
    expect(formatRatio(12.6)).toBe('13x');
  });

  it('computes factors and rejects a missing or zero reference', () => {
    expect(factorOf(30, 10)).toBe(3);
    expect(factorOf(30, 0)).toBeNull();
    expect(factorOf(30, null)).toBeNull();
    expect(factorOf(undefined, 10)).toBeNull();
    expect(factorOf(Infinity, 10)).toBeNull();
  });
});

describe('sources and notes', () => {
  it('labels known and unknown sources', () => {
    expect(sourceLabel('counter_change')).toBe('indices that indexed since the previous sample');
    expect(sourceLabel('data_stream_write')).toBe('newest backing index of each data stream');
    expect(sourceLabel('alias_write')).toBe('write index of each alias');
    expect(sourceLabel('new_kind')).toBe('new kind');
  });

  it('describes sources that are available or missing', () => {
    expect(sourceText({ source: 'alias_write', available: true, found: 1200, used: 100 })).toBe('write index of each alias: 100 sampled of 1,200');
    expect(sourceText({ source: 'counter_change', available: false, found: 0, used: 0 })).toBe(
      'indices that indexed since the previous sample: needs a second sample',
    );
    expect(sourceText({ source: 'alias_write', available: false, found: 0, used: 0 })).toBe('write index of each alias: could not be read');
  });

  it('states the coverage, with and without the cap', () => {
    expect(coverageText(1, false, 50)).toContain('1 sampled candidate index,');
    expect(coverageText(40, false, 50)).toContain('40 sampled candidate indices');
    expect(coverageText(50, true, 50)).toContain('limit of 50; the busiest were kept');
  });

  it('words placement notes', () => {
    expect(placementNote('data_streams_unavailable')).toContain('could not be read');
    expect(placementNote('activity_unknown')).toContain('No indexing rates yet');
    expect(placementNote('some_note')).toBe('some note');
    expect(shardKind(true)).toBe('Primary');
    expect(shardKind(false)).toBe('Replica');
  });

  it('words waiting and window notes', () => {
    expect(waitingText('nodes')).toContain('Node rates');
    expect(waitingText('shards')).toContain('Shard rates');
    expect(windowNote(null)).toBe('');
    expect(windowNote(0)).toBe('');
    expect(windowNote(27.6)).toBe('Averaged over about 28 s.');
  });
});

describe('bars', () => {
  it('positions markers and bars within 0..100', () => {
    expect(markerPosition(25, 100)).toBe(25);
    expect(markerPosition(250, 100)).toBe(100);
    expect(markerPosition(-5, 100)).toBe(0);
    expect(markerPosition(null, 100)).toBe(0);
    expect(markerPosition(5, 0)).toBe(0);
    expect(barPercent(1, 4)).toBe(25);
  });

  it('finds the largest known number', () => {
    expect(maxOf([])).toBe(0);
    expect(maxOf([null, 2, undefined, 7, NaN])).toBe(7);
  });
});

describe('queries and input', () => {
  it('leaves the default primary choice out and validates the limit', () => {
    expect(buildShardsQuery('any', 50)).toEqual({ limit: 50 });
    expect(buildShardsQuery('true', 100)).toEqual({ limit: 100, primary: 'true' });
    expect(buildShardsQuery('false', 7)).toEqual({ limit: DEFAULT_SHARD_LIMIT, primary: 'false' });
  });

  it('trims the skew index', () => {
    expect(buildSkewQuery('  logs-1 ')).toEqual({ index: 'logs-1' });
  });

  it('accepts one exact index name', () => {
    expect(skewInputProblem('logs-2024.01')).toBeNull();
    expect(skewInputProblem('  logs  ')).toBeNull();
  });

  it('rejects empty, long, wildcard, list, space, and bad leading characters', () => {
    expect(skewInputProblem('   ')).toBe('Type an index name.');
    expect(skewInputProblem('a'.repeat(256))).toBe('An index name has at most 255 characters.');
    for (const bad of ['logs-*', 'a,b', 'a b', 'a?b', 'a/b', 'a#b', 'a:b']) {
      expect(skewInputProblem(bad)).toContain('exact index name');
    }
    for (const bad of ['-a', '_a', '+a', '.', '..']) {
      expect(skewInputProblem(bad)).toContain('does not start');
    }
  });

  it('describes a skew bar for screen readers', () => {
    expect(skewBarText('docs', 3, '1,200', 2.5)).toBe('Shard 3 documents: 1,200, 2.5x the average');
    expect(skewBarText('size', 1, '5 GB', null)).toBe('Shard 1 size: 5 GB');
  });
});
