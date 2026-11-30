import { describe, expect, it } from 'vitest';
import {
  assignWrite,
  canStart,
  canStop,
  checkPolicyText,
  cloneName,
  currentStep,
  deletePolicyWrite,
  emptyIndexQuery,
  hasIndexFilters,
  ilmHash,
  ilmPolicyIndicesHash,
  indexParams,
  isRiskyWrite,
  modeTone,
  moveBody,
  moveProblem,
  moveWrite,
  nextSort,
  orderPolicy,
  parseIlmArg,
  phaseChipLabel,
  phaseTimeline,
  policyBodyText,
  policyNameProblem,
  POLICY_DESC_FIRST,
  POLICY_SORT_FIELDS,
  policyParams,
  putPolicyWrite,
  removeWrite,
  retryWrite,
  sendBody,
  starterText,
  startWrite,
  stopWrite,
} from './ilm';

describe('route argument', () => {
  it('reads the tab and the focused index', () => {
    expect(parseIlmArg(undefined)).toEqual({ tab: 'policies', index: undefined });
    expect(parseIlmArg('policies')).toEqual({ tab: 'policies', index: undefined });
    expect(parseIlmArg('indices')).toEqual({ tab: 'indices', index: undefined });
    expect(parseIlmArg('indices:logs-000001')).toEqual({ tab: 'indices', index: 'logs-000001' });
    expect(parseIlmArg('indices:')).toEqual({ tab: 'indices', index: undefined });
    expect(parseIlmArg('nonsense')).toEqual({ tab: 'policies', index: undefined });
  });
  it('builds the links', () => {
    expect(ilmHash('c1', 'policies')).toBe('#/c/c1/ilm');
    expect(ilmHash('c1', 'indices')).toBe('#/c/c1/ilm/indices');
    expect(ilmHash('c1', 'indices', 'a.b')).toBe('#/c/c1/ilm/indices%3Aa.b');
    expect(parseIlmArg(decodeURIComponent('indices%3Aa.b'))).toEqual({ tab: 'indices', index: 'a.b' });
  });
});

describe('list queries', () => {
  it('leaves defaults out of the policy parameters', () => {
    expect(policyParams({ sort: '', dir: 'asc', q: '  ' }, 0, 200)).toEqual({
      offset: 0,
      limit: 200,
      sort: undefined,
      dir: undefined,
      q: undefined,
    });
    expect(policyParams({ sort: 'indices', dir: 'desc', q: ' ap-* ' }, 200, 200)).toMatchObject({ sort: 'indices', dir: 'desc', q: 'ap-*', offset: 200 });
  });
  it('turns the index filter state into parameters', () => {
    const q = emptyIndexQuery();
    expect(hasIndexFilters(q)).toBe(false);
    expect(indexParams(q, 0, 100)).toMatchObject({ only_errors: undefined, only_managed: undefined, phase: undefined, policy: undefined });
    q.onlyErrors = true;
    q.includeUnmanaged = true;
    q.phase = 'warm';
    q.policy = ' p1 ';
    q.q = 'logs';
    q.sort = 'age';
    q.dir = 'desc';
    expect(hasIndexFilters(q)).toBe(true);
    expect(indexParams(q, 5, 10)).toEqual({
      offset: 5,
      limit: 10,
      sort: 'age',
      dir: 'desc',
      q: 'logs',
      policy: 'p1',
      phase: 'warm',
      only_errors: true,
      only_managed: false,
    });
  });
  it('flips or starts the sort', () => {
    expect(nextSort({ sort: '', dir: 'asc' }, 'age')).toEqual({ sort: 'age', dir: 'asc' });
    expect(nextSort({ sort: 'age', dir: 'asc' }, 'age')).toEqual({ sort: 'age', dir: 'desc' });
    expect(nextSort({ sort: 'age', dir: 'desc' }, 'phase')).toEqual({ sort: 'phase', dir: 'asc' });
  });
});

