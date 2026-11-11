import { describe, expect, it } from 'vitest';
import { AFFECTED_STATES, affectedOnly, clickShardState, nextSort, shardChipPressed, toggleAffected } from './windows';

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

describe('node sort direction', () => {
  it('starts the Shards column with the busiest node and flips on the second click', () => {
    expect(nextSort({ sort: 'name', dir: 'asc' }, 'shards')).toEqual({ sort: 'shards', dir: 'desc' });
    expect(nextSort({ sort: 'shards', dir: 'desc' }, 'shards')).toEqual({ sort: 'shards', dir: 'asc' });
    expect(nextSort({ sort: 'shards', dir: 'asc' }, 'name')).toEqual({ sort: 'name', dir: 'asc' });
  });
});
