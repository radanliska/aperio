import { describe, expect, it } from 'vitest';
import type { ProfileNode } from '../api-types/ProfileNode';
import type { QueryFinding } from '../api-types/QueryFinding';
import { EM_DASH } from './format';
import {
  MAX_LIMIT,
  SLOWLOG_HOURS,
  SLOWLOG_TOML,
  THRESHOLD_KEYS,
  avgTookMs,
  buildSlowlogQuery,
  checkThresholdIndex,
  formatHours,
  slowlogNotes,
  slowlogReasonSentence,
  thresholdOn,
  thresholdRows,
  thresholdText,
  MAX_QUERY_BYTES,
  allBranchKeys,
  breakdownText,
  buildIndexStatsQuery,
  buildProfileRequest,
  buildShapesQuery,
  caveatSentence,
  coverageText,
  findingPath,
  findingSentence,
  flattenTree,
  formatAvgMs,
  formatHitRatio,
  formatNs,
  hitRatioWord,
  initialIndexStatsState,
  listText,
  prettyShape,
  severityLabel,
  shapesRefreshMs,
  shardLabel,
  sharePercent,
  sortQueryFindings,
} from './searchanalysis';

const finding = (o: Partial<QueryFinding> = {}): QueryFinding => ({ code: 'x', severity: 'warn', path: null, value: null, limit: null, ...o });
const node = (type: string, children: ProfileNode[] = []): ProfileNode => ({ type, description: '', time_ns: 1000, breakdown: [], children });

