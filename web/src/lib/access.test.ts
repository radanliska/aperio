import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ACTIONS, classifyRequest, fill, reasonId, reasonText, refusalText, verdictKey } from './access';
import { access } from './access.svelte';
import { ApiError, api } from './api';
import { json, stubApi } from './testkit';

const forbidden = (reason = 'action [cluster:admin/settings/update] is unauthorized for user [x]') =>
  json({ error: { kind: 'forbidden', message: 'Insufficient permissions', es: { status: 403, type: 'security_exception', reason, privilege: null } } }, 403);

class MemoryStorage {
  private m = new Map<string, string>();
  get length() {
    return this.m.size;
  }
  key(i: number) {
    return [...this.m.keys()][i] ?? null;
  }
  getItem(k: string) {
    return this.m.get(k) ?? null;
  }
  setItem(k: string, v: string) {
    this.m.set(k, v);
  }
  removeItem(k: string) {
    this.m.delete(k);
  }
}

beforeEach(() => {
  vi.stubGlobal('sessionStorage', new MemoryStorage());
  access.resetAll();
  access.reset('c1');
});
afterEach(() => vi.unstubAllGlobals());

describe('classifyRequest', () => {
  const w = (m: string, p: string, body?: unknown) => classifyRequest(m, `api/c/c1/${p}`, body);

  it('maps the writes of every screen to an action id', () => {
    expect(w('PUT', 'settings')?.action).toBe('settings.write');
    expect(w('PUT', 'allocation')?.action).toBe('allocation.write');
    expect(w('POST', 'shards/relocate')?.action).toBe('shards.relocate');
    expect(w('PUT', 'indices/logs-1/settings')).toMatchObject({ action: 'index.settings', scopes: ['logs-1'] });
    expect(w('PUT', 'indices/new-1')).toMatchObject({ action: 'index.create', scopes: ['new-1'] });
    expect(w('POST', 'aliases', { actions: [{ add: { index: 'a', alias: 'x' } }, { remove: { indices: ['b', 'c'], alias: 'x' } }] })).toMatchObject({
      action: 'aliases.write',
      scopes: ['a', 'b', 'c'],
    });
    expect(w('POST', 'data-streams/logs-a/assign')?.action).toBe('datastreams.assign');
    expect(w('GET', 'data-streams/logs-a/candidates')).toBeNull();
    expect(w('PUT', 'templates/composable/t1')?.action).toBe('templates.write');
    expect(w('DELETE', 'templates/legacy/t1')?.action).toBe('templates.write');
    expect(w('POST', 'ilm/start')?.action).toBe('ilm.operate');
    expect(w('POST', 'ilm/stop')?.action).toBe('ilm.operate');
    expect(w('PUT', 'ilm/policies/p')?.action).toBe('ilm.policy.write');
    expect(w('DELETE', 'ilm/policies/p')?.action).toBe('ilm.policy.write');
    expect(w('POST', 'ilm/indices/i1/retry')).toMatchObject({ action: 'ilm.index', scopes: ['i1'] });
    expect(w('PUT', 'repositories/r')?.action).toBe('repositories.write');
    expect(w('POST', 'repositories/r/verify')?.action).toBe('repositories.write');
    expect(w('POST', 'repositories/r/cleanup')?.action).toBe('repositories.write');
    expect(w('DELETE', 'repositories/r')?.action).toBe('repositories.write');
    expect(w('PUT', 'repositories/r/snapshots/s')?.action).toBe('snapshots.create');
    expect(w('POST', 'repositories/r/snapshots/_delete')?.action).toBe('snapshots.delete');
    expect(w('POST', 'repositories/r/snapshots/s/restore')?.action).toBe('snapshots.restore');
  });

  it('tells the bulk operations apart and scopes them to the listed names', () => {
    const op = (action: string) => w('POST', 'indices/ops', { action, target: { names: ['a', 'b'] }, params: {} });
    expect(op('open')).toMatchObject({ action: 'index.open', scopes: ['a', 'b'] });
    expect(op('close')?.action).toBe('index.close');
    expect(op('delete')?.action).toBe('index.delete');
    expect(op('forcemerge')?.action).toBe('index.maintenance');
    expect(w('POST', 'indices/ops', { action: 'delete', target: { filter: {} } })?.scopes).toEqual([]);
  });

  it('maps refused reads to the read actions and ignores everything else', () => {
    expect(w('GET', 'ilm/policies')).toMatchObject({ action: 'ilm.read', kind: 'read' });
    expect(w('GET', 'templates/composable')?.action).toBe('templates.read');
    expect(w('GET', 'repositories')?.action).toBe('snapshots.read');
    expect(w('GET', 'relocations/settings')?.action).toBe('cluster.read');
    expect(w('GET', 'cat/nodes')?.action).toBe('cluster.read');
    expect(w('GET', 'indices')).toBeNull();
    expect(w('GET', 'summary')).toBeNull();
    expect(w('POST', 'console', { path: '/x' })).toBeNull();
    expect(w('POST', 'analyze')).toBeNull();
    expect(w('POST', 'session')).toBeNull();
    expect(classifyRequest('PUT', 'api/healthz')).toBeNull();
  });
});

