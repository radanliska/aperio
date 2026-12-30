import { describe, expect, it } from 'vitest';
import {
  buildBody,
  deletePolicyWrite,
  describeCron,
  emptyForm,
  executeWrite,
  formFromDetail,
  formProblems,
  isDuration,
  isRiskySlmWrite,
  putPolicyWrite,
  relativeTime,
  retentionWrite,
  slmDefaultDir,
  slmParams,
  slmWriteAction,
  startWrite,
  stopWrite,
  SLM_SORT_FIELDS,
  SCHEDULE_PRESETS,
} from './slm';

describe('describeCron', () => {
  it('reads the common shapes in words', () => {
    expect(describeCron('0 30 1 * * ?')).toBe('At 01:30, every day');
    expect(describeCron('0 0 * * * ?')).toBe('Every hour, on the hour, every day');
    expect(describeCron('0 15 * * * ?')).toBe('Every hour at minute 15, every day');
    expect(describeCron('0 */15 * * * ?')).toBe('Every 15 minutes, every day');
    expect(describeCron('0 0 */6 * * ?')).toBe('Every 6 hours, on the hour, every day');
    expect(describeCron('0 0 3 ? * SUN')).toBe('At 03:00, on Sunday');
    expect(describeCron('0 0 2 ? * MON-FRI')).toBe('At 02:00, on Monday to Friday');
    expect(describeCron('0 0 2 ? * 2,4')).toBe('At 02:00, on Monday, Wednesday');
    expect(describeCron('0 0 2 1 * ?')).toBe('At 02:00, on day 1 of the month');
    expect(describeCron('0 0 2 L * ?')).toBe('At 02:00, on the last day of the month');
    expect(describeCron('0 0 1,13 * * ?')).toBe('At 01:00, 13:00, every day');
    expect(describeCron('0 0 4 1 JAN,JUL ?')).toBe('At 04:00, on day 1 of the month in January, July');
    expect(describeCron('0 0 4 * * ? 2030')).toBe('At 04:00, every day in 2030');
  });

  it('gives up on shapes it does not read and on a wrong field count', () => {
    expect(describeCron('0 0 4 1 * MON')).toBeNull();
    expect(describeCron('30 0 4 * * ?')).toBeNull();
    expect(describeCron('0 0 4 * *')).toBeNull();
    expect(describeCron('')).toBeNull();
    expect(describeCron('0 0 4 * * FUNDAY')).toBeNull();
  });

  it('describes every preset', () => {
    for (const p of SCHEDULE_PRESETS) expect(describeCron(p.cron), p.id).not.toBeNull();
  });
});

describe('relativeTime', () => {
  const now = 1_000_000_000;
  it('says ago for the past and in for the future', () => {
    expect(relativeTime(now - 30_000, now)).toBe('just now');
    expect(relativeTime(now - 5 * 60_000, now)).toBe('5m ago');
    expect(relativeTime(now - 3 * 3_600_000 - 1000, now)).toBe('3h ago');
    expect(relativeTime(now + 2 * 86_400_000 + 1000, now)).toBe('in 2d');
    expect(relativeTime(now + 10_000, now)).toBe('in under a minute');
  });
});

describe('list query', () => {
  it('sends the sort only with a column and trims the text', () => {
    expect(slmParams({ sort: '', dir: 'desc', q: '  ' }, 0, 50)).toEqual({ offset: 0, limit: 50, sort: undefined, dir: undefined, q: undefined });
    expect(slmParams({ sort: 'next_run', dir: 'asc', q: ' nightly ' }, 10, 50)).toEqual({ offset: 10, limit: 50, sort: 'next_run', dir: 'asc', q: 'nightly' });
  });
  it('starts dates and counts newest first', () => {
    expect(slmDefaultDir('last_success')).toBe('desc');
    expect(slmDefaultDir('name')).toBe('asc');
    expect(SLM_SORT_FIELDS).toContain('retention');
  });
});

describe('formProblems', () => {
  const ok = () => ({ ...emptyForm(), name: 'nightly', repository: 'repo' });
  it('accepts a minimal valid form', () => {
    expect(formProblems(ok(), 'create')).toEqual({});
  });
  it('checks the id only when creating', () => {
    expect(formProblems({ ...ok(), name: '' }, 'create').name).toBe('name_empty');
    expect(formProblems({ ...ok(), name: '_x' }, 'create').name).toBe('name_leading');
    expect(formProblems({ ...ok(), name: 'a b' }, 'create').name).toBe('name_chars');
    expect(formProblems({ ...ok(), name: '' }, 'edit').name).toBeUndefined();
  });
  it('checks schedule, snapshot name, and repository', () => {
    expect(formProblems({ ...ok(), schedule: 'daily' }, 'create').schedule).toBe('schedule_fields');
    expect(formProblems({ ...ok(), snapshotName: '' }, 'create').snapshotName).toBe('snapshot_name_empty');
    expect(formProblems({ ...ok(), snapshotName: 'Snap' }, 'create').snapshotName).toBe('snapshot_name_case');
    expect(formProblems({ ...ok(), snapshotName: 'a b' }, 'create').snapshotName).toBe('snapshot_name_chars');
    expect(formProblems({ ...ok(), snapshotName: '<Snap-{now/d}>' }, 'create').snapshotName).toBeUndefined();
    expect(formProblems({ ...ok(), repository: ' ' }, 'create').repository).toBe('repository_empty');
  });
  it('checks the retention fields', () => {
    expect(formProblems({ ...ok(), expireAfter: 'soon' }, 'create').expireAfter).toBe('expire_after');
    expect(formProblems({ ...ok(), expireAfter: '30d' }, 'create').expireAfter).toBeUndefined();
    expect(formProblems({ ...ok(), minCount: '0' }, 'create').minCount).toBe('min_count');
    expect(formProblems({ ...ok(), maxCount: 'x' }, 'create').maxCount).toBe('max_count');
    expect(formProblems({ ...ok(), minCount: '9', maxCount: '3' }, 'create').maxCount).toBe('count_order');
    expect(formProblems({ ...ok(), minCount: '3', maxCount: '3' }, 'create')).toEqual({});
  });
  it('knows a duration', () => {
    expect(['30d', '12h', '90m', '1.5h', '500ms'].every(isDuration)).toBe(true);
    expect(['0d', '30', 'd', '-1d', '30 days'].some(isDuration)).toBe(false);
  });
});

