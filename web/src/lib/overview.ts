/**
 * Cerebro-style paged overview (ARCHITECTURE 5.14 and 6): paging math, page size from the
 * available width, decoding of the compact `GET overview` payload, the layout of shard squares
 * inside a cell, virtual row ranges, and the cursor and keyboard rules. Pure and DOM free, unit
 * tested in `overview.test.ts`.
 */

import type { OverviewIndex } from '../api-types/OverviewIndex';
import type { OverviewNode } from '../api-types/OverviewNode';
import type { OverviewResponse } from '../api-types/OverviewResponse';
import { formatInt } from './format';

// ---------------------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------------------

/** Width of the node card column, of the right-hand arrow strip, and heights (CSS pixels). */
export const NODE_W = 252;
export const ARROW_W = 40;
export const HEAD_H = 112;
export const ROW_H = 48;
/** Column width the page size aims for, the narrowest column, and the page size bounds. */
export const COL_TARGET = 112;
export const COL_MIN = 110;
export const PAGE_MIN = 5;
export const PAGE_MAX = 40;
/** Shard square: size, gap and the padding inside a cell. A cell wraps to `CELL_LINES` lines. */
export const SQ_W = 19;
export const SQ_H = 18;
export const SQ_GAP = 2;
export const CELL_PAD = 4;
export const CELL_LINES = 2;

export interface PageGeometry {
  /** Indices per page. */
  size: number;
  /** Width of one index column in CSS pixels (stretched so the columns fill the width). */
  colW: number;
}

/**
 * Page size and column width for a scroller of `clientWidth` CSS pixels. The columns fill what is
 * left after the node column and the arrow strip: about `COL_TARGET` px each, between `PAGE_MIN`
 * and `PAGE_MAX` columns. Below `PAGE_MIN` columns of `COL_MIN` the matrix scrolls sideways.
 */
export function pageGeometry(clientWidth: number): PageGeometry {
  const avail = Math.max(0, clientWidth - NODE_W - ARROW_W);
  const size = Math.min(PAGE_MAX, Math.max(PAGE_MIN, Math.floor(avail / COL_TARGET)));
  const colW = Math.max(COL_MIN, Math.floor(avail / size));
  return { size, colW };
}

/** Short counts for narrow headers: 8,940, 123K, 4.5M, 494M, 1.2B (the full number goes into the tooltip). */
export function compactInt(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n)) return formatInt(n);
  if (n < 10_000) return formatInt(n);
  const trim = (v: number) => (v >= 100 ? Math.round(v).toString() : v.toFixed(1).replace(/\.0$/, ''));
  if (n < 1_000_000) return `${trim(n / 1_000)}K`;
  if (n < 1_000_000_000) return `${trim(n / 1_000_000)}M`;
  return `${trim(n / 1_000_000_000)}B`;
}

/**
 * An index name for a header card that has room for two short lines: a long name keeps its start
 * and (more of) its end with an ellipsis in the middle, because the end (a date, a generation
 * number) is what tells neighbors apart. The full name goes into the tooltip.
 */
export function shortIndexName(name: string, colW: number): string {
  const CH = 6.6; // width of a 11 px monospace character
  const first = Math.max(6, Math.floor((colW - 13 - 26) / CH)); // the first line shares the row with the menu button
  const second = Math.max(6, Math.floor((colW - 13) / CH));
  const room = first + second - 2;
  if (name.length <= room) return name;
  const tail = Math.round((room - 1) * 0.55);
  const head = room - 1 - tail;
  return `${name.slice(0, head)}\u2026${name.slice(name.length - tail)}`;
}

// ---------------------------------------------------------------------------------------
// Paging
// ---------------------------------------------------------------------------------------

export function pageCount(matched: number, size: number): number {
  return Math.max(1, Math.ceil(matched / Math.max(1, size)));
}

/** 1-based page number of an offset. */
export function pageNumber(offset: number, size: number): number {
  return Math.floor(Math.max(0, offset) / Math.max(1, size)) + 1;
}

/** Offset of the first index of the last page. */
export function lastOffset(matched: number, size: number): number {
  return matched <= 0 ? 0 : Math.floor((matched - 1) / size) * size;
}

/**
 * The offset of the page that holds `offset`, clamped to the last page that exists. After indices
 * were deleted, a page that is gone becomes the last page; after a resize the first index of the
 * old page stays on the new one.
 */
export function clampOffset(offset: number, matched: number, size: number): number {
  const aligned = Math.floor(Math.max(0, offset) / size) * size;
  return Math.min(aligned, lastOffset(matched, size));
}

export type PagerAction = 'first' | 'prev' | 'next' | 'last';

