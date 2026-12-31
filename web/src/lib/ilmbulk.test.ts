import { describe, expect, it } from 'vitest';
import type { CapacityIlmTier } from '../api-types/CapacityIlmTier';
import type { IlmBulkPreview } from '../api-types/IlmBulkPreview';
import { applyRequest, bulkChange, impactOf, impactSentences, previewHeadline, previewRequest, signedBytes, sortSample, sortSources, sortTiers, targetLabel, visibleTiers, widePhrase } from './ilmbulk';

const tier = (t: string, ib: number, ia: number, bb: number, ba: number): CapacityIlmTier => ({
  tier: t, indices_before: ib, indices_after: ia, bytes_before: bb, bytes_after: ba, delta: ba - bb,
  days_before: null, days_after: null, steady_before: null, steady_after: null,
});

const preview = (o: Partial<IlmBulkPreview> = {}): IlmBulkPreview => ({
  taken_at: 0, mode: 'set', new_policy: 'p2', matched: 10, to_change: 8, to_change_bytes: 8000, skipped: [], by_policy: [], tiers: [], stays: [],
  new_policy_phases: [], sample: [], warnings: [], streams: [], streams_total: 0, wide: false, wide_threshold: 100, max_indices: 5000, ...o,
});

describe('requests', () => {
  it('builds the change and the bodies', () => {
    expect(bulkChange('set', ' p1 ')).toEqual({ mode: 'set', policy: 'p1' });
    expect(bulkChange('remove', 'ignored')).toEqual({ mode: 'remove' });
    const t = { policy: 'a' };
    expect(previewRequest(t, 'set', 'b')).toEqual({ target: t, change: { mode: 'set', policy: 'b' }, expected_count: null, confirm_wide: false });
    const p = preview({ to_change: 8, wide: true });
    expect(applyRequest(t, 'set', 'b', p, false)).toMatchObject({ expected_count: 8, confirm_wide: false });
    expect(applyRequest(t, 'set', 'b', p, true)).toMatchObject({ expected_count: 8, confirm_wide: true });
    expect(applyRequest(t, 'set', 'b', preview(), true).confirm_wide).toBe(false);
    expect(widePhrase(p)).toBe('8');
  });
});

describe('the impact', () => {
  it('reads data deleted sooner and kept longer from the delete row', () => {
    const lost = [tier('hot', 5, 3, 500, 300), tier('delete', 0, 2, 0, 200)];
    expect(impactOf(lost)).toEqual({ lostBytes: 200, lostIndices: 2, keptBytes: 0, keptIndices: 0 });
    expect(impactSentences(lost)[0]).toContain('2 indices');
    expect(impactSentences(lost)[0]).toContain('would be deleted');
    const kept = [tier('delete', 3, 1, 300, 100)];
    expect(impactOf(kept)).toEqual({ lostBytes: 0, lostIndices: 0, keptBytes: 200, keptIndices: 2 });
    expect(impactSentences(kept)[0]).toContain('would be kept');
    expect(impactSentences([tier('hot', 1, 1, 1, 1)])[0]).toContain('no index would be deleted sooner');
    expect(impactOf([])).toEqual({ lostBytes: 0, lostIndices: 0, keptBytes: 0, keptIndices: 0 });
  });
  it('shows only tiers with data, in tier order', () => {
    const rows = [tier('delete', 0, 1, 0, 1), tier('cold', 0, 0, 0, 0), tier('warm', 1, 0, 1, 0), tier('hot', 1, 1, 1, 1)];
    expect(visibleTiers(rows).map((t) => t.tier)).toEqual(['hot', 'warm', 'delete']);
  });
  it('formats signed bytes', () => {
    expect(signedBytes(0)).toBe('0 B');
    expect(signedBytes(2048)).toMatch(/^\+2/);
    expect(signedBytes(-2048)).toMatch(/^-2/);
  });
});

describe('sorting the small tables', () => {
  it('sorts the sample by every key, empty values last', () => {
    const rows = [
      { index: 'b', policy: null, phase: 'hot', size_bytes: 5, data_stream: 's2' },
      { index: 'a', policy: 'p', phase: null, size_bytes: null, data_stream: null },
      { index: 'c', policy: 'q', phase: 'warm', size_bytes: 9, data_stream: 's1' },
    ];
    expect(sortSample(rows, 'index', 'asc').map((r) => r.index)).toEqual(['a', 'b', 'c']);
    expect(sortSample(rows, 'size', 'asc').map((r) => r.index)).toEqual(['b', 'c', 'a']);
    expect(sortSample(rows, 'policy', 'asc').map((r) => r.index)).toEqual(['a', 'c', 'b']);
    expect(sortSample(rows, 'stream', 'asc').map((r) => r.index)).toEqual(['c', 'b', 'a']);
    expect(sortSample(rows, '', 'asc').map((r) => r.index)).toEqual(['b', 'a', 'c']);
  });
  it('sorts the sources and the tiers', () => {
    const src = [{ policy: 'x', indices: 2, bytes: 10 }, { policy: 'a', indices: 5, bytes: 1 }];
    expect(sortSources(src, 'policy', 'asc')[0]!.policy).toBe('a');
    expect(sortSources(src, 'bytes', 'desc')[0]!.policy).toBe('x');
    const tiers = [tier('cold', 1, 1, 5, 5), tier('hot', 1, 1, 9, 9)];
    expect(sortTiers(tiers, 'tier', 'asc')[0]!.tier).toBe('hot');
    expect(sortTiers(tiers, 'before', 'asc')[0]!.tier).toBe('cold');
  });
});

describe('texts', () => {
  it('words the headline and the target', () => {
    expect(previewHeadline(preview())).toContain('would switch to p2');
    expect(previewHeadline(preview({ mode: 'remove', new_policy: null, to_change: 1 }))).toContain('would lose their policy');
    expect(targetLabel({ names: ['a', 'b'] })).toBe('2 selected indices');
    expect(targetLabel({ data_stream: 's' })).toContain('backing indices of s');
    expect(targetLabel({ policy: 'p' })).toContain('policy p');
    expect(targetLabel({ filter: {} as never }, 1)).toBe('the 1 matching index');
  });
});
