import { describe, expect, it } from 'vitest';
import { MAX_SELECTED_NAMES, SelectionStore } from './selection.svelte';

describe('SelectionStore', () => {
  it('toggles names and counts them', () => {
    const s = new SelectionStore();
    expect(s.toggle('a')).toBe(true);
    expect(s.toggle('b')).toBe(true);
    expect(s.isSelected('a')).toBe(true);
    s.toggle('a');
    expect(s.isSelected('a')).toBe(false);
    expect(s.size).toBe(1);
  });

  it('caps names at 1000', () => {
    const s = new SelectionStore();
    const names = Array.from({ length: MAX_SELECTED_NAMES }, (_, i) => `i${i}`);
    expect(s.setMany(names, true)).toBe(true);
    expect(s.toggle('extra')).toBe(false);
    expect(s.setMany(['extra'], true)).toBe(false);
    expect(s.size).toBe(MAX_SELECTED_NAMES);
    expect(s.setMany(names.slice(0, 10), false)).toBe(true);
    expect(s.size).toBe(MAX_SELECTED_NAMES - 10);
  });

  it('holds a filter and a count instead of names', () => {
    const s = new SelectionStore();
    s.toggle('a');
    s.selectAllMatching({ q: 'logs-*', health: 'red', status: null }, 48213);
    expect(s.value).toEqual({
      mode: 'filter',
      filter: { q: 'logs-*', health: 'red', status: null },
      count: 48213,
    });
    expect(s.size).toBe(48213);
    expect(s.isSelected('anything')).toBe(true);
    expect(s.toggle('b')).toBe(false);
    s.clear();
    expect(s.value).toEqual({ mode: 'names', names: new Set() });
  });
});
