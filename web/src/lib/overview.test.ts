import { describe, expect, it } from 'vitest';
import type { OverviewResponse } from '../api-types/OverviewResponse';
import {
  ARROW_W,
  COL_MIN,
  COL_TARGET,
  HEAD_H,
  NODE_W,
  PAGE_MAX,
  PAGE_MIN,
  ROW_H,
  cellAt,
  clampOffset,
  compactInt,
  decodeOverview,
  describeCell,
  lastOffset,
  layoutSquares,
  moveCursor,
  pageCount,
  pageGeometry,
  pageNumber,
  pageTarget,
  pagerKey,
  rowNode,
  showUnassignedRow,
  shortIndexName,
  squareCapacity,
  summaryLine,
  visibleRows,
} from './overview';

describe('page geometry', () => {
  it('fits about 112 px columns into the width left after the node column and the arrow strip', () => {
    const g = pageGeometry(NODE_W + ARROW_W + COL_TARGET * 10);
    expect(g.size).toBe(10);
    expect(g.colW).toBe(COL_TARGET);
    const wide = pageGeometry(1440);
    expect(wide.size).toBe(Math.floor((1440 - NODE_W - ARROW_W) / COL_TARGET));
    expect(wide.colW).toBeGreaterThanOrEqual(COL_TARGET);
    expect(wide.colW).toBeLessThan(135);
    // the columns fill the width without overflowing it
    expect(wide.size * wide.colW + NODE_W + ARROW_W).toBeLessThanOrEqual(1440);
  });

  it('is never below 5 or above 40 columns', () => {
    const narrow = pageGeometry(300);
    expect(narrow.size).toBe(PAGE_MIN);
    expect(narrow.colW).toBe(COL_MIN);
    expect(pageGeometry(0).size).toBe(PAGE_MIN);
    expect(pageGeometry(10_000).size).toBe(PAGE_MAX);
  });
});

describe('compactInt', () => {
  it('keeps small counts exact and shortens big ones', () => {
    expect(compactInt(0)).toBe('0');
    expect(compactInt(8940)).toBe('8,940');
    expect(compactInt(12_345)).toBe('12.3K');
    expect(compactInt(123_456)).toBe('123K');
    expect(compactInt(4_500_000)).toBe('4.5M');
    expect(compactInt(494_047_530)).toBe('494M');
    expect(compactInt(2_100_000_000)).toBe('2.1B');
    expect(compactInt(null)).toBe('\u2014');
  });
});

describe('shortIndexName', () => {
  it('keeps short names whole and cuts the middle of long ones, keeping the end', () => {
    expect(shortIndexName('logs-1', 114)).toBe('logs-1');
    const long = '.ds-logs-audit-ember-default-2026.08.21-000001';
    const short = shortIndexName(long, 114);
    expect(short.length).toBeLessThan(long.length);
    expect(short).toContain('\u2026');
    expect(short.startsWith('.ds-')).toBe(true);
    expect(short.endsWith('000001')).toBe(true);
    expect(shortIndexName(long, 400)).toBe(long);
    // a pair of names that only differ at the end stay different
    expect(shortIndexName('a'.repeat(60) + '-000001', 114)).not.toBe(shortIndexName('a'.repeat(60) + '-000002', 114));
  });
});

describe('paging', () => {
  it('counts pages and numbers them', () => {
    expect(pageCount(0, 20)).toBe(1);
    expect(pageCount(1000, 20)).toBe(50);
    expect(pageCount(1001, 20)).toBe(51);
    expect(pageNumber(0, 20)).toBe(1);
    expect(pageNumber(40, 20)).toBe(3);
    expect(lastOffset(1000, 20)).toBe(980);
    expect(lastOffset(1001, 20)).toBe(1000);
    expect(lastOffset(0, 20)).toBe(0);
  });

  it('aligns an offset to the page and clamps a vanished page to the last one', () => {
    expect(clampOffset(45, 1000, 20)).toBe(40); // after a resize the first index stays on the page
    expect(clampOffset(980, 1000, 20)).toBe(980);
    expect(clampOffset(980, 500, 20)).toBe(480); // indices were deleted
    expect(clampOffset(40, 0, 20)).toBe(0);
    expect(clampOffset(-5, 100, 20)).toBe(0);
  });

  it('moves with first, prev, next, last and stays put at the ends', () => {
    expect(pageTarget('next', 0, 100, 20)).toBe(20);
    expect(pageTarget('next', 80, 100, 20)).toBe(80);
    expect(pageTarget('prev', 0, 100, 20)).toBe(0);
    expect(pageTarget('prev', 40, 100, 20)).toBe(20);
    expect(pageTarget('last', 0, 101, 20)).toBe(100);
    expect(pageTarget('first', 60, 101, 20)).toBe(0);
    expect(pageTarget('next', 0, 0, 20)).toBe(0);
  });

  it('maps keys to pager actions', () => {
    expect(pagerKey('ArrowLeft')).toBe('prev');
    expect(pagerKey('PageUp')).toBe('prev');
    expect(pagerKey('ArrowRight')).toBe('next');
    expect(pagerKey('PageDown')).toBe('next');
    expect(pagerKey('Home')).toBe('first');
    expect(pagerKey('End')).toBe('last');
    expect(pagerKey('ArrowDown')).toBeNull();
    expect(pagerKey('a')).toBeNull();
  });

  it('words the summary line', () => {
    expect(summaryLine(40, 20, 1000, 1000)).toBe('Showing indices 41-60 of 1,000');
    expect(summaryLine(0, 3, 3, 50_000)).toBe('Showing indices 1-3 of 3 (filtered from 50,000)');
    expect(summaryLine(0, 0, 0, 10)).toContain('No index matches');
    expect(summaryLine(0, 0, 0, 0)).toBe('There are no indices.');
    expect(summaryLine(100, 0, 40, 40)).toContain('No indices on this page');
  });
});

