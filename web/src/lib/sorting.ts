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
/**
 * What a column holds, which decides how its values compare and which way it starts:
 * `text` (A first), `version` (dotted versions compare part by part, 8.9 before 8.13) start ascending;
 * `number`, `bytes` (`999mb` before `1gb`), `duration` (`500ms` before `2s`), `percent` and `date`
 * (ISO text or epoch) start descending (largest or newest first). Every numeric-looking column must
 * declare its kind: `sortKinds.test.ts` fails for one that is declared as text.
 */
export type SortKind = 'text' | 'number' | 'bytes' | 'duration' | 'percent' | 'version' | 'date';

/** A kind whose values are numbers (right-aligned headers, descending first). */
export function isNumericKind(kind: SortKind): boolean {
  return kind !== 'text' && kind !== 'version';
}

/** The attribute that marks a column header as deliberately not sortable; its value is the reason. */
export const SORT_EXEMPT_ATTR = 'data-sort-exempt';

export function defaultDirFor(kind: SortKind): SortDir {
  return isNumericKind(kind) ? 'desc' : 'asc';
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

/** A cell that stands for "no value": empty, a dash, `n/a`. Always sorts last. */
export function isMissingCell(cell: string): boolean {
  const t = cell.trim().toLowerCase();
  return t === '' || t === '-' || t === '\u2014' || t === '\u2013' || t === 'n/a';
}

/** The parts of a dotted version (`8.13.4-SNAPSHOT` gives 8, 13, 4), or null when it has none. */
export function versionParts(v: string): number[] | null {
  const m = /^v?(\d+(?:\.\d+)*)/.exec(v.trim());
  return m ? (m[1] ?? '').split('.').map(Number) : null;
}

/** Compares two dotted versions part by part (a missing part counts as 0): 8.9.0 < 8.13.0. */
export function compareVersions(a: string, b: string): number {
  const pa = versionParts(a);
  const pb = versionParts(b);
  if (pa === null || pb === null) return pa === pb ? 0 : pa === null ? 1 : -1;
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const d = (pa[i] ?? 0) - (pb[i] ?? 0);
    if (d !== 0) return d;
  }
  return 0;
}

/** Orders two present values of a column of `kind`: numbers by value, strings parsed by the kind. */
export function compareByKind(kind: SortKind, a: string | number, b: string | number): number {
  if (kind === 'version') return compareVersions(String(a), String(b));
  if (kind === 'text') {
    return typeof a === 'number' && typeof b === 'number' ? a - b : String(a).localeCompare(String(b), 'en', { sensitivity: 'base', numeric: true });
  }
  const na = numberOfKind(kind, a);
  const nb = numberOfKind(kind, b);
  if (na === null || nb === null) return na === nb ? 0 : na === null ? 1 : -1;
  return na - nb;
}

function numberOfKind(kind: SortKind, v: string | number): number | null {
  if (typeof v === 'number') return Number.isNaN(v) ? null : v;
  if (isMissingCell(v)) return null;
  if (kind === 'date') {
    const t = Date.parse(v);
    return Number.isNaN(t) ? displayNumber(v) : t;
  }
  return displayNumber(v);
}

/** True when a value of a typed column has nothing to sort by (null, NaN, a dash, text that is not a number): it goes last. */
function isMissingValue(kind: SortKind, v: string | number | null): boolean {
  if (v === null) return true;
  if (kind === 'text') return false;
  if (kind === 'version') return typeof v !== 'string' || versionParts(v) === null;
  return numberOfKind(kind, v) === null;
}

/**
 * Orders rows of a small, fixed table in the browser: text ignores case, a missing value (null, a dash)
 * is always last. `kinds` says which columns hold bytes, durations, percents, versions or dates, so
 * a display string such as `1.2gb` sorts by its value (a column not listed sorts as text, or as a number
 * when the values are numbers).
 */
export function sortRows<T>(
  rows: readonly T[],
  state: SortState,
  value: (row: T, key: string) => string | number | null | undefined,
  tieBreak?: (row: T) => string,
  kinds?: Readonly<Record<string, SortKind>>,
): T[] {
  // No column chosen: the order the rows came in (a natural one, such as the order of a statistics table).
  if (state.sort === '') return [...rows];
  const kind = kinds?.[state.sort] ?? 'text';
  const sign = state.dir === 'asc' ? 1 : -1;
  const out = rows.map((row, i) => ({ row, i, v: value(row, state.sort) ?? null }));
  out.sort((a, b) => {
    const am = isMissingValue(kind, a.v);
    const bm = isMissingValue(kind, b.v);
    if (am && bm) return tie(a, b);
    if (am) return 1;
    if (bm) return -1;
    const c = compareByKind(kind, a.v as string | number, b.v as string | number);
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

const UNIT: Record<string, number> = { b: 1, kb: 1e3, mb: 1e6, gb: 1e9, tb: 1e12, pb: 1e15, kib: 1024, mib: 1024 ** 2, gib: 1024 ** 3, tib: 1024 ** 4, pib: 1024 ** 5, nanos: 1e-6, micros: 0.001, ms: 1, s: 1000, m: 60_000, h: 3_600_000, d: 86_400_000 };

/**
 * The number behind a text cell of a table that only has display strings (`1,234`, `45%`, `12.5 GB`,
 * `3 d`), or null when the cell is not a number. Sizes become bytes and durations milliseconds, so
 * `900 MB` sorts before `1.2 GB`.
 */
export function displayNumber(cell: string): number | null {
  const m = /^([+-]?\d[\d,]*(?:\.\d+)?)\s*(%|[a-zA-Z]{1,6})?$/.exec(cell.trim());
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
  if (cell === undefined || isMissingCell(cell)) return null;
  return displayNumber(cell) ?? cell.trim();
}

/** `number` when every filled cell of column `j` is a number (so the column starts descending), else `text`. */
export function columnKind(rows: ReadonlyArray<readonly string[]>, j: number): SortKind {
  const filled = rows.map((r) => r[j]).filter((c): c is string => c !== undefined && !isMissingCell(c));
  return filled.length > 0 && filled.every((c) => displayNumber(c) !== null) ? 'number' : 'text';
}