describe('phases', () => {
  it('labels the chips', () => {
    expect(phaseChipLabel({ name: 'hot', min_age: '0ms', actions: [] })).toBe('hot');
    expect(phaseChipLabel({ name: 'warm', min_age: '7d', actions: [] })).toBe('warm 7d');
  });
  it('orders the phases of a policy', () => {
    const p = orderPolicy({ phases: { delete: {}, hot: {}, warm: {} }, _meta: { a: 1 } }) as { phases: object; _meta: object };
    expect(Object.keys(p.phases)).toEqual(['hot', 'warm', 'delete']);
    expect(p._meta).toEqual({ a: 1 });
    expect(orderPolicy(null)).toBeNull();
    expect(Object.keys(JSON.parse(policyBodyText({ phases: { cold: {}, hot: {} } })).policy.phases)).toEqual(['hot', 'cold']);
  });
  it('builds the timeline with min_age and the settings of every action', () => {
    const t = phaseTimeline({
      policy: {
        phases: {
          delete: { min_age: '30d', actions: { delete: {} } },
          hot: { actions: { rollover: { max_age: '7d', max_primary_shard_size: '50gb' }, set_priority: { priority: 100 } } },
        },
      },
    });
    expect(t.map((p) => [p.name, p.minAge])).toEqual([
      ['hot', '0ms'],
      ['delete', '30d'],
    ]);
    expect(t[0]?.actions[0]).toEqual({ name: 'rollover', detail: 'max_age 7d, max_primary_shard_size 50gb' });
    expect(t[1]?.actions[0]).toEqual({ name: 'delete', detail: '' });
    // The bare policy object works too, and garbage gives nothing.
    expect(phaseTimeline({ phases: { warm: { min_age: '1d' } } })[0]).toEqual({ name: 'warm', minAge: '1d', actions: [] });
    expect(phaseTimeline(null)).toEqual([]);
    expect(phaseTimeline({ phases: [] })).toEqual([]);
  });
});

describe('policy checks', () => {
  it('names the first problem of a body', () => {
    expect(checkPolicyText('{').problem).toBe('syntax');
    expect(checkPolicyText('[]').problem).toBe('not_object');
    expect(checkPolicyText('{"phases": {}}')).toMatchObject({ problem: 'extra_field', field: 'phases' });
    expect(checkPolicyText('{}').problem).toBe('no_policy');
    expect(checkPolicyText('{"policy": {}}').problem).toBe('no_phases');
    expect(checkPolicyText('{"policy": {"phases": []}}').problem).toBe('no_phases');
    const ok = checkPolicyText('{"policy": {"phases": {}}}');
    expect(ok.problem).toBeNull();
    expect(ok.policy).toEqual({ phases: {} });
  });
  it('checks names like the server', () => {
    for (const ok of ['logs', 'ap-ilm-test', '.fleet-x', 'A_b.1']) expect(policyNameProblem(ok), ok).toBeNull();
    expect(policyNameProblem('')).toBe('empty');
    expect(policyNameProblem('a'.repeat(256))).toBe('too_long');
    expect(policyNameProblem('_x')).toBe('leading');
    expect(policyNameProblem('..')).toBe('leading');
    for (const bad of ['a b', 'a/b', 'a,b', 'a*b', 'a?b', 'a#b', 'a:b', 'a%b', 'a\tb']) expect(policyNameProblem(bad), bad).toBe('chars');
  });
});

describe('starter policies', () => {
  it('are valid bodies in run order', () => {
    for (const id of ['hot-warm-delete', 'rollover-only', 'delete-after'] as const) {
      const check = checkPolicyText(starterText(id));
      expect(check.problem, id).toBeNull();
    }
    expect(phaseTimeline(JSON.parse(starterText('hot-warm-delete'))).map((p) => p.name)).toEqual(['hot', 'warm', 'delete']);
    expect(phaseTimeline(JSON.parse(starterText('rollover-only')))[0]?.actions[0]?.name).toBe('rollover');
  });
  it('delete after N days uses N', () => {
    const p = JSON.parse(starterText('delete-after', 45)).policy.phases;
    expect(p.delete.min_age).toBe('45d');
    expect(JSON.parse(starterText('delete-after', 0)).policy.phases.delete.min_age).toBe('1d');
    expect(JSON.parse(starterText('delete-after', 2.9)).policy.phases.delete.min_age).toBe('2d');
    expect(JSON.parse(starterText('delete-after', Number.NaN)).policy.phases.delete.min_age).toBe('30d');
  });
  it('clones to a free name', () => {
    expect(cloneName('p', new Set(['p']))).toBe('p-copy');
    expect(cloneName('p', new Set(['p', 'p-copy']))).toBe('p-copy-2');
    expect(cloneName('p', new Set(['p', 'p-copy', 'p-copy-2']))).toBe('p-copy-3');
  });
});

