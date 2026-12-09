import { describe, expect, it } from 'vitest';
import type { GridResponse } from '../api-types/GridResponse';
import {
  showUnassignedColumn,
  COL_CHUNK,
  MAX_CELL,
  MAX_HELD_TILES,
  anchoredScroll,
  buildRowIndex,
  cellAt,
  chooseEvictions,
  chunkKey,
  chunkParams,
  decodeGrid,
  displayedCol,
  formatMetric,
  metricLegend,
  metricStep,
  metricSteps,
  valueAt,
  filterKey,
  levelFor,
  nodeFilterOn,
  neededChunks,
  packCell,
  probeParams,
  rowChunkSize,
  tileAt,
  tileHealth,
  unitCol,
  unpackCell,
  visibleRange,
  zoomFromWheel,
  type AggChunk,
  type GridFilter,
  type SliceChunk,
} from './grid';

const filter: GridFilter = { sort: 'name', dir: 'asc', q: ' logs ', health: ['red', 'yellow'], status: [], shardState: [] };

function sliceResponse(): GridResponse {
  return {
    version: 7,
    taken_at: 1,
    total: 10,
    matched: 3,
    bucket: 1,
    offset: 4,
    cols: { offset: 2, total: 6, node_bucket: 1, names: ['n3', 'n4', null] },
    mode: 'slice',
    rows: [
      { name: 'a', health: 'green', status: 'open' },
      { name: 'b', health: null, status: 'close' },
      { name: 'c', health: 'red', status: 'open' },
    ],
    // row, col, packed (row-major, sorted by col inside a row)
    cells: [
      0, 0, packCell(2, true, 0),
      0, 2, packCell(1, false, 3),
      2, 1, packCell(5, true, 1),
    ],
  };
}

function aggResponse(): GridResponse {
  return {
    version: 9,
    taken_at: 1,
    total: 1000,
    matched: 1000,
    bucket: 100,
    offset: 2,
    cols: { offset: 0, total: 3, node_bucket: 1, names: ['n1', 'n2', null] },
    mode: 'aggregate',
    buckets: [
      { first: 'a', last: 'b', count: 100, red: 1, yellow: 2, closed: 0 },
      { first: 'c', last: 'd', count: 100, red: 0, yellow: 0, closed: 3 },
    ],
    tiles: [
      0, 0, 20, 1, 2, 3, 1,
      0, 1, 10, 0, 0, 0, 0,
      1, 2, 4, 0, 0, 4, 0,
    ],
  };
}

describe('showUnassignedColumn', () => {
  it('hides the column only when the cluster has no unassigned shard', () => {
    expect(showUnassignedColumn(0)).toBe(false);
    expect(showUnassignedColumn(1)).toBe(true);
    expect(showUnassignedColumn(null)).toBe(true);
    expect(showUnassignedColumn(undefined)).toBe(true);
  });
});

describe('packed cells', () => {
  it('round-trips count, primary and state', () => {
    for (const [count, primary, state] of [
      [1, false, 0],
      [3, true, 1],
      [12, false, 2],
      [200, true, 3],
    ] as const) {
      expect(unpackCell(packCell(count, primary, state))).toEqual({ count, primary, state });
    }
  });

  it('decodes the documented layout (count << 3 | primary << 2 | state)', () => {
    expect(unpackCell(0b10111)).toEqual({ count: 2, primary: true, state: 3 });
    expect(unpackCell((5 << 3) | 1)).toEqual({ count: 5, primary: false, state: 1 });
  });
});

