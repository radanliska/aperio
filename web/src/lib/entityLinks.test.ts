import { describe, expect, it } from 'vitest';
import { parseIlmArg } from './ilm';
import { ENTITY_ROUTES, NAME_COLUMN_TARGETS, entityHref, ilmViewArg, type EntityKind } from './entityLinks';
import { parseHash } from './route';

const raw = import.meta.glob<string>('../components/*.svelte', { query: '?raw', import: 'default', eager: true });
const sources = new Map<string, string>(Object.entries(raw).map(([path, text]) => [path.slice(path.lastIndexOf('/') + 1), text]));

describe('entity routes', () => {
  it('builds the detail route of each kind with every part encoded', () => {
    expect(entityHref('prod', 'index', 'logs-2026.12.01')).toBe('#/c/prod/index/logs-2026.12.01');
    expect(entityHref('prod', 'index', 'a/b c', 'shards')).toBe('#/c/prod/index/a%2Fb%20c/shards');
    expect(entityHref('m.x y', 'node', 'node-1')).toBe('#/c/m.x%20y/node/node-1');
    expect(entityHref('prod', 'datastream', 'logs-app-prod')).toBe('#/c/prod/datastreams/logs-app-prod');
    expect(entityHref('prod', 'template', 'logs template')).toBe('#/c/prod/templates/composable%3Alogs%20template');
  });

  it('opens an ILM policy by a name with a colon, a slash or a space, and the route reads it back', () => {
    for (const name of ['30-days', 'my:policy', 'team/policy one', '100%']) {
      const route = parseHash(entityHref('c1', 'ilm-policy', name));
      expect(route).toMatchObject({ name: 'cluster', cluster: 'c1', tab: 'ilm' });
      const arg = route.name === 'cluster' ? route.arg : undefined;
      expect(arg).toBe(ilmViewArg(name));
      expect(parseIlmArg(arg)).toEqual({ tab: 'policies', index: undefined, view: name });
    }
  });

  it('describes a route for every kind', () => {
    for (const k of Object.keys(ENTITY_ROUTES) as EntityKind[]) expect(ENTITY_ROUTES[k].note.length).toBeGreaterThan(10);
  });
});

/**
 * Audit "name column -> target kind". Every table column that shows a name of something is listed in
 * `NAME_COLUMN_TARGETS` with the kind it opens, or with the reason it opens nothing. A new table with
 * a name column fails here until its line is added; a listed kind must be built with the shared helper.
 */
const NAME_KEY = /^(name|index|node|policy|template|alias|from|to|target|desired|repo|repository|snapshot|datastream|stream|indices|nodes)$/;

function nameColumns(): string[] {
  const out = new Set<string>();
  for (const [file, text] of sources) {
    for (const m of text.matchAll(/(?:\.col\(|\bkey=|\bkey:\s*)['"]([a-z_]+)['"]/g)) {
      if (NAME_KEY.test(m[1] ?? '')) out.add(`${file}:${m[1]}`);
    }
  }
  return [...out].sort();
}

describe('name columns and where they lead', () => {
  it('lists every name column of every table', () => {
    const missing = nameColumns().filter((id) => !(id in NAME_COLUMN_TARGETS));
    expect(missing, 'add "<file>:<key>": kind, or { none: reason } to NAME_COLUMN_TARGETS in lib/entityLinks.ts').toEqual([]);
  });

  it('keeps no stale line', () => {
    const found = new Set(nameColumns());
    expect(Object.keys(NAME_COLUMN_TARGETS).filter((id) => !found.has(id))).toEqual([]);
  });

  it('gives a reason for every column that opens nothing', () => {
    for (const [id, target] of Object.entries(NAME_COLUMN_TARGETS)) {
      if (typeof target !== 'string') expect(target.none.length, id).toBeGreaterThan(8);
    }
  });

  it('renders each listed kind with the shared link in the file of the table', () => {
    const bad: string[] = [];
    for (const [id, target] of Object.entries(NAME_COLUMN_TARGETS)) {
      if (typeof target !== 'string') continue;
      const text = sources.get(id.slice(0, id.indexOf(':'))) ?? '';
      const used = new RegExp(`kind="${target}"|'${target}'`).test(text) && /EntityLink|entityHref/.test(text);
      if (!used) bad.push(`${id} -> ${target}`);
    }
    expect(bad).toEqual([]);
  });

  it('builds no detail route by hand (use entityHref or EntityLink)', () => {
    const bad = [...sources]
      .filter(([f]) => f !== 'EntityLink.svelte')
      .filter(([, text]) => /clusterHash\(\s*[\w.]+,\s*'(index|node|datastreams)',\s*[^,()]+(?:,\s*[^,()]+)?\)/.test(text))
      .map(([f]) => f);
    expect(bad).toEqual([]);
  });
});
