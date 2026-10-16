import { describe, expect, it } from 'vitest';
import catalogFile from '../../../crates/ap-es/data/cluster-settings-catalog.json?raw';
import type { RelocationSetting } from '../api-types/RelocationSetting';
import { LIMIT_ENTRIES, entryOf, limitChanges, limitRows, resetState, stageLimit, targetNote } from './limits';
import { SETTING_INFO } from './relocating';
import { SettingsEdits, toPayload } from './settingsedit.svelte';
import { controlFor, validateValue, valueHint } from './settingscat';

const KEYS = [
  'cluster.routing.allocation.node_concurrent_recoveries',
  'cluster.routing.allocation.node_concurrent_incoming_recoveries',
  'cluster.routing.allocation.node_concurrent_outgoing_recoveries',
  'cluster.routing.allocation.cluster_concurrent_rebalance',
  'cluster.routing.rebalance.enable',
  'cluster.routing.allocation.enable',
  'indices.recovery.max_bytes_per_sec',
  'indices.recovery.max_concurrent_operations',
];
const R = KEYS[0]!;
const REBAL = KEYS[4]!;
const SPEED = KEYS[6]!;

const settings: RelocationSetting[] = KEYS.map((key) => ({
  key,
  value: key === SPEED ? '40mb' : key.endsWith('enable') ? 'all' : '2',
  source: 'default',
}));

describe('the entries of the limits', () => {
  it('match the catalog file of the Settings tab and cover every key of the strip', () => {
    const file = JSON.parse(catalogFile) as { entries: Array<{ key: string; type: string; values?: string[]; min?: number; max?: number; desc: string }> };
    for (const key of KEYS) {
      const fromFile = file.entries.find((e) => e.key === key);
      expect(fromFile, key).toBeDefined();
      const mine = LIMIT_ENTRIES[key]!;
      expect({ type: mine.type, values: mine.values, min: mine.min, max: mine.max, desc: mine.desc }, key).toEqual({
        type: fromFile!.type,
        values: fromFile!.values,
        min: fromFile!.min,
        max: fromFile!.max,
        desc: fromFile!.desc,
      });
      expect(SETTING_INFO[key], key).toBeDefined();
    }
    expect(Object.keys(LIMIT_ENTRIES).sort()).toEqual([...KEYS].sort());
  });

  it('give type-appropriate controls', () => {
    expect(controlFor(entryOf(R))).toBe('number');
    expect(controlFor(entryOf(REBAL))).toBe('select');
    expect(controlFor(entryOf('cluster.routing.allocation.enable'))).toBe('select');
    expect(controlFor(entryOf(SPEED))).toBe('text');
    expect(entryOf('nope')).toBeNull();
  });
});

describe('limit rows', () => {
  it('follow the server order with labels, help, entries, and effective values', () => {
    const rows = limitRows([...settings, { key: 'x.unknown', value: null, source: 'unset' }]);
    expect(rows.map((r) => r.key).slice(0, 8)).toEqual(KEYS);
    expect(rows[0]).toMatchObject({ label: 'recoveries per node', value: '2', source: 'default' });
    expect(rows[6]).toMatchObject({ value: '40mb' });
    expect(rows[8]).toMatchObject({ key: 'x.unknown', value: '', entry: null });
  });
});

describe('validation of typed values', () => {
  it('accepts whole numbers within the bounds and refuses the rest', () => {
    const v = (key: string, t: string) => validateValue(entryOf(key), t);
    expect(v(R, '4')).toBeNull();
    expect(v(R, '0')).toBeNull();
    expect(v(R, '-1')).toMatch(/minimum is 0/);
    expect(v(R, '2.5')).toMatch(/whole number/);
    expect(v(R, 'many')).toMatch(/whole number/);
    expect(v('cluster.routing.allocation.cluster_concurrent_rebalance', '-1')).toBeNull();
    expect(v('indices.recovery.max_concurrent_operations', '0')).toMatch(/minimum is 1/);
  });

  it('checks the byte rate unit and reads it back', () => {
    expect(validateValue(entryOf(SPEED), '80mb')).toBeNull();
    expect(validateValue(entryOf(SPEED), '1.5gb')).toBeNull();
    expect(validateValue(entryOf(SPEED), '-1')).toBeNull();
    expect(validateValue(entryOf(SPEED), '80')).toMatch(/unit/);
    expect(validateValue(entryOf(SPEED), '80 megabytes')).toMatch(/unit/);
    expect(valueHint(entryOf(SPEED), '80mb')).toBe('= 80.0 MB');
    expect(valueHint(entryOf(SPEED), '-1')).toBe('unlimited');
  });

  it('accepts only the listed values of the enums', () => {
    expect(validateValue(entryOf(REBAL), 'primaries')).toBeNull();
    expect(validateValue(entryOf(REBAL), 'new_primaries')).toMatch(/Use one of/);
    expect(validateValue(entryOf('cluster.routing.allocation.enable'), 'new_primaries')).toBeNull();
  });
});