describe('findings', () => {
  it('labels severities', () => {
    expect(severityLabel('crit')).toBe('Critical');
    expect(severityLabel('warn')).toBe('Warning');
    expect(severityLabel('info')).toBe('Note');
  });

  it('sorts most serious first and keeps the server order within a severity', () => {
    const list = [finding({ code: 'a', severity: 'info' }), finding({ code: 'b', severity: 'warn' }), finding({ code: 'c', severity: 'crit' }), finding({ code: 'd', severity: 'warn' })];
    expect(sortQueryFindings(list).map((f) => f.code)).toEqual(['c', 'b', 'd', 'a']);
    expect(list.map((f) => f.code)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('puts the numbers into the sentences', () => {
    expect(findingSentence(finding({ code: 'huge_size', value: 10000 }))).toContain('size is 10,000');
    expect(findingSentence(finding({ code: 'big_terms_list', value: 5000, limit: 1000 }))).toContain('terms query with 5,000 values');
    expect(findingSentence(finding({ code: 'big_terms_list', value: 5000, limit: 1000 }))).toContain('under 1,000');
  });

  it('words deep pagination differently for critical and warning', () => {
    const crit = findingSentence(finding({ code: 'deep_pagination', severity: 'crit', value: 20000, limit: 10000 }));
    const warn = findingSentence(finding({ code: 'deep_pagination', severity: 'warn', value: 5000, limit: 10000 }));
    expect(crit).toContain('refuses it');
    expect(warn).toContain('Paging this deep');
  });

  it('handles optional numbers, plurals, and unknown codes', () => {
    expect(findingSentence(finding({ code: 'query_string_many_fields' }))).toContain('many fields (or a * pattern)');
    expect(findingSentence(finding({ code: 'query_string_many_fields', value: 40, limit: 20 }))).toContain('40 fields');
    expect(findingSentence(finding({ code: 'must_instead_of_filter', value: 1 }))).toContain('The 1 clause in must');
    expect(findingSentence(finding({ code: 'must_instead_of_filter', value: 3 }))).toContain('The 3 clauses in must');
    expect(findingSentence(finding({ code: 'must_instead_of_filter' }))).toContain('The clauses in must');
    expect(findingSentence(finding({ code: 'something_new' }))).toBe('something_new');
  });

  it('shows the path or a dash', () => {
    expect(findingPath(finding({ path: 'query.bool.must[0]' }))).toBe('query.bool.must[0]');
    expect(findingPath(finding())).toBe(EM_DASH);
  });
});

describe('caveats and coverage', () => {
  it('words caveats and shows unknown codes as they are', () => {
    expect(caveatSentence('only_running_searches')).toContain('Only searches that are running');
    expect(caveatSentence('new_caveat')).toBe('new_caveat');
  });

  it('writes the coverage line with singular and plural', () => {
    expect(coverageText({ sample_count: 1, span_s: 0, searches_in_last_sample: 1 })).toBe('1 sample; 1 search running in the last sample.');
    expect(coverageText({ sample_count: 12, span_s: 60, searches_in_last_sample: 4 })).toMatch(/^12 samples over .+; 4 searches running in the last sample\.$/);
  });
});

describe('queries and small helpers', () => {
  it('builds the shapes query with a clamped limit', () => {
    expect(buildShapesQuery('total_ms', 25)).toEqual({ sort: 'total_ms', limit: 25 });
    expect(buildShapesQuery('count', 5000).limit).toBe(MAX_LIMIT);
    expect(buildShapesQuery('count', 0).limit).toBe(1);
  });

  it('builds the index stats query, trimming the filter', () => {
    expect(buildIndexStatsQuery(initialIndexStatsState())).toEqual({ sort: 'avg_ms', dir: 'desc', limit: 25 });
    expect(buildIndexStatsQuery({ sort: 'queries', dir: 'asc', q: ' logs ', limit: 500 })).toEqual({ sort: 'queries', dir: 'asc', limit: MAX_LIMIT, q: 'logs' });
  });

  it('lists items with a count of the rest', () => {
    expect(listText([])).toBe(EM_DASH);
    expect(listText(['a', 'b'])).toBe('a, b');
    expect(listText(['a', 'b'], 1005)).toBe('a, b and 1,003 more');
  });

  it('pretty prints JSON and leaves other text alone', () => {
    expect(prettyShape('{"a":1}')).toBe('{\n  "a": 1\n}');
    expect(prettyShape('not json')).toBe('not json');
  });

  it('keeps the shapes refresh at 5 s or more, 0 stays off', () => {
    expect(shapesRefreshMs(0)).toBe(0);
    expect(shapesRefreshMs(1000)).toBe(5000);
    expect(shapesRefreshMs(30_000)).toBe(30_000);
  });

  it('formats times, ratios, and shares', () => {
    expect(formatAvgMs(null)).toBe(EM_DASH);
    expect(formatAvgMs(1.234)).toBe('1.23 ms');
    expect(formatHitRatio(null)).toBe(EM_DASH);
    expect(formatHitRatio(5.4)).toBe('5.4%');
    expect(formatHitRatio(87.4)).toBe('87%');
    expect(hitRatioWord(null)).toBe('no data');
    expect([95, 50, 10].map(hitRatioWord)).toEqual(['good', 'fair', 'poor']);
    expect(formatNs(500)).toBe('500 ns');
    expect(formatNs(1500)).toBe('1.5 µs');
    expect(formatNs(2_500_000)).toBe('2.50 ms');
    expect(formatNs(-1)).toBe(EM_DASH);
    expect(sharePercent(1, 0)).toBe(EM_DASH);
    expect(sharePercent(1, 4)).toBe('25%');
    expect(sharePercent(1, 100)).toBe('1.0%');
    expect(shardLabel({ index: 'logs-1', shard: 3, node: 'n1' })).toBe('logs-1 [3] on n1');
    expect(shardLabel({ index: 'logs-1', shard: null, node: '' })).toBe(`logs-1 on ${EM_DASH}`);
  });
});

describe('inspector request', () => {
  it('builds the request from indices and a JSON object', () => {
    const r = buildProfileRequest(' logs-* , metrics ', '{"query":{"match_all":{}}}');
    expect(r).toEqual({ ok: true, body: { indices: 'logs-*,metrics', query: { query: { match_all: {} } } } });
  });

  it('rejects missing or invalid indices', () => {
    expect(buildProfileRequest('  , ', '{}')).toMatchObject({ ok: false, error: expect.stringContaining('Enter the indices') });
    expect(buildProfileRequest('-bad', '{}')).toMatchObject({ ok: false, error: expect.stringContaining('Indices may only contain') });
    expect(buildProfileRequest('a b', '{}')).toMatchObject({ ok: false });
  });

  it('rejects empty, broken, non-object, and oversized queries', () => {
    expect(buildProfileRequest('logs', '  ')).toMatchObject({ ok: false, error: expect.stringContaining('Paste a search body') });
    expect(buildProfileRequest('logs', '{"a":')).toMatchObject({ ok: false, error: expect.stringContaining('not valid JSON') });
    expect(buildProfileRequest('logs', '[1]')).toEqual({ ok: false, error: 'The query must be a JSON object.' });
    expect(buildProfileRequest('logs', '42')).toEqual({ ok: false, error: 'The query must be a JSON object.' });
    const big = JSON.stringify({ q: 'x'.repeat(MAX_QUERY_BYTES) });
    expect(buildProfileRequest('logs', big)).toEqual({ ok: false, error: 'The query is larger than 64 KB.' });
  });
});

describe('profile trees', () => {
  const tree = [node('A', [node('A0', [node('A00')]), node('A1')]), node('B')];

  it('shows only the roots while nothing is expanded', () => {
    const rows = flattenTree(tree, new Set());
    expect(rows.map((r) => r.key)).toEqual(['0', '1']);
    expect(rows[0]).toMatchObject({ hasChildren: true, expanded: false, depth: 0 });
    expect(rows[1]).toMatchObject({ hasChildren: false, expanded: false });
  });

  it('puts children right after an expanded node with their depth and keys', () => {
    const rows = flattenTree(tree, new Set(['0', '0.0']));
    expect(rows.map((r) => `${r.depth}:${r.key}:${r.node.type}`)).toEqual(['0:0:A', '1:0.0:A0', '2:0.0.0:A00', '1:0.1:A1', '0:1:B']);
  });

  it('applies the prefix to the expanded set only, not to the row keys', () => {
    const rows = flattenTree(tree, new Set(['q:0']), 'q:');
    expect(rows.map((r) => r.key)).toEqual(['0', '0.0', '0.1', '1']);
  });

  it('lists the keys of all branches, with the prefix', () => {
    expect(allBranchKeys(tree)).toEqual(['0', '0.0']);
    expect(allBranchKeys(tree, 'q:')).toEqual(['q:0', 'q:0.0']);
    expect(allBranchKeys([node('leaf')])).toEqual([]);
  });

  it('writes the breakdown of a node', () => {
    const n: ProfileNode = { ...node('T'), breakdown: [{ name: 'score', ns: 2_500_000 }, { name: 'next_doc', ns: 800 }] };
    expect(breakdownText(n)).toBe('score 2.50 ms, next_doc 800 ns');
    expect(breakdownText(node('T'))).toBe('');
  });
});

describe('slow log', () => {
  it('builds a bounded query', () => {
    expect(buildSlowlogQuery(24, 'total_ms', 50)).toEqual({ hours: 24, sort: 'total_ms', limit: 50 });
    expect(buildSlowlogQuery(0, 'count', 500)).toEqual({ hours: 1, sort: 'count', limit: MAX_LIMIT });
    expect(buildSlowlogQuery(5000, 'max_ms', 0).hours).toBe(720);
    expect(buildSlowlogQuery(Number.NaN, 'count', 5).hours).toBe(24);
    expect(SLOWLOG_HOURS.map((h) => h.hours)).toEqual([1, 6, 24, 72, 168]);
  });

  it('explains each reason, and shows the TOML when not configured', () => {
    expect(slowlogReasonSentence('not_configured')).toContain('not configured');
    expect(slowlogReasonSentence('forbidden', 'filebeat-*')).toContain('filebeat-*');
    expect(slowlogReasonSentence('not_found', 'x')).toContain('does not exist');
    expect(slowlogReasonSentence('weird')).toContain('weird');
    expect(SLOWLOG_TOML).toContain('[search_analysis]');
    expect(SLOWLOG_TOML).toContain('slowlog_index =');
    expect(SLOWLOG_TOML).toContain('"elasticsearch.slowlog.source"');
  });

  it('notes the cap and the unusable documents', () => {
    expect(slowlogNotes({ capped: false, cap: 1000, documents: 5, unparsed: 0, hours: 24 })).toEqual([]);
    const notes = slowlogNotes({ capped: true, cap: 1000, documents: 1000, unparsed: 3, hours: 168 });
    expect(notes).toHaveLength(2);
    expect(notes[0]).toContain('1,000');
    expect(notes[0]).toContain('7 days');
    expect(notes[1]).toContain('3 of 1,000');
    expect(formatHours(1)).toBe('1 hour');
    expect(formatHours(6)).toBe('6 hours');
  });

  it('averages the took', () => {
    expect(avgTookMs({ count: 4, total_ms: 10_000 })).toBe(2500);
    expect(avgTookMs({ count: 0, total_ms: 0 })).toBeNull();
  });
});

describe('slow-log thresholds', () => {
  it('accepts exact index names only', () => {
    expect(checkThresholdIndex('logs-2026.10.29')).toBeNull();
    expect(checkThresholdIndex('.ds-logs-1')).toBeNull();
    for (const bad of ['', '  ', 'logs-*', 'a,b', 'a b', '_all', '-x', '+x', '..', 'a/b']) {
      expect(checkThresholdIndex(bad), bad).not.toBeNull();
    }
  });

  it('lists the eight keys in order, off when the answer lacks them', () => {
    const rows = thresholdRows({
      settings: [
        { key: 'index.search.slowlog.threshold.query.warn', value: '10s', explicit: true },
        { key: 'index.search.slowlog.threshold.query.info', value: '-1', explicit: false },
        { key: 'index.search.slowlog.level', value: 'TRACE', explicit: false },
      ],
    });
    expect(rows.map((r) => r.key)).toEqual(THRESHOLD_KEYS.map((k) => k.key));
    expect(rows[0]).toMatchObject({ value: '10s', explicit: true, example: '10s' });
    expect(rows[1]?.value).toBeNull();
    expect(rows[3]?.example).toBe('500ms');
    expect(thresholdText(rows[0]!)).toBe('10s');
    expect(thresholdText(rows[1]!)).toBe('off (-1)');
    expect(thresholdOn('-1')).toBe(false);
    expect(thresholdOn(null)).toBe(false);
    expect(thresholdOn('500ms')).toBe(true);
    expect(thresholdRows({ settings: [] }).every((r) => !thresholdOn(r.value))).toBe(true);
  });
});