/** The offset a pager action leads to (the same offset when it is not possible). */
export function pageTarget(action: PagerAction, offset: number, matched: number, size: number): number {
  const cur = clampOffset(offset, matched, size);
  switch (action) {
    case 'first':
      return 0;
    case 'prev':
      return Math.max(0, cur - size);
    case 'next':
      return cur + size < matched ? cur + size : cur;
    case 'last':
      return lastOffset(matched, size);
  }
}

/** Keys that page the matrix. Home and End jump to the first and last page. */
export function pagerKey(key: string): PagerAction | null {
  switch (key) {
    case 'ArrowLeft':
    case 'PageUp':
      return 'prev';
    case 'ArrowRight':
    case 'PageDown':
      return 'next';
    case 'Home':
      return 'first';
    case 'End':
      return 'last';
    default:
      return null;
  }
}

/** "Showing indices 41-60 of 1,000" (with "(1,000 of 50,000 match the filter)" when filtered). */
export function summaryLine(offset: number, shown: number, matched: number, total: number): string {
  if (matched === 0) return total === 0 ? 'There are no indices.' : `No index matches the filter (${formatInt(total)} indices in total).`;
  if (shown === 0) return `No indices on this page (${formatInt(matched)} in total).`;
  const first = offset + 1;
  const last = offset + shown;
  const filtered = matched !== total ? ` (filtered from ${formatInt(total)})` : '';
  return `Showing indices ${formatInt(first)}-${formatInt(last)} of ${formatInt(matched)}${filtered}`;
}

// ---------------------------------------------------------------------------------------
// Decoding of the compact payload
// ---------------------------------------------------------------------------------------

/** Shard states as the server codes them. */
export const STARTED = 0;
export const RELOCATING = 1;
export const INITIALIZING = 2;
export const UNASSIGNED = 3;
export type StateCode = 0 | 1 | 2 | 3;

export const STATE_LABEL: readonly string[] = ['started', 'relocating', 'initializing', 'unassigned'];

export interface ShardCell {
  num: number;
  primary: boolean;
  state: StateCode;
  docs: number | null;
  store: number | null;
  /** Position in `nodes` of the relocation target, else null. */
  relTo: number | null;
}

/** The shards of one index (`col`) on one node row. */
export interface Cell {
  col: number;
  shards: ShardCell[];
}

export interface OverviewModel {
  version: number;
  takenAt: number;
  total: number;
  matched: number;
  offset: number;
  nodes: OverviewNode[];
  indices: OverviewIndex[];
  /**
   * Row 0 is the "Unassigned" row (shards without a node), row `1 + p` the node at position `p`.
   * Cells of a row are ordered by column.
   */
  rows: Cell[][];
  /** Shards on the page, and how many of them are not started. */
  shardCount: number;
  unassignedCount: number;
  /** Shards of the page on nodes hidden by the node filter (left out of `rows`). */
  hiddenNodeShards: number;
}

function asState(code: number): StateCode {
  return code === 1 || code === 2 || code === 3 ? code : 0;
}

/**
 * Builds the rows of the matrix from a response. Shards arrive ordered by index position, so the
 * cells of a row come out ordered by column without sorting; the shards of one cell keep the
 * server's order (shard number, primary first).
 */
export function decodeOverview(r: OverviewResponse): OverviewModel {
  const rows: Cell[][] = Array.from({ length: r.nodes.length + 1 }, () => []);
  let unassignedCount = 0;
  for (const e of r.shards) {
    const [col, num, primary, state, node, docs, store, rel] = e;
    const row = node === null || node < 0 || node >= r.nodes.length ? 0 : node + 1;
    const code = asState(state);
    if (code === UNASSIGNED) unassignedCount++;
    const cells = rows[row]!;
    let cell = cells[cells.length - 1];
    if (!cell || cell.col !== col) {
      cell = { col, shards: [] };
      cells.push(cell);
    }
    cell.shards.push({ num, primary, state: code, docs, store, relTo: rel });
  }
  return {
    version: r.version,
    takenAt: r.taken_at,
    total: r.total,
    matched: r.matched,
    offset: r.offset,
    nodes: r.nodes,
    indices: r.indices,
    rows,
    shardCount: r.shards.length,
    unassignedCount,
    hiddenNodeShards: r.hidden_node_shards,
  };
}

/** The note under the count line when the node filter hides shards of the page; '' otherwise. */
export function hiddenShardsNote(n: number): string {
  if (n <= 0) return '';
  return `${formatInt(n)} ${n === 1 ? 'shard is' : 'shards are'} on nodes hidden by the node filter.`;
}

