import { describe, expect, it } from 'vitest';
import { buildCatalog, type CatalogDoc } from './consolecatalog';
import doc from './consolecatalog.json';
import { applyEntity, applyLiteral, matchEndpoint, methodFor, paramOf, suggestMethod, suggestPath } from './consolepath';

const catalog = buildCatalog(doc as unknown as CatalogDoc);

describe('suggestMethod', () => {
  it('offers the methods that start with the typed word, and only before a slash', () => {
    expect(suggestMethod('PO')?.methods).toEqual(['POST']);
    expect(suggestMethod('g')?.methods).toEqual(['GET']);
    expect(suggestMethod('')?.methods).toHaveLength(5);
    expect(suggestMethod('/_cat')).toBeNull();
    expect(suggestMethod('x')).toBeNull();
  });
});

describe('suggestPath', () => {
  it('offers the first segments of the endpoints of the method for a bare slash', () => {
    const s = suggestPath(catalog, '/', 'GET')!;
    const labels = s.options.map((o) => o.label);
    expect(labels).toEqual(expect.arrayContaining(['_cat', '_cluster', '_search', '_nodes', '_ilm']));
    expect(s.entities).toContain('index');
    expect(s.from).toBe(1);
  });

  it('filters by the typed prefix, case-insensitively', () => {
    const s = suggestPath(catalog, '/_cat/ind', 'GET')!;
    expect(s.options.map((o) => o.label)).toEqual(['indices']);
    expect(s.options[0]!.last).toBe(true);
    expect(s.from).toBe('/_cat/'.length);
  });

  it('offers the next segment after an index name, and marks where a template ends', () => {
    const s = suggestPath(catalog, '/logs-1/_se', 'GET')!;
    expect(s.options.map((o) => o.label)).toEqual(expect.arrayContaining(['_search', '_settings', '_segments']));
    expect(applyLiteral('/logs-1/_se', s, s.options.find((o) => o.label === '_search')!)).toBe('/logs-1/_search');
    const a = suggestPath(catalog, '/_il', 'GET')!;
    expect(applyLiteral('/_il', a, a.options.find((o) => o.label === '_ilm')!)).toBe('/_ilm/');
  });

  it('asks for names of the right kind', () => {
    expect(suggestPath(catalog, '/_ilm/policy/', 'GET')!.entities).toEqual(['policy']);
    expect(suggestPath(catalog, '/_alias/', 'GET')!.entities).toEqual(['alias']);
    expect(suggestPath(catalog, '/_snapshot/', 'GET')!.entities).toEqual(['repo']);
    const snap = suggestPath(catalog, '/_snapshot/my-repo/', 'GET')!;
    expect(snap.entities).toContain('snapshot');
    expect(snap.repository).toBe('my-repo');
    expect(suggestPath(catalog, '/_index_template/', 'GET')!.entities).toEqual(['template:index']);
    expect(suggestPath(catalog, '/_data_stream/', 'GET')!.entities).toEqual(['datastream']);
  });

  it('does not ask for index names for an underscore segment, and none for the query part', () => {
    expect(suggestPath(catalog, '/_c', 'GET')!.entities).toEqual([]);
    expect(suggestPath(catalog, '/_cat/indices?v', 'GET')).toBeNull();
  });

  it('completes the name after the last comma of a list', () => {
    const s = suggestPath(catalog, '/a,lo', 'GET')!;
    expect(s.entityPrefix).toBe('lo');
    expect(applyEntity('/a,lo', s, 'logs-1')).toBe('/a,logs-1/');
    expect(s.options).toEqual([]);
  });

  it('respects the method', () => {
    const put = suggestPath(catalog, '/_ilm/policy/x/', 'PUT');
    expect(put).toBeNull();
    const del = suggestPath(catalog, '/', 'DELETE')!.options;
    expect(del.find((o) => o.label === '_ilm')!.foreign).toBe(false);
    expect(del.find((o) => o.label === '_cat')!.foreign).toBe(true);
  });

  it('is bounded', () => {
    expect(suggestPath(catalog, '/', 'GET')!.options.length).toBeLessThanOrEqual(60);
  });
});

describe('matchEndpoint', () => {
  it('finds the endpoint and its parameters', () => {
    const hit = matchEndpoint(catalog, 'GET', '/logs-1/_search?size=1')!;
    expect(hit.endpoint.name).toBe('search');
    expect(hit.params['index:index']).toBe('logs-1');
    expect(matchEndpoint(catalog, 'PUT', '/_ilm/policy/p')!.endpoint.name).toBe('ilm.put_lifecycle');
    expect(matchEndpoint(catalog, 'GET', '/definitely/not/an/endpoint')).toBeNull();
  });

  it('parses parameter segments', () => {
    expect(paramOf('{index:index}')).toEqual({ name: 'index', kind: 'index' });
    expect(paramOf('{id}')).toEqual({ name: 'id', kind: '' });
    expect(paramOf('_search')).toBeNull();
  });
});

describe('suggestPath across methods', () => {
  it('still offers a path that exists only for another method, marked as foreign', () => {
    const s = suggestPath(catalog, '/_cat/ind', 'PUT')!;
    const o = s.options.find((x) => x.label === 'indices')!;
    expect(o.foreign).toBe(true);
    expect(o.methods).toEqual(['GET']);
    expect(suggestPath(catalog, '/_cat/ind', 'GET')!.options[0]!.foreign).toBe(false);
  });

  it('ranks the options of the selected method first', () => {
    const s = suggestPath(catalog, '/_', 'PUT')!;
    const flags = s.options.map((o) => o.foreign);
    expect(flags).toContain(false);
    expect(flags).toContain(true);
    expect(flags.indexOf(true)).toBeGreaterThan(flags.lastIndexOf(false));
  });

  it('collects the methods of every endpoint behind a segment', () => {
    const s = suggestPath(catalog, '/_ilm/pol', 'GET')!;
    const o = s.options.find((x) => x.label === 'policy')!;
    expect(o.methods).toEqual(expect.arrayContaining(['GET', 'PUT', 'DELETE']));
    expect(o.foreign).toBe(false);
  });
});

describe('methodFor', () => {
  it('keeps the current method when supported, else prefers GET, POST, PUT, DELETE', () => {
    expect(methodFor(['GET', 'PUT'], 'PUT')).toBe('PUT');
    expect(methodFor(['PUT', 'GET'], 'DELETE')).toBe('GET');
    expect(methodFor(['PUT', 'POST'], 'GET')).toBe('POST');
    expect(methodFor(['DELETE', 'PUT'], 'GET')).toBe('PUT');
    expect(methodFor(['DELETE'], 'GET')).toBe('DELETE');
  });
});
