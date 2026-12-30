import { describe, expect, it } from 'vitest';
import { buildCatalog, maskLabel, parseType, type CatalogDoc } from './consolecatalog';
import doc from './consolecatalog.json';
import { completeBody, keyPath, ndjsonRoot, scanJson, type BodyCompletion } from './consolebody';
import type { FieldProvider } from './consolefields';

const catalog = buildCatalog(doc as unknown as CatalogDoc);

const FIELDS: FieldProvider = async (target) => ({
  target,
  forbidden: false,
  note: '',
  fields: [
    { name: 'message', kind: 'text' },
    { name: 'user.name', kind: 'keyword' },
    { name: '@timestamp', kind: 'date' },
  ],
});

/** Completes `text` with `|` marking the cursor. */
async function at(method: string, path: string, marked: string, fields: FieldProvider | null = null, ndjson = false): Promise<BodyCompletion | null> {
  const pos = marked.indexOf('|');
  const text = marked.slice(0, pos) + marked.slice(pos + 1);
  return completeBody(catalog, { method, path }, text, pos, ndjson, fields);
}
const labels = (c: BodyCompletion | null) => (c ? c.options.map((o) => o.label) : []);

describe('scanJson', () => {
  it('tracks open containers and the key of each', () => {
    const text = '{"query": {"bool": {"must": [{"match": {';
    const scan = scanJson(text, text.length);
    expect(scan.frames.map((f) => f.kind)).toEqual(['obj', 'obj', 'obj', 'arr', 'obj', 'obj']);
    expect(keyPath(scan)).toEqual(['query', 'bool', 'must', 'match']);
  });

  it('knows a string is a key or a value, and ignores brackets inside strings', () => {
    const k = scanJson('{"a": "x{[", "b', 17);
    expect(k.strStart).not.toBeNull();
    expect(k.strIsKey).toBe(true);
    const v = scanJson('{"a": "he', 10);
    expect(v.strIsKey).toBe(false);
  });

  it('a finished value leaves no key to complete until the comma', () => {
    const scan = scanJson('{"size": 5, "from"', 18);
    expect(scan.frames[0]!.keys.has('size')).toBe(true);
    const done = scanJson('{"a": "x" ', 10);
    expect(done.frames[0]!.done).toBe(true);
  });
});

describe('body keys of _search', () => {
  it('offers the top-level keys of the request body with a documentation line each', async () => {
    const c = await at('GET', '/my-index/_search', '{ | }');
    const names = labels(c);
    for (const k of ['query', 'size', 'from', 'sort', '_source', 'aggs', 'highlight']) expect(names).toContain(k);
    const query = c!.options.find((o) => o.label === 'query')!;
    expect(query.info.length).toBeGreaterThan(5);
    expect(query.insert).toBe('"query": {}');
    expect(query.caret).toBe('"query": {'.length);
  });

  it('does not offer a key that is already present', async () => {
    const c = await at('POST', '/_search', '{"size": 3, |}');
    expect(labels(c)).not.toContain('size');
    expect(labels(c)).toContain('from');
  });

  it('inside bool offers must, should, filter, must_not', async () => {
    const c = await at('GET', '/i/_search', '{"query": {"bool": {|}}}');
    expect(labels(c)).toEqual(expect.arrayContaining(['must', 'should', 'filter', 'must_not', 'minimum_should_match']));
    expect(labels(c)).not.toContain('match');
  });

  it('inside a bool clause array offers the query types', async () => {
    const c = await at('GET', '/i/_search', '{"query": {"bool": {"filter": [{|}]}}}');
    expect(labels(c)).toEqual(expect.arrayContaining(['match', 'term', 'range', 'bool', 'match_all']));
  });

  it('inside a named aggregation offers aggregation types and sub-aggregations', async () => {
    const c = await at('GET', '/i/_search', '{"aggs": {"by_user": {|}}}');
    expect(labels(c)).toEqual(expect.arrayContaining(['terms', 'date_histogram', 'avg', 'aggs']));
  });

  it('inside terms offers its own parameters', async () => {
    const c = await at('GET', '/i/_search', '{"aggs": {"x": {"terms": {|}}}}');
    expect(labels(c)).toEqual(expect.arrayContaining(['field', 'size', 'order']));
  });

  it('offers enum values for a value position', async () => {
    const c = await at('GET', '/i/_search', '{"sort": [{"@timestamp": {"order": |}}]}');
    expect(labels(c)).toEqual(['asc', 'desc']);
    expect(c!.options[0]!.insert).toBe('"asc"');
  });

  it('inside a string value the insert has no extra quotes', async () => {
    const c = await at('GET', '/i/_search', '{"sort": [{"@timestamp": {"order": "a|"}}]}');
    expect(c!.options[0]!.insert).toBe('asc"');
  });

  it('offers true and false for a boolean', async () => {
    const c = await at('GET', '/i/_search', '{"explain": |}');
    expect(labels(c)).toEqual(['true', 'false']);
  });

  it('replaces a half-typed key inside quotes and keeps an existing closing quote', async () => {
    const marked = '{"si|"}';
    const c = await at('GET', '/i/_search', marked);
    expect(c).not.toBeNull();
    expect(c!.from).toBe(2);
    expect(c!.to).toBe(4); // the cursor
    expect(c!.end).toBe(5); // through the closing quote
    expect(c!.options.find((o) => o.label === 'size')!.insert).toBe('size": ');
  });

  it('returns nothing for an unknown path of keys or a non-body endpoint', async () => {
    expect(await at('GET', '/i/_search', '{"nonsense": {|}}')).toBeNull();
    expect(await at('GET', '/_cluster/health', '{|}')).toBeNull();
  });

  it('returns nothing after a finished value', async () => {
    expect(await at('GET', '/i/_search', '{"size": 3 |}')).toBeNull();
  });
});

