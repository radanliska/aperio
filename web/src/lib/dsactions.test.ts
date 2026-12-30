import { describe, expect, it } from 'vitest';
import type { DataStreamRolloverResponse } from '../api-types/DataStreamRolloverResponse';
import { emptyRolloverForm, hasConditions, rolloverBody, rolloverHeadline, rolloverProblem, writeIndexOf } from './dsactions';

const answer = (o: Partial<DataStreamRolloverResponse>): DataStreamRolloverResponse => ({
  stream: 's',
  dry_run: false,
  rolled_over: true,
  acknowledged: true,
  old_index: 'a',
  new_index: 'b',
  conditions: [],
  ...o,
});

describe('rollover conditions', () => {
  it('accepts empty and valid values and refuses the rest', () => {
    const f = emptyRolloverForm();
    expect(rolloverProblem(f)).toBeNull();
    expect(hasConditions(f)).toBe(false);
    expect(rolloverProblem({ maxAge: '7d', maxDocs: '1000', maxShardSize: '50gb' })).toBeNull();
    expect(rolloverProblem({ ...f, maxAge: '7' })).toMatch(/Max age/);
    expect(rolloverProblem({ ...f, maxDocs: '0' })).toMatch(/Max documents/);
    expect(rolloverProblem({ ...f, maxDocs: '1.5' })).toMatch(/Max documents/);
    expect(rolloverProblem({ ...f, maxShardSize: '50GB' })).toMatch(/Max primary shard size/);
  });
  it('builds the body', () => {
    expect(rolloverBody(true, emptyRolloverForm())).toEqual({ dry_run: true, conditions: null });
    expect(rolloverBody(false, { maxAge: ' 7d ', maxDocs: '5', maxShardSize: '' })).toEqual({
      dry_run: false,
      conditions: { max_age: '7d', max_docs: 5, max_primary_shard_size: null },
    });
  });
});

describe('rollover result', () => {
  it('says what happened', () => {
    expect(rolloverHeadline(answer({}))).toContain('rolled over');
    expect(rolloverHeadline(answer({ rolled_over: false }))).toContain('did not roll over');
    expect(rolloverHeadline(answer({ dry_run: true, rolled_over: false }))).toContain('Dry run: s would roll over to b');
    expect(rolloverHeadline(answer({ dry_run: true, rolled_over: false, conditions: [{ condition: 'max_age: 7d', met: false }] }))).toContain('would not roll over');
  });
  it('finds the write index', () => {
    expect(writeIndexOf([{ name: 'x', write_index: false }, { name: 'y', write_index: true }])).toBe('y');
    expect(writeIndexOf([])).toBeNull();
  });
});
