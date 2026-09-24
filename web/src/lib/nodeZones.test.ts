import { describe, expect, it } from 'vitest';
import { resetZoneSelection, toggleZone, zoneParams, zoneValues } from './nodeZones';

describe('node zones', () => {
  it('collects distinct sorted values and ignores nodes without a zone', () => {
    const rows = [{ zone: 'dc2' }, { zone: null }, { zone: 'dc10' }, { zone: 'dc2' }, { zone: '' }];
    expect(zoneValues(rows)).toEqual(['dc2', 'dc10']);
    expect(zoneValues(rows, ['dc1'])).toEqual(['dc1', 'dc2', 'dc10']);
    expect(zoneValues([])).toEqual([]);
  });

  it('toggles a value and keeps the display order', () => {
    const all = ['dc1', 'dc2', 'dc3'];
    expect(toggleZone([], 'dc2', all)).toEqual(['dc2']);
    expect(toggleZone(['dc2'], 'dc1', all)).toEqual(['dc1', 'dc2']);
    expect(toggleZone(['dc1', 'dc2'], 'dc1', all)).toEqual(['dc2']);
  });

  it('builds the attr parameter and resets', () => {
    expect(zoneParams(undefined)).toEqual({});
    expect(zoneParams([])).toEqual({});
    expect(zoneParams(['dc1', 'dc2'])).toEqual({ attr: 'zone:dc1,zone:dc2' });
    const v = { zone: ['dc1'] };
    resetZoneSelection(v);
    expect(v.zone).toEqual([]);
  });
});