describe('field names', () => {
  it('are offered as keys of a match query, from the index in the path', async () => {
    const c = await at('GET', '/logs-1/_search', '{"query": {"match": {|}}}', FIELDS);
    expect(labels(c)).toEqual(['message', 'user.name', '@timestamp']);
    expect(c!.options[0]!.insert).toBe('"message": ');
    expect(c!.options[0]!.kind).toBe('field');
  });

  it('are offered as values of field and of _source', async () => {
    const t = await at('GET', '/logs-1/_search', '{"aggs": {"x": {"terms": {"field": "|"}}}}', FIELDS);
    expect(labels(t)).toContain('user.name');
    const s = await at('GET', '/logs-1/_search', '{"_source": {"includes": ["|"]}}', FIELDS);
    expect(labels(s)).toContain('message');
  });

  it('are offered next to the keys of a sort clause', async () => {
    const c = await at('GET', '/logs-1/_search', '{"sort": [{|}]}', FIELDS);
    expect(labels(c)).toEqual(expect.arrayContaining(['_score', '_doc', 'message']));
  });

  it('are not requested when the path names no index', async () => {
    let calls = 0;
    const counting: FieldProvider = async (t) => {
      calls++;
      return FIELDS(t);
    };
    const c = await at('GET', '/_search', '{"query": {"match": {|}}}', counting);
    expect(calls).toBe(0);
    expect(c).toBeNull();
  });

  it('are asked of the target as typed in the path', async () => {
    const seen: string[] = [];
    await at('GET', '/logs-*,other/_search', '{"query": {"term": {|}}}', async (t) => {
      seen.push(t);
      return FIELDS(t);
    });
    expect(seen).toEqual(['logs-*,other']);
  });
});

