/**
 * Pure helpers of the shard grid (ARCHITECTURE 5.12): decoding of the packed cells and
 * tiles, the zoom model (zoom -> bucket sizes -> world geometry), and the math from a
 * viewport to the chunk requests. No DOM, no Svelte: everything here is unit tested.
 *
 * Coordinates. The world has `rows` (indices of the filtered, sorted list) and `cols`
 * (nodes sorted by name plus one pseudo column for shards without a node, always last).
 * "Unit" coordinates count single indices and single columns. A zoom level groups `K`
 * indices into one displayed row and `M` nodes into one displayed column; the pseudo
 * column is never merged. Pixels per unit are `cellH` and `cellW`.
 */

import type { GridBucket } from '../api-types/GridBucket';
import type { GridResponse } from '../api-types/GridResponse';
import type { GridRow } from '../api-types/GridRow';
import { formatBytes } from './format';
import { roleParams } from './nodeRoleFilter';
import { zoneParams } from './nodeZones';
import { formatRateUnit } from './rates';

// ---------------------------------------------------------------------------------------
// Packed cells and tiles
// ---------------------------------------------------------------------------------------

export const STATE_STARTED = 0;
export const STATE_RELOCATING = 1;
export const STATE_INITIALIZING = 2;
export const STATE_UNASSIGNED = 3;
export type CellState = 0 | 1 | 2 | 3;

export const STATE_NAMES = ['started', 'relocating', 'initializing', 'unassigned'] as const;

export interface CellInfo {
  count: number;
  primary: boolean;
  state: CellState;
}

/** `packed = count << 3 | primary << 2 | state` (ARCHITECTURE 5.12). */
export function packCell(count: number, primary: boolean, state: CellState): number {
  return (count << 3) | ((primary ? 1 : 0) << 2) | state;
}

export function unpackCell(v: number): CellInfo {
  return { count: v >> 3, primary: ((v >> 2) & 1) === 1, state: (v & 3) as CellState };
}

/** Number of values per entry in the flat lists. */
export const CELL_STRIDE = 3;
export const TILE_STRIDE = 7;

export interface TileInfo {
  total: number;
  relocating: number;
  initializing: number;
  unassigned: number;
  /** Unassigned primaries (a subset of `unassigned`). */
  unassignedPrimaries: number;
  started: number;
}

/**
 * Whether the pseudo column for shards without a node is drawn. It is hidden while the cluster has
 * no unassigned shard (it would only be an empty strip) and shown while the count is unknown.
 */
export function showUnassignedColumn(unassigned: number | null | undefined): boolean {
  return unassigned === null || unassigned === undefined || unassigned > 0;
}

export type TileHealth = 'green' | 'yellow' | 'red';

export function tileHealth(t: TileInfo): TileHealth {
  if (t.unassignedPrimaries > 0) return 'red';
  if (t.unassigned > 0 || t.initializing > 0 || t.relocating > 0) return 'yellow';
  return 'green';
}

// ---------------------------------------------------------------------------------------
// Chunks: one decoded response, row-major, with a per-row offset table
// ---------------------------------------------------------------------------------------

interface ChunkBase {
  /** Cache key (level, chunk position, query). */
  key: string;
  version: number;
  /** First displayed row of the chunk (slice: global index row, aggregate: bucket). */
  rowStart: number;
  rowCount: number;
  /** Indices per displayed row and nodes per displayed column of the level it was fetched for. */
  bucket: number;
  nodeBucket: number;
  /** First displayed column of the chunk. */
  colStart: number;
  colCount: number;
  /** Names of the answered columns (null = pseudo column). */
  names: (string | null)[];
  /** `rowIndex[r]..rowIndex[r+1]` is the entry range of chunk row `r`. */
  rowIndex: Uint32Array;
  /** Number of entries (cells or tiles). */
  size: number;
  /** What the answer was requested for; `values` and `steps` exist only for a ready size or rate layer. */
  metric: GridMetric;
  /** One number per entry (bytes or docs/s), in the order of the entries. */
  values: Float64Array | null;
  /** The color step 0..7 of every entry, computed once when the chunk is decoded. */
  steps: Uint8Array | null;
  /** `rate` only: false while the server has no two fresh counter samples (the default colors are drawn). */
  rateReady: boolean;
}

