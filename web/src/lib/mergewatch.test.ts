import { describe, expect, it } from 'vitest';
import type { RunningMergeRow } from '../api-types/RunningMergeRow';
import { EM_DASH } from './format';
import {
  BUSY_REFRESH_MS,
  IDLE_REFRESH_MS,
  OUTPUT_HINT,
  buildRunningQuery,
  endedText,
  inFlightText,
  nextRefreshMs,
  outputText,
  percentText,
  phaseLabel,
  segmentsText,
  statsProblemText,
  summaryText,
} from './mergewatch';

const MIB = 1024 * 1024;

function row(patch: Partial<RunningMergeRow> = {}): RunningMergeRow {
  return {
    index: 'logs-1',
    pattern: false,
    phase: 'preparing',
    running_ms: 34_000,
    target_segments: 1,
    segments: 328,
    segments_first: 328,
    in_flight: 2,
    input_docs: 210_103,
    input_bytes: 413 * MIB,
    output: 'not_final',
    output_bytes: null,
    output_percent: null,
    ended_ago_ms: null,
    ...patch,
  };
}

describe('segmentsText', () => {
  it('shows the first and the current count once they differ, with the target', () => {
    expect(segmentsText(row({ segments_first: 923, segments: 130 }))).toBe('923 → 130 segments (target 1 per shard)');
  });
  it('shows one count while nothing changed yet', () => {
    expect(segmentsText(row())).toBe('328 segments (target 1 per shard)');
  });
  it('says segment in the singular and leaves the target out when the request names none', () => {
    expect(segmentsText(row({ segments: 1, segments_first: 1, target_segments: null }))).toBe('1 segment');
  });
  it('shows the final count of an ended merge without the target', () => {
    expect(segmentsText(row({ phase: 'ended', segments_first: 253, segments: 1 }))).toBe('253 → 1 segment');
  });
  it('is a dash when the segments were not read', () => {
    expect(segmentsText(row({ phase: 'unknown', segments: null, segments_first: null }))).toBe(EM_DASH);
  });
});

describe('inFlightText', () => {
  it('names the merges and the input they read', () => {
    expect(inFlightText(row())).toBe('2 merges, 210,103 docs, 413 MB read');
  });
  it('says none, and is a dash when nothing was read', () => {
    expect(inFlightText(row({ in_flight: 0, input_docs: 0, input_bytes: 0, phase: 'waiting' }))).toBe('none');
    expect(inFlightText(row({ phase: 'unknown' }))).toBe(EM_DASH);
  });
  it('says merge in the singular', () => {
    expect(inFlightText(row({ in_flight: 1 }))).toMatch(/^1 merge,/);
  });
});

describe('outputText', () => {
  const final = { phase: 'final', in_flight: 1, input_bytes: 2189 * MIB } as const;
  it('is a dash outside the final merge', () => {
    expect(outputText(row())).toBe(EM_DASH);
  });
  it('says nothing was reported yet instead of 0 %', () => {
    expect(outputText(row({ ...final, output: 'pending' }))).toBe('No output reported yet');
  });
  it('says watching started after the merge began and never gives a percent then', () => {
    const text = outputText(row({ ...final, output: 'unknown_baseline' }));
    expect(text).toBe('Watching started after the merge began');
    expect(text).not.toContain('%');
  });
  it('gives the written share with the bytes', () => {
    expect(outputText(row({ ...final, output: 'known', output_bytes: 1924 * MIB, output_percent: 87.9 }))).toBe('87 % written (1.88 GB of 2.14 GB read)');
  });
  it('treats a known output without numbers as not reported', () => {
    expect(outputText(row({ ...final, output: 'known' }))).toBe('No output reported yet');
  });
});

describe('percentText', () => {
  it('rounds down and never shows 100', () => {
    expect(percentText(87.99)).toBe('87 %');
    expect(percentText(99)).toBe('99 %');
    expect(percentText(100)).toBe('99 %');
    expect(percentText(250)).toBe('99 %');
    expect(percentText(0.4)).toBe('<1 %');
  });
});

describe('phases and notes', () => {
  it('has words for every phase', () => {
    expect(phaseLabel(row({ phase: 'preparing' }))).toBe('Preparing (merging segments)');
    expect(phaseLabel(row({ phase: 'final' }))).toBe('Final merge');
    expect(phaseLabel(row({ phase: 'waiting' }))).toBe('Waiting (no merge in flight)');
    expect(phaseLabel(row({ phase: 'ended' }))).toBe('Not running any more');
    expect(phaseLabel(row({ phase: 'unknown' }))).toBe('Not read');
    expect(phaseLabel(row({ phase: 'unknown', pattern: true }))).toBe('Several indices (a pattern)');
  });
  it('words the age of an ended merge', () => {
    expect(endedText(row({ ended_ago_ms: 12_000 }), (ms) => `${ms / 1000} s`)).toBe('ended 12 s ago');
    expect(endedText(row(), () => 'x')).toBe('');
  });
  it('explains a stats problem', () => {
    expect(statsProblemText('forbidden')).toContain('refused');
    expect(statsProblemText('failed')).toContain('could not be read');
  });
  it('summarizes the counts of the whole answer', () => {
    expect(summaryText(0, 0)).toBe('No force merge is running.');
    expect(summaryText(1, 0)).toBe('1 index is being force merged.');
    expect(summaryText(3, 1)).toBe('2 indices are being force merged, 1 ended while you watched.');
    expect(summaryText(1, 1)).toBe('1 ended while you watched.');
  });
});

describe('the output hint', () => {
  it('states the properties the owner asked to disclose', () => {
    expect(OUTPUT_HINT).toContain('below 100 %');
    expect(OUTPUT_HINT).toContain('not linear in time');
    expect(OUTPUT_HINT).toContain('88 %');
    expect(OUTPUT_HINT).toContain('Writes into the same index');
    expect(OUTPUT_HINT).toContain('started after the final merge began');
  });
});

describe('refresh pace and query', () => {
  it('refreshes faster while a merge runs', () => {
    expect(nextRefreshMs(undefined)).toBe(IDLE_REFRESH_MS);
    expect(nextRefreshMs([])).toBe(IDLE_REFRESH_MS);
    expect(nextRefreshMs([row({ phase: 'ended' })])).toBe(IDLE_REFRESH_MS);
    expect(nextRefreshMs([row({ phase: 'ended' }), row()])).toBe(BUSY_REFRESH_MS);
  });
  it('sends the sort only when one is chosen, and only non-zero paging', () => {
    expect(buildRunningQuery({ sort: '', dir: 'asc' })).toEqual({});
    expect(buildRunningQuery({ sort: 'segments', dir: 'desc', offset: 50, limit: 50 })).toEqual({ sort: 'segments', dir: 'desc', offset: 50, limit: 50 });
    expect(buildRunningQuery({ sort: 'index', dir: 'asc', offset: 0, limit: 50 })).toEqual({ sort: 'index', dir: 'asc', limit: 50 });
  });
});
