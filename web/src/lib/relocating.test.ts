import { describe, expect, it } from 'vitest';
import type { PlannedResponse } from '../api-types/PlannedResponse';
import type { RelocationRow } from '../api-types/RelocationRow';
import type { RelocationsResponse } from '../api-types/RelocationsResponse';
import {
  blockingDeciders,
  decisionClass,
  emptyActiveText,
  estimateHelp,
  ThroughputTracker,
  formatDuration,
  formatEstimate,
  overallEstimateMs,
  remainingMs,
  formatProgress,
  moveParams,
  moveSizeText,
  nodeBars,
  PLANNED_MOVES_HELP,
  plannedStatsLine,
  progressOf,
  reasonLabel,
  settingItems,
  subTabOf,
  targetBars,
  targetSummaryTitle,
  whyNothingMoves,
} from './relocating';
import { PlannedSource, RelocationSource, relocatingViewFor } from './relocating.svelte';
import { parseHash, clusterHash } from './route';

describe('routes and sub-tabs', () => {
  it('keeps #/c/<id>/relocating stable and adds /planned', () => {
    expect(parseHash('#/c/prod/relocating')).toEqual({ name: 'cluster', cluster: 'prod', tab: 'relocating' });
    expect(parseHash('#/c/prod/relocating/planned')).toEqual({
      name: 'cluster',
      cluster: 'prod',
      tab: 'relocating',
      arg: 'planned',
    });
    expect(clusterHash('prod', 'relocating')).toBe('#/c/prod/relocating');
    expect(clusterHash('prod', 'relocating', 'planned')).toBe('#/c/prod/relocating/planned');
  });

  it('opens the active moves unless the argument says planned', () => {
    expect(subTabOf(undefined)).toBe('active');
    expect(subTabOf('planned')).toBe('planned');
    expect(subTabOf('whatever')).toBe('active');
  });
});

describe('sorting and params', () => {
  it('sends sort, direction, and a trimmed filter; an empty filter is left out', () => {
    expect(moveParams({ sort: 'time', dir: 'desc', q: '  logs ' }, 100, 100)).toEqual({
      offset: 100,
      limit: 100,
      sort: 'time',
      dir: 'desc',
      q: 'logs',
    });
    expect(moveParams({ sort: 'index', dir: 'asc', q: ' ' }, 0, 100)['q']).toBeUndefined();
  });
});

describe('formatting', () => {
  it('formats durations', () => {
    expect(formatDuration(null)).toBe('—');
    expect(formatDuration(850)).toBe('850 ms');
    expect(formatDuration(4200)).toBe('4.2 s');
    expect(formatDuration(42_000)).toBe('42 s');
    expect(formatDuration(185_000)).toBe('3 m 05 s');
    expect(formatDuration(7_800_000)).toBe('2 h 10 m');
  });

  it('formats progress and clamps it for the bar', () => {
    expect(formatProgress(null)).toBe('—');
    expect(formatProgress(3.54)).toBe('3.5%');
    expect(formatProgress(42.4)).toBe('42%');
    expect(formatProgress(0)).toBe('0%');
    expect(progressOf({ bytes_percent: 140 })).toBe(100);
    expect(progressOf({ bytes_percent: -3 })).toBe(0);
    expect(progressOf({ bytes_percent: null })).toBeNull();
  });

  it('labels reasons and decisions', () => {
    expect(reasonLabel('relocation')).toBe('relocation');
    expect(reasonLabel('replica_recovery')).toBe('replica copy');
    expect(reasonLabel('something_new')).toBe('something_new');
    expect(decisionClass('yes')).toBe('yes');
    expect(decisionClass('NO')).toBe('no');
    expect(decisionClass('throttled')).toBe('wait');
    expect(decisionClass(null)).toBe('none');
    expect(blockingDeciders([{ decision: 'YES' }, { decision: 'NO' }, { decision: 'THROTTLE' }])).toHaveLength(2);
    expect(emptyActiveText('')).toBe('Nothing is relocating.');
    expect(emptyActiveText('x')).toBe('No active move matches the filter.');
  });
});

