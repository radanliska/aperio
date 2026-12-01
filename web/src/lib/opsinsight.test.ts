import { describe, expect, it } from 'vitest';
import type { OpsFinding } from '../api-types/OpsFinding';
import { EM_DASH } from './format';
import {
  FINDING_SOURCES,
  PAGE_SIZES,
  loadTasksFindings,
  mergeSources,
  normalizePageSize,
  offsetAfterRefresh,
  offsetForPageSize,
  pageLabel,
  sourcesToLoad,
  unavailableText,
  ariaSort,
  barWidth,
  buildPoolsQuery,
  buildTasksQuery,
  cancelEsPath,
  cancelHadProblem,
  cancelPath,
  cancelResultText,
  childrenLabel,
  defaultDir,
  findingSentence,
  formatDuration,
  formatPct,
  formatQueueSize,
  formatRate,
  hasTaskFilters,
  initialPoolsState,
  initialTasksState,
  isTaskId,
  mergeFindings,
  minSecondsToMs,
  nextSort,
  nodeNames,
  pageRange,
  pressureLevel,
  priorityLevel,
  queueLevel,
  rejectionLevel,
  severityLabel,
  sortFindings,
  sparkText,
  sparkline,
  truncate,
} from './opsinsight';

function finding(over: Partial<OpsFinding>): OpsFinding {
  return {
    code: 'x',
    severity: 'info',
    node: null,
    pool: null,
    index: null,
    shard: null,
    tier: null,
    metric: null,
    value: 0,
    reference: null,
    share_percent: null,
    window_s: null,
    ...over,
  };
}

describe('number formatting', () => {
  it('formats durations across ranges', () => {
    expect(formatDuration(null)).toBe(EM_DASH);
    expect(formatDuration(-1)).toBe(EM_DASH);
    expect(formatDuration(250)).toBe('250 ms');
    expect(formatDuration(1500)).toBe('1.5 s');
    expect(formatDuration(30_000)).toBe('30 s');
    expect(formatDuration(125_000)).toBe('2 min 5 s');
    expect(formatDuration(120_000)).toBe('2 min');
    expect(formatDuration(3_780_000)).toBe('1 h 3 min');
    expect(formatDuration(3 * 86_400_000 + 2 * 3_600_000)).toBe('3 d 2 h');
  });

  it('formats rates, percents and queue sizes', () => {
    expect(formatRate(undefined)).toBe(EM_DASH);
    expect(formatRate(0)).toBe('0/s');
    expect(formatRate(0.05)).toBe('<0.1/s');
    expect(formatRate(2.34)).toBe('2.3/s');
    expect(formatRate(1234.4)).toBe('1,234/s');
    expect(formatPct(null)).toBe(EM_DASH);
    expect(formatPct(5.2)).toBe('5.2%');
    expect(formatPct(42.4)).toBe('42%');
    expect(formatQueueSize(-1)).toBe(EM_DASH);
    expect(formatQueueSize(null)).toBe(EM_DASH);
    expect(formatQueueSize(1000)).toBe('1,000');
  });

  it('clamps bar widths', () => {
    expect(barWidth(null)).toBe(0);
    expect(barWidth(-5)).toBe(0);
    expect(barWidth(55)).toBe(55);
    expect(barWidth(250)).toBe(100);
  });
});

describe('levels', () => {
  it('classifies memory pressure', () => {
    expect(pressureLevel(null)).toBe('ok');
    expect(pressureLevel(69.9)).toBe('ok');
    expect(pressureLevel(70)).toBe('warn');
    expect(pressureLevel(90)).toBe('crit');
  });

  it('classifies queues and rejections', () => {
    expect(queueLevel(0, 100)).toBe('ok');
    expect(queueLevel(5, 100)).toBe('warn');
    expect(queueLevel(80, 100)).toBe('crit');
    expect(queueLevel(500, -1)).toBe('warn');
    expect(rejectionLevel(0, 0)).toBe('ok');
    expect(rejectionLevel(10, 0)).toBe('warn');
    expect(rejectionLevel(10, 1)).toBe('crit');
    expect(priorityLevel('urgent')).toBe('warn');
    expect(priorityLevel('normal')).toBe('ok');
  });
});