describe('sentences', () => {
  it('builds the reason from one template', () => {
    expect(fill('a {x} b {y}', { x: '1' })).toBe('a 1 b ');
    const r = reasonText('settings.write');
    expect(r).toContain('may not change cluster settings');
    expect(r).toContain('the cluster privilege "manage"');
    const learned = reasonText('settings.write', { status: 403, message: 'action [x] is unauthorized' });
    expect(learned).toContain('Elasticsearch refused it: action [x] is unauthorized');
    expect(reasonText('ilm.index', { status: 403, message: '' })).toContain('(403)');
  });

  it('keys index-scoped verdicts by index and the others globally', () => {
    expect(verdictKey('index.delete', 'a')).toBe('index.delete@a');
    expect(verdictKey('settings.write', 'a')).toBe('settings.write');
    expect(verdictKey('index.delete')).toBe('index.delete');
    expect(reasonId('index.delete', 'logs 1', 'bar')).toBe('why-index-delete-logs_1-bar');
  });

  it('explains only refusals of a valid account', () => {
    const e = new ApiError('forbidden', 403, 'Insufficient permissions', undefined, {
      path: 'api/c/c1/ilm/policies',
      method: 'GET',
      es: { status: 403, type: 'security_exception', reason: 'unauthorized for [x]', privilege: null },
    });
    const text = refusalText(e);
    expect(text).toContain('refused GET /ilm/policies (403)');
    expect(text).toContain('unauthorized for [x]');
    expect(text).toContain('the cluster privilege "read_ilm"');
    expect(refusalText(new ApiError('cluster_unauthenticated', 401, 'x'))).toBeNull();
    expect(refusalText(new Error('x'))).toBeNull();
  });
});

