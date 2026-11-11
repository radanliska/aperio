import { describe, expect, it } from 'vitest';
import {
  DATA_STREAM_SORT_FIELDS,
  dataStreamParams,
  emptyQuery,
  lastWriteCell,
  nextDataStreamSort,
  relativeTime,
  retentionInfo,
  retentionLabel,
} from './datastreams';

describe('dataStreamParams', () => {
  it('leaves defaults out', () => {
    expect(dataStreamParams(emptyQuery(), 0, 200)).toEqual({
      offset: 0,
      limit: 200,
      sort: undefined,
      dir: undefined,
      q: undefined,
      hidden: undefined,
      last_write: undefined,
    });
  });
  it('sends sort, direction, trimmed filter, and the switches that are on', () => {
    const q = { sort: 'size', dir: 'desc' as const, q: ' logs-* ', hidden: true, lastWrite: true };
    expect(dataStreamParams(q, 200, 200)).toEqual({
      offset: 200,
      limit: 200,
      sort: 'size',
      dir: 'desc',
      q: 'logs-*',
      hidden: true,
      last_write: true,
    });
  });
});

describe('nextDataStreamSort', () => {
  it('starts ascending on a new column and flips on the same one', () => {
    const a = nextDataStreamSort({ sort: '', dir: 'asc' }, 'size');
    expect(a).toEqual({ sort: 'size', dir: 'asc' });
    expect(nextDataStreamSort(a, 'size')).toEqual({ sort: 'size', dir: 'desc' });
    expect(nextDataStreamSort({ sort: 'size', dir: 'desc' }, 'docs')).toEqual({ sort: 'docs', dir: 'asc' });
  });
  it('knows the server sort keys', () => {
    expect(DATA_STREAM_SORT_FIELDS).toContain('last_write');
    expect(DATA_STREAM_SORT_FIELDS).toHaveLength(10);
  });
});

describe('retention', () => {
  it('shows the policy with an ILM badge', () => {
    expect(retentionInfo('ilm', null, 'logs-policy')).toEqual({ kind: 'ilm', text: 'logs-policy', badge: 'ILM' });
    expect(retentionLabel('ilm', null, 'logs-policy')).toBe('ILM logs-policy');
  });
  it('shows DSL with its period, or alone', () => {
    expect(retentionInfo('dsl', '30d', null).text).toBe('DSL 30d');
    expect(retentionInfo('dsl', null, null).text).toBe('DSL');
    expect(retentionLabel('dsl', '7d', null)).toBe('DSL 7d');
  });
  it('shows a dash for none', () => {
    expect(retentionInfo('none', null, null)).toEqual({ kind: 'none', text: '-', badge: null });
    expect(retentionLabel('none', null, null)).toBe('-');
  });
});

describe('relativeTime and lastWriteCell', () => {
  const now = 10 * 24 * 3_600_000;
  it('words an age', () => {
    expect(relativeTime(now - 5_000, now)).toBe('just now');
    expect(relativeTime(now - 5 * 60_000, now)).toBe('5 min ago');
    expect(relativeTime(now - 3 * 3_600_000, now)).toBe('3 h ago');
    expect(relativeTime(now - 4 * 24 * 3_600_000, now)).toBe('4 d ago');
    expect(relativeTime(now + 9_000, now)).toBe('just now');
    expect(relativeTime(null, now)).toBe('—');
  });
  it('shows a dash while the statistics were not loaded', () => {
    expect(lastWriteCell(false, now - 60_000, now)).toBe('—');
    expect(lastWriteCell(true, now - 60_000, now)).toBe('1 min ago');
    expect(lastWriteCell(true, null, now)).toBe('—');
  });
});