/** Name of the node of a matrix row, null for the "Unassigned" row. */
export function rowNode(m: OverviewModel, row: number): OverviewNode | null {
  return row <= 0 ? null : (m.nodes[row - 1] ?? null);
}

// ---------------------------------------------------------------------------------------
// Squares inside a cell
// ---------------------------------------------------------------------------------------

/** How many squares fit in a cell of `colW` pixels (`CELL_LINES` lines). */
export function squareCapacity(colW: number): number {
  const perLine = Math.max(1, Math.floor((colW - 2 * CELL_PAD + SQ_GAP) / (SQ_W + SQ_GAP)));
  return perLine * CELL_LINES;
}

/** With more shards than the cell holds, the last slot becomes a "+N" chip. */
export function layoutSquares(count: number, capacity: number): { shown: number; hidden: number } {
  if (count <= capacity) return { shown: count, hidden: 0 };
  const shown = Math.max(0, capacity - 1);
  return { shown, hidden: count - shown };
}

// ---------------------------------------------------------------------------------------
// Virtual rows
// ---------------------------------------------------------------------------------------

/** Range `[first, last)` of matrix rows to render for a scroll position, with `overscan` rows around. */
export function visibleRows(scrollTop: number, viewH: number, rowCount: number, overscan = 4): { first: number; last: number } {
  const top = Math.max(0, scrollTop - HEAD_H);
  const first = Math.min(rowCount, Math.max(0, Math.floor(top / ROW_H) - overscan));
  const last = Math.min(rowCount, Math.ceil((scrollTop + viewH - HEAD_H) / ROW_H) + overscan);
  return { first, last: Math.max(first, last) };
}

// ---------------------------------------------------------------------------------------
// Cursor
// ---------------------------------------------------------------------------------------

export interface Cursor {
  /** Matrix row (0 = Unassigned) and index column on the page. */
  row: number;
  col: number;
}

/**
 * Moves the cursor with the arrow keys: Up and Down change the row, Shift with Left or Right
 * changes the column (plain Left and Right page the matrix). Returns null for other keys.
 */
export function moveCursor(c: Cursor | null, key: string, shift: boolean, rows: number, cols: number): Cursor | null {
  if (rows <= 0 || cols <= 0) return null;
  const dr = key === 'ArrowDown' ? 1 : key === 'ArrowUp' ? -1 : 0;
  const dc = shift ? (key === 'ArrowRight' ? 1 : key === 'ArrowLeft' ? -1 : 0) : 0;
  if (dr === 0 && dc === 0) return null;
  const cur = c ?? { row: 0, col: 0 };
  if (c === null) return cur;
  return {
    row: Math.min(rows - 1, Math.max(0, cur.row + dr)),
    col: Math.min(cols - 1, Math.max(0, cur.col + dc)),
  };
}

/** The cell at `(row, col)`, if the row has shards of that index. */
export function cellAt(m: OverviewModel, row: number, col: number): Cell | undefined {
  const cells = m.rows[row];
  if (!cells) return undefined;
  // Cells are ordered by column; a binary search keeps this cheap for wide pages.
  let lo = 0;
  let hi = cells.length - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    const c = cells[mid]!;
    if (c.col === col) return c;
    if (c.col < col) lo = mid + 1;
    else hi = mid - 1;
  }
  return undefined;
}

/** One line for a shard: "primary shard 3, started". */
export function shardWords(s: ShardCell): string {
  return `${s.primary ? 'primary' : 'replica'} shard ${s.num}, ${STATE_LABEL[s.state]}`;
}

/** Screen reader text of a cell: which index, which node, which shards. */
export function describeCell(m: OverviewModel, row: number, col: number): string {
  const index = m.indices[col];
  if (!index) return '';
  const node = rowNode(m, row);
  const where = node ? `node ${node.name}` : 'no node (unassigned)';
  const cell = cellAt(m, row, col);
  if (index.closed) return `Index ${index.name} is closed and has no shards. ${where}.`;
  if (!cell) return `Index ${index.name} on ${where}: no shards.`;
  const list = cell.shards.slice(0, 6).map(shardWords).join('; ');
  const more = cell.shards.length > 6 ? `; and ${cell.shards.length - 6} more` : '';
  return `Index ${index.name} on ${where}: ${cell.shards.length} ${cell.shards.length === 1 ? 'shard' : 'shards'}: ${list}${more}.`;
}

/**
 * Whether the matrix draws its "Unassigned" row: when the cluster has unassigned shards anywhere
 * (`clusterWide`, from the cluster summary; unknown counts as yes) or the page has any.
 */
export function showUnassignedRow(clusterWide: number | undefined, onPage: number): boolean {
  return clusterWide === undefined || clusterWide > 0 || onPage > 0;
}
