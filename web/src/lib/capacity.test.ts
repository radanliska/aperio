import { describe, expect, it } from 'vitest';
import {
  buildIlmRequest,
  buildMoveRequest,
  buildSwitchRequest,
  deltaClass,
  emptyIlmForm,
  emptyMoveForm,
  emptySwitchForm,
  formatDelta,
  formatEta,
  formatPct,
  formatPctChange,
  minAgeDays,
  phasesToForm,
  recallState,
} from './capacity';

const ok = (f = emptyMoveForm()) => {
  const r = buildMoveRequest({ ...f, toTier: f.toTier || 'cold' });
  if (!r.ok) throw new Error(r.problem);
  return r.request;
};

describe('buildMoveRequest', () => {
  it('requires a target tier', () => {
    const r = buildMoveRequest(emptyMoveForm());
    expect(r.ok).toBe(false);
  });
  it('sends only what is filled in', () => {
    const req = ok();
    expect(req).toMatchObject({ to_tier: 'cold', names: null, from_tier: null, min_size_bytes: null, include_hidden: null, params: null });
  });
  it('trims a name filter and keeps its kind', () => {
    const f = emptyMoveForm();
    f.names = { kind: 'regex', value: ' logs-.* ' };
    expect(ok(f).names).toEqual({ kind: 'regex', value: 'logs-.*' });
  });
  it('blocks an empty glob or regex', () => {
    for (const kind of ['glob', 'regex'] as const) {
      const f = { ...emptyMoveForm(), toTier: 'warm' };
      f.dataStream = { kind, value: '  ' };
      const r = buildMoveRequest(f);
      expect(r.ok).toBe(false);
    }
  });
  it('treats an empty exact or prefix as no filter', () => {
    const f = emptyMoveForm();
    f.ilmPolicy = { kind: 'prefix', value: '' };
    expect(ok(f).ilm_policy).toBeNull();
  });
  it('checks numbers and the age range', () => {
    const f = { ...emptyMoveForm(), toTier: 'warm' };
    expect(buildMoveRequest({ ...f, minAge: 'x' }).ok).toBe(false);
    expect(buildMoveRequest({ ...f, maxAge: '-1' }).ok).toBe(false);
    expect(buildMoveRequest({ ...f, minAge: '10', maxAge: '5' }).ok).toBe(false);
    expect(buildMoveRequest({ ...f, minSize: 'Infinity' }).ok).toBe(false);
    expect(buildMoveRequest({ ...f, concurrent: '1.5' }).ok).toBe(false);
    expect(buildMoveRequest({ ...f, recoveryMBps: '0' }).ok).toBe(false);
    expect(buildMoveRequest({ ...f, fromTier: 'warm' }).ok).toBe(false);
    const r = ok({ ...f, minAge: '5', maxAge: '5.5' });
    expect([r.min_age_days, r.max_age_days]).toEqual([5, 5.5]);
  });
  it('converts size and speed to bytes', () => {
    const f = { ...emptyMoveForm(), minSize: '2', minSizeUnit: 'gb', recoveryMBps: '50', concurrent: '4' };
    const r = ok(f);
    expect(r.min_size_bytes).toBe(2 * 1024 ** 3);
    expect(r.params).toEqual({ recovery_bytes_per_sec: 50 * 1024 ** 2, concurrent_per_node: 4, forcemerge_factor: null });
  });
  it('validates the force merge factor; 1 means none', () => {
    const f = { ...emptyMoveForm(), toTier: 'warm' };
    expect(buildMoveRequest({ ...f, forcemerge: '0.05' }).ok).toBe(false);
    expect(buildMoveRequest({ ...f, forcemerge: '1.2' }).ok).toBe(false);
    expect(ok({ ...f, forcemerge: '1' }).params).toBeNull();
    expect(ok({ ...f, forcemerge: '0.6' }).params?.forcemerge_factor).toBe(0.6);
  });
  it('sets the hidden flag only when checked', () => {
    expect(ok({ ...emptyMoveForm(), hidden: true }).include_hidden).toBe(true);
  });
});

describe('buildIlmRequest', () => {
  it('needs a policy name', () => {
    expect(buildIlmRequest(emptyIlmForm()).ok).toBe(false);
  });
  it('builds phase edits: days, remove, untouched', () => {
    const f = emptyIlmForm();
    f.policy.value = 'logs';
    f.warm.days = '7.5';
    f.cold.remove = true;
    f.forcemerge = '0.5';
    const r = buildIlmRequest(f);
    if (!r.ok) throw new Error(r.problem);
    expect(r.request.warm).toEqual({ min_age_days: 7.5, remove: null });
    expect(r.request.cold).toEqual({ min_age_days: null, remove: true });
    expect(r.request.frozen).toBeNull();
    expect(r.request.delete).toBeNull();
    expect(r.request.forcemerge_factor).toBe(0.5);
  });
  it('rejects bad days', () => {
    const f = emptyIlmForm();
    f.policy.value = 'logs';
    f.delete.days = '-3';
    expect(buildIlmRequest(f).ok).toBe(false);
  });
});