describe('decodeGrid slice', () => {
  const chunk = decodeGrid(sliceResponse(), 'k') as SliceChunk;

  it('keeps geometry and builds the row index', () => {
    expect(chunk.kind).toBe('slice');
    expect(chunk.rowStart).toBe(4);
    expect(chunk.rowCount).toBe(3);
    expect(chunk.colStart).toBe(2);
    expect(chunk.colCount).toBe(3);
    expect(chunk.size).toBe(3);
    expect(Array.from(chunk.rowIndex)).toEqual([0, 2, 2, 3]);
    expect(chunk.version).toBe(7);
  });

  it('finds cells by absolute displayed coordinates', () => {
    expect(cellAt(chunk, 4, 2)).toEqual({ count: 2, primary: true, state: 0 });
    expect(cellAt(chunk, 4, 4)).toEqual({ count: 1, primary: false, state: 3 });
    expect(cellAt(chunk, 6, 3)).toEqual({ count: 5, primary: true, state: 1 });
  });

  it('answers null for empty cells and outside the chunk', () => {
    expect(cellAt(chunk, 4, 3)).toBeNull(); // empty cell in a row that has others
    expect(cellAt(chunk, 5, 2)).toBeNull(); // row without cells
    expect(cellAt(chunk, 3, 2)).toBeNull(); // before
    expect(cellAt(chunk, 7, 2)).toBeNull(); // after
    expect(cellAt(chunk, 4, 1)).toBeNull(); // column before the chunk
  });

  it('handles an empty answer', () => {
    const empty = decodeGrid({ ...sliceResponse(), rows: [], cells: [] } as GridResponse, 'e') as SliceChunk;
    expect(empty.size).toBe(0);
    expect(cellAt(empty, 4, 2)).toBeNull();
  });
});

describe('decodeGrid aggregate', () => {
  const chunk = decodeGrid(aggResponse(), 'k') as AggChunk;

  it('keeps buckets and the row index', () => {
    expect(chunk.kind).toBe('agg');
    expect(chunk.rowStart).toBe(2);
    expect(chunk.size).toBe(3);
    expect(Array.from(chunk.rowIndex)).toEqual([0, 2, 3]);
    expect(chunk.buckets[1]?.closed).toBe(3);
  });

  it('decodes tiles with the started share', () => {
    expect(tileAt(chunk, 2, 0)).toEqual({
      total: 20,
      relocating: 1,
      initializing: 2,
      unassigned: 3,
      unassignedPrimaries: 1,
      started: 14,
    });
    expect(tileAt(chunk, 3, 2)?.started).toBe(0);
    expect(tileAt(chunk, 3, 0)).toBeNull();
  });

  it('classifies the health of a tile like the server documents it', () => {
    const t = tileAt(chunk, 2, 0)!;
    expect(tileHealth(t)).toBe('red');
    expect(tileHealth({ ...t, unassignedPrimaries: 0 })).toBe('yellow');
    expect(tileHealth({ ...t, unassignedPrimaries: 0, unassigned: 0, initializing: 0, relocating: 1 })).toBe('yellow');
    expect(tileHealth(tileAt(chunk, 2, 1)!)).toBe('green');
  });
});

describe('buildRowIndex', () => {
  it('counts rows that have no entries', () => {
    expect(Array.from(buildRowIndex([0, 0, 0, 3, 1, 1], 3, 5))).toEqual([0, 1, 1, 1, 2, 2]);
  });
  it('ignores out-of-range rows', () => {
    expect(Array.from(buildRowIndex([9, 0, 0], 3, 2))).toEqual([0, 0, 0]);
  });
});

