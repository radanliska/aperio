/** Pure helpers of the Cat browser: sort rules, column layout, query parameters, remembered API. */
import type { CatColumn } from '../api-types/CatColumn';
import { formatBytes } from './format';
import { storage } from './storage';

export interface CatQuery {
  api: string;
  /** A column name; empty keeps the order ES returned. */
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
  /** `recovery` only: list the running recoveries, not the finished ones. */
  activeOnly: boolean;
}

export interface CatColumnDef {
  /** The index of the column in a row, as a string (column names are not unique-safe as keys). */
  key: string;
  label: string;
  /** Server sort field: the column name. */
  sort: string;
  width: string;
  align?: 'right';
}

/** Sort state after a click on a header: numeric columns start descending (biggest first), text ascending. */
export function nextCatSort(
  current: { sort: string; dir: 'asc' | 'desc' },
  column: CatColumn,
): { sort: string; dir: 'asc' | 'desc' } {
  if (current.sort === column.name) return { sort: column.name, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  return { sort: column.name, dir: column.numeric ? 'desc' : 'asc' };
}

/** Query-string parameters of `GET cat/{api}`; empty sort and filter are left out. */
export function catParams(
  query: CatQuery,
  offset: number,
  limit: number,
): Record<string, string | number | boolean | undefined> {
  return {
    // Only `recovery` accepts it (any other API answers 400), and only `true` is worth sending.
    active_only: query.api === 'recovery' && query.activeOnly ? true : undefined,
    offset,
    limit,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    q: query.q.trim() || undefined,
  };
}

/** Memory-ish columns that `_cat/indices`, `_cat/shards`, and `_cat/nodes` share (all in bytes, `bytes=b`). */
const MEMORY_COLUMNS = [
  'fielddata.memory_size',
  'query_cache.memory_size',
  'request_cache.memory_size',
  'segments.memory',
  'segments.index_writer_memory',
  'segments.version_map_memory',
  'segments.fixed_bitset_memory',
];

/** The columns of each `_cat` API that hold a size in bytes (the server always asks for `bytes=b`). */
const SIZE_COLUMNS: Record<string, ReadonlySet<string>> = {
  allocation: new Set(['disk.indices', 'disk.indices.forecast', 'disk.used', 'disk.avail', 'disk.total']),
  fielddata: new Set(['size']),
  indices: new Set([
    'store.size',
    'pri.store.size',
    'dataset.size',
    'memory.total',
    'pri.memory.total',
    ...MEMORY_COLUMNS,
    ...MEMORY_COLUMNS.map((c) => `pri.${c}`),
  ]),
  nodes: new Set([
    'heap.current',
    'heap.max',
    'ram.current',
    'ram.max',
    'disk.total',
    'disk.used',
    'disk.avail',
    'mappings.total_estimated_overhead_in_bytes',
    ...MEMORY_COLUMNS,
  ]),
  recovery: new Set(['bytes', 'bytes_recovered', 'bytes_total']),
  segments: new Set(['size', 'size.memory']),
  shards: new Set(['store', 'dataset', ...MEMORY_COLUMNS]),
};

/** True when `column` of the `_cat/{api}` table is a byte count that should be shown with a unit. */
export function isCatSizeColumn(api: string, column: string): boolean {
  return SIZE_COLUMNS[api]?.has(column) ?? false;
}

/** What a cell shows: a byte count as `1.5 MB` in size columns, anything else (empty, `-`) unchanged. */
export function catCellText(api: string, column: string, value: string): string {
  if (!isCatSizeColumn(api, column) || !/^\d+$/.test(value)) return value;
  return formatBytes(Number(value));
}

/** The tooltip of a cell: exact bytes (with the formatted size) in a size column, else the cell itself. */
export function catCellTitle(api: string, column: string, value: string): string {
  const text = catCellText(api, column, value);
  return text === value ? value : `${Number(value).toLocaleString('en-US')} B (${text})`;
}

const CHAR_PX = 7.6;
const MIN_PX = 64;
const MAX_PX = 420;

/** Column widths in px from the header text and the cells of a sample of rows. */
export function columnWidths(
  columns: readonly CatColumn[],
  sample: readonly (readonly string[])[],
  api = '',
): number[] {
  return columns.map((c, i) => {
    let longest = c.name.length + 3; // header is uppercase-ish and carries the sort arrow
    for (const row of sample) {
      const len = catCellText(api, c.name, row[i] ?? '').length;
      if (len > longest) longest = len;
    }
    return Math.round(Math.min(MAX_PX, Math.max(MIN_PX, longest * CHAR_PX + 24)));
  });
}

/** Column definitions for the virtual table. The last column takes the leftover width. */
export function catColumnDefs(columns: readonly CatColumn[], widths: readonly number[]): CatColumnDef[] {
  return columns.map((c, i) => {
    const w = widths[i] ?? 120;
    const def: CatColumnDef = {
      key: String(i),
      label: c.name,
      sort: c.name,
      width: i === columns.length - 1 ? `minmax(${w}px, 1fr)` : `${w}px`,
    };
    if (c.numeric) def.align = 'right';
    return def;
  });
}

export function catMinWidth(widths: readonly number[]): number {
  return widths.reduce((a, b) => a + b, 0);
}

const KEY_CAT_API = 'ap.catApi';

export function loadLastCatApi(): string | null {
  const v = storage.get(KEY_CAT_API);
  return v && v.length > 0 ? v : null;
}

export function saveLastCatApi(api: string): void {
  storage.set(KEY_CAT_API, api);
}

const KEY_CAT_ACTIVE_ONLY = 'ap.catActiveOnly';

/** "Active only" is checked every time the `recovery` API is opened; nothing about it is remembered. */
export const CAT_ACTIVE_ONLY_DEFAULT = true;

/** Removes the preference that older versions stored (the box is no longer remembered). */
export function clearLegacyCatActiveOnly(): void {
  storage.remove(KEY_CAT_ACTIVE_ONLY);
}

/** The text of an empty table: what the filters were that left nothing. */
export function catEmptyText(query: CatQuery): string {
  if (query.q.trim()) return 'No rows match the filter.';
  if (query.api === 'recovery' && query.activeOnly) return 'No active recoveries.';
  return `_cat/${query.api} returned no rows.`;
}

/** The API to open: the remembered one when the server still offers it, else `indices`, else the first. */
export function pickCatApi(apis: readonly string[], remembered: string | null): string | null {
  if (remembered && apis.includes(remembered)) return remembered;
  if (apis.includes('indices')) return 'indices';
  return apis[0] ?? null;
}

export function sameColumns(a: readonly CatColumn[], b: readonly CatColumn[]): boolean {
  return a.length === b.length && a.every((c, i) => c.name === b[i]?.name && c.numeric === b[i]?.numeric);
}