describe('policy phases', () => {
  it('reads ES time values in days', () => {
    expect(minAgeDays('30d')).toBe(30);
    expect(minAgeDays('12h')).toBe(0.5);
    expect(minAgeDays('0ms')).toBe(0);
    expect(minAgeDays('soon')).toBeNull();
  });
  it('fills the form from the stored phases', () => {
    const f = phasesToForm([
      { name: 'hot', min_age: '0ms', actions: ['rollover'] },
      { name: 'warm', min_age: '7d', actions: [] },
      { name: 'delete', min_age: '36h', actions: ['delete'] },
    ]);
    expect([f.warm.days, f.cold.days, f.frozen.days, f.delete.days]).toEqual(['7', '', '', '1.5']);
  });
});

describe('display values', () => {
  it('formats the duration', () => {
    expect(formatEta(null)).toBe('—');
    expect(formatEta(20)).toBe('< 1 min');
    expect(formatEta(35 * 60)).toBe('~35 min');
    expect(formatEta(3 * 3600 + 20 * 60)).toBe('~3 h 20 min');
    expect(formatEta(2 * 3600)).toBe('~2 h');
    expect(formatEta(50 * 3600)).toBe('~2 d 2 h');
  });
  it('formats deltas with sign and class', () => {
    expect(formatDelta(0)).toBe('0 B');
    expect(formatDelta(1024)).toBe('+1.00 KB');
    expect(formatDelta(-2048)).toBe('−2.00 KB');
    expect(deltaClass(-1)).toBe('frees');
    expect(deltaClass(5)).toBe('needs');
    expect(deltaClass(0)).toBe('zero');
  });
  it('formats percentages', () => {
    expect(formatPct(4.26)).toBe('4.3%');
    expect(formatPct(42.4)).toBe('42%');
    expect(formatPctChange(10, 55.5)).toBe('10% → 56%');
  });
});

describe('remembered state', () => {
  it('is kept per cluster', () => {
    recallState('a').move.toTier = 'warm';
    expect(recallState('a').move.toTier).toBe('warm');
    expect(recallState('b').move.toTier).toBe('');
  });
});

describe('buildSwitchRequest', () => {
  const built = (f = emptySwitchForm()) => buildSwitchRequest(f);
  it('needs a selection', () => {
    const f = emptySwitchForm();
    f.storedPolicy = 'p';
    expect(built(f).ok).toBe(false);
  });
  it('needs a pattern for glob and regex', () => {
    const f = emptySwitchForm();
    f.storedPolicy = 'p';
    f.names = { kind: 'glob', value: ' ' };
    expect(built(f).ok).toBe(false);
  });
  it('builds a stored policy request', () => {
    const f = emptySwitchForm();
    f.names = { kind: 'prefix', value: 'logs-' };
    f.hidden = true;
    f.storedPolicy = ' hot-warm ';
    const r = built(f);
    if (!r.ok) throw new Error(r.problem);
    expect(r.request.names).toEqual({ kind: 'prefix', value: 'logs-' });
    expect(r.request.policy).toEqual({ kind: 'exact', value: 'hot-warm' });
    expect(r.request.adhoc).toBeNull();
    expect(r.request.include_hidden).toBe(true);
  });
  it('needs a stored name', () => {
    const f = emptySwitchForm();
    f.currentPolicy = { kind: 'exact', value: 'a' };
    expect(built(f).ok).toBe(false);
  });
  it('builds an ad hoc request with a base and edits', () => {
    const f = emptySwitchForm();
    f.dataStream = { kind: 'exact', value: 'logs' };
    f.mode = 'adhoc';
    f.base = 'ap';
    f.warm.days = '3';
    f.cold.remove = true;
    f.forcemerge = '0.5';
    const r = built(f);
    if (!r.ok) throw new Error(r.problem);
    expect(r.request.policy).toBeNull();
    expect(r.request.adhoc).toEqual({
      base: 'ap',
      warm: { min_age_days: 3, remove: null },
      cold: { min_age_days: null, remove: true },
      frozen: null,
      delete: null,
    });
    expect(r.request.forcemerge_factor).toBe(0.5);
  });
  it('rejects empty ad hoc, bad ages, decreasing ages, and bad force merge', () => {
    const f = emptySwitchForm();
    f.names = { kind: 'exact', value: 'a' };
    f.mode = 'adhoc';
    expect(built(f).ok).toBe(false);
    f.warm.days = '-1';
    expect(built(f).ok).toBe(false);
    f.warm.days = '10';
    f.delete.days = '5';
    expect(built(f).ok).toBe(false);
    f.delete.days = '30';
    expect(built(f).ok).toBe(true);
    f.forcemerge = '0.05';
    expect(built(f).ok).toBe(false);
  });
});
