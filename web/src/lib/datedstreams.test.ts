import { describe, expect, it } from 'vitest';
import {
  DATED_PAGE_SIZE,
  IGNORE_KEY,
  addIgnored,
  countsText,
  datedAriaSort,
  datedParams,
  emptyDatedQuery,
  groupState,
  loadIgnored,
  namesText,
  newCell,
  nextDatedSort,
  openInDataStreamsHref,
  pageBounds,
  prevOffset,
  rangeText,
  removeIgnored,
  saveIgnored,
} from './datedstreams';
import { parseHash } from './route';

describe('the query of the dated groups list', () => {
  it('leaves defaults out and sends the filters and the ignore list', () => {
    expect(datedParams(emptyDatedQuery(), 0, [])).toEqual({
      offset: undefined,
      limit: DATED_PAGE_SIZE,
      sort: undefined,
      dir: undefined,
      only_active: undefined,
      hide_resolved: undefined,
      ignore: undefined,
      names: undefined,
    });
    const p = datedParams({ sort: 'members', dir: 'desc', onlyActive: true, hideResolved: true }, 50, ['a-', 'b.'], true);
    expect(p).toMatchObject({ offset: 50, sort: 'members', dir: 'desc', only_active: true, hide_resolved: true, ignore: 'a-,b.', names: true });
  });

  it('flips the direction on the same column and starts ascending on another', () => {
    expect(nextDatedSort({ sort: '', dir: 'asc' }, 'size')).toEqual({ sort: 'size', dir: 'asc' });
    expect(nextDatedSort({ sort: 'size', dir: 'asc' }, 'size')).toEqual({ sort: 'size', dir: 'desc' });
    expect(nextDatedSort({ sort: 'size', dir: 'desc' }, 'size')).toEqual({ sort: 'size', dir: 'asc' });
    expect(nextDatedSort({ sort: 'size', dir: 'desc' }, 'new')).toEqual({ sort: 'new', dir: 'asc' });
  });

  it('names the sorted column for assistive technology', () => {
    expect(datedAriaSort({ sort: 'size', dir: 'asc' }, 'size')).toBe('ascending');
    expect(datedAriaSort({ sort: 'size', dir: 'desc' }, 'size')).toBe('descending');
    expect(datedAriaSort({ sort: 'size', dir: 'desc' }, 'new')).toBe('none');
    expect(datedAriaSort({ sort: '', dir: 'asc' }, 'size')).toBe('none');
  });
});

describe('the groups this browser ignores', () => {
  const store = (initial?: string) => {
    const m = new Map<string, string>(initial === undefined ? [] : [[IGNORE_KEY, initial]]);
    return { m, getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
  };

  it('round-trips through the storage', () => {
    const s = store();
    expect(loadIgnored(s)).toEqual([]);
    expect(saveIgnored(['logs-legacy-', 'old.'], s)).toBe(true);
    expect(loadIgnored(s)).toEqual(['logs-legacy-', 'old.']);
  });

  it('survives a bad value, a missing storage, and a storage that throws', () => {
    expect(loadIgnored(store('not json'))).toEqual([]);
    expect(loadIgnored(store('{"a":1}'))).toEqual([]);
    expect(loadIgnored(store('["a-", 3, "", " ", "a-"]'))).toEqual(['a-']);
    expect(loadIgnored(null)).toEqual([]);
    expect(saveIgnored(['a-'], null)).toBe(false);
    const throwing = {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('blocked');
      },
    };
    expect(loadIgnored(throwing)).toEqual([]);
    expect(saveIgnored(['a-'], throwing)).toBe(false);
  });

  it('adds a prefix once and removes it again', () => {
    expect(addIgnored([], 'logs-')).toEqual(['logs-']);
    expect(addIgnored(['logs-'], 'logs-')).toEqual(['logs-']);
    expect(addIgnored(['logs-'], '  ')).toEqual(['logs-']);
    expect(addIgnored(['logs-'], ' x- ')).toEqual(['logs-', 'x-']);
    expect(removeIgnored(['logs-', 'x-'], 'logs-')).toEqual(['x-']);
    expect(removeIgnored(['x-'], 'nope')).toEqual(['x-']);
  });
});

describe('texts, windows, and links', () => {
  it('describes the window and the counts', () => {
    expect(rangeText(0, 25, 61)).toBe('Groups 1 to 25 of 61');
    expect(rangeText(50, 11, 61)).toBe('Groups 51 to 61 of 61');
    expect(rangeText(0, 0, 0)).toBe('No groups');
    expect(countsText(12, 49)).toBe('61 groups: 12 still growing, 49 not');
    expect(countsText(1, 0)).toBe('1 group: 1 still growing, 0 not');
  });

  it('knows when there is a previous and a next window', () => {
    expect(pageBounds(0, 25, 61)).toEqual({ prev: false, next: true });
    expect(pageBounds(25, 25, 61)).toEqual({ prev: true, next: true });
    expect(pageBounds(50, 11, 61)).toEqual({ prev: true, next: false });
    expect(pageBounds(0, 3, 3)).toEqual({ prev: false, next: false });
    expect(prevOffset(50)).toBe(25);
    expect(prevOffset(10)).toBe(0);
  });

  it('copies one pattern per line and links to Data Streams with the base prefilled', () => {
    expect(namesText(['a-*', 'b-*'])).toBe('a-*\nb-*');
    expect(namesText([])).toBe('');
    const href = openInDataStreamsHref('prod', { base: 'logs-app-' });
    expect(href).toBe('#/c/prod/datastreams?q=logs-app-*');
    expect(parseHash(href)).toMatchObject({ tab: 'datastreams', q: 'logs-app-*' });
  });

  it('shows the new streams with their rate and window', () => {
    expect(newCell({ new7: 6, per_day7: 1.0909, window7: 5.5 })).toBe('6 (1.09/day over 5.5 d)');
    expect(newCell({ new7: 70, per_day7: 10, window7: 7 })).toBe('70 (10/day over 7 d)');
    expect(newCell({ new7: 0, per_day7: 0, window7: 1 })).toBe('0 (0.00/day over 1 d)');
  });

  it('tells a growing, a quiet, and a resolved group apart', () => {
    expect(groupState({ active: true, resolved: false })).toBe('active');
    expect(groupState({ active: false, resolved: false })).toBe('idle');
    expect(groupState({ active: false, resolved: true })).toBe('resolved');
  });
});
