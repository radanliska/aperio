// Every route of the API has its privilege in the catalog (the standing rule: adding a route
// requires adding its privilege to the catalog). The Rust test `access_coverage.rs` keeps
// `accessRoutes.json` in step with the router; this test keeps it in step with `ACTIONS` and
// `classifyRequest`.
import { describe, expect, it } from 'vitest';
import { ACTIONS, classifyRequest, isActionId, type ActionId } from './access';
import table from './accessRoutes.json';

interface Entry {
  method: string;
  path: string;
  access: string[];
  none?: string;
}

const routes = table.routes as Entry[];

/** Bodies that decide the action of the body-dependent routes. */
const BODIES: Record<string, Array<{ id: ActionId; body: unknown }>> = {
  'POST /c/{c}/indices/ops': [
    { id: 'index.open', body: { action: 'open', target: { names: ['a'] } } },
    { id: 'index.close', body: { action: 'close', target: { names: ['a'] } } },
    { id: 'index.delete', body: { action: 'delete', target: { names: ['a'] } } },
    { id: 'index.maintenance', body: { action: 'forcemerge', target: { names: ['a'] } } },
  ],
};

function fillPath(template: string): string {
  return `api${template}`
    .replace('{c}', 'c1')
    .replace('{name}', 'logs-1')
    .replace('{task_id}', 'n1:42')
    .replace('{index}', 'logs-1')
    .replace('{kind}', 'composable')
    .replace('{api}', 'shards')
    .replace('{repo}', 'repo-1')
    .replace('{snap}', 'snap-1')
    .replace('{id}', 'doc-1');
}

describe('the access route table', () => {
  it('names a catalog action with a privilege and a ReadonlyREST action, or a reason, for every route', () => {
    expect(routes.length).toBeGreaterThan(100);
    for (const e of routes) {
      const key = `${e.method} ${e.path}`;
      if (e.access.length === 0) {
        expect(e.none?.length ?? 0, `${key}: the reason it needs nothing`).toBeGreaterThan(10);
        continue;
      }
      for (const id of e.access) {
        expect(isActionId(id), `${key}: ${id} is not in ACTIONS`).toBe(true);
        const info = ACTIONS[id as ActionId];
        expect(info.need.length, `${key}: need of ${id}`).toBeGreaterThan(10);
        expect(info.ror, `${key}: ror of ${id}`).toMatch(/^(cluster|indices):/);
      }
    }
  });

  it('is what classifyRequest answers for the request', () => {
    for (const e of routes) {
      if (e.access.length === 0) continue;
      const key = `${e.method} ${e.path}`;
      const path = fillPath(e.path);
      const samples = BODIES[key];
      if (samples) {
        const got = samples.map((s) => classifyRequest(e.method, path, s.body)?.action);
        expect(got, key).toEqual(samples.map((s) => s.id));
        expect(new Set(e.access), key).toEqual(new Set(samples.map((s) => s.id)));
        continue;
      }
      const got = classifyRequest(e.method, path, { actions: [{ add: { index: 'a', alias: 'x' } }] });
      expect(e.access, `${key} lists one action unless a body decides`).toHaveLength(1);
      expect(got?.action, key).toBe(e.access[0]);
    }
  });

  it('does not list a route that classifyRequest would map when it says it needs nothing', () => {
    for (const e of routes) {
      if (e.access.length > 0) continue;
      const got = classifyRequest(e.method, fillPath(e.path));
      expect(got, `${e.method} ${e.path} needs nothing but is classified as ${got?.action}`).toBeNull();
    }
  });

  it('lists every action of the catalog that a request can produce', () => {
    const used = new Set(routes.flatMap((e) => e.access));
    // Actions that only the UI asks for (capability probes of controls), not a route of their own.
    const uiOnly = new Set<string>(['relocating.limits']);
    for (const id of Object.keys(ACTIONS)) {
      expect(used.has(id) || uiOnly.has(id), `${id} is in the catalog but no route needs it`).toBe(true);
    }
  });
});
