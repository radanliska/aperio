import { describe, expect, it } from 'vitest';
import { buildMappingTree, childrenOf, searchMapping, visibleRows } from './mapping';

const small = {
  dynamic: 'strict',
  _meta: { a: 1 },
  properties: {
    '@timestamp': { type: 'date', format: 'strict_date_optional_time' },
    message: { type: 'text', analyzer: 'standard', fields: { keyword: { type: 'keyword', ignore_above: 256 } } },
    host: { properties: { name: { type: 'keyword' }, ip: { type: 'ip' } } },
    comments: { type: 'nested', properties: { author: { type: 'keyword' } } },
  },
  runtime: { day: { type: 'keyword', script: { source: 'emit(1)' } } },
};

describe('buildMappingTree', () => {
  it('creates only top-level nodes, objects, nested, and runtime fields', () => {
    const t = buildMappingTree(small);
    expect(t.roots.map((n) => `${n.id}:${n.type}:${n.kind}`)).toEqual([
      '@timestamp:date:field',
      'message:text:field',
      'host:object:object',
      'comments:nested:object',
      'r:day:keyword:runtime',
    ]);
    expect(t.roots[1]?.attrs).toBe('analyzer: standard');
    expect(t.roots[0]?.attrs).toBe('format: strict_date_optional_time');
    expect(t.options).toEqual([
      { key: 'dynamic', value: 'strict' },
      { key: '_meta', value: '{…}' },
    ]);
  });

  it('lists properties and multi-fields as children, lazily', () => {
    const t = buildMappingTree(small);
    const message = t.roots[1]!;
    expect(message.childCount).toBe(1);
    const kids = childrenOf(message);
    expect(kids.map((k) => `${k.path}:${k.kind}:${k.depth}`)).toEqual(['message.keyword:multi:1']);
    expect(childrenOf(t.roots[2]!).map((k) => k.path)).toEqual(['host.name', 'host.ip']);
  });

  it('handles null and empty mappings', () => {
    expect(buildMappingTree(null).roots).toEqual([]);
    expect(buildMappingTree({}).roots).toEqual([]);
  });
});

describe('visibleRows', () => {
  it('shows closed roots by default and opens nodes on demand', () => {
    const t = buildMappingTree(small);
    expect(visibleRows(t, new Map()).length).toBe(5);
    const rows = visibleRows(t, new Map([['host', true]]));
    expect(rows.map((r) => r.node.path)).toEqual(['@timestamp', 'message', 'host', 'host.name', 'host.ip', 'comments', 'day']);
    const host = rows.find((r) => r.node.id === 'host')!;
    expect(host).toMatchObject({ expanded: true, expandable: true });
    expect(rows[0]).toMatchObject({ expandable: false, expanded: false });
  });
});

describe('searchMapping', () => {
  it('matches paths and types case-insensitively and opens ancestors', () => {
    const f = searchMapping(small, 'KEYWORD');
    expect([...f.matches].sort()).toEqual(['comments.author', 'host.name', 'message.keyword', 'r:day']);
    expect([...f.ancestors].sort()).toEqual(['comments', 'host', 'message']);
    const t = buildMappingTree(small);
    const rows = visibleRows(t, new Map(), f);
    expect(rows.map((r) => r.node.id)).toEqual([
      'message',
      'message.keyword',
      'host',
      'host.name',
      'comments',
      'comments.author',
      'r:day',
    ]);
    expect(rows.find((r) => r.node.id === 'message')!.expanded).toBe(true);
    expect(rows.find((r) => r.node.id === 'host.name')!.matched).toBe(true);
    // The user can close an ancestor even under a filter.
    const closed = visibleRows(t, new Map([['host', false]]), f);
    expect(closed.map((r) => r.node.id)).not.toContain('host.name');
  });

  it('returns no match for an unknown term and ignores an empty query', () => {
    expect(searchMapping(small, 'zzz').matches.size).toBe(0);
    expect(searchMapping(small, '  ').matches.size).toBe(0);
  });
});

describe('large mapping', () => {
  const N = 60_000;
  const props: Record<string, unknown> = {};
  for (let i = 0; i < N; i++) props[`field_${i}`] = { type: i % 3 === 0 ? 'keyword' : 'long', ignore_above: 256 };
  props['deep'] = { properties: Object.fromEntries(Array.from({ length: 5000 }, (_, i) => [`leaf_${i}`, { type: 'text', fields: { raw: { type: 'keyword' } } }])) };
  const big = { properties: props };

  it('builds the roots and a visible list quickly', () => {
    const t0 = performance.now();
    const t = buildMappingTree(big);
    const rows = visibleRows(t, new Map());
    expect(t.roots.length).toBe(N + 1);
    expect(rows.length).toBe(N + 1);
    expect(performance.now() - t0).toBeLessThan(1500);
  });

  it('searches without allocating nodes, honors the cap, and keeps working under it', () => {
    const t0 = performance.now();
    const f = searchMapping(big, 'leaf_42');
    // leaf_42, leaf_420..leaf_429, leaf_4200..leaf_4299 and their `.raw` multi-fields do not contain the term except leaf_42x
    expect(f.matches.has('deep.leaf_42')).toBe(true);
    expect(f.matches.has('deep.leaf_42.raw')).toBe(true);
    expect(f.ancestors.has('deep')).toBe(true);
    expect(performance.now() - t0).toBeLessThan(1500);

    const capped = searchMapping(big, 'field_', 100);
    expect(capped.capped).toBe(true);
    expect(capped.matches.size).toBe(100);
    const rows = visibleRows(buildMappingTree(big), new Map(), capped);
    expect(rows.length).toBe(100);
  });

  it('expands a node with thousands of children lazily', () => {
    const t = buildMappingTree(big);
    const rows = visibleRows(t, new Map([['deep', true]]));
    expect(rows.length).toBe(N + 1 + 5000);
  });
});
