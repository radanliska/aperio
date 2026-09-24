/** Pure helpers of the Cat browser: sort rules, column layout, query parameters, remembered API. */
import type { CatColumn } from '../api-types/CatColumn';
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

const CHAR_PX = 7.6;
const MIN_PX = 64;
const MAX_PX = 420;

/** Column widths in px from the header text and the cells of a sample of rows. */
export function columnWidths(columns: readonly CatColumn[], sample: readonly (readonly string[])[]): number[] {
  return columns.map((c, i) => {
    let longest = c.name.length + 3; // header is uppercase-ish and carries the sort arrow
    for (const row of sample) {
      const len = row[i]?.length ?? 0;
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