describe('node strip', () => {
  it('scales both bars to the busiest count and keeps small counts visible', () => {
    const bars = nodeBars([
      { name: 'a', incoming: 10, outgoing: 0 },
      { name: 'b', incoming: 1, outgoing: 5 },
    ]);
    expect(bars[0]).toMatchObject({ inPct: 100, outPct: 0 });
    expect(bars[1]).toMatchObject({ inPct: 10, outPct: 50 });
    expect(nodeBars([{ name: 'c', incoming: 1, outgoing: 100 }])[0]!.inPct).toBe(8);
    expect(nodeBars([])).toEqual([]);
  });
});

describe('settings strip', () => {
  const settings = [
    { key: 'cluster.routing.allocation.node_concurrent_recoveries', value: '4', source: 'persistent' },
    { key: 'cluster.routing.rebalance.enable', value: 'none', source: 'transient' },
    { key: 'cluster.routing.allocation.enable', value: 'all', source: 'default' },
    { key: 'indices.recovery.max_bytes_per_sec', value: '40mb', source: 'default' },
    { key: 'cluster.routing.allocation.cluster_concurrent_rebalance', value: null, source: 'unset' },
  ];

  it('marks explicit values and the ones that stop moves', () => {
    const items = settingItems(settings);
    const by = (key: string) => items.find((i) => i.key === key)!;
    expect(by('cluster.routing.allocation.node_concurrent_recoveries')).toMatchObject({ changed: true, blocking: false, label: 'recoveries per node' });
    expect(by('cluster.routing.rebalance.enable')).toMatchObject({ changed: true, blocking: true });
    expect(by('cluster.routing.allocation.enable')).toMatchObject({ changed: false, blocking: false });
    expect(by('cluster.routing.allocation.cluster_concurrent_rebalance').value).toBe('—');
    expect(whyNothingMoves(items)).toContain('rebalance is "none"');
    expect(whyNothingMoves(items.filter((i) => !i.blocking))).toBe('');
  });
});

describe('planned stats line', () => {
  it('shows the counts and tones, and survives missing stats', () => {
    expect(plannedStatsLine(null, 7)).toEqual([expect.objectContaining({ label: 'planned moves', value: '7' })]);
    const items = plannedStatsLine(
      {
        computation_active: false,
        converged: true,
        computation_submitted: 1,
        computation_executed: 1,
        computation_iterations: 1,
        computed_shard_movements: 3,
        computation_time_in_millis: 3,
        reconciliation_time_in_millis: 1,
        unassigned_shards: 2,
        total_allocations: 1500,
        undesired_allocations: 40,
        undesired_allocations_ratio: 0.026,
      },
      40,
    );
    expect(items.map((i) => i.label)).toEqual(['planned moves', 'undesired allocations of 1,500', 'unassigned', 'balance computation']);
    expect(items[1]).toMatchObject({ value: '40', tone: 'warn' });
    expect(items[2]).toMatchObject({ value: '2', tone: 'crit' });
    expect(items[3]!.value).toBe('converged');
  });
});

describe('planned moves hint', () => {
  it('says what the list leaves out instead of offering a filter', () => {
    const item = plannedStatsLine(null, 3)[0]!;
    expect(item.help).toBe(PLANNED_MOVES_HELP);
    for (const word of ['balance.threshold', 'rebalance.enable', 'cluster_concurrent_rebalance', 'unassigned copy', 'forced']) {
      expect(item.help).toContain(word);
    }
  });
});

