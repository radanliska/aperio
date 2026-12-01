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
