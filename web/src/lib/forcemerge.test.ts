import { describe, expect, it } from 'vitest';
import type { ForceMergeIlmFinding } from '../api-types/ForceMergeIlmFinding';
import type { ForceMergeRow } from '../api-types/ForceMergeRow';
import type { ForceMergeThresholds } from '../api-types/ForceMergeThresholds';
import { EM_DASH } from './format';
import {
  MAX_PAGE_SIZE,
  PAGE_SIZE,
  buildQuery,
  daysText,
  deletedText,
  filterLabel,
  ilmFindingText,
  ilmSnippet,
  ilmSnippetHelp,
  isSelectable,
  noteText,
  pageOffsets,
  rangeText,
  reasonText,
  reasonTexts,
  recommendedNames,
  reclaimText,
  segmentsText,
  severityLabel,
  thresholdLines,
  transientText,
  verdictLabel,
  verdictSymbol,
  warmMinAge,
  warmPhaseSnippet,
} from './forcemerge';

const T: ForceMergeThresholds = {
  min_segments_per_shard: 10,
  min_deleted_percent: 20,
  min_age_days: 7,
  min_remaining_lifetime_days: 14,
  min_shard_gb: 1,
  max_candidates: 500,
};

const row = (o: Partial<ForceMergeRow> = {}): ForceMergeRow => ({
  index: 'logs-1',
  verdict: 'recommended',
  reasons: [],
  primaries: 1,
  replicas: 1,
  docs: 100,
  size_bytes: 1000,
  pri_size_bytes: 500,
  shard_bytes: 500,
  segments_avg: 12.4,
  segments_max: 30,
  segments_target: 1,
  deleted_docs: 1200,
  deleted_percent: 12.5,
  reclaim_bytes: 0,
  transient_bytes: null,
  node_free_bytes: null,
  node: null,
  age_days: null,
  remaining_days: null,
  policy: null,
  phase: null,
  ...o,
});

const finding = (o: Partial<ForceMergeIlmFinding> = {}): ForceMergeIlmFinding => ({
  policy: 'logs',
  code: 'forcemerge_in_hot',
  severity: 'warning',
  phase: 'hot',
  phase_min_age: '0ms',
  warm_min_age: null,
  has_warm_phase: false,
  days_to_delete: null,
  in_use_indices: 1,
  in_use_data_streams: 0,
  indices_counted: null,
  segments_avg: null,
  sampled: null,
  ...o,
});

describe('verdicts', () => {
  it('words and marks every verdict', () => {
    expect(verdictLabel('recommended')).toBe('Recommended');
    expect(verdictLabel('do_not_write_index')).toBe('Do not (write index)');
    expect(filterLabel('all')).toBe('All');
    expect(filterLabel('not_useful')).toBe('Not useful');
    expect(verdictSymbol('recommended')).not.toBe(verdictSymbol('do_not_write_index'));
    expect(verdictSymbol('skipped')).toBe('…');
  });

  it('allows a merge only for recommended and optional', () => {
    expect(isSelectable({ verdict: 'recommended' })).toBe(true);
    expect(isSelectable({ verdict: 'optional' })).toBe(true);
    for (const v of ['not_useful', 'do_not_write_index', 'skipped'] as const) expect(isSelectable({ verdict: v })).toBe(false);
  });

  it('collects the names of recommended rows only', () => {
    const rows = [row({ index: 'a' }), row({ index: 'b', verdict: 'optional' }), row({ index: 'c' })];
    expect(recommendedNames(rows)).toEqual(['a', 'c']);
  });
});