describe('buildBody', () => {
  it('builds the minimal body without config and retention', () => {
    expect(buildBody({ ...emptyForm(), name: 'n', repository: ' repo ' })).toEqual({ schedule: '0 30 1 * * ?', name: '<snap-{now/d}>', repository: 'repo' });
  });
  it('builds config and retention from the fields', () => {
    const body = buildBody({
      ...emptyForm(),
      repository: 'r',
      indices: 'logs-*, app',
      includeGlobalState: 'false',
      partial: 'true',
      expireAfter: '30d',
      minCount: '5',
      maxCount: '50',
    });
    expect(body['config']).toEqual({ indices: ['logs-*', 'app'], include_global_state: false, partial: true });
    expect(body['retention']).toEqual({ expire_after: '30d', min_count: 5, max_count: 50 });
  });
  it('keeps the config fields the form has no control for', () => {
    const original = { config: { indices: ['*'], feature_states: ['kibana'], metadata: { team: 'x' }, include_global_state: true } };
    const form = { ...formFromDetail({ name: 'n', policy: { schedule: '0 0 * * * ?', name: '<a-{now/d}>', repository: 'r', ...original } }), includeGlobalState: 'false' as const };
    const body = buildBody(form, original);
    expect(body['config']).toEqual({ indices: ['*'], include_global_state: false, feature_states: ['kibana'], metadata: { team: 'x' } });
  });
  it('drops retention when every field is cleared', () => {
    const form = formFromDetail({ name: 'n', policy: { schedule: '0 0 * * * ?', name: '<a-{now/d}>', repository: 'r', retention: { expire_after: '7d' } } });
    expect(buildBody({ ...form, expireAfter: '' })['retention']).toBeUndefined();
  });
});

describe('formFromDetail', () => {
  it('reads a stored policy, with a string or a list of indices', () => {
    const f = formFromDetail({
      name: 'nightly',
      policy: { schedule: '0 30 1 * * ?', name: '<nightly-{now/d}>', repository: 'ap-fs', config: { indices: ['a', 'b'], include_global_state: false }, retention: { expire_after: '30d', min_count: 5, max_count: 50 } },
    });
    expect(f).toMatchObject({ name: 'nightly', schedule: '0 30 1 * * ?', snapshotName: '<nightly-{now/d}>', repository: 'ap-fs', indices: 'a, b', includeGlobalState: 'false', partial: '', expireAfter: '30d', minCount: '5', maxCount: '50' });
    expect(formFromDetail({ name: 'x', policy: { config: { indices: 'logs-*' } } }).indices).toBe('logs-*');
    expect(formFromDetail({ name: 'x', policy: {} }).schedule).toBe('');
  });
});

describe('writes', () => {
  it('names the Elasticsearch call and the route of each write', () => {
    expect(putPolicyWrite('a b', { x: 1 })).toMatchObject({ method: 'PUT', esPath: '/_slm/policy/a%20b', apiPath: 'slm/policies/a%20b' });
    expect(deletePolicyWrite('n')).toMatchObject({ method: 'DELETE', esPath: '/_slm/policy/n' });
    expect(executeWrite('n')).toMatchObject({ method: 'POST', esPath: '/_slm/policy/n/_execute', apiPath: 'slm/policies/n/execute' });
    expect(startWrite().esPath).toBe('/_slm/start');
    expect(stopWrite().esPath).toBe('/_slm/stop');
    expect(retentionWrite()).toMatchObject({ esPath: '/_slm/_execute_retention', apiPath: 'slm/retention' });
  });
  it('marks the risky ones and maps each to its access action', () => {
    expect(['stop', 'delete_policy', 'retention'].every((k) => isRiskySlmWrite({ kind: k } as never))).toBe(true);
    expect(['start', 'execute', 'put_policy'].some((k) => isRiskySlmWrite({ kind: k } as never))).toBe(false);
    expect(slmWriteAction(putPolicyWrite('n', {}))).toBe('slm.policy.write');
    expect(slmWriteAction(deletePolicyWrite('n'))).toBe('slm.policy.write');
    expect(slmWriteAction(executeWrite('n'))).toBe('slm.execute');
    expect(slmWriteAction(retentionWrite())).toBe('slm.execute');
    expect(slmWriteAction(startWrite())).toBe('slm.operate');
    expect(slmWriteAction(stopWrite())).toBe('slm.operate');
  });
});