export interface SliceChunk extends ChunkBase {
  kind: 'slice';
  rows: GridRow[];
  /** `row, col, packed` per cell; `row` and `col` are relative to the chunk. */
  cells: Int32Array;
}

export interface AggChunk extends ChunkBase {
  kind: 'agg';
  buckets: GridBucket[];
  /** `row, col, total, relocating, initializing, unassigned, unassignedPrimaries` per tile. */
  tiles: Int32Array;
}

export type Chunk = SliceChunk | AggChunk;

/** Offsets of each row in a row-major flat list. Entries must be sorted by row. */
export function buildRowIndex(flat: ArrayLike<number>, stride: number, rowCount: number): Uint32Array {
  const index = new Uint32Array(rowCount + 1);
  const n = Math.floor(flat.length / stride);
  for (let i = 0; i < n; i++) {
    const row = flat[i * stride] as number;
    if (row >= 0 && row < rowCount) index[row + 1]!++;
  }
  for (let r = 0; r < rowCount; r++) index[r + 1]! += index[r]!;
  return index;
}

/** Decodes a `GridResponse`. `key` is the cache key the caller fetched it under. */
export function decodeGrid(resp: GridResponse, key: string): Chunk {
  const metric: GridMetric = resp.metric === 'size' || resp.metric === 'rate' ? resp.metric : 'state';
  const values = resp.values && metric !== 'state' ? Float64Array.from(resp.values) : null;
  const base = {
    key,
    version: resp.version,
    bucket: Math.max(1, resp.bucket),
    nodeBucket: Math.max(1, resp.cols.node_bucket),
    colStart: resp.cols.offset,
    colCount: resp.cols.names.length,
    names: resp.cols.names,
    metric,
    values,
    steps: values ? metricSteps(values, metric) : null,
    rateReady: metric !== 'rate' || resp.rate_ready === true,
  };
  if (resp.mode === 'slice') {
    const cells = Int32Array.from(resp.cells);
    const rowCount = resp.rows.length;
    return {
      ...base,
      kind: 'slice',
      rowStart: resp.offset,
      rowCount,
      rows: resp.rows,
      cells,
      rowIndex: buildRowIndex(cells, CELL_STRIDE, rowCount),
      size: Math.floor(cells.length / CELL_STRIDE),
    };
  }
  const tiles = Int32Array.from(resp.tiles);
  const rowCount = resp.buckets.length;
  return {
    ...base,
    kind: 'agg',
    rowStart: resp.offset,
    rowCount,
    buckets: resp.buckets,
    tiles,
    rowIndex: buildRowIndex(tiles, TILE_STRIDE, rowCount),
    size: Math.floor(tiles.length / TILE_STRIDE),
  };
}

/** Index of the entry at (row, col) of the chunk, relative coordinates, or -1. Binary search inside the row. */
function findEntry(chunk: Chunk, relRow: number, relCol: number): number {
  if (relRow < 0 || relRow >= chunk.rowCount) return -1;
  const flat = chunk.kind === 'slice' ? chunk.cells : chunk.tiles;
  const stride = chunk.kind === 'slice' ? CELL_STRIDE : TILE_STRIDE;
  let lo = chunk.rowIndex[relRow]!;
  let hi = chunk.rowIndex[relRow + 1]! - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const c = flat[mid * stride + 1]!;
    if (c === relCol) return mid;
    if (c < relCol) lo = mid + 1;
    else hi = mid - 1;
  }
  return -1;
}

/** The cell at displayed (row, col) (absolute coordinates), or null when empty or outside the chunk. */
export function cellAt(chunk: SliceChunk, row: number, col: number): CellInfo | null {
  const i = findEntry(chunk, row - chunk.rowStart, col - chunk.colStart);
  return i < 0 ? null : unpackCell(chunk.cells[i * CELL_STRIDE + 2]!);
}