describe('findings', () => {
  it('labels severities', () => {
    expect(severityLabel('crit')).toBe('Critical');
    expect(severityLabel('warn')).toBe('Warning');
    expect(severityLabel('info')).toBe('Note');
  });

  it('sorts by severity and keeps server order within one severity', () => {
    const a = finding({ code: 'a', severity: 'info' });
    const b = finding({ code: 'b', severity: 'crit' });
    const c = finding({ code: 'c', severity: 'warn' });
    const d = finding({ code: 'd', severity: 'crit' });
    expect(sortFindings([a, b, c, d]).map((f) => f.code)).toEqual(['b', 'd', 'c', 'a']);
  });

  it('merges lists without exact duplicates and tolerates undefined', () => {
    const a = finding({ code: 'q', severity: 'warn', node: 'n1', value: 1 });
    const merged = mergeFindings([a], undefined, [{ ...a }, finding({ code: 'q', severity: 'crit', node: 'n2', value: 1 })]);
    expect(merged).toHaveLength(2);
    expect(merged[0]!.severity).toBe('crit');
  });

  it('words queue findings', () => {
    expect(findingSentence(finding({ code: 'queue_growing', node: 'n1', pool: 'write', reference: 10, value: 500, window_s: 60 }))).toBe(
      'The write queue on n1 grew from 10 to 500 in the last 1 min.',
    );
    expect(findingSentence(finding({ code: 'queue_growing', pool: 'search', reference: 1, value: 2 }))).toBe('The search queue grew from 1 to 2.');
    expect(findingSentence(finding({ code: 'queue_near_limit', node: 'n1', pool: 'write', value: 900, reference: 1000 }))).toBe(
      'The write queue on n1 holds 900 of 1,000 items; more will be rejected.',
    );
    expect(findingSentence(finding({ code: 'rejections_rising', node: 'n1', pool: 'write', value: 2.5 }))).toBe(
      'The write pool on n1 rejects 2.5 requests per second.',
    );
  });

  it('words hot node and bulk findings', () => {
    expect(findingSentence(finding({ code: 'hot_node_queue', node: 'n1', pool: 'write', share_percent: 80, value: 80, reference: 100 }))).toBe(
      'n1 holds 80% of the write queue (80 of 100).',
    );
    expect(findingSentence(finding({ code: 'hot_node_queue', node: 'n1', pool: 'write', value: 1, reference: 1 }))).toContain('holds most of');
    expect(findingSentence(finding({ code: 'hot_node_rejections', node: 'n1', pool: 'write', share_percent: 90, value: 12 }))).toBe(
      'n1 causes 90% of the write rejections (12 per second).',
    );
    expect(findingSentence(finding({ code: 'long_bulk', node: 'n1', value: 120_000, reference: 30_000 }))).toBe(
      'A bulk request on n1 has been running for 2 min (threshold 30 s).',
    );
  });

  it('words indexing pressure findings', () => {
    expect(findingSentence(finding({ code: 'indexing_pressure_high', node: 'n1', value: 85, reference: 1024 * 1024 }))).toContain(
      'Indexing memory on n1 is at 85% of its limit (1.00 MB)',
    );
    expect(findingSentence(finding({ code: 'indexing_rejections', node: 'n1', value: 20 }))).toBe(
      'Indexing pressure on n1 rejects 20 requests per second.',
    );
  });

  it('words hot spot findings', () => {
    const hotNode = findingSentence(finding({ code: 'hot_node_indexing', node: 'n1', tier: 'data_hot', value: 40, reference: 10 }));
    expect(hotNode).toContain('n1 carries 40% of the indexing');
    expect(hotNode).toContain('hot tier carries 10%');
    expect(hotNode).toContain('(4.0x the average)');
    const hotShard = findingSentence(finding({ code: 'hot_shard', node: 'n1', index: 'logs', shard: 3, value: 300, reference: 100 }));
    expect(hotShard).toContain('Shard 3 of logs on n1 receives 3.0x');
    expect(findingSentence(finding({ code: 'shard_skew', index: 'logs', shard: 2, node: 'n2', metric: 'docs', value: 3 }))).toBe(
      'Index logs is skewed: its largest primary shard (2 on n2) holds 3.0x the average document count of its primaries.',
    );
    expect(findingSentence(finding({ code: 'shard_skew', index: 'logs', metric: 'size', value: 3 }))).toContain('average size');
    expect(findingSentence(finding({ code: 'uneven_shard_count', node: 'n3', tier: 'data_warm', value: 200, reference: 100 }))).toBe(
      'n3 holds 200 shards, 2.0x the average of the warm tier (100).',
    );
    expect(findingSentence(finding({ code: 'idle_nodes_for_write_index', index: 'w', tier: 'data_hot', value: 1, reference: 4 }))).toBe(
      'Write index w has 1 primary but its hot tier has 4 data nodes, so 3 of them take no part in writing it.',
    );
  });

  it('falls back to a generic sentence for unknown codes', () => {
    expect(findingSentence(finding({ code: 'some_new_code', node: 'n1', pool: 'write' }))).toBe('some new code on n1 (write).');
  });
});

