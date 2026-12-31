/**
 * The sort state of one small table that is ordered in the browser (a table the server does not
 * window), with the three things a view needs: the column props of `SortTh`, the ordered rows, and
 * a way to start from another column. Use it as
 *
 *     const ts = new TableSort({ sort: 'name', dir: 'asc' });
 *     <SortTh label="Name" {...ts.col('name')} />
 *     <SortTh label="Size" {...ts.col('size', 'number')} />
 *     {#each ts.apply(rows, (r, k) => (k === 'name' ? r.name : r.size), (r) => r.name) as r}
 *
 * Tables that the server windows or limits keep their sort in the request (`sort` and `dir`) and
 * use `SortTh` directly with their own state; the rules are the same (see `lib/sorting.ts`).
 */
import { nextSortState, sortRows, type SortDir, type SortKind, type SortState } from './sorting';

export class TableSort {
  sort = $state('');
  dir = $state<SortDir>('asc');
  /** The kind of each column declared through `col`, so `apply` compares sizes, durations and versions by value. */
  private readonly kinds: Record<string, SortKind> = {};

  constructor(initial: SortState) {
    this.sort = initial.sort;
    this.dir = initial.dir;
  }

  /** The props of a sortable `SortTh`; `kind` decides which direction the column starts with. */
  col(key: string, kind: SortKind = 'text'): { key: string; kind: SortKind; sort: string; dir: SortDir; onsort: (next: SortState) => void } {
    this.kinds[key] = kind;
    return { key, kind, sort: this.sort, dir: this.dir, onsort: (n) => this.set(n) };
  }

  set(next: SortState): void {
    this.sort = next.sort;
    this.dir = next.dir;
  }

  /** What a click on the header of `key` would do (for keyboard shortcuts and tests). */
  next(key: string, kind: SortKind = 'text'): SortState {
    return nextSortState({ sort: this.sort, dir: this.dir }, key, kind);
  }

  /** The rows in the chosen order: text without regard to case, a missing value (null, a dash) last, ties by `tie`; columns of kind bytes, duration, percent, version or date are compared by value. */
  apply<T>(rows: readonly T[], value: (row: T, key: string) => string | number | null | undefined, tie?: (row: T) => string): T[] {
    return sortRows(rows, { sort: this.sort, dir: this.dir }, value, tie, this.kinds);
  }
}