describe('levelFor (zoom model)', () => {
  const big = { matched: 50_000, cols: 201, viewW: 1200, viewH: 600 };

  it('fits everything at t = 0 and aggregates', () => {
    const l = levelFor(0, big);
    expect(l.mode).toBe('aggregate');
    expect(l.worldW).toBeLessThanOrEqual(big.viewW + 1);
    expect(l.worldH).toBeLessThanOrEqual(big.viewH + l.rowH);
    expect(l.M).toBe(1); // 6 px per node column is enough
    expect(l.K).toBeGreaterThan(300);
    expect(l.rows * l.cols).toBeLessThanOrEqual(50_000);
    expect(l.rowH).toBeGreaterThanOrEqual(6);
  });

  it('reaches slice mode with big cells at t = 1', () => {
    const l = levelFor(1, big);
    expect(l.mode).toBe('slice');
    expect(l.K).toBe(1);
    expect(l.cellH).toBeCloseTo(MAX_CELL, 5);
    expect(l.cellW).toBeCloseTo(MAX_CELL, 5);
    expect(l.rows).toBe(50_000);
    expect(l.cols).toBe(201);
  });

  it('K shrinks and cells grow monotonically with t', () => {
    let lastK = Infinity;
    let lastH = 0;
    for (let i = 0; i <= 20; i++) {
      const l = levelFor(i / 20, big);
      expect(l.K).toBeLessThanOrEqual(lastK);
      expect(l.cellH).toBeGreaterThan(lastH);
      lastK = l.K;
      lastH = l.cellH;
    }
  });

  it('keeps the number of tiles on screen bounded at every zoom', () => {
    for (let i = 0; i <= 40; i++) {
      const l = levelFor(i / 40, big);
      const visRows = Math.ceil(big.viewH / l.rowH) + 1;
      const visCols = Math.min(l.cols, Math.ceil(big.viewW / l.colW) + 1);
      if (l.mode === 'aggregate') expect(visRows * visCols).toBeLessThanOrEqual(MAX_HELD_TILES);
    }
  });

  it('merges nodes when there are more columns than pixels', () => {
    const l = levelFor(0, { matched: 100, cols: 2001, viewW: 800, viewH: 400 });
    expect(l.M).toBeGreaterThan(1);
    expect(l.colW).toBeGreaterThanOrEqual(4);
    // the pseudo column is one extra displayed column and is never merged
    expect(l.cols).toBe(Math.ceil(2000 / l.M) + 1);
  });

  it('raises the bucket size when many columns are visible', () => {
    const few = levelFor(0.4, { matched: 50_000, cols: 11, viewW: 1200, viewH: 900 });
    const many = levelFor(0.4, { matched: 50_000, cols: 1001, viewW: 1200, viewH: 900 });
    expect(many.rowH).toBeGreaterThanOrEqual(few.rowH);
  });

  it('handles empty and tiny worlds', () => {
    const empty = levelFor(0.5, { matched: 0, cols: 1, viewW: 500, viewH: 300 });
    expect(empty.rows).toBe(0);
    expect(empty.worldH).toBe(0);
    const tiny = levelFor(0, { matched: 3, cols: 2, viewW: 500, viewH: 300 });
    expect(tiny.mode).toBe('slice');
    expect(tiny.cellH).toBe(MAX_CELL); // never bigger than the cap, even if it would fit bigger
    expect(tiny.cols).toBe(2);
  });

  it('gives chunk-compatible keys for equal geometry', () => {
    expect(levelFor(0, big).key).toBe(levelFor(0, big).key);
    expect(levelFor(0, big).key).not.toBe(levelFor(1, big).key);
  });
});

describe('visibleRange and chunks', () => {
  const dims = { matched: 50_000, cols: 201, viewW: 1200, viewH: 600 };
  const slice = levelFor(1, dims); // 48 px cells

  it('computes the displayed rows and columns in view', () => {
    const r = visibleRange(slice, 0, 0, 1200, 600);
    expect(r.r0).toBe(0);
    expect(r.r1).toBe(Math.ceil(600 / 48) - 1);
    expect(r.d0).toBe(0);
    expect(r.d1).toBe(Math.ceil(1200 / 48) - 1);
    const far = visibleRange(slice, 48 * 10 + 5, 48 * 1000 + 10, 1200, 600);
    expect(far.d0).toBe(10);
    expect(far.r0).toBe(1000);
  });

  it('clamps at the end of the world', () => {
    const r = visibleRange(slice, 1e9, 1e9, 1200, 600);
    expect(r.r1).toBe(slice.rows - 1);
    expect(r.d1).toBe(slice.cols - 1);
    expect(visibleRange(levelFor(0, { ...dims, matched: 0 }), 0, 0, 100, 100).r1).toBe(-1);
  });

  it('lists the aligned chunks that cover the range', () => {
    expect(rowChunkSize(slice)).toBe(50);
    const chunks = neededChunks(slice, { r0: 45, r1: 105, d0: 0, d1: 20 });
    expect(chunks.map((c) => c.rowChunk)).toEqual([0, 1, 2]);
    expect(chunks.every((c) => c.colChunk === 0)).toBe(true);
    const wide = neededChunks(slice, { r0: 0, r1: 1, d0: 250, d1: 260 });
    expect(wide.map((c) => c.colChunk)).toEqual([0, 1]);
    expect(neededChunks(slice, { r0: 0, r1: -1, d0: 0, d1: -1 })).toEqual([]);
  });

  it('sizes aggregate chunks to a few thousand tiles', () => {
    const agg = levelFor(0, dims);
    const rc = rowChunkSize(agg);
    expect(rc * Math.min(agg.cols, COL_CHUNK)).toBeLessThanOrEqual(5000);
    expect(rc).toBeGreaterThanOrEqual(8);
  });

  it('includes the level, the query and the chunk in the cache key', () => {
    const a = chunkKey(slice, 'q1', { rowChunk: 2, colChunk: 0 });
    expect(a).not.toBe(chunkKey(slice, 'q2', { rowChunk: 2, colChunk: 0 }));
    expect(a).not.toBe(chunkKey(slice, 'q1', { rowChunk: 3, colChunk: 0 }));
    expect(a).not.toBe(chunkKey(levelFor(0, dims), 'q1', { rowChunk: 2, colChunk: 0 }));
  });
});