describe('planned size estimate', () => {
  const size = (over: Partial<{ bytesTotal: number; unknown: number; truncated: boolean }> = {}) => ({
    bytesTotal: 5 * 1024 ** 3,
    unknown: 0,
    truncated: false,
    ...over,
  });

  it('adds "about X to move" after the planned moves, only when something moves', () => {
    const items = plannedStatsLine(null, 12, size());
    expect(items.map((i) => i.label)).toEqual(['planned moves', 'to move']);
    expect(items[1]).toMatchObject({ value: 'about 5.00 GB', tone: '' });
    expect(items[1]!.note).toBeUndefined();
    expect(items[1]!.help).toContain('ESTIMATE');
    // Nothing planned: no size figure (it would say "about 0 B to move").
    expect(plannedStatsLine(null, 0, size({ bytesTotal: 0 })).map((i) => i.label)).toEqual(['planned moves']);
    // Terabytes read as terabytes.
    expect(plannedStatsLine(null, 3, size({ bytesTotal: 2.5 * 1024 ** 4 }))[1]!.value).toBe('about 2.50 TB');
  });

  it('says how many sizes are unknown', () => {
    expect(plannedStatsLine(null, 1200, size({ unknown: 7 }))[1]!.note).toBe('7 of 1,200 sizes unknown');
  });

  it('explains the estimate, and that a capped list is a sample but the total is not', () => {
    const plain = estimateHelp(40, false);
    expect(plain).toMatch(/replica may find part of its data already on the target/);
    expect(plain).not.toContain('sample');
    const capped = estimateHelp(12_345, true);
    expect(capped).toContain('sample of the first 5,000');
    expect(capped).toContain('covers all 12,345 planned moves');
  });

  it('shows an unknown size as a question mark', () => {
    expect(moveSizeText(null)).toBe('?');
    expect(moveSizeText(0)).toBe('0 B');
    expect(moveSizeText(1536)).toBe('1.50 KB');
  });

  it('draws the per-node bars on one scale and falls back to move counts when no size is known', () => {
    const bars = targetBars([
      { name: 'a', moves: 5, bytes: 1000 },
      { name: 'b', moves: 1, bytes: 500 },
      { name: 'c', moves: 9, bytes: 0 },
      { name: 'd', moves: 1, bytes: 1 },
    ]);
    expect(bars.map((b) => b.pct)).toEqual([100, 50, 0, 3]);
    expect(bars[2]).toMatchObject({ name: 'c', moves: 9 });
    const byMoves = targetBars([
      { name: 'a', moves: 4, bytes: 0 },
      { name: 'b', moves: 2, bytes: 0 },
    ]);
    expect(byMoves.map((b) => b.pct)).toEqual([100, 50]);
    expect(targetBars([])).toEqual([]);
  });

  it('titles the summary with the node count, listed and beyond', () => {
    expect(targetSummaryTitle(100, 25)).toBe('Incoming data per target node (125 nodes)');
    expect(targetSummaryTitle(1, 0)).toBe('Incoming data per target node (1 node)');
  });
});

const flush = () => new Promise<void>((r) => setTimeout(r, 0));

function row(i: number): RelocationRow {
  return {
    index: `idx-${i}`,
    shard: 0,
    primary: true,
    reason: 'relocation',
    recovery_type: 'peer',
    stage: 'index',
    source_node: 'n1',
    target_node: 'n2',
    bytes_percent: 50,
    bytes_recovered: 5,
    bytes_to_copy: 10,
    files_percent: 50,
    files_recovered: 1,
    files_to_copy: 2,
    translog_percent: 0,
    time_ms: 1000,
  };
}

describe('RelocationSource', () => {
  function fakeGet(total: number) {
    const calls: Array<{ path: string; query: Record<string, unknown> }> = [];
    const get = (async (path: string, query?: Record<string, unknown>) => {
      calls.push({ path, query: query ?? {} });
      const offset = Number(query?.['offset'] ?? 0);
      const limit = Number(query?.['limit'] ?? 100);
      const rows = Array.from({ length: Math.max(0, Math.min(limit, total - offset)) }, (_, i) => row(offset + i));
      const w: RelocationsResponse = {
        version: 1000 + calls.length,
        taken_at: 1000 + calls.length,
        total,
        matched: total,
        offset,
        truncated: total > 150,
        summary: { relocating: total, other: 0, bytes_recovered: 5 * total, bytes_to_copy: 10 * total, bytes_remaining: 5 * total },
        nodes_total: 1,
        nodes: [{ name: 'n2', incoming: total, outgoing: 0 }],
        rows,
      };
      return w;
    }) as unknown as ConstructorParameters<typeof RelocationSource>[2];
    return { calls, get };
  }

  it('pages 100 rows at a time and keeps the totals and the node counts of the answer', async () => {
    const { calls, get } = fakeGet(250);
    const src = new RelocationSource('api/c/x', { sort: 'index', dir: 'asc', q: '' }, get);
    src.list.ensureRange(0, 5);
    await flush();
    expect(calls[0]).toMatchObject({
      path: 'api/c/x/relocations',
      query: { offset: 0, limit: 100, sort: 'index', dir: 'asc' },
    });
    expect(src.summary.relocating).toBe(250);
    expect(src.summary.bytes_remaining).toBe(1250);
    expect(src.nodes).toEqual([{ name: 'n2', incoming: 250, outgoing: 0 }]);
    expect(src.nodesTotal).toBe(1);
    expect(src.truncated).toBe(true);
    expect(src.list.getRow(3)?.index).toBe('idx-3');
    src.list.ensureRange(205, 210);
    await flush();
    expect(calls.at(-1)!.query['offset']).toBe(200);
    expect(src.list.getRow(207)?.index).toBe('idx-207');
    src.destroy();
  });

  it('a refresh replaces the rows on screen with newer progress', async () => {
    const { calls, get } = fakeGet(3);
    const src = new RelocationSource('api/c/x', { sort: 'index', dir: 'asc', q: '' }, get);
    src.list.ensureRange(0, 2);
    await flush();
    const first = src.list.version;
    src.list.refresh();
    await flush();
    expect(calls.length).toBe(2);
    expect(src.list.version).not.toBe(first);
    expect(src.list.getRow(0)?.index).toBe('idx-0');
    src.destroy();
  });

  it('passes sort, direction and the filter and starts again at the top', async () => {
    const { calls, get } = fakeGet(10);
    const src = new RelocationSource('api/c/x', { sort: 'index', dir: 'asc', q: '' }, get);
    src.list.ensureRange(0, 5);
    await flush();
    src.setQuery({ sort: 'progress', dir: 'desc', q: 'logs' });
    await flush();
    expect(calls.at(-1)).toMatchObject({ query: { offset: 0, sort: 'progress', dir: 'desc', q: 'logs' } });
    src.destroy();
  });
});

