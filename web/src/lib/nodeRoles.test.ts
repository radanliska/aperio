import { describe, expect, it, vi } from 'vitest';
import {
  NODE_ROLES,
  copyNodeQuery,
  fetchNodeWindow,
  hasNodeFilter,
  resetNodeFilter,
  toggleRole,
  type NodeQuery,
} from './windows';
import { api } from './api';

const base = (): NodeQuery => ({ sort: 'name', dir: 'asc', q: '', role: [], roleMode: 'or' });

describe('role toggles', () => {
  it('adds and removes a role and keeps the display order', () => {
    expect(toggleRole([], 'warm')).toEqual(['warm']);
    expect(toggleRole(['warm'], 'hot')).toEqual(['hot', 'warm']);
    expect(toggleRole(['hot', 'warm'], 'hot')).toEqual(['warm']);
    expect(toggleRole(['warm'], 'warm')).toEqual([]);
  });
  it('offers exactly the roles the server accepts for buttons', () => {
    expect([...NODE_ROLES]).toEqual([
      'hot', 'warm', 'cold', 'frozen', 'content', 'data', 'ingest', 'master', 'ml', 'transform', 'remote', 'coordinating',
    ]);
  });
  it('reset clears the name, the roles and the mode but keeps the sort', () => {
    const v: NodeQuery = { sort: 'heap', dir: 'desc', q: 'es9', role: ['hot', 'master'], roleMode: 'and' };
    expect(hasNodeFilter(v)).toBe(true);
    resetNodeFilter(v);
    expect(v).toEqual({ sort: 'heap', dir: 'desc', q: '', role: [], roleMode: 'or', zone: [] });
    expect(hasNodeFilter(v)).toBe(false);
    expect(hasNodeFilter({ q: '  ', role: [] })).toBe(false);
    expect(hasNodeFilter({ q: '', role: ['ml'] })).toBe(true);
  });
  it('copies the arrays', () => {
    const v = { ...base(), role: ['hot'] };
    const c = copyNodeQuery(v);
    c.role.push('warm');
    expect(v.role).toEqual(['hot']);
  });
});

describe('node window request', () => {
  async function query(v: NodeQuery) {
    const get = vi.spyOn(api, 'get').mockResolvedValue({} as never);
    await fetchNodeWindow('api/c/x')(v, 0, 200, new AbortController().signal);
    const params = get.mock.calls[0]![1] as Record<string, unknown>;
    get.mockRestore();
    return params;
  }
  it('sends no role parameters without a selection', async () => {
    const p = await query({ ...base(), roleMode: 'and' });
    expect(p['role']).toBeUndefined();
    expect(p['role_mode']).toBeUndefined();
  });
  it('sends the roles, and the mode only when it is AND with several roles', async () => {
    expect(await query({ ...base(), role: ['hot', 'master'] })).toMatchObject({ role: 'hot,master', role_mode: undefined });
    expect(await query({ ...base(), role: ['hot', 'master'], roleMode: 'and' })).toMatchObject({
      role: 'hot,master',
      role_mode: 'and',
    });
    expect((await query({ ...base(), role: ['hot'], roleMode: 'and' }))['role_mode']).toBeUndefined();
  });
});