describe('move to a step', () => {
  const row = { phase: 'hot', action: 'rollover', step: 'check-rollover-ready' };
  it('takes the current step from the row', () => {
    expect(currentStep(row)).toEqual({ phase: 'hot', action: 'rollover', name: 'check-rollover-ready' });
    expect(currentStep({ phase: null, action: null, step: null })).toBeNull();
    expect(currentStep({ phase: 'hot', action: 'rollover', step: null })).toBeNull();
  });
  it('leaves blank parts out of the body', () => {
    const cur = currentStep(row)!;
    expect(moveBody(cur, { phase: 'warm', action: '', name: '' })).toEqual({
      current_step: cur,
      next_step: { phase: 'warm' },
    });
    expect(moveBody(cur, { phase: 'warm', action: ' migrate ', name: 'check-migration' }).next_step).toEqual({
      phase: 'warm',
      action: 'migrate',
      name: 'check-migration',
    });
    // The body does not share the current step object.
    expect(moveBody(cur, { phase: 'warm', action: '', name: '' }).current_step).not.toBe(cur);
  });
  it('checks the form', () => {
    expect(moveProblem({ phase: 'warm', action: '', name: '' })).toBeNull();
    expect(moveProblem({ phase: 'warm', action: 'migrate', name: 'check-migration' })).toBeNull();
    expect(moveProblem({ phase: '', action: '', name: '' })).toBe('phase');
    expect(moveProblem({ phase: 'lukewarm', action: '', name: '' })).toBe('phase');
    expect(moveProblem({ phase: 'warm', action: '', name: 'x' })).toBe('name_needs_action');
    expect(moveProblem({ phase: 'warm', action: 'a b', name: '' })).toBe('chars');
    expect(moveProblem({ phase: 'completed', action: '', name: '' })).toBeNull();
  });
});

describe('writes', () => {
  it('describe the Elasticsearch call and the route', () => {
    expect(startWrite()).toMatchObject({ method: 'POST', esPath: '/_ilm/start', apiPath: 'ilm/start' });
    expect(stopWrite().esPath).toBe('/_ilm/stop');
    const put = putPolicyWrite('my policy', { policy: { phases: {} } });
    expect(put).toMatchObject({ method: 'PUT', esPath: '/_ilm/policy/my%20policy', apiPath: 'ilm/policies/my%20policy' });
    expect(deletePolicyWrite('p')).toMatchObject({ method: 'DELETE', esPath: '/_ilm/policy/p' });
    expect(retryWrite('i-1')).toMatchObject({ esPath: '/i-1/_ilm/retry', apiPath: 'ilm/indices/i-1/retry' });
    expect(removeWrite('i-1').esPath).toBe('/i-1/_ilm/remove');
    const mv = moveWrite('i-1', moveBody({ phase: 'hot', action: 'rollover', name: 'x' }, { phase: 'warm', action: 'migrate', name: '' }));
    expect(mv).toMatchObject({ esPath: '/_ilm/move/i-1', detail: 'warm / migrate' });
  });
  it('assign shows the settings and sends the short body', () => {
    const w = assignWrite('i-1', 'p', '');
    expect(w).toMatchObject({ method: 'PUT', esPath: '/i-1/_settings', body: { 'index.lifecycle.name': 'p' } });
    expect(sendBody(w)).toEqual({ policy: 'p' });
    const a = assignWrite('i-1', 'p', ' logs-write ');
    expect(a.body).toEqual({ 'index.lifecycle.name': 'p', 'index.lifecycle.rollover_alias': 'logs-write' });
    expect(sendBody(a)).toEqual({ policy: 'p', rollover_alias: 'logs-write' });
    expect(sendBody(retryWrite('i'))).toBeUndefined();
    expect(sendBody(putPolicyWrite('p', { a: 1 }))).toEqual({ a: 1 });
  });
  it('marks the writes that can lose lifecycle work', () => {
    expect(isRiskyWrite(stopWrite())).toBe(true);
    expect(isRiskyWrite(removeWrite('i'))).toBe(true);
    expect(isRiskyWrite(deletePolicyWrite('p'))).toBe(true);
    expect(isRiskyWrite(retryWrite('i'))).toBe(false);
    expect(isRiskyWrite(startWrite())).toBe(false);
  });
});