describe('PlannedSource', () => {
  function planned(available: boolean): PlannedResponse {
    return {
      version: 1,
      taken_at: 1,
      available,
      reason: available ? null : 'no internal API',
      es_status: available ? null : 404,
      stats: null,
      total_moves: available ? 2 : 0,
      truncated: false,
      total: available ? 2 : 0,
      matched: available ? 2 : 0,
      offset: 0,
      moves_bytes_total: available ? 3_000_000_000 : 0,
      moves_unknown_size: available ? 1 : 0,
      target_nodes: available
        ? [
            { name: 'n2', moves: 1, bytes: 3_000_000_000 },
            { name: 'n4', moves: 1, bytes: 0 },
          ]
        : [],
      target_nodes_more: available ? 3 : 0,
      source_nodes: available
        ? [
            { name: 'n1', moves: 1, bytes: 3_000_000_000 },
            { name: 'n3', moves: 1, bytes: 0 },
          ]
        : [],
      source_nodes_more: 0,
      rows: available
        ? [
            { index: 'a', shard: 0, primary: true, from: 'n1', to: 'n2', bytes: 3_000_000_000 },
            { index: 'b', shard: 1, primary: false, from: 'n3', to: 'n4', bytes: null },
          ]
        : [],
    };
  }

  it('records the moves, the totals, and reports availability', async () => {
    const seen: boolean[] = [];
    const get = (async () => planned(true)) as unknown as ConstructorParameters<typeof PlannedSource>[2];
    const src = new PlannedSource('api/c/x', { sort: 'index', dir: 'asc', q: '' }, get, (a) => seen.push(a));
    src.list.ensureRange(0, 1);
    await flush();
    expect(src.available).toBe(true);
    expect(src.totalMoves).toBe(2);
    expect(src.list.getRow(1)).toMatchObject({ index: 'b', to: 'n4' });
    expect(src.movesBytesTotal).toBe(3_000_000_000);
    expect(src.movesUnknown).toBe(1);
    expect(src.targetNodes.map((n) => n.name)).toEqual(['n2', 'n4']);
    expect(src.targetMore).toBe(3);
    expect(src.sourceNodes.map((n) => n.name)).toEqual(['n1', 'n3']);
    expect(seen).toEqual([true]);
    src.destroy();
  });

  it('reads the active totals next to the plan, and a refusal of them leaves the plan intact', async () => {
    const summary = { relocating: 2, other: 1, bytes_recovered: 100, bytes_to_copy: 400, bytes_remaining: 300 };
    const paths: string[] = [];
    let refuse = false;
    const get = (async (path: string) => {
      paths.push(path);
      if (path.endsWith('/relocations')) {
        if (refuse) throw new Error('403');
        return { summary, taken_at: 777 };
      }
      return planned(true);
    }) as unknown as ConstructorParameters<typeof PlannedSource>[2];
    const src = new PlannedSource('api/c/x', { sort: 'index', dir: 'asc', q: '' }, get);
    src.list.ensureRange(0, 0);
    await flush();
    expect(paths.sort()).toEqual(['api/c/x/relocations', 'api/c/x/relocations/planned']);
    expect(src.active).toEqual(summary);
    expect(src.activeAt).toBe(777);
    refuse = true;
    src.list.refresh();
    await flush();
    expect(src.available).toBe(true);
    expect(src.active).toBeNull();
    expect(src.activeAt).toBeNull();
    src.destroy();
  });

  it('an unavailable internal API is a state with a reason, not an error', async () => {
    const get = (async () => planned(false)) as unknown as ConstructorParameters<typeof PlannedSource>[2];
    const src = new PlannedSource('api/c/x', { sort: 'index', dir: 'asc', q: '' }, get);
    src.list.ensureRange(0, 0);
    await flush();
    expect(src.available).toBe(false);
    expect(src.reason).toBe('no internal API');
    expect(src.esStatus).toBe(404);
    expect(src.list.error).toBeNull();
    src.destroy();
  });
});

