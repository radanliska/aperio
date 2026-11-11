import { describe, expect, it } from 'vitest';
import {
  SettingsEdits,
  buildRows,
  computeChanges,
  displayValue,
  indexKeyHint,
  parseInput,
  shadowedByTransient,
  toPayload,
  validateKey,
  type Edit,
} from './settingsedit.svelte';

const explicit = {
  'index.number_of_replicas': '1',
  'index.refresh_interval': '5s',
  'index.routing.allocation.include._name': ['a', 'b'],
};

describe('parseInput', () => {
  it('keeps plain text as a string and trims it', () => {
    expect(parseInput('  30s ')).toEqual({ ok: true, value: '30s' });
    expect(parseInput('false')).toEqual({ ok: true, value: 'false' });
  });
  it('parses JSON arrays and rejects bad ones', () => {
    expect(parseInput('["a", "b"]')).toEqual({ ok: true, value: ['a', 'b'] });
    expect(parseInput('[1, true]')).toEqual({ ok: true, value: [1, true] });
    expect(parseInput('[null]').ok).toBe(false);
    expect(parseInput('[{"a":1}]').ok).toBe(false);
    expect(parseInput('[]').ok).toBe(false);
    expect(parseInput('[a').ok).toBe(false);
  });
  it('accepts a comma list when the setting is an array', () => {
    expect(parseInput('x, y', ['a'])).toEqual({ ok: true, value: ['x', 'y'] });
    expect(parseInput('x, y')).toEqual({ ok: true, value: 'x, y' });
  });
  it('refuses an empty value', () => {
    const r = parseInput('   ');
    expect(r.ok).toBe(false);
  });
});

describe('displayValue', () => {
  it('shows scalars as they are and arrays as JSON', () => {
    expect(displayValue('1')).toBe('1');
    expect(displayValue(5)).toBe('5');
    expect(displayValue(false)).toBe('false');
    expect(displayValue(['a', 'b'])).toBe('["a","b"]');
    expect(displayValue(null)).toBe('');
  });
});

describe('computeChanges', () => {
  it('classifies modify, add and reset and sorts by key', () => {
    const edits: Record<string, Edit> = {
      'index.refresh_interval': { kind: 'set', text: '30s' },
      'index.blocks.write': { kind: 'set', text: 'true' },
      'index.number_of_replicas': { kind: 'reset' },
    };
    const { changes, errors } = computeChanges(explicit, edits);
    expect(errors).toEqual({});
    expect(changes).toEqual([
      { key: 'index.blocks.write', kind: 'add', old: null, new: 'true', value: 'true' },
      { key: 'index.number_of_replicas', kind: 'reset', old: '1', new: null, value: null },
      { key: 'index.refresh_interval', kind: 'modify', old: '5s', new: '30s', value: '30s' },
    ]);
  });

  it('drops no-ops: same value, reset of an unset key', () => {
    const { changes } = computeChanges(explicit, {
      'index.refresh_interval': { kind: 'set', text: ' 5s ' },
      'index.codec': { kind: 'reset' },
      'index.routing.allocation.include._name': { kind: 'set', text: '["a","b"]' },
    });
    expect(changes).toEqual([]);
  });

  it('reports unparsable values per key and keeps the others', () => {
    const { changes, errors } = computeChanges(explicit, {
      'index.refresh_interval': { kind: 'set', text: '' },
      'index.blocks.read': { kind: 'set', text: 'true' },
    });
    expect(Object.keys(errors)).toEqual(['index.refresh_interval']);
    expect(changes.map((c) => c.key)).toEqual(['index.blocks.read']);
  });

  it('builds the PUT payload with null for resets and arrays kept', () => {
    const { changes } = computeChanges(explicit, {
      'index.number_of_replicas': { kind: 'reset' },
      'index.routing.allocation.include._name': { kind: 'set', text: '["c"]' },
      'index.priority': { kind: 'set', text: '10' },
    });
    expect(toPayload(changes)).toEqual({
      'index.number_of_replicas': null,
      'index.priority': '10',
      'index.routing.allocation.include._name': ['c'],
    });
  });
});

