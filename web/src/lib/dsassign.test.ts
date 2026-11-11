import { describe, expect, it } from 'vitest';
import type { DataStreamAssignResponse } from '../api-types/DataStreamAssignResponse';
import { MAX_ASSIGN, assignBody, candidateParams, summarizeAssign, toggled } from './dsassign';

const result = (index: string, over: Partial<DataStreamAssignResponse['results'][number]> = {}) => ({
  index,
  added: true,
  add_error: null,
  policy_applied: false,
  policy_error: null,
  ...over,
});

describe('candidateParams', () => {
  it('trims the filter, leaves an empty one out, and caps the limit', () => {
    expect(candidateParams(' logs ', 20)).toEqual({ q: 'logs', limit: 20 });
    expect(candidateParams('  ', 20)).toEqual({ q: undefined, limit: 20 });
    expect(candidateParams('', 500).limit).toBe(MAX_ASSIGN);
    expect(candidateParams('', 0).limit).toBe(1);
  });
});

describe('toggled', () => {
  it('adds, removes, and refuses to pass the cap', () => {
    expect(toggled(['a'], 'b')).toEqual(['a', 'b']);
    expect(toggled(['a', 'b'], 'a')).toEqual(['b']);
    const full = Array.from({ length: MAX_ASSIGN }, (_, i) => `i${i}`);
    expect(toggled(full, 'extra')).toBeNull();
    expect(toggled(full, 'i0')).toHaveLength(MAX_ASSIGN - 1);
  });
});

describe('assignBody', () => {
  it('copies the names and carries the option', () => {
    const names = ['a', 'b'];
    const body = assignBody(names, true);
    expect(body).toEqual({ indices: ['a', 'b'], apply_policy: true });
    expect(body.indices).not.toBe(names);
  });
});

describe('summarizeAssign', () => {
  it('reports a clean success with the policy', () => {
    const s = summarizeAssign({
      stream: 'logs-a',
      policy: 'p30',
      added: 2,
      failed: 0,
      policy_failed: 0,
      results: [result('x', { policy_applied: true }), result('y', { policy_applied: true })],
    });
    expect(s.tone).toBe('ok');
    expect(s.headline).toBe('2 indices were added to logs-a; the policy p30 was applied to 2 indices.');
    expect(s.failed).toEqual([]);
  });

  it('names the indices that failed, and those that lack the policy', () => {
    const s = summarizeAssign({
      stream: 'logs-a',
      policy: 'p30',
      added: 2,
      failed: 1,
      policy_failed: 1,
      results: [
        result('x', { policy_applied: true }),
        result('y', { policy_error: { status: 403, reason: 'no manage_ilm' } }),
        result('z', { added: false, add_error: { status: 404, reason: 'no such index [z]' } }),
      ],
    });
    expect(s.tone).toBe('partial');
    expect(s.added).toEqual(['x', 'y']);
    expect(s.failed).toEqual([{ index: 'z', status: 404, reason: 'no such index [z]' }]);
    expect(s.policyFailed).toEqual([{ index: 'y', status: 403, reason: 'no manage_ilm' }]);
    expect(s.headline).toBe('2 indices were added to logs-a; 1 index was not added; the policy p30 was applied to 1 of 2.');
  });

  it('is a failure when nothing was added', () => {
    const s = summarizeAssign({
      stream: 's',
      policy: null,
      added: 0,
      failed: 1,
      policy_failed: 0,
      results: [result('z', { added: false, add_error: { status: 403, reason: 'denied' } })],
    });
    expect(s.tone).toBe('failed');
    expect(s.headline).toBe('1 index was not added.');
  });
});