function response(): OverviewResponse {
  return {
    version: 7,
    taken_at: 1,
    total: 10,
    matched: 3,
    offset: 0,
    hidden_node_shards: 0,
    nodes: [
      { name: 'n1', ip: '10.0.0.1', roles: 'dim', master: true, heap_pct: 10, cpu_pct: 5, disk_pct: 40 },
      { name: 'n2', ip: '10.0.0.2', roles: 'd', master: false, heap_pct: null, cpu_pct: null, disk_pct: null },
    ],
    indices: [
      { name: 'a', health: 'green', status: 'open', docs: 5, store_bytes: 100, pri: 2, rep: 1, closed: false },
      { name: 'b', health: 'yellow', status: 'open', docs: 0, store_bytes: 0, pri: 1, rep: 1, closed: false },
      { name: 'c', health: null, status: 'close', docs: null, store_bytes: null, pri: 1, rep: 1, closed: true },
    ],
    // [index_pos, shard, primary, state, node_pos, docs, store, relocating_to_pos]
    shards: [
      [0, 0, true, 0, 0, 5, 50, null],
      [0, 0, false, 1, 1, 5, 50, 0],
      [0, 1, true, 0, 1, 0, 0, null],
      [0, 1, false, 0, 1, 0, 0, null],
      [1, 0, true, 2, 0, null, null, null],
      [1, 0, false, 3, null, null, null, null],
    ],
  };
}

describe('decoding', () => {
  it('puts shards on node rows, unassigned ones on row 0, cells ordered by column', () => {
    const m = decodeOverview(response());
    expect(m.rows).toHaveLength(3);
    expect(m.shardCount).toBe(6);
    expect(m.unassignedCount).toBe(1);
    expect(m.version).toBe(7);
    // row 1 = n1: index a shard 0 (primary), index b shard 0 (initializing primary)
    expect(m.rows[1]!.map((c) => c.col)).toEqual([0, 1]);
    expect(m.rows[1]![0]!.shards).toEqual([{ num: 0, primary: true, state: 0, docs: 5, store: 50, relTo: null }]);
    expect(m.rows[1]![1]!.shards[0]!.state).toBe(2);
    // row 2 = n2: index a holds a relocating replica of shard 0 and both copies of shard 1
    const cell = m.rows[2]![0]!;
    expect(cell.shards.map((s) => [s.num, s.primary, s.state])).toEqual([
      [0, false, 1],
      [1, true, 0],
      [1, false, 0],
    ]);
    expect(cell.shards[0]!.relTo).toBe(0);
    // row 0 = unassigned
    expect(m.rows[0]).toHaveLength(1);
    expect(m.rows[0]![0]!.col).toBe(1);
    expect(m.rows[0]![0]!.shards[0]!.state).toBe(3);
  });

  it('treats a node position outside the node list as unassigned and an unknown state as started', () => {
    const r = response();
    r.shards = [
      [0, 0, true, 0, 99, null, null, null],
      [0, 1, true, 9, 0, null, null, null],
    ];
    const m = decodeOverview(r);
    expect(m.rows[0]![0]!.shards).toHaveLength(1);
    expect(m.rows[1]![0]!.shards[0]!.state).toBe(0);
  });

  it('answers an empty page', () => {
    const r = response();
    r.indices = [];
    r.shards = [];
    const m = decodeOverview(r);
    expect(m.rows.every((row) => row.length === 0)).toBe(true);
    expect(m.shardCount).toBe(0);
  });

  it('finds cells and node rows', () => {
    const m = decodeOverview(response());
    expect(cellAt(m, 1, 1)?.shards).toHaveLength(1);
    expect(cellAt(m, 1, 2)).toBeUndefined();
    expect(cellAt(m, 9, 0)).toBeUndefined();
    expect(rowNode(m, 0)).toBeNull();
    expect(rowNode(m, 2)?.name).toBe('n2');
    expect(rowNode(m, 3)).toBeNull();
  });

  it('describes a cell for screen readers', () => {
    const m = decodeOverview(response());
    expect(describeCell(m, 2, 0)).toBe(
      'Index a on node n2: 3 shards: replica shard 0, relocating; primary shard 1, started; replica shard 1, started.',
    );
    expect(describeCell(m, 0, 1)).toContain('no node (unassigned)');
    expect(describeCell(m, 1, 2)).toContain('closed');
    expect(describeCell(m, 1, 0)).toBe('Index a on node n1: 1 shard: primary shard 0, started.');
    expect(describeCell(m, 2, 1)).toBe('Index b on node n2: no shards.');
  });
});