export function tileAt(chunk: AggChunk, row: number, col: number): TileInfo | null {
  const i = findEntry(chunk, row - chunk.rowStart, col - chunk.colStart);
  if (i < 0) return null;
  const o = i * TILE_STRIDE;
  const t = chunk.tiles;
  const total = t[o + 2]!;
  const relocating = t[o + 3]!;
  const initializing = t[o + 4]!;
  const unassigned = t[o + 5]!;
  return {
    total,
    relocating,
    initializing,
    unassigned,
    unassignedPrimaries: t[o + 6]!,
    started: Math.max(0, total - relocating - initializing - unassigned),
  };
}

/** The size or rate number of the entry at displayed (row, col), or null (no layer, not ready, or empty). */
export function valueAt(chunk: Chunk, row: number, col: number): number | null {
  if (!chunk.values) return null;
  const i = findEntry(chunk, row - chunk.rowStart, col - chunk.colStart);
  return i < 0 ? null : (chunk.values[i] ?? null);
}

// ---------------------------------------------------------------------------------------
// Color layers: what the cells and tiles are colored by
// ---------------------------------------------------------------------------------------

export type GridMetric = 'state' | 'size' | 'rate';

/** Exclusive upper bounds of the color steps 1..7 (step 0 is "none"; the last step is open-ended). */
export const METRIC_BOUNDS: Record<'size' | 'rate', readonly number[]> = {
  // docs per second, decades from a trickle to a firehose
  rate: [0.1, 1, 10, 100, 1000, 10_000],
  // bytes, decades from 1 MB (decimal, like the rest of the UI figures)
  size: [1e6, 1e7, 1e8, 1e9, 1e10, 1e11],
};

/**
 * The color step 0..7 of a value on a fixed logarithmic scale: 0 for zero or unknown, 1 for a
 * trickle, up to 7 for the top decade. A fixed scale (not relative to the data) keeps every chunk
 * of one view on the same legend, so chunks fetched at different moments still agree.
 */
export function metricStep(value: number, metric: 'size' | 'rate'): number {
  if (!(value > 0)) return 0;
  const bounds = METRIC_BOUNDS[metric];
  let step = 1;
  while (step <= bounds.length && value >= bounds[step - 1]!) step++;
  return step;
}

export function metricSteps(values: ArrayLike<number>, metric: GridMetric): Uint8Array {
  const out = new Uint8Array(values.length);
  if (metric === 'state') return out;
  for (let i = 0; i < values.length; i++) out[i] = metricStep(values[i]!, metric);
  return out;
}

const compact = (n: number): string => (n >= 1000 ? `${n / 1000}k` : String(n));
const BYTE_LABELS = ['1 MB', '10 MB', '100 MB', '1 GB', '10 GB', '100 GB'] as const;

/** Labels of the eight steps for the legend, from "none" to the open-ended last one. */
export function metricLegend(metric: 'size' | 'rate'): { step: number; label: string }[] {
  const bounds = METRIC_BOUNDS[metric];
  const text = (i: number) => (metric === 'rate' ? compact(bounds[i]!) : BYTE_LABELS[i]!);
  const out = [{ step: 0, label: '0' }];
  for (let i = 0; i < bounds.length; i++) out.push({ step: i + 1, label: `<${text(i)}` });
  out.push({ step: bounds.length + 1, label: `\u2265${text(bounds.length - 1)}` });
  return out;
}

/** The unit written after the legend: `docs/s` or `store size`. */
export const METRIC_UNIT = { rate: 'docs/s', size: 'stored data' } as const;

/** A metric value for text: `12 docs/s`, `<0.1 docs/s`, `4.9 GB`. */
export function formatMetric(value: number, metric: 'size' | 'rate'): string {
  if (metric === 'size') return formatBytes(value);
  return formatRateUnit(value, 'docs');
}

// ---------------------------------------------------------------------------------------
// Zoom model
// ---------------------------------------------------------------------------------------