describe('mode', () => {
  it('has a tone and the buttons it allows', () => {
    expect(modeTone('RUNNING')).toBe('ok');
    expect(modeTone('STOPPING')).toBe('warn');
    expect(modeTone('STOPPED')).toBe('off');
    expect(modeTone(null)).toBe('unknown');
    expect([canStop('RUNNING'), canStart('RUNNING')]).toEqual([true, false]);
    expect([canStop('STOPPING'), canStart('STOPPING')]).toEqual([false, true]);
    expect([canStop('STOPPED'), canStart('STOPPED')]).toEqual([false, true]);
    expect([canStop(null), canStart(null)]).toEqual([false, false]);
  });
});

describe('policy usage', () => {
  it('asks for the sizes only when told to', () => {
    expect(policyParams({ sort: '', dir: 'asc', q: '' }, 0, 200).usage).toBeUndefined();
    expect(policyParams({ sort: '', dir: 'asc', q: '', usage: false }, 0, 200).usage).toBeUndefined();
    expect(policyParams({ sort: 'data', dir: 'desc', q: '', usage: true }, 0, 200)).toMatchObject({ usage: true, sort: 'data', dir: 'desc' });
  });
  it('knows the data sort and starts it with the biggest', () => {
    expect(POLICY_SORT_FIELDS).toContain('data');
    expect(nextSort({ sort: 'name', dir: 'asc' }, 'data', POLICY_DESC_FIRST)).toEqual({ sort: 'data', dir: 'desc' });
    expect(nextSort({ sort: 'data', dir: 'desc' }, 'data', POLICY_DESC_FIRST)).toEqual({ sort: 'data', dir: 'asc' });
    // Other columns keep starting ascending.
    expect(nextSort({ sort: 'name', dir: 'asc' }, 'indices', POLICY_DESC_FIRST)).toEqual({ sort: 'indices', dir: 'asc' });
  });
});

describe('the remembered policy view', () => {
  it('defaults to retention, remembers usage, and ignores junk', async () => {
    const { loadPolicyView, savePolicyView } = await import('./prefs');
    const { storage } = await import('./storage');
    storage.remove('ap.ilmPolicyView');
    expect(loadPolicyView()).toBe('retention');
    savePolicyView('usage');
    expect(loadPolicyView()).toBe('usage');
    storage.set('ap.ilmPolicyView', '"sizes"');
    expect(loadPolicyView()).toBe('retention');
    storage.set('ap.ilmPolicyView', 'not json');
    expect(loadPolicyView()).toBe('retention');
    storage.remove('ap.ilmPolicyView');
  });
});

describe('policy filter route', () => {
  it('opens the Indices tab filtered by a policy, names with colons kept whole', () => {
    expect(ilmPolicyIndicesHash('c1', 'logs')).toBe('#/c/c1/ilm/policy%3Alogs');
    expect(parseIlmArg('policy:logs')).toMatchObject({ tab: 'indices', policy: 'logs' });
    expect(parseIlmArg('policy:a:b')).toMatchObject({ tab: 'indices', policy: 'a:b' });
    expect(parseIlmArg('policy:')).toMatchObject({ tab: 'indices', policy: undefined });
  });
});