describe('squares in a cell', () => {
  it('fits 5 squares per line in a 120 px column (4 in 110) and wraps to two lines', () => {
    expect(squareCapacity(120)).toBe(10);
    expect(squareCapacity(110)).toBe(8);
    expect(squareCapacity(40)).toBe(2);
  });

  it('shows "+N" in the last slot when the shards do not fit', () => {
    expect(layoutSquares(3, 10)).toEqual({ shown: 3, hidden: 0 });
    expect(layoutSquares(10, 10)).toEqual({ shown: 10, hidden: 0 });
    expect(layoutSquares(11, 10)).toEqual({ shown: 9, hidden: 2 });
    expect(layoutSquares(250, 10)).toEqual({ shown: 9, hidden: 241 });
    expect(layoutSquares(5, 1)).toEqual({ shown: 0, hidden: 5 });
  });
});

describe('virtual rows', () => {
  it('renders the rows in view plus an overscan, never past the ends', () => {
    expect(visibleRows(0, 600, 201)).toEqual({ first: 0, last: Math.ceil((600 - HEAD_H) / ROW_H) + 4 });
    const mid = visibleRows(HEAD_H + ROW_H * 100, 480, 201);
    expect(mid.first).toBe(100 - 4);
    expect(mid.last).toBe(100 + 10 + 4);
    const end = visibleRows(1e9, 600, 201);
    expect(end.last).toBe(201);
    expect(end.first).toBeLessThanOrEqual(end.last);
    expect(visibleRows(0, 600, 0)).toEqual({ first: 0, last: 0 });
  });
});

describe('cursor', () => {
  it('starts at the first cell, moves with Up and Down and, with Shift, Left and Right', () => {
    expect(moveCursor(null, 'ArrowDown', false, 5, 10)).toEqual({ row: 0, col: 0 });
    expect(moveCursor({ row: 0, col: 0 }, 'ArrowDown', false, 5, 10)).toEqual({ row: 1, col: 0 });
    expect(moveCursor({ row: 4, col: 0 }, 'ArrowDown', false, 5, 10)).toEqual({ row: 4, col: 0 });
    expect(moveCursor({ row: 0, col: 0 }, 'ArrowUp', false, 5, 10)).toEqual({ row: 0, col: 0 });
    expect(moveCursor({ row: 2, col: 3 }, 'ArrowRight', true, 5, 10)).toEqual({ row: 2, col: 4 });
    expect(moveCursor({ row: 2, col: 9 }, 'ArrowRight', true, 5, 10)).toEqual({ row: 2, col: 9 });
    expect(moveCursor({ row: 2, col: 0 }, 'ArrowLeft', true, 5, 10)).toEqual({ row: 2, col: 0 });
  });

  it('leaves plain Left and Right to the pager and ignores other keys', () => {
    expect(moveCursor({ row: 2, col: 3 }, 'ArrowRight', false, 5, 10)).toBeNull();
    expect(moveCursor({ row: 2, col: 3 }, 'x', false, 5, 10)).toBeNull();
    expect(moveCursor({ row: 0, col: 0 }, 'ArrowDown', false, 0, 10)).toBeNull();
  });
});

describe('showUnassignedRow', () => {
  it('hides the row only when the cluster has no unassigned shards', () => {
    expect(showUnassignedRow(0, 0)).toBe(false);
    expect(showUnassignedRow(5, 0)).toBe(true);
    expect(showUnassignedRow(5, 2)).toBe(true);
    expect(showUnassignedRow(undefined, 0)).toBe(true);
    expect(showUnassignedRow(0, 1)).toBe(true);
  });
});
