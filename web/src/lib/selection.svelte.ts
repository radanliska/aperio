import type { IndexFilter } from '../api-types/IndexFilter';

/** Stage 3 sends bulk operations as `{names}` (<= 1000) or `{filter, expected_count}`. */
export type Selection =
  | { mode: 'names'; names: Set<string> }
  | { mode: 'filter'; filter: IndexFilter; count: number };

export const MAX_SELECTED_NAMES = 1000;

/** Selection of indices. Mutations replace the value, so views can depend on `value`. */
export class SelectionStore {
  value = $state.raw<Selection>({ mode: 'names', names: new Set() });

  get size(): number {
    return this.value.mode === 'names' ? this.value.names.size : this.value.count;
  }

  isSelected(name: string): boolean {
    return this.value.mode === 'filter' || this.value.names.has(name);
  }

  /** Toggles a name. Returns false (and changes nothing) when the 1000-name cap would be exceeded. */
  toggle(name: string): boolean {
    if (this.value.mode !== 'names') return false;
    const names = new Set(this.value.names);
    if (names.has(name)) names.delete(name);
    else if (names.size >= MAX_SELECTED_NAMES) return false;
    else names.add(name);
    this.value = { mode: 'names', names };
    return true;
  }

  /** Adds (on) or removes (off) many names. Returns false when the cap would be exceeded. */
  setMany(list: readonly string[], on: boolean): boolean {
    if (this.value.mode !== 'names') return false;
    const names = new Set(this.value.names);
    for (const n of list) {
      if (on) names.add(n);
      else names.delete(n);
    }
    if (names.size > MAX_SELECTED_NAMES) return false;
    this.value = { mode: 'names', names };
    return true;
  }

  /** Selects every index matching `filter` without holding their names. */
  selectAllMatching(filter: IndexFilter, count: number): void {
    this.value = { mode: 'filter', filter: { ...filter }, count };
  }

  clear(): void {
    this.value = { mode: 'names', names: new Set() };
  }
}
