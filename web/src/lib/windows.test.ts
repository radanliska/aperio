import { describe, expect, it } from 'vitest';
import {
  AFFECTED_STATES,
  INDEX_RATE_SORTS,
  affectedOnly,
  clickShardState,
  copyIndexQuery,
  hasIndexFilter,
  indexRateParams,
  resetIndexFilter,
  shardChipPressed,
  toggleAffected,
  type IndexQuery,
} from './windows';

describe('affected indices toggle', () => {
  const view = (shardState: string[], status: string[] = []) => ({ shardState, status });

  it('sets the three problem states and clears them again', () => {
    const v = view([]);
    toggleAffected(v);
    expect(v.shardState).toEqual([...AFFECTED_STATES]);
    expect(v.shardState.join(',')).toBe('unassigned,relocating,initializing');
    expect(affectedOnly(v)).toBe(true);
    toggleAffected(v);
    expect(v.shardState).toEqual([]);
    expect(affectedOnly(v)).toBe(false);
  });

  it('replaces a single chip, and a chip click replaces the toggle', () => {
    const v = view(['started']);
    toggleAffected(v);
    expect(affectedOnly(v)).toBe(true);
    expect(['unassigned', 'relocating', 'initializing', 'started'].some((s) => shardChipPressed(v, s))).toBe(false);
    clickShardState(v, 'relocating');
    expect(v.shardState).toEqual(['relocating']);
    expect(affectedOnly(v)).toBe(false);
    expect(shardChipPressed(v, 'relocating')).toBe(true);
  });

  it('recognizes the three states in any order and ignores closed indices', () => {
    expect(affectedOnly(view(['initializing', 'unassigned', 'relocating']))).toBe(true);
    expect(affectedOnly(view(['unassigned', 'relocating']))).toBe(false);
    const closed = view([], ['close']);
    toggleAffected(closed);
    expect(closed.shardState).toEqual([]);
  });
});

describe('the rate columns of the index list', () => {
  const q = (extra: Partial<IndexQuery> = {}): IndexQuery => ({ sort: 'name', dir: 'asc', q: '', health: [], status: [], shardState: [], ...extra });

  it('sends nothing while the rates are off, so the server reads no counter', () => {
    expect(indexRateParams(q())).toEqual({ rates: undefined, writing: undefined });
    expect(indexRateParams(q({ rates: false, writing: false }))).toEqual({ rates: undefined, writing: undefined });
  });

  it('asks for the rates with the switch, and "writing now" implies them', () => {
    expect(indexRateParams(q({ rates: true }))).toEqual({ rates: true, writing: undefined });
    expect(indexRateParams(q({ writing: true }))).toEqual({ rates: true, writing: true });
  });

  it('counts "writing now" as a filter and resets it with the others', () => {
    const v = q({ rates: true, writing: true });
    expect(hasIndexFilter(v)).toBe(true);
    resetIndexFilter(v);
    expect(v.writing).toBe(false);
    expect(hasIndexFilter(v)).toBe(false);
    expect(v.rates).toBe(true);
  });

  it('copies the rate state, and names the two rate sorts', () => {
    expect(copyIndexQuery(q({ rates: true, writing: true }))).toMatchObject({ rates: true, writing: true });
    expect(copyIndexQuery(q())).toMatchObject({ rates: false, writing: false });
    expect([...INDEX_RATE_SORTS]).toEqual(['indexing', 'search']);
  });
});
