import { afterEach, describe, expect, it, vi } from 'vitest';
import { MAX_CHECKED_NAMES, checkableNames, createCheckQueue, firstDenied, ilmWriteAction, firstWhenAllDenied, forbiddenGroups, opActionId } from './accessSelection';
import type { Selection } from './selection.svelte';

const names = (...n: string[]): Selection => ({ mode: 'names', names: new Set(n) });

describe('opActionId', () => {
  it('maps the operations to their action', () => {
    expect(opActionId('open')).toBe('index.open');
    expect(opActionId('close')).toBe('index.close');
    expect(opActionId('delete')).toBe('index.delete');
    for (const a of ['refresh', 'flush', 'forcemerge', 'clear_cache'] as const) expect(opActionId(a)).toBe('index.maintenance');
  });
});

describe('checkableNames', () => {
  it('returns the sorted names of a small names selection', () => {
    expect(checkableNames(names('b', 'a'))).toEqual(['a', 'b']);
  });
  it('returns nothing for an empty, a filter or a big selection', () => {
    expect(checkableNames(names())).toEqual([]);
    expect(checkableNames({ mode: 'filter', filter: { q: 'x', health: null, status: null }, count: 3 })).toEqual([]);
    const many = Array.from({ length: MAX_CHECKED_NAMES + 1 }, (_, i) => `i${i}`);
    expect(checkableNames(names(...many))).toEqual([]);
    expect(checkableNames(names(...many.slice(0, MAX_CHECKED_NAMES)))).toHaveLength(MAX_CHECKED_NAMES);
  });
});

describe('firstWhenAllDenied', () => {
  it('is the first name only when every name is denied', () => {
    expect(firstWhenAllDenied(['a', 'b'], () => true)).toBe('a');
    expect(firstWhenAllDenied(['a', 'b'], (n) => n === 'a')).toBeUndefined();
    expect(firstWhenAllDenied([], () => true)).toBeUndefined();
  });
});

describe('ilmWriteAction', () => {
  it('maps every kind of ILM write', () => {
    expect(ilmWriteAction({ kind: 'start', subject: '' })).toEqual({ action: 'ilm.operate' });
    expect(ilmWriteAction({ kind: 'stop', subject: '' })).toEqual({ action: 'ilm.operate' });
    expect(ilmWriteAction({ kind: 'put_policy', subject: 'p' })).toEqual({ action: 'ilm.policy.write' });
    expect(ilmWriteAction({ kind: 'delete_policy', subject: 'p' })).toEqual({ action: 'ilm.policy.write' });
    for (const kind of ['retry', 'move', 'remove', 'assign'] as const) {
      expect(ilmWriteAction({ kind, subject: 'logs-1' })).toEqual({ action: 'ilm.index', scope: 'logs-1' });
    }
  });
});

describe('firstDenied', () => {
  it('is the first denied name, if any', () => {
    expect(firstDenied(['a', 'b', 'c'], (n) => n !== 'a')).toBe('b');
    expect(firstDenied(['a'], () => false)).toBeUndefined();
    expect(firstDenied([], () => true)).toBeUndefined();
  });
});

describe('forbiddenGroups', () => {
  it('keeps only 403 failures, grouped by reason', () => {
    const g = forbiddenGroups([
      { index: 'a', status: 403, reason: 'no manage' },
      { index: 'b', status: 404, reason: 'missing' },
      { index: 'c', status: 403, reason: 'no manage' },
      { index: 'd', status: 403, reason: 'other' },
    ]);
    expect(g).toEqual([
      { message: 'no manage', names: ['a', 'c'] },
      { message: 'other', names: ['d'] },
    ]);
  });
  it('caps the number of names', () => {
    const f = Array.from({ length: 10 }, (_, i) => ({ index: `i${i}`, status: 403, reason: 'x' }));
    expect(forbiddenGroups(f, 4)[0]?.names).toHaveLength(4);
  });
});

describe('createCheckQueue', () => {
  afterEach(() => vi.useRealTimers());

  it('hands the names over once, after the pause, without duplicates', () => {
    vi.useFakeTimers();
    const run = vi.fn();
    const q = createCheckQueue(run, 100);
    q.add('a');
    q.add('b');
    q.add('a');
    q.add('');
    vi.advanceTimersByTime(99);
    expect(run).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(run).toHaveBeenCalledTimes(1);
    expect(run).toHaveBeenCalledWith(['a', 'b']);
  });

  it('splits a long list into batches of the cap', () => {
    vi.useFakeTimers();
    const run = vi.fn();
    const q = createCheckQueue(run, 10, 2);
    for (const n of ['a', 'b', 'c']) q.add(n);
    vi.advanceTimersByTime(10);
    expect(run.mock.calls).toEqual([[['a', 'b']], [['c']]]);
  });

  it('forgets everything on cancel', () => {
    vi.useFakeTimers();
    const run = vi.fn();
    const q = createCheckQueue(run, 10);
    q.add('a');
    q.cancel();
    vi.advanceTimersByTime(50);
    expect(run).not.toHaveBeenCalled();
  });
});