describe('request parameters', () => {
  const dims = { matched: 50_000, cols: 201, viewW: 1200, viewH: 600 };

  it('slice requests leave out bucket and node_bucket', () => {
    const p = chunkParams(levelFor(1, dims), filter, { rowChunk: 3, colChunk: 1 });
    expect(p['bucket']).toBeUndefined();
    expect(p['node_bucket']).toBeUndefined();
    expect(p['offset']).toBe(150);
    expect(p['limit']).toBe(50);
    expect(p['col_offset']).toBe(COL_CHUNK);
    expect(p['col_limit']).toBe(COL_CHUNK);
    expect(p).toMatchObject({ sort: 'name', dir: 'asc', q: 'logs', health: 'red,yellow' });
    expect(p['status']).toBeUndefined();
  });

  it('aggregate requests carry bucket (and node_bucket when merged)', () => {
    const l = levelFor(0, dims);
    const p = chunkParams(l, filter, { rowChunk: 1, colChunk: 0 });
    expect(p['bucket']).toBe(l.K);
    expect(p['offset']).toBe(rowChunkSize(l));
    const merged = levelFor(0, { matched: 100, cols: 2001, viewW: 800, viewH: 400 });
    expect(chunkParams(merged, filter, { rowChunk: 0, colChunk: 0 })['node_bucket']).toBe(merged.M);
  });

  it('never asks for more rows or columns than the server caps', () => {
    for (const t of [0, 0.2, 0.5, 0.8, 1]) {
      const l = levelFor(t, dims);
      const p = chunkParams(l, filter, { rowChunk: 0, colChunk: 0 });
      expect(p['limit'] as number).toBeLessThanOrEqual(l.mode === 'slice' ? 200 : 500);
      expect(p['col_limit'] as number).toBeLessThanOrEqual(1000);
      if (l.mode === 'aggregate') expect(p['bucket'] as number).toBeLessThanOrEqual(100_000);
    }
  });

  it('probe asks for one row and one column', () => {
    expect(probeParams(filter)).toMatchObject({ offset: 0, limit: 1, col_offset: 0, col_limit: 1, q: 'logs' });
  });

  it('filterKey ignores whitespace around q and distinguishes filters', () => {
    expect(filterKey(filter)).toBe(filterKey({ ...filter, q: 'logs' }));
    expect(filterKey(filter)).not.toBe(filterKey({ ...filter, dir: 'desc' }));
    expect(filterKey(filter)).not.toBe(filterKey({ ...filter, status: ['close'] }));
  });
});

