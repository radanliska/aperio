/**
 * Shared logic of sortable table headers (used by `SortTh.svelte` and by every table of the UI):
 * the direction a column starts with, what a click on a header does, and `aria-sort`.
 *
 * Rule of the UI: every table is sortable by each of its columns. A column that cannot be
 * sorted (an action column, a checkbox column) must say so with an explicit marker and a reason,
 * `data-sort-exempt="<reason>"` (see `SortTh`'s `exempt` property); a smoke test fails for a
 * column header that is neither sortable nor marked.
 */

export type SortDir = 'asc' | 'desc';
export interface SortState {
  sort: string;
  dir: SortDir;
}
/** Text columns start ascending (A first), number columns descending (largest first). */
export type SortKind = 'text' | 'number';

/** The attribute that marks a column header as deliberately not sortable; its value is the reason. */
export const SORT_EXEMPT_ATTR = 'data-sort-exempt';

export function defaultDirFor(kind: SortKind): SortDir {
  return kind === 'number' ? 'desc' : 'asc';
}

/** The sort after a click on a header: the same column flips, another one starts at its default. */
export function nextSortState(current: SortState, key: string, kind: SortKind): SortState {
  if (current.sort === key) return { sort: key, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  return { sort: key, dir: defaultDirFor(kind) };
}

/** `aria-sort` of a header. */
export function ariaSortOf(current: SortState, key: string): 'ascending' | 'descending' | 'none' {
  if (current.sort !== key) return 'none';
  return current.dir === 'asc' ? 'ascending' : 'descending';
}

/** Orders rows of a small, fixed table in the browser: text ignores case, a missing value (null) is always last. */
export function sortRows<T>(rows: readonly T[], state: SortState, value: (row: T, key: string) => string | number | null | undefined, tieBreak?: (row: T) => string): T[] {
  // No column chosen: the order the rows came in (a natural one, such as the order of a statistics table).
  if (state.sort === '') return [...rows];
  const sign = state.dir === 'asc' ? 1 : -1;
  const out = rows.map((row, i) => ({ row, i, v: value(row, state.sort) }));
  out.sort((a, b) => {
    const av = a.v ?? null;
    const bv = b.v ?? null;
    if (av === null && bv === null) return tie(a, b);
    if (av === null) return 1;
    if (bv === null) return -1;
    const c = typeof av === 'number' && typeof bv === 'number' ? av - bv : String(av).localeCompare(String(bv), 'en', { sensitivity: 'base', numeric: true });
    return c !== 0 ? c * sign : tie(a, b);
  });
  function tie(a: { row: T; i: number }, b: { row: T; i: number }): number {
    if (tieBreak) {
      const c = tieBreak(a.row).localeCompare(tieBreak(b.row), 'en', { sensitivity: 'base', numeric: true });
      if (c !== 0) return c;
    }
    return a.i - b.i;
  }
  return out.map((o) => o.row);
}

const UNIT: Record<string, number> = { b: 1, kb: 1e3, mb: 1e6, gb: 1e9, tb: 1e12, pb: 1e15, kib: 1024, mib: 1024 ** 2, gib: 1024 ** 3, tib: 1024 ** 4, pib: 1024 ** 5, ms: 1, s: 1000, m: 60_000, h: 3_600_000, d: 86_400_000 };

/**
 * The number behind a text cell of a table that only has display strings (`1,234`, `45%`, `12.5 GB`,
 * `3 d`), or null when the cell is not a number. Sizes become bytes and durations milliseconds, so
 * `900 MB` sorts before `1.2 GB`.
 */
export function displayNumber(cell: string): number | null {
  const m = /^([+-]?\d[\d,]*(?:\.\d+)?)\s*(%|[a-zA-Z]{1,3})?$/.exec(cell.trim());
  if (!m) return null;
  const n = Number((m[1] ?? '').replace(/,/g, ''));
  if (!Number.isFinite(n)) return null;
  const unit = (m[2] ?? '').toLowerCase();
  if (unit === '' || unit === '%') return n;
  const factor = UNIT[unit];
  return factor === undefined ? null : n * factor;
}

/** The value a text cell sorts by: its number when it has one, else its text; null for an empty cell or a dash. */
export function cellSortValue(cell: string | undefined): string | number | null {
  if (cell === undefined || cell.trim() === '' || cell.trim() === '—') return null;
  return displayNumber(cell) ?? cell.trim();
}

/** `number` when every filled cell of column `j` is a number (so the column starts descending), else `text`. */
export function columnKind(rows: ReadonlyArray<readonly string[]>, j: number): SortKind {
  const filled = rows.map((r) => r[j]).filter((c): c is string => c !== undefined && c.trim() !== '' && c.trim() !== '—');
  return filled.length > 0 && filled.every((c) => displayNumber(c) !== null) ? 'number' : 'text';
}