/** Biggest cell edge (zoomed in), in CSS pixels. */
export const MAX_CELL = 48;
/** A displayed row (tile row) is never thinner than this. */
export const MIN_ROW_PX = 6;
/** A displayed column is never thinner than this. */
export const MIN_COL_PX = 4;
/** Soft cap of tiles on screen: it raises the bucket size when many columns are visible. */
export const VISIBLE_TILE_BUDGET = 36_000;
/** Server cap on the columns of one request (5.12). */
export const COL_CHUNK = 256;
/** Rows of a slice chunk. */
export const SLICE_ROW_CHUNK = 50;
/** Target tiles per aggregate chunk. */
export const TILES_PER_CHUNK = 4000;

export interface Dims {
  /** Indices after the filter. */
  matched: number;
  /** Columns: nodes plus the pseudo column (>= 1). */
  cols: number;
  /** Size of the cell area in CSS pixels (without the label gutters). */
  viewW: number;
  viewH: number;
}

export type GridMode = 'slice' | 'aggregate';

export interface Level {
  /** Zoom position 0 (everything fits) .. 1 (biggest cells). */
  t: number;
  mode: GridMode;
  /** Pixels per index row / per node column. */
  cellH: number;
  cellW: number;
  /** Indices per displayed row, nodes per displayed column. */
  K: number;
  M: number;
  /** Displayed rows and columns (the last column is the pseudo column). */
  rows: number;
  cols: number;
  /** Displayed row height and column width in pixels (`K * cellH`, `M * cellW`). */
  rowH: number;
  colW: number;
  worldW: number;
  worldH: number;
  /** Identifies the geometry of the data: chunks of equal `key` fit together. */
  key: string;
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** The cell edge that makes the whole axis fit, limited to the allowed range. */
export function fitEdge(view: number, units: number): number {
  return clamp(view / Math.max(1, units), 1e-4, MAX_CELL);
}

export function levelFor(t: number, d: Dims): Level {
  const tt = clamp(t, 0, 1);
  const n = Math.max(0, d.matched);
  const c = Math.max(1, d.cols);
  const fitH = fitEdge(d.viewH, Math.max(1, n));
  const fitW = clamp(d.viewW / c, 0.5, MAX_CELL);
  const cellH = fitH * Math.pow(MAX_CELL / fitH, tt);
  const cellW = fitW * Math.pow(MAX_CELL / fitW, tt);
  const nodes = c - 1;
  const M = nodes <= 1 ? 1 : clamp(Math.ceil(MIN_COL_PX / cellW), 1, Math.min(1000, nodes));
  const D = nodes === 0 ? 1 : Math.ceil(nodes / M) + 1;
  const minRowPx = Math.max(MIN_ROW_PX, (d.viewH * D) / VISIBLE_TILE_BUDGET);
  const K = n <= 1 ? 1 : clamp(Math.ceil(minRowPx / cellH), 1, Math.max(1, n));
  const R = Math.max(1, Math.ceil(n / K));
  const rowH = K * cellH;
  const colW = M * cellW;
  return {
    t: tt,
    mode: K === 1 ? 'slice' : 'aggregate',
    cellH,
    cellW,
    K,
    M,
    rows: n === 0 ? 0 : R,
    cols: D,
    rowH,
    colW,
    // exactly the unit extent: the last bucket / the unmerged tail may be clipped, and a fit never overflows
    worldW: c * cellW,
    worldH: n * cellH,
    key: `${K === 1 ? 's' : 'a'}.${K}.${M}`,
  };
}

export interface Range {
  r0: number;
  r1: number;
  d0: number;
  d1: number;
}

/** Displayed rows and columns (inclusive) that intersect the cell area; empty when r1 < r0. */
export function visibleRange(l: Level, scrollLeft: number, scrollTop: number, viewW: number, viewH: number): Range {
  if (l.rows === 0) return { r0: 0, r1: -1, d0: 0, d1: -1 };
  const r0 = clamp(Math.floor(scrollTop / l.rowH), 0, l.rows - 1);
  const r1 = clamp(Math.ceil((scrollTop + viewH) / l.rowH) - 1, r0, l.rows - 1);
  const d0 = clamp(Math.floor(scrollLeft / l.colW), 0, l.cols - 1);
  const d1 = clamp(Math.ceil((scrollLeft + viewW) / l.colW) - 1, d0, l.cols - 1);
  return { r0, r1, d0, d1 };
}

export function rowChunkSize(l: Level): number {
  if (l.mode === 'slice') return SLICE_ROW_CHUNK;
  return clamp(Math.floor(TILES_PER_CHUNK / Math.min(l.cols, COL_CHUNK)), 8, 100);
}

export interface ChunkRef {
  rowChunk: number;
  colChunk: number;
}

/** Chunks (aligned windows) that cover the range. */
export function neededChunks(l: Level, r: Range): ChunkRef[] {
  if (r.r1 < r.r0 || r.d1 < r.d0) return [];
  const rc = rowChunkSize(l);
  const out: ChunkRef[] = [];
  for (let a = Math.floor(r.r0 / rc); a <= Math.floor(r.r1 / rc); a++) {
    for (let b = Math.floor(r.d0 / COL_CHUNK); b <= Math.floor(r.d1 / COL_CHUNK); b++) {
      out.push({ rowChunk: a, colChunk: b });
    }
  }
  return out;
}

export function chunkKey(l: Level, queryKey: string, ref: ChunkRef): string {
  return `${l.key}|${queryKey}|${ref.rowChunk}.${ref.colChunk}`;
}

/** Filter and sort of the grid, the same fields as the index list. */
export interface GridFilter {
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
  health: string[];
  status: string[];
  /** Shard states, as in `IndexQuery`; the node name filter does not apply to the density map. */
  shardState?: string[];
  /** Node roles: the node columns are narrowed to the matching nodes (`GET grid?role=`). */
  role?: string[];
  roleMode?: 'or' | 'and';
  /** Values of the `zone` node attribute (any of them): narrows the node columns like a role does (`GET grid?attr=zone:dc1`). */
  zone?: string[];
  /** With a role or zone filter: also keep the index rows that have no shard on the shown nodes. */
  showEmptyRows?: boolean;
  /** What the cells are colored by (`GET grid?metric=`); absent or `state` is the default. */
  metric?: GridMetric;
}

export type GridQueryParams = Record<string, string | number | undefined>;

function filterParams(f: GridFilter): GridQueryParams {
  return {
    q: f.q.trim() || undefined,
    health: f.health.join(',') || undefined,
    status: f.status.join(',') || undefined,
    shard_state: f.shardState?.join(',') || undefined,
    ...roleParams(f),
    ...zoneParams(f.zone),
    // Only meaningful with a node filter (the server ignores it otherwise).
    show_empty_rows: nodeFilterOn(f) && f.showEmptyRows ? 'true' : undefined,
    sort: f.sort,
    dir: f.dir,
    metric: f.metric && f.metric !== 'state' ? f.metric : undefined,
  };
}

/** True while a role or a zone narrows the node columns. */
export function nodeFilterOn(f: Pick<GridFilter, 'role' | 'zone'>): boolean {
  return (f.role?.length ?? 0) > 0 || (f.zone?.length ?? 0) > 0;
}

export function filterKey(f: GridFilter): string {
  return JSON.stringify([
    f.sort,
    f.dir,
    f.q.trim(),
    f.health,
    f.status,
    f.shardState ?? [],
    f.role ?? [],
    (f.role?.length ?? 0) > 1 ? f.roleMode ?? 'or' : 'or',
    f.zone ?? [],
    nodeFilterOn(f) && f.showEmptyRows === true,
    f.metric ?? 'state',
  ]);
}

/** Query of one chunk request. Slice mode leaves out `bucket` (the server's slice mode). */
export function chunkParams(l: Level, f: GridFilter, ref: ChunkRef): GridQueryParams {
  const rc = rowChunkSize(l);
  return {
    ...filterParams(f),
    bucket: l.mode === 'aggregate' ? l.K : undefined,
    offset: ref.rowChunk * rc,
    limit: rc,
    node_bucket: l.M > 1 ? l.M : undefined,
    col_offset: ref.colChunk * COL_CHUNK,
    col_limit: COL_CHUNK,
  };
}

/** The cheap request that only reports `matched` and the column count. */
export function probeParams(f: GridFilter): GridQueryParams {
  return { ...filterParams(f), offset: 0, limit: 1, col_offset: 0, col_limit: 1 };
}

// ---------------------------------------------------------------------------------------
// Coordinates and zoom gestures
// ---------------------------------------------------------------------------------------

/** First unit row of displayed row `r`. */
export const unitRow = (l: Level, r: number) => r * l.K;

/** Displayed row that holds unit row `u`. */
export const displayedRow = (l: Level, u: number) => Math.floor(u / l.K);

/** First unit column of displayed column `d` (`total` = columns in unit space incl. the pseudo one). */
export function unitCol(l: Level, d: number, total: number): number {
  return d >= l.cols - 1 ? total - 1 : d * l.M;
}

export function displayedCol(l: Level, u: number, total: number): number {
  return u >= total - 1 ? l.cols - 1 : Math.min(l.cols - 2 < 0 ? 0 : l.cols - 2, Math.floor(u / l.M));
}

/** The new zoom position after a wheel event (pinch gestures arrive as ctrl+wheel with small deltas). */
export function zoomFromWheel(t: number, deltaY: number, deltaMode: number, pinch: boolean): number {
  const dy = deltaMode === 1 ? deltaY * 16 : deltaMode === 2 ? deltaY * 400 : deltaY;
  const step = clamp(-dy * (pinch ? 0.01 : 0.002), -0.2, 0.2);
  return clamp(t + step, 0, 1);
}

/**
 * Scroll position after a zoom change that keeps the unit under `(ax, ay)` (pixels inside the
 * cell area) in place.
 */
export function anchoredScroll(
  before: Level,
  after: Level,
  scrollLeft: number,
  scrollTop: number,
  ax: number,
  ay: number,
  viewW: number,
  viewH: number,
): { left: number; top: number } {
  const unitX = (ax + scrollLeft) / before.cellW;
  const unitY = (ay + scrollTop) / before.cellH;
  const left = unitX * after.cellW - ax;
  const top = unitY * after.cellH - ay;
  return {
    left: clamp(left, 0, Math.max(0, after.worldW - viewW)),
    top: clamp(top, 0, Math.max(0, after.worldH - viewH)),
  };
}

/** Zoom position at which cells are `edge` pixels high (used by "zoom to detail"); inverse of `levelFor`. */
export function tForCellH(edge: number, d: Dims): number {
  const fitH = fitEdge(d.viewH, Math.max(1, d.matched));
  if (fitH >= MAX_CELL) return 1;
  return clamp(Math.log(edge / fitH) / Math.log(MAX_CELL / fitH), 0, 1);
}

// ---------------------------------------------------------------------------------------
// Budgets
// ---------------------------------------------------------------------------------------

export const MAX_HELD_TILES = 50_000;
export const MAX_HELD_CELLS = 20_000;

/**
 * Chunks to evict so the held entries stay within the budgets. `chunks` is ordered from least to
 * most recently used; chunks for which `keep` is true are never chosen.
 */
export function chooseEvictions<T extends { kind: 'slice' | 'agg'; size: number }>(
  chunks: readonly T[],
  keep: (c: T) => boolean,
): T[] {
  let tiles = 0;
  let cells = 0;
  for (const c of chunks) {
    if (c.kind === 'agg') tiles += c.size;
    else cells += c.size;
  }
  const out: T[] = [];
  for (const c of chunks) {
    if (tiles <= MAX_HELD_TILES && cells <= MAX_HELD_CELLS) break;
    if (keep(c)) continue;
    if (c.kind === 'agg' ? tiles > MAX_HELD_TILES : cells > MAX_HELD_CELLS) {
      out.push(c);
      if (c.kind === 'agg') tiles -= c.size;
      else cells -= c.size;
    }
  }
  return out;
}