describe('zoom gestures', () => {
  const dims = { matched: 50_000, cols: 201, viewW: 1200, viewH: 600 };

  it('wheel zoom is clamped to [0, 1] and per-event steps', () => {
    expect(zoomFromWheel(0.5, -100, 0, false)).toBeGreaterThan(0.5);
    expect(zoomFromWheel(0.5, 100, 0, false)).toBeLessThan(0.5);
    expect(zoomFromWheel(0.99, -100000, 0, true)).toBe(1);
    expect(zoomFromWheel(0.01, 100000, 0, true)).toBe(0);
    expect(zoomFromWheel(0.5, -100000, 0, true) - 0.5).toBeLessThanOrEqual(0.2 + 1e-9);
    // line mode counts as bigger steps than pixel mode
    expect(zoomFromWheel(0.5, -3, 1, false)).toBeGreaterThan(zoomFromWheel(0.5, -3, 0, false));
  });

  it('keeps the unit under the cursor in place', () => {
    const before = levelFor(0.5, dims);
    const after = levelFor(0.6, dims);
    const scrollLeft = 300;
    const scrollTop = 5000;
    const ax = 400;
    const ay = 200;
    const s = anchoredScroll(before, after, scrollLeft, scrollTop, ax, ay, dims.viewW, dims.viewH);
    const unitBefore = { x: (ax + scrollLeft) / before.cellW, y: (ay + scrollTop) / before.cellH };
    const unitAfter = { x: (ax + s.left) / after.cellW, y: (ay + s.top) / after.cellH };
    expect(unitAfter.x).toBeCloseTo(unitBefore.x, 6);
    expect(unitAfter.y).toBeCloseTo(unitBefore.y, 6);
  });

  it('clamps the scroll to the world', () => {
    const before = levelFor(0.9, dims);
    const after = levelFor(0, dims);
    const s = anchoredScroll(before, after, 1e6, 1e8, 10, 10, dims.viewW, dims.viewH);
    expect(s.left).toBeLessThanOrEqual(Math.max(0, after.worldW - dims.viewW));
    expect(s.top).toBeLessThanOrEqual(Math.max(0, after.worldH - dims.viewH));
    expect(s.left).toBeGreaterThanOrEqual(0);
  });

  it('maps displayed columns to unit columns and back, with the pseudo column last', () => {
    const l = levelFor(0, { matched: 100, cols: 2001, viewW: 800, viewH: 400 });
    expect(unitCol(l, 0, 2001)).toBe(0);
    expect(unitCol(l, 1, 2001)).toBe(l.M);
    expect(unitCol(l, l.cols - 1, 2001)).toBe(2000);
    expect(displayedCol(l, 2000, 2001)).toBe(l.cols - 1);
    expect(displayedCol(l, l.M + 1, 2001)).toBe(1);
    expect(displayedCol(l, 0, 2001)).toBe(0);
  });
});

describe('chooseEvictions', () => {
  const agg = (size: number, name: string) => ({ kind: 'agg' as const, size, name });
  const slice = (size: number, name: string) => ({ kind: 'slice' as const, size, name });

  it('keeps everything within the budget', () => {
    expect(chooseEvictions([agg(1000, 'a'), slice(100, 'b')], () => false)).toEqual([]);
  });

  it('evicts least recently used first and never a kept chunk', () => {
    const chunks = [agg(30_000, 'old'), agg(15_000, 'visible'), agg(10_000, 'new')];
    const out = chooseEvictions(chunks, (c) => c.name === 'visible');
    expect(out.map((c) => c.name)).toEqual(['old']);
  });

  it('tiles and cells have separate budgets', () => {
    const chunks = [slice(25_000, 's'), agg(10, 'a')];
    expect(chooseEvictions(chunks, () => false).map((c) => c.name)).toEqual(['s']);
  });

  it('may exceed the budget when everything is kept', () => {
    expect(chooseEvictions([agg(60_000, 'v')], () => true)).toEqual([]);
  });
});

describe('the zone filter of the density map', () => {
  const base: GridFilter = { sort: 'name', dir: 'asc', q: '', health: [], status: [] };
  const l = levelFor(1, { matched: 50_000, cols: 201, viewW: 1200, viewH: 600 });

  it('sends attr=zone:... and treats a zone like a role for the empty rows', () => {
    const f: GridFilter = { ...base, zone: ['dc1', 'dc2'], showEmptyRows: true };
    const p = chunkParams(l, f, { rowChunk: 0, colChunk: 0 });
    expect(p['attr']).toBe('zone:dc1,zone:dc2');
    expect(p['show_empty_rows']).toBe('true');
    expect(chunkParams(l, base, { rowChunk: 0, colChunk: 0 })['attr']).toBeUndefined();
    expect(nodeFilterOn(f)).toBe(true);
    expect(nodeFilterOn(base)).toBe(false);
  });

  it('changes the filter key', () => {
    expect(filterKey({ ...base, zone: ['dc1'] })).not.toBe(filterKey(base));
    expect(filterKey({ ...base, zone: [] })).toBe(filterKey(base));
  });
});