describe('query and paging', () => {
  it('leaves defaults out and clamps the limit', () => {
    expect(buildQuery({ verdict: 'all', q: '', offset: 0 })).toEqual({ limit: PAGE_SIZE });
    expect(buildQuery({ verdict: 'optional', q: '  logs  ', offset: 100.7, limit: 20 })).toEqual({ limit: 20, offset: 100, verdict: 'optional', q: 'logs' });
    expect(buildQuery({ verdict: 'all', q: '', offset: 0, limit: 9999 }).limit).toBe(MAX_PAGE_SIZE);
    expect(buildQuery({ verdict: 'all', q: '', offset: 0, limit: 0 }).limit).toBe(1);
  });

  it('writes the range of a page', () => {
    expect(rangeText(50, 50, 1234)).toBe('51–100 of 1,234');
    expect(rangeText(0, 0, 0)).toBe('0');
  });

  it('gives the previous and next offsets, null at the ends', () => {
    expect(pageOffsets(0, 50, 120, 50)).toEqual({ prev: null, next: 50 });
    expect(pageOffsets(50, 50, 120, 50)).toEqual({ prev: 0, next: 100 });
    expect(pageOffsets(100, 20, 120, 50)).toEqual({ prev: 50, next: null });
    expect(pageOffsets(20, 50, 200, 50).prev).toBe(0);
  });
});

describe('number texts', () => {
  it('shows segments before and after, with the maximum only when larger', () => {
    expect(segmentsText(row())).toBe('12.4 → 1 (max 30)');
    expect(segmentsText(row({ segments_avg: 5, segments_max: 5 }))).toBe('5 → 1');
    expect(segmentsText(row({ segments_avg: null }))).toBe(EM_DASH);
  });

  it('shows deleted documents', () => {
    expect(deletedText(row())).toBe('12.5 % (1,200 docs)');
    expect(deletedText(row({ deleted_percent: null }))).toBe(EM_DASH);
  });

  it('distinguishes unknown, zero, and estimated reclaim', () => {
    expect(reclaimText(null)).toBe(EM_DASH);
    expect(reclaimText(0)).toBe('0 B');
    expect(reclaimText(1024)).toMatch(/^~/);
  });

  it('shows the transient space with the node that has the least room', () => {
    expect(transientText(row())).toBe(EM_DASH);
    expect(transientText(row({ transient_bytes: 1024 }))).toMatch(/^up to /);
    expect(transientText(row({ transient_bytes: 1024 }))).not.toContain('free');
    expect(transientText(row({ transient_bytes: 1024, node_free_bytes: 4096, node: 'warm-1' }))).toMatch(/\(warm-1 has .+ free\)$/);
  });

  it('writes days, hours, overdue, and unknown', () => {
    expect(daysText(null)).toBe(EM_DASH);
    expect(daysText(Number.NaN)).toBe(EM_DASH);
    expect(daysText(-1)).toBe('overdue');
    expect(daysText(0.125)).toBe('3 h');
    expect(daysText(0.001)).toBe('1 h');
    expect(daysText(5.24)).toBe('5.2 days');
    expect(daysText(3)).toBe('3 days');
  });
});

describe('reasons and notes', () => {
  it('builds reason sentences from the row and thresholds', () => {
    expect(reasonText('many_segments', row(), T)).toBe('12.4 segments per shard on average (from 10 a merge pays off)');
    expect(reasonText('too_young', row(), T)).toContain('younger than 7 days');
    expect(reasonText('short_lifetime', row({ remaining_days: 3 }), T)).toBe('it is deleted in 3 days (less than 14 days); the I/O would be wasted');
    expect(reasonText('not_analyzed', row(), T)).toContain('more than 500 candidates');
  });

  it('shows an unknown code as it is and keeps the order of a row', () => {
    expect(reasonText('brand_new_code', row(), T)).toBe('brand_new_code');
    expect(reasonTexts(row({ reasons: ['closed', 'system'] }), T)).toEqual(['the index is closed', 'a system index']);
  });

  it('words cluster notes', () => {
    expect(noteText({ code: 'busy_merging', level: 'warning', value: 1500 })).toContain('1,500 merges running');
    expect(noteText({ code: 'capped', level: 'info', value: 500 })).toBe('Only the largest 500 candidates were analyzed for this filter.');
    expect(noteText({ code: 'other', level: 'info', value: null })).toBe('other');
  });

  it('lists the thresholds and marks a zero threshold as off', () => {
    const lines = thresholdLines(T);
    expect(lines).toHaveLength(6);
    expect(lines[0]).toBe('At least 10 segments per shard on average');
    const off = thresholdLines({ ...T, min_age_days: 0, min_shard_gb: 0 });
    expect(off).toContain('Age check is off');
    expect(off).toContain('Shard size check is off');
  });

  it('labels severities', () => {
    expect(severityLabel('warning')).toBe('Warning');
    expect(severityLabel('info')).toBe('Info');
  });
});