describe('pool query and sort', () => {
  it('starts with queue descending', () => {
    expect(initialPoolsState()).toMatchObject({ sort: 'queue', dir: 'desc', offset: 0, limit: 100 });
  });

  it('defaults names to ascending and numbers to descending', () => {
    expect(defaultDir('node')).toBe('asc');
    expect(defaultDir('pool')).toBe('asc');
    expect(defaultDir('rejected')).toBe('desc');
  });

  it('flips the same column and resets a new one', () => {
    expect(nextSort({ sort: 'queue', dir: 'desc' }, 'queue')).toEqual({ sort: 'queue', dir: 'asc' });
    expect(nextSort({ sort: 'queue', dir: 'asc' }, 'queue')).toEqual({ sort: 'queue', dir: 'desc' });
    expect(nextSort({ sort: 'queue', dir: 'desc' }, 'node')).toEqual({ sort: 'node', dir: 'asc' });
  });

  it('reports aria-sort', () => {
    expect(ariaSort({ sort: 'queue', dir: 'asc' }, 'queue')).toBe('ascending');
    expect(ariaSort({ sort: 'queue', dir: 'desc' }, 'queue')).toBe('descending');
    expect(ariaSort({ sort: 'queue', dir: 'desc' }, 'node')).toBe('none');
  });

  it('leaves empty filters out of the query', () => {
    expect(buildPoolsQuery(initialPoolsState())).toEqual({ sort: 'queue', dir: 'desc', offset: 0, limit: 100 });
    expect(buildPoolsQuery({ ...initialPoolsState(), pool: 'write', node: '  n1 ' })).toMatchObject({ pool: 'write', node: 'n1' });
  });
});

describe('sparkline', () => {
  const pt = (t: number, queue: number) => ({ t, queue, rejected_per_s: null });

  it('is empty with fewer than two points but reports the maximum', () => {
    expect(sparkline([pt(0, 7)], 100, 20)).toEqual({ line: '', max: 7 });
  });

  it('scales into the box with padding, y growing downwards', () => {
    const s = sparkline([pt(0, 0), pt(10, 10)], 104, 24);
    expect(s.max).toBe(10);
    expect(s.line).toBe('2.0,22.0 102.0,2.0');
  });

  it('draws a flat baseline when the queue is always empty', () => {
    expect(sparkline([pt(0, 0), pt(10, 0)], 104, 24).line).toBe('2.0,22.0 102.0,22.0');
  });

  it('describes the history in text', () => {
    expect(sparkText('write', [pt(0, 1)])).toBe('write queue history: not enough samples yet');
    expect(sparkText('write', [pt(0, 5), pt(1, 2)])).toBe('write queue history: now 2, highest 5');
  });
});

describe('tasks', () => {
  it('converts typed seconds to milliseconds', () => {
    expect(minSecondsToMs('')).toBeNull();
    expect(minSecondsToMs('abc')).toBeNull();
    expect(minSecondsToMs('0')).toBeNull();
    expect(minSecondsToMs('-3')).toBeNull();
    expect(minSecondsToMs('30')).toBe(30_000);
    expect(minSecondsToMs('1,5')).toBe(1500);
  });

  it('builds a minimal query and adds only set filters', () => {
    expect(buildTasksQuery(initialTasksState())).toEqual({ offset: 0, limit: 100, sort: 'running', dir: 'desc' });
    const q = buildTasksQuery({ ...initialTasksState(), preset: 'bulk', node: ' n1 ', minSeconds: '2', opaque: 'abc' });
    expect(q).toEqual({ offset: 0, limit: 100, sort: 'running', dir: 'desc', preset: 'bulk', node: 'n1', min_ms: 2000, opaque_id: 'abc' });
  });

  it('detects filters besides the preset', () => {
    expect(hasTaskFilters({ ...initialTasksState(), preset: 'bulk' })).toBe(false);
    expect(hasTaskFilters({ ...initialTasksState(), minSeconds: 'x' })).toBe(false);
    expect(hasTaskFilters({ ...initialTasksState(), parent: 'n:1' })).toBe(true);
  });

  it('validates and encodes task ids', () => {
    expect(isTaskId('aB-_9:123')).toBe(true);
    expect(isTaskId('node:')).toBe(false);
    expect(isTaskId('a/b:1')).toBe(false);
    expect(isTaskId('abc')).toBe(false);
    expect(cancelPath('n1:42')).toBe('tasks/n1%3A42/cancel');
    expect(cancelEsPath('n1:42')).toBe('/_tasks/n1:42/_cancel');
  });

  it('words cancel results', () => {
    expect(cancelResultText('n1:1', { task_id: 'n1:1', cancelled: 1, failures: [] })).toContain('requested for 1 task ');
    expect(cancelResultText('n1:1', { task_id: 'n1:1', cancelled: 3, failures: [] })).toContain('3 tasks');
    expect(cancelResultText('n1:1', { task_id: 'n1:1', cancelled: 0, failures: [] })).toContain('did not cancel any task');
    expect(cancelResultText('n1:1', { task_id: 'n1:1', cancelled: 1, failures: ['a', 'b'] })).toContain('Failures: a; b');
    expect(cancelHadProblem({ task_id: 'x', cancelled: 0, failures: [] })).toBe(true);
    expect(cancelHadProblem({ task_id: 'x', cancelled: 1, failures: ['f'] })).toBe(true);
    expect(cancelHadProblem({ task_id: 'x', cancelled: 1, failures: [] })).toBe(false);
  });
});