describe('validateKey and hints', () => {
  it('uses the server rules', () => {
    expect(validateKey('')).not.toBeNull();
    expect(validateKey('a b')).not.toBeNull();
    expect(validateKey('x'.repeat(257))).not.toBeNull();
    expect(validateKey('index.refresh_interval')).toBeNull();
  });
  it('flags final and static index settings, with or without the index. prefix', () => {
    expect(indexKeyHint('index.number_of_shards')?.level).toBe('final');
    expect(indexKeyHint('uuid')?.level).toBe('final');
    expect(indexKeyHint('index.codec')?.level).toBe('static');
    expect(indexKeyHint('index.sort.field')?.level).toBe('static');
    expect(indexKeyHint('index.refresh_interval')).toBeNull();
  });
  it('finds persistent changes shadowed by a transient value', () => {
    const { changes } = computeChanges({}, { a: { kind: 'set', text: '1' }, b: { kind: 'set', text: '2' } });
    expect(shadowedByTransient(changes, { b: 'x' })).toEqual(['b']);
  });
});

describe('buildRows', () => {
  const defaults = { 'index.hidden': 'false', 'index.refresh_interval': '1s' };
  it('merges defaults under explicit values and sorts', () => {
    const rows = buildRows(explicit, defaults, {}, '');
    expect(rows.map((r) => r.key)).toEqual([
      'index.hidden',
      'index.number_of_replicas',
      'index.refresh_interval',
      'index.routing.allocation.include._name',
    ]);
    expect(rows.find((r) => r.key === 'index.refresh_interval')).toEqual({ key: 'index.refresh_interval', value: '5s', source: 'set' });
    expect(rows[0]?.source).toBe('default');
  });
  it('shows keys added by staged edits and filters by key or value', () => {
    const rows = buildRows(explicit, null, { 'index.new_one': { kind: 'set', text: 'x' } }, '');
    expect(rows.some((r) => r.key === 'index.new_one')).toBe(true);
    expect(buildRows(explicit, null, {}, 'REFRESH').map((r) => r.key)).toEqual(['index.refresh_interval']);
    expect(buildRows(explicit, null, {}, '5s').map((r) => r.key)).toEqual(['index.refresh_interval']);
  });
  it('handles a large defaults map', () => {
    const big = Object.fromEntries(Array.from({ length: 1000 }, (_, i) => [`k.${String(i).padStart(4, '0')}`, String(i)]));
    expect(buildRows({}, big, {}, '').length).toBe(1000);
    expect(buildRows({}, big, {}, 'k.099').length).toBe(10);
  });
});

describe('SettingsEdits', () => {
  it('stages, replaces, discards and clears', () => {
    const e = new SettingsEdits();
    e.setText('a', '1');
    e.reset('b');
    expect(e.keys.sort()).toEqual(['a', 'b']);
    e.setText('a', '2');
    expect(e.edits['a']).toEqual({ kind: 'set', text: '2' });
    e.discard('a');
    expect(e.has('a')).toBe(false);
    e.clear();
    expect(e.keys).toEqual([]);
  });
});

describe('the ILM policy setting', () => {
  const KEY = 'index.lifecycle.name';

  it('is added, changed, or removed through the same review as any setting', () => {
    expect(computeChanges({}, { [KEY]: { kind: 'set', text: 'p30' } }).changes).toEqual([
      { key: KEY, kind: 'add', old: null, new: 'p30', value: 'p30' },
    ]);
    expect(computeChanges({ [KEY]: 'p30' }, { [KEY]: { kind: 'set', text: 'p90' } }).changes).toEqual([
      { key: KEY, kind: 'modify', old: 'p30', new: 'p90', value: 'p90' },
    ]);
    const removal = computeChanges({ [KEY]: 'p30' }, { [KEY]: { kind: 'reset' } }).changes;
    expect(removal).toEqual([{ key: KEY, kind: 'reset', old: 'p30', new: null, value: null }]);
    expect(toPayload(removal)).toEqual({ [KEY]: null });
  });

  it('is no change when the same policy is chosen or there is none to remove', () => {
    expect(computeChanges({ [KEY]: 'p30' }, { [KEY]: { kind: 'set', text: 'p30' } }).changes).toEqual([]);
    expect(computeChanges({}, { [KEY]: { kind: 'reset' } }).changes).toEqual([]);
  });

  it('is not locked read-only', () => {
    expect(indexKeyHint(KEY)).toBeNull();
  });
});