describe('ILM findings and snippets', () => {
  it('suggests the warm min_age from the policy, else from the age threshold (at least 1 day)', () => {
    expect(warmMinAge({ warm_min_age: '30d' }, 7)).toBe('30d');
    expect(warmMinAge({ warm_min_age: null }, 7)).toBe('7d');
    expect(warmMinAge({ warm_min_age: null }, 0)).toBe('1d');
  });

  it('builds the warm phase snippet, with the codec only when asked', () => {
    const plain = warmPhaseSnippet('7d', false);
    expect(plain).toContain('"min_age": "7d"');
    expect(plain).toContain('"max_num_segments": 1');
    expect(plain).not.toContain('index_codec');
    const codec = warmPhaseSnippet('7d', true);
    expect(codec).toContain('"max_num_segments": 1,\n');
    expect(codec).toContain('"index_codec": "best_compression"');
    expect(JSON.parse(`{${codec}}`)).toBeTruthy();
  });

  it('words both findings', () => {
    expect(ilmFindingText(finding(), 14)).toContain('Policy logs merges in the hot phase');
    const wasted = finding({ code: 'forcemerge_before_delete', phase: 'warm', phase_min_age: '7d', days_to_delete: 3 });
    expect(ilmFindingText(wasted, 14)).toBe(
      'Policy logs merges in the warm phase (from 7d), but deletes the index only 3 days later (less than 14 days). The merge is wasted I/O; remove it.',
    );
  });

  it('words the piling segments finding and says when it is sampled', () => {
    const f = finding({ code: 'segments_pile_up', phase: 'cold', indices_counted: 4, segments_avg: 7.5, sampled: false, severity: 'info' });
    expect(ilmFindingText(f, 14)).toBe(
      'Policy logs has no forcemerge action, but 4 indices in the cold phase pile up segments (7.5 segments per shard on average). Add a forcemerge action to the warm phase.',
    );
    expect(ilmFindingText({ ...f, sampled: true }, 14)).toContain('based on the sampled candidates');
    expect(ilmFindingText({ ...f, indices_counted: 1 }, 14)).toContain('1 index in');
  });

  it('suggests a warm phase forcemerge for the piling segments finding, never hot', () => {
    const f = finding({ code: 'segments_pile_up', phase: 'warm', warm_min_age: '10d', has_warm_phase: true });
    const snippet = ilmSnippet(f, 7, false);
    expect(snippet).toContain('"warm": {');
    expect(snippet).toContain('"min_age": "10d"');
    expect(snippet).toContain('"max_num_segments": 1');
    expect(snippet).not.toContain('"hot"');
    expect(ilmSnippet(f, 7, true)).toContain('"index_codec": "best_compression"');
    expect(ilmSnippetHelp(f)).toContain('Never merge in the hot phase');
    expect(ilmSnippetHelp({ ...f, has_warm_phase: false })).toContain('Add this warm phase');
  });

  it('gives the snippet and help that fit the finding', () => {
    expect(ilmSnippet(finding({ warm_min_age: '10d' }), 7, false)).toContain('"min_age": "10d"');
    const wasted = finding({ code: 'forcemerge_before_delete', policy: 'p1' });
    expect(ilmSnippet(wasted, 7, true)).toBe('GET _ilm/policy/p1');
    expect(ilmSnippetHelp(finding({ has_warm_phase: true }))).toContain('existing warm phase');
    expect(ilmSnippetHelp(finding({ has_warm_phase: false }))).toContain('Add this warm phase');
    expect(ilmSnippetHelp(wasted)).toContain('delete the forcemerge action');
  });
});