describe('color layers (size and rate)', () => {
  it('maps a value to a step on a fixed logarithmic scale', () => {
    const steps = [0, 0.05, 0.5, 5, 50, 500, 5000, 50_000].map((v) => metricStep(v, 'rate'));
    expect(steps).toEqual([0, 1, 2, 3, 4, 5, 6, 7]);
    expect(metricStep(-3, 'rate')).toBe(0);
    expect(metricStep(Number.NaN, 'rate')).toBe(0);
    // bounds are exclusive upper limits: exactly 1 docs/s is in the step above "<1"
    expect(metricStep(1, 'rate')).toBe(3);
    expect(metricStep(1e12, 'rate')).toBe(7);
    expect(metricStep(2e6, 'size')).toBe(2);
    expect(metricStep(2e11, 'size')).toBe(7);
  });

  it('is monotone', () => {
    let last = 0;
    for (let e = -3; e <= 7; e += 0.25) {
      const step = metricStep(10 ** e, 'rate');
      expect(step).toBeGreaterThanOrEqual(last);
      last = step;
    }
  });

  it('describes every step in the legend with its bounds', () => {
    const rate = metricLegend('rate');
    expect(rate).toHaveLength(8);
    expect(rate.map((l) => l.label)).toEqual(['0', '<0.1', '<1', '<10', '<100', '<1k', '<10k', '\u226510k']);
    expect(metricLegend('size').map((l) => l.label)).toEqual(['0', '<1 MB', '<10 MB', '<100 MB', '<1 GB', '<10 GB', '<100 GB', '\u2265100 GB']);
    expect(metricSteps([0, 3, 20_000], 'rate')).toEqual(new Uint8Array([0, 3, 7]));
    expect(metricSteps([5], 'state')).toEqual(new Uint8Array([0]));
  });

  it('formats a value for the tooltip', () => {
    expect(formatMetric(12.4, 'rate')).toBe('12 docs/s');
    expect(formatMetric(0, 'rate')).toBe('0 docs/s');
    expect(formatMetric(4.9e9, 'size')).toMatch(/GB/);
  });

  it('decodes values and steps of a ready layer, and nothing for the default colors', () => {
    const plain = decodeGrid(sliceResponse(), 'k') as SliceChunk;
    expect(plain.metric).toBe('state');
    expect(plain.values).toBeNull();
    expect(plain.steps).toBeNull();
    const layered = decodeGrid(
      { ...sliceResponse(), metric: 'rate', rate_ready: true, values: [0.5, 0, 250] } as GridResponse,
      'k',
    ) as SliceChunk;
    expect(layered.metric).toBe('rate');
    expect(layered.rateReady).toBe(true);
    expect(Array.from(layered.steps ?? [])).toEqual([2, 0, 5]);
    // values follow the cells; the cell at row 2, col 1 (relative) is the third entry
    expect(valueAt(layered, 4 + 2, 2 + 1)).toBe(250);
    expect(valueAt(layered, 4 + 1, 2)).toBeNull();
    expect(valueAt(plain, 4, 2)).toBeNull();
  });

  it('keeps the default colors while the rates are not ready', () => {
    const waiting = decodeGrid({ ...sliceResponse(), metric: 'rate', rate_ready: false } as GridResponse, 'k');
    expect(waiting.metric).toBe('rate');
    expect(waiting.rateReady).toBe(false);
    expect(waiting.values).toBeNull();
    expect(waiting.steps).toBeNull();
    const agg = decodeGrid({ ...aggResponse(), metric: 'size', values: [1e9, 0, 5e6] } as GridResponse, 'a') as AggChunk;
    expect(Array.from(agg.steps ?? [])).toEqual([5, 0, 2]);
  });

  it('sends the metric only for size and rate and keys the chunks by it', () => {
    expect(chunkParams(levelFor(1, { matched: 10, cols: 4, viewW: 800, viewH: 400 }), filter, { rowChunk: 0, colChunk: 0 })['metric']).toBeUndefined();
    const rate: GridFilter = { ...filter, metric: 'rate' };
    expect(probeParams(rate)['metric']).toBe('rate');
    expect(probeParams({ ...filter, metric: 'state' })['metric']).toBeUndefined();
    expect(filterKey(rate)).not.toBe(filterKey(filter));
    expect(filterKey({ ...filter, metric: 'state' })).toBe(filterKey(filter));
    expect(filterKey({ ...filter, metric: 'size' })).not.toBe(filterKey(rate));
  });
});