describe('small helpers', () => {
  it('truncates long text', () => {
    expect(truncate(null)).toBe('');
    expect(truncate('short', 10)).toBe('short');
    expect(truncate('abcdefghij', 5)).toBe('abcd…');
  });

  it('labels children and page ranges', () => {
    expect(childrenLabel(1)).toBe('1 child');
    expect(childrenLabel(1200)).toBe('1,200 children');
    expect(pageRange(0, 0, 0)).toBe('0');
    expect(pageRange(100, 100, 250)).toBe('101–200 of 250');
  });

  it('lists unique sorted node names', () => {
    expect(nodeNames([{ node: 'b' }, { node: 'a' }, { node: 'b' }])).toEqual(['a', 'b']);
  });
});

describe('findings sources', () => {
  const f = (code: string, severity: OpsFinding['severity']): OpsFinding => ({ code, severity, value: 1 }) as OpsFinding;
  const base = { active: 'none', tasksOpened: false, auto: false, last: {}, now: 10_000, minGapMs: 2000 };

  it('merges all sources sorted by severity and skips missing ones', () => {
    const out = mergeSources({ pools: [f('a', 'info')], tasks: undefined, pressure: [f('b', 'crit')] });
    expect(out.map((x) => x.code)).toEqual(['b', 'a']);
  });

  it('loads tasks findings only after the tab was opened or with auto refresh', () => {
    expect(loadTasksFindings(false, false)).toBe(false);
    expect(loadTasksFindings(true, false)).toBe(true);
    expect(loadTasksFindings(false, true)).toBe(true);
    expect(sourcesToLoad(base).map((s) => s.id)).toEqual(['pools', 'pressure', 'hotspots']);
    expect(sourcesToLoad({ ...base, auto: true }).map((s) => s.id)).toContain('tasks');
  });

  it('skips the active panel and recently loaded sources', () => {
    expect(sourcesToLoad({ ...base, active: 'pools' }).map((s) => s.id)).not.toContain('pools');
    const ids = sourcesToLoad({ ...base, last: { pressure: 9000, hotspots: 7000 } }).map((s) => s.id);
    expect(ids).toEqual(['pools', 'hotspots']);
  });

  it('uses the smallest window for pools and tasks', () => {
    expect(FINDING_SOURCES.find((s) => s.id === 'pools')?.query).toEqual({ limit: 1 });
    expect(FINDING_SOURCES.find((s) => s.id === 'tasks')?.query).toEqual({ limit: 1 });
  });

  it('words the unavailable note', () => {
    expect(unavailableText([])).toBe('');
    expect(unavailableText(['a'])).toBe('1 source unavailable');
    expect(unavailableText(['a', 'b'])).toBe('2 sources unavailable');
  });
});

describe('page size rules', () => {
  it('accepts only offered sizes', () => {
    expect(PAGE_SIZES).toEqual([50, 100, 250, 500]);
    expect(normalizePageSize(250)).toBe(250);
    expect(normalizePageSize(77)).toBe(100);
  });

  it('realigns the offset when the size changes', () => {
    expect(offsetForPageSize(300, 250)).toBe(250);
    expect(offsetForPageSize(100, 500)).toBe(0);
    expect(offsetForPageSize(0, 50)).toBe(0);
  });

  it('keeps the page across refreshes and steps back when the table shrank', () => {
    expect(offsetAfterRefresh(200, 1234, 100)).toBe(200);
    expect(offsetAfterRefresh(200, 150, 100)).toBe(100);
    expect(offsetAfterRefresh(200, 200, 100)).toBe(100);
    expect(offsetAfterRefresh(200, 0, 100)).toBe(0);
    expect(offsetAfterRefresh(0, 0, 100)).toBe(0);
  });

  it('labels the page', () => {
    expect(pageLabel(100, 1234, 100)).toBe('Page 2 of 13');
    expect(pageLabel(0, 0, 100)).toBe('Page 1 of 1');
  });
});