describe('staged edits of the strip', () => {
  const rows = limitRows(settings);
  const row = (key: string) => rows.find((r) => r.key === key)!;

  it('drop an edit that equals the effective value and keep real ones', () => {
    const e = new SettingsEdits();
    stageLimit(e, row(R), '3');
    expect(e.keys).toEqual([R]);
    stageLimit(e, row(R), '2');
    expect(e.keys).toEqual([]);
  });

  it('become changes against the explicit values of the target, with the PUT payload', () => {
    const e = new SettingsEdits();
    stageLimit(e, row(R), '6');
    stageLimit(e, row(REBAL), 'none');
    stageLimit(e, row(SPEED), '120mb');
    const { changes, errors } = limitChanges(e, 'persistent', {}, {});
    expect(errors).toEqual({});
    expect(changes.map((c) => [c.key, c.kind, c.old, c.new])).toEqual([
      [R, 'add', null, '6'],
      [REBAL, 'add', null, 'none'],
      [SPEED, 'add', null, '120mb'],
    ]);
    expect(toPayload(changes)).toEqual({ [R]: '6', [REBAL]: 'none', [SPEED]: '120mb' });
  });

  it('modify a persistent value when the target holds it, and add to transient when it does not', () => {
    const e = new SettingsEdits();
    stageLimit(e, row(R), '6');
    expect(limitChanges(e, 'persistent', { [R]: '4' }, {}).changes[0]).toMatchObject({ kind: 'modify', old: '4', new: '6' });
    expect(limitChanges(e, 'transient', { [R]: '4' }, {}).changes[0]).toMatchObject({ kind: 'add', old: null, new: '6' });
  });

  it('report invalid text per key and leave it out of the changes', () => {
    const e = new SettingsEdits();
    stageLimit(e, row(R), '-5');
    stageLimit(e, row(SPEED), '80');
    stageLimit(e, row(REBAL), 'replicas');
    const { changes, errors } = limitChanges(e, 'persistent', {}, {});
    expect(Object.keys(errors).sort()).toEqual([R, SPEED].sort());
    expect(changes.map((c) => c.key)).toEqual([REBAL]);
  });

  it('turn a reset into a null in the target that holds the value, and into nothing elsewhere', () => {
    const e = new SettingsEdits();
    e.reset(R);
    const here = limitChanges(e, 'persistent', { [R]: '4' }, {});
    expect(here.changes).toEqual([{ key: R, kind: 'reset', old: '4', new: null, value: null }]);
    expect(toPayload(here.changes)).toEqual({ [R]: null });
    expect(limitChanges(e, 'transient', { [R]: '4' }, {}).changes).toEqual([]);
  });
});

describe('reset availability', () => {
  it('is enabled in the target that holds the key, disabled with a reason in the other, absent otherwise', () => {
    expect(resetState(R, 'persistent', { [R]: '4' }, {})).toEqual({ kind: 'enabled' });
    expect(resetState(R, 'transient', {}, { [R]: '4' })).toEqual({ kind: 'enabled' });
    const other = resetState(R, 'persistent', {}, { [R]: '4' });
    expect(other).toMatchObject({ kind: 'disabled' });
    expect(other.kind === 'disabled' && other.reason).toContain('switch the target to transient');
    expect(resetState(R, 'persistent', {}, {})).toEqual({ kind: 'none' });
  });
});

describe('target note', () => {
  it('warns about transient settings', () => {
    expect(targetNote('persistent')).toContain('survive a full cluster restart');
    expect(targetNote('transient')).toContain('no longer recommends');
  });
});