describe('other editors', () => {
  it('completes the ILM policy body', async () => {
    const top = await at('PUT', '/_ilm/policy/p1', '{|}');
    expect(labels(top)).toContain('policy');
    const inner = await at('PUT', '/_ilm/policy/p1', '{"policy": {|}}');
    expect(labels(inner)).toContain('phases');
    const phases = await at('PUT', '/_ilm/policy/p1', '{"policy": {"phases": {|}}}');
    expect(labels(phases)).toEqual(expect.arrayContaining(['hot', 'warm', 'cold', 'delete']));
    const actions = await at('PUT', '/_ilm/policy/p1', '{"policy": {"phases": {"hot": {"actions": {|}}}}}');
    expect(labels(actions)).toEqual(expect.arrayContaining(['rollover', 'set_priority']));
  });

  it('completes alias actions', async () => {
    const top = await at('POST', '/_aliases', '{|}');
    expect(labels(top)).toContain('actions');
    const inner = await at('POST', '/_aliases', '{"actions": [{|}]}');
    expect(labels(inner)).toEqual(expect.arrayContaining(['add', 'remove', 'remove_index']));
    const add = await at('POST', '/_aliases', '{"actions": [{"add": {|}}]}');
    expect(labels(add)).toEqual(expect.arrayContaining(['index', 'alias', 'filter']));
  });

  it('completes index creation: settings and mappings', async () => {
    const c = await at('PUT', '/new-index', '{|}');
    expect(labels(c)).toEqual(expect.arrayContaining(['settings', 'mappings', 'aliases']));
    const m = await at('PUT', '/new-index', '{"mappings": {|}}');
    expect(labels(m)).toContain('properties');
    const f = await at('PUT', '/new-index', '{"mappings": {"properties": {"title": {"type": |}}}}');
    expect(labels(f)).toEqual(expect.arrayContaining(['text', 'keyword', 'date']));
  });

  it('completes reindex', async () => {
    const c = await at('POST', '/_reindex', '{|}');
    expect(labels(c)).toEqual(expect.arrayContaining(['source', 'dest']));
    const s = await at('POST', '/_reindex', '{"source": {|}}');
    expect(labels(s)).toContain('index');
  });
});

describe('NDJSON bodies', () => {
  it('bulk: action lines offer the operations, update source lines their keys, index source lines nothing', async () => {
    const a = await at('POST', '/_bulk', '{|}', null, true);
    expect(labels(a)).toEqual(expect.arrayContaining(['index', 'create', 'update', 'delete']));
    const src = await at('POST', '/_bulk', '{"index": {"_index": "a"}}\n{|}', null, true);
    expect(src).toBeNull();
    const upd = await at('POST', '/_bulk', '{"update": {"_id": "1"}}\n{|}', null, true);
    expect(labels(upd)).toEqual(expect.arrayContaining(['doc', 'upsert']));
    const next = await at('POST', '/_bulk', '{"delete": {"_id": "1"}}\n{|}', null, true);
    expect(labels(next)).toContain('index');
  });

  it('msearch: header lines and body lines alternate', async () => {
    const h = await at('POST', '/_msearch', '{|}', null, true);
    expect(labels(h)).toContain('index');
    const b = await at('POST', '/_msearch', '{"index": "a"}\n{|}', null, true);
    expect(labels(b)).toEqual(expect.arrayContaining(['query', 'size']));
  });

  it('ndjsonRoot is null for other endpoints', () => {
    expect(ndjsonRoot(catalog, 'search', [])).toBeNull();
  });
});

describe('versions', () => {
  it('labels a single-major entry and nothing else', () => {
    expect(maskLabel(1)).toBe('8 only');
    expect(maskLabel(2)).toBe('9 only');
    expect(maskLabel(3)).toBe('');
    expect(maskLabel(undefined)).toBe('');
  });

  it('parses descriptors', () => {
    expect(parseType('arr:obj:QueryContainer')).toEqual([{ k: 'obj', id: 'QueryContainer', arr: true }]);
    expect(parseType('enum:asc|desc')).toEqual([{ k: 'enum', v: ['asc', 'desc'] }]);
    expect(parseType('arr:(obj:A~enum:x|y)')).toEqual([{ k: 'obj', id: 'A', arr: true }, { k: 'enum', v: ['x', 'y'], arr: true }]);
    expect(parseType('map:field:obj:MatchQuery')).toEqual([{ k: 'map', key: 'field', of: [{ k: 'obj', id: 'MatchQuery' }] }]);
    expect(parseType('field~obj:SortOptions').map((a) => a.k)).toEqual(['field', 'obj']);
  });
});