describe('the access store', () => {
  it('stays unknown, and so enabled, until it knows better', () => {
    expect(access.can('settings.write')).toEqual({ allowed: 'unknown' });
    expect(access.gate('settings.write')).toEqual({ disabled: false, reason: undefined, describedby: undefined });
    expect(access.denied()).toEqual([]);
  });

  it('is seeded from the capabilities and says why', async () => {
    stubApi((c) =>
      c.path === 'api/c/c1/capabilities'
        ? json({ security_api: true, capabilities: { 'settings.write': false, 'cluster.read': true, 'ilm.read': null }, privileges: {} })
        : undefined,
    );
    await access.load('c1');
    expect(access.can('settings.write').allowed).toBe(false);
    expect(access.can('settings.write').source).toBe('capabilities');
    expect(access.can('cluster.read').allowed).toBe(true);
    expect(access.can('ilm.read').allowed).toBe('unknown');
    const g = access.gate('settings.write');
    expect(g.disabled).toBe(true);
    expect(g.describedby).toBe('why-settings-write');
    expect(access.denied().map((d) => d.action)).toEqual(['settings.write']);
  });

  it('treats a failed capabilities call as unknown', async () => {
    stubApi(() => json({ error: { kind: 'internal', message: 'boom' } }, 500));
    await access.load('c1');
    expect(access.can('settings.write').allowed).toBe('unknown');
  });

  it('learns a refusal after the first attempt, forgets it after a success, and only for valid accounts', async () => {
    let refuse = true;
    stubApi((c) => (c.method === 'PUT' && c.path === 'api/c/c1/settings' ? (refuse ? forbidden() : json({ ok: true })) : undefined));
    expect(access.can('settings.write').allowed).toBe('unknown');
    await expect(api.put('api/c/c1/settings', { persistent: {} })).rejects.toBeInstanceOf(ApiError);
    const v = access.can('settings.write');
    expect(v.allowed).toBe(false);
    expect(v.source).toBe('refusal');
    expect(v.reason).toContain('is unauthorized for user [x]');
    expect(access.denied()[0]).toMatchObject({ action: 'settings.write', source: 'refusal', kind: 'write' });
    // another cluster's request is not ours
    await expect(api.put('api/c/other/settings', {})).rejects.toBeInstanceOf(ApiError);
    expect(access.denied()).toHaveLength(1);
    refuse = false;
    await api.put('api/c/c1/settings', {});
    expect(access.can('settings.write').allowed).toBe('unknown');
  });

  it('does not learn from a bad credentials answer', async () => {
    stubApi(() => json({ error: { kind: 'cluster_unauthenticated', message: 'sign in' } }, 401));
    await expect(api.put('api/c/c1/settings', {})).rejects.toBeInstanceOf(ApiError);
    expect(access.can('settings.write').allowed).toBe('unknown');
  });

  it('keeps index refusals per index', async () => {
    stubApi(() => forbidden('action [indices:admin/delete] is unauthorized'));
    await expect(api.post('api/c/c1/indices/ops', { action: 'delete', target: { names: ['a'] }, params: {} })).rejects.toBeInstanceOf(ApiError);
    expect(access.can('index.delete', 'a').allowed).toBe(false);
    expect(access.can('index.delete', 'b').allowed).toBe('unknown');
    expect(access.can('index.open', 'a').allowed).toBe('unknown');
    access.learnFailure('index.close', ['b'], 403, 'refused');
    expect(access.can('index.close', 'b').allowed).toBe(false);
    expect(access.denied().map((d) => d.key).sort()).toEqual(['index.close@b', 'index.delete@a']);
  });

  it('remembers learned refusals for the browser session and forgets them at sign-in and on another cluster', async () => {
    access.learnFailure('settings.write', [], 403, 'refused');
    expect(access.can('settings.write').allowed).toBe(false);
    // a new page load: the session copy is read again
    access.reset('c1', false);
    expect(access.can('settings.write').allowed).toBe(false);
    // another cluster has its own
    access.reset('c2', false);
    expect(access.can('settings.write').allowed).toBe('unknown');
    access.reset('c1', false);
    expect(access.can('settings.write').allowed).toBe(false);
    // sign-in forgets
    access.resetAll();
    expect(access.can('settings.write').allowed).toBe('unknown');
    access.reset('c1', false);
    expect(access.can('settings.write').allowed).toBe('unknown');
  });

  it('works without sessionStorage', () => {
    vi.stubGlobal('sessionStorage', {
      getItem() {
        throw new Error('blocked');
      },
      setItem() {
        throw new Error('blocked');
      },
      removeItem() {
        throw new Error('blocked');
      },
    });
    access.reset('c1');
    access.learnFailure('settings.write', [], 403, 'refused');
    expect(access.can('settings.write').allowed).toBe(false);
    access.resetAll();
    expect(access.can('settings.write').allowed).toBe('unknown');
  });

  it('checks index privileges for the dialogs and answers per index', async () => {
    const { calls } = stubApi((c) =>
      c.path === 'api/c/c1/capabilities/indices'
        ? json({ security_api: true, names: { a: { manage: true, delete_index: true }, b: { manage: false, delete_index: false } } })
        : undefined,
    );
    await access.checkIndices(['a', 'b']);
    expect(access.can('index.close', 'a').allowed).toBe(true);
    expect(access.can('index.close', 'b').allowed).toBe(false);
    expect(access.can('index.delete', 'b').source).toBe('capabilities');
    expect(access.can('index.close', 'unasked').allowed).toBe('unknown');
    // asked again within the window: no second request
    await access.checkIndices(['a', 'b']);
    expect(calls.filter((c) => c.path.endsWith('/indices'))).toHaveLength(1);
    expect(ACTIONS['index.delete'].indexPrivilege).toBe('delete_index');
  });
});