describe('view state', () => {
  it('is kept per cluster context', () => {
    const ctx = {} as never;
    const a = relocatingViewFor(ctx);
    a.active.q = 'x';
    expect(relocatingViewFor(ctx).active.q).toBe('x');
    expect(relocatingViewFor({} as never).active.q).toBe('');
    expect(a.plannedAvailable).toBeNull();
    expect(a.settings).toBeNull();
  });
});

describe('remaining time estimate', () => {
  const row = (done: number | null, total: number | null, time: number | null) => ({
    bytes_recovered: done,
    bytes_to_copy: total,
    time_ms: time,
  });

  it('extrapolates from the progress so far', () => {
    expect(remainingMs(row(250, 1000, 60_000))).toBe(180_000);
    expect(remainingMs(row(500, 1000, 10_000))).toBe(10_000);
    expect(remainingMs(row(1000, 1000, 10_000))).toBe(0);
    expect(remainingMs(row(1200, 1000, 10_000))).toBe(0);
  });

  it('has no estimate without progress, a size, or enough age', () => {
    expect(remainingMs(row(0, 1000, 60_000))).toBeNull();
    expect(remainingMs(row(null, 1000, 60_000))).toBeNull();
    expect(remainingMs(row(10, null, 60_000))).toBeNull();
    expect(remainingMs(row(10, 0, 60_000))).toBeNull();
    expect(remainingMs(row(10, 1000, null))).toBeNull();
    expect(remainingMs(row(10, 1000, 4999))).toBeNull();
    expect(remainingMs(row(10, 1000, 5000))).not.toBeNull();
    expect(remainingMs(row(Number.NaN, 1000, 60_000))).toBeNull();
  });

  it('formats with a tilde', () => {
    expect(formatEstimate(185_000)).toBe('~3 m 05 s');
    expect(formatEstimate(300)).toBe('~0 s');
    expect(formatEstimate(null)).toBe('\u2014');
    expect(formatEstimate(-1)).toBe('\u2014');
  });

  it('measures the aggregate speed between refreshes and survives finished recoveries', () => {
    const t = new ThroughputTracker();
    expect(t.push(1000, 0)).toBeNull();
    expect(t.push(1000, 500)).toBeNull(); // same instant
    expect(t.push(3000, 2000)).toBe(1000);
    expect(t.push(5000, 6000)).toBeCloseTo(1000 * 0.6 + 2000 * 0.4);
    expect(t.push(7000, 100)).toBeNull(); // a recovery finished: restart
    expect(t.push(9000, 1100)).toBe(500);
    expect(t.push(8000, 2000)).toBe(500); // clock went back: ignored as a new baseline
  });

  it('estimates the whole list from bytes left and the speed', () => {
    expect(overallEstimateMs(5000, 1000)).toBe(5000);
    expect(overallEstimateMs(0, null)).toBe(0);
    expect(overallEstimateMs(5000, null)).toBeNull();
    expect(overallEstimateMs(5000, 0)).toBeNull();
    expect(overallEstimateMs(-1, 10)).toBeNull();
  });
});
