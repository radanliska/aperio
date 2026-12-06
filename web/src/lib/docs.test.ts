import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DocColumn } from '../api-types/DocColumn';
import type { DocDetail } from '../api-types/DocDetail';
import type { DocRow } from '../api-types/DocRow';
import { CSRF_HEADER } from './api';
import {
  MAX_DOC_COLUMNS,
  beyondReach,
  cellText,
  colsParam,
  columnAriaSort,
  countLabel,
  defaultVisible,
  deleteConfirmed,
  deleteDoc,
  docIdProblem,
  fetchDoc,
  docWindowParams,
  editBlockReason,
  emptyDocQuery,
  insertDoc,
  parseSource,
  replaceDoc,
  tableColumns,
  toggleColumn,
} from './docs';
import { stubApi } from './testkit';

const col = (name: string, over: Partial<DocColumn> = {}): DocColumn => ({ name, type: 'keyword', sortable: true, default_visible: true, ...over });

const columns: DocColumn[] = [
  col('_id', { type: 'id', sortable: false, unsortable: 'id', unsortable_reason: 'Sorting on _id is turned off in Elasticsearch.' }),
  col('title', { type: 'text', sort_field: 'title.keyword' }),
  col('body', { type: 'text', sortable: false, unsortable: 'text', unsortable_reason: 'A text field is analyzed and has no doc values.' }),
  col('count', { type: 'long' }),
  col('stamp', { type: 'date', default_visible: false }),
];

describe('table columns and their header markers', () => {
  const cols = tableColumns(columns, defaultVisible(columns));

  it('sorts a sortable column by the server sort field, numbers and dates start descending', () => {
    expect(cols.find((c) => c.key === 'title')).toMatchObject({ sort: 'title.keyword', kind: 'text' });
    expect(cols.find((c) => c.key === 'count')).toMatchObject({ sort: 'count', kind: 'number' });
    expect(tableColumns(columns, ['stamp']).find((c) => c.key === 'stamp')).toMatchObject({ sort: 'stamp', kind: 'number' });
  });

  it('marks every unsortable column as exempt with the reason of the server, never silently', () => {
    const id = cols.find((c) => c.key === '_id');
    expect(id?.sort).toBeUndefined();
    expect(id?.exempt).toBe('Sorting on _id is turned off in Elasticsearch.');
    expect(cols.find((c) => c.key === 'body')?.exempt).toBe('A text field is analyzed and has no doc values.');
    // The rule: each column is either sortable or carries a non-empty reason.
    for (const c of cols) expect(Boolean(c.sort) || (c.exempt ?? '').length > 0, c.key).toBe(true);
  });

  it('falls back to a reason when the server sent none', () => {
    const c = tableColumns([col('x', { sortable: false })], ['x'])[0];
    expect(c?.exempt).toMatch(/cannot be sorted/);
  });

  it('shows only the chosen columns, the pseudo columns always', () => {
    expect(tableColumns(columns, ['count']).map((c) => c.key)).toEqual(['_id', 'count']);
  });

  it('aria-sort follows the current sort and is absent for an unsortable column', () => {
    const title = cols.find((c) => c.key === 'title')!;
    const body = cols.find((c) => c.key === 'body')!;
    expect(columnAriaSort(title, 'title.keyword', 'asc')).toBe('ascending');
    expect(columnAriaSort(title, 'title.keyword', 'desc')).toBe('descending');
    expect(columnAriaSort(title, 'count', 'asc')).toBe('none');
    expect(columnAriaSort(body, 'title.keyword', 'asc')).toBeUndefined();
  });
});

describe('column chooser rules', () => {
  const many = Array.from({ length: 40 }, (_, i) => `f${i}`);

  it('never asks for the pseudo columns', () => {
    expect(colsParam(['_id', '_index', 'a'])).toEqual(['a']);
  });

  it('allows at most 30 mapping columns', () => {
    let v: string[] = [];
    for (const n of many) v = toggleColumn(v, n);
    expect(v).toHaveLength(MAX_DOC_COLUMNS);
    expect(toggleColumn(v, 'f35')).toEqual(v);
    expect(toggleColumn(v, 'f0')).toHaveLength(MAX_DOC_COLUMNS - 1);
  });

  it('cannot hide the id', () => {
    expect(toggleColumn(['a'], '_id')).toEqual(['a']);
  });
});

describe('window parameters', () => {
  it('leaves defaults out and sends the mode only with a search text', () => {
    const q = emptyDocQuery(['a', 'b']);
    expect(docWindowParams(q, 0, 200)).toEqual({ offset: 0, limit: 200, sort: undefined, dir: undefined, q: undefined, mode: undefined, cols: 'a,b' });
    expect(docWindowParams({ ...q, q: ' x ', mode: 'query_string', sort: 'a', dir: 'desc' }, 200, 200)).toMatchObject({ q: 'x', mode: 'query_string', sort: 'a', dir: 'desc', offset: 200 });
    expect(docWindowParams({ ...q, mode: 'id' }, 0, 200).mode).toBeUndefined();
  });
});

describe('cells and counts', () => {
  const row: DocRow = { index: 'ix', id: 'a/b', seq_no: 1, primary_term: 1, fields: { n: 5, o: { k: 1 }, s: 'text', nul: null }, truncated: ['s'] };

  it('shows values as text and a dash for an absent field', () => {
    expect(cellText(row, '_id')).toBe('a/b');
    expect(cellText(row, '_index')).toBe('ix');
    expect(cellText(row, 'n')).toBe('5');
    expect(cellText(row, 'o')).toBe('{"k":1}');
    expect(cellText(row, 'nul')).toBe('null');
    expect(cellText(row, 'gone')).toBe('—');
    expect(cellText(row, 's')).toBe('text…');
  });

  it('counts, flags the end of the reachable range', () => {
    const meta = (total: number, rel: string, reachable: number) => ({ total, totalRelation: rel, reachable, tookMs: 1, timedOut: false, shardsFailed: 0 });
    const fmt = (n: number) => String(n);
    expect(countLabel(meta(1, 'eq', 1), fmt)).toBe('1 document');
    expect(countLabel(meta(42, 'eq', 42), fmt)).toBe('42 documents');
    expect(countLabel(meta(10001, 'gte', 10000), fmt)).toBe('10000+ documents');
    expect(beyondReach(meta(42, 'eq', 42))).toBe(false);
    expect(beyondReach(meta(10001, 'gte', 10000))).toBe(true);
    expect(beyondReach(null)).toBe(false);
  });
});

describe('delete confirmation gating', () => {
  it('needs the id typed exactly, with its case', () => {
    expect(deleteConfirmed('Doc-1', 'Doc-1')).toBe(true);
    expect(deleteConfirmed('Doc-1', 'doc-1')).toBe(false);
    expect(deleteConfirmed('Doc-1', 'Doc-1 ')).toBe(false);
    expect(deleteConfirmed('Doc-1', '')).toBe(false);
    expect(deleteConfirmed('', '')).toBe(false);
  });

  it('works for an id that looks like a number', () => {
    expect(deleteConfirmed('007', '7')).toBe(false);
    expect(deleteConfirmed('007', '007')).toBe(true);
  });
});

describe('edit rules', () => {
  const doc = (over: Partial<DocDetail> = {}): DocDetail => ({ index: 'ix', id: '1', seq_no: 3, primary_term: 1, version: 2, source: { a: 1 }, source_bytes: 9, lossy_numbers: false, ...over });

  it('blocks editing for a read-only server, a blocked mapping, and lossy numbers, with a reason', () => {
    expect(editBlockReason(doc(), true)).toBeNull();
    expect(editBlockReason(doc(), false)).toMatch(/administrator/);
    expect(editBlockReason(doc({ edit_blocked: 'The index excludes fields from _source.' }), true)).toBe('The index excludes fields from _source.');
    expect(editBlockReason(doc({ lossy_numbers: true }), true)).toMatch(/2\^53/);
    expect(editBlockReason(null, true)).toBeNull();
  });

  it('accepts only a JSON object as a document', () => {
    expect(parseSource('{"a": 1}')).toEqual({ ok: true, source: { a: 1 } });
    expect(parseSource('[1]')).toMatchObject({ ok: false });
    expect(parseSource('"x"')).toMatchObject({ ok: false });
    expect(parseSource('{')).toMatchObject({ ok: false });
  });
});

describe('writes', () => {
  afterEach(() => vi.unstubAllGlobals());
  const detail: DocDetail = { index: 'ix-1', id: 'a/b c', seq_no: 7, primary_term: 2, version: 4, routing: 'r1', source: {}, source_bytes: 2, lossy_numbers: false };
  const ok = () => new Response(JSON.stringify({ op: 'update', index: 'ix-1', id: 'a/b c', result: 'updated', version: 5, seq_no: 8, primary_term: 2, refreshed: true, shards_successful: 1, shards_failed: 0 }), { status: 200, headers: { 'Content-Type': 'application/json' } });

  it('sends the tokens, the routing, the confirmation, and the CSRF header on a replace', async () => {
    const { calls } = stubApi(() => ok());
    await replaceDoc('api/c/mock', 'explorer-*', detail, { a: 2 }, { refresh: 'none' });
    const c = calls[0]!;
    expect(c.method).toBe('PUT');
    expect(c.path).toBe('api/c/mock/indices/explorer-*/docs/a%2Fb%20c');
    expect(c.headers[CSRF_HEADER]).toBeDefined();
    expect(c.body).toEqual({ index: 'ix-1', source: { a: 2 }, if_seq_no: 7, if_primary_term: 2, routing: 'r1', refresh: 'none', confirmed: true });
  });

  it('deletes with a body and the tokens', async () => {
    const { calls } = stubApi(() => ok());
    await deleteDoc('api/c/mock', 'ix-1', detail, 'a/b c');
    expect(calls[0]!.method).toBe('DELETE');
    expect(calls[0]!.body).toEqual({ index: 'ix-1', if_seq_no: 7, if_primary_term: 2, routing: 'r1', confirmed: true, confirm_id: 'a/b c' });
    expect(calls[0]!.headers[CSRF_HEADER]).toBeDefined();
  });

  it('inserts into the concrete index with an optional id and routing', async () => {
    const { calls } = stubApi(() => ok());
    await insertDoc('api/c/mock', 'explorer-*', { index: 'explorer-a', source: { x: 1 }, id: '', routing: '' });
    expect(calls[0]!.method).toBe('POST');
    expect(calls[0]!.body).toEqual({ index: 'explorer-a', source: { x: 1 }, confirmed: true });
    await insertDoc('api/c/mock', 'explorer-a', { index: 'explorer-a', source: { x: 1 }, id: 'n1', routing: 'r' });
    expect(calls[1]!.body).toEqual({ index: 'explorer-a', source: { x: 1 }, id: 'n1', routing: 'r', confirmed: true });
  });

  it('refuses the ids . and .. before any request, and whitespace around a new id', () => {
    const { calls } = stubApi(() => ok());
    expect(() => replaceDoc('api/c/mock', 'ix-1', { ...detail, id: '..' }, {})).toThrow();
    expect(() => deleteDoc('api/c/mock', 'ix-1', { ...detail, id: '.' }, '.')).toThrow();
    expect(() => fetchDoc('api/c/mock', 'ix-1', { id: '..', index: 'ix-1' })).toThrow();
    expect(() => insertDoc('api/c/mock', 'ix-1', { index: 'ix-1', source: {}, id: '.' })).toThrow();
    expect(() => insertDoc('api/c/mock', 'ix-1', { index: 'ix-1', source: {}, id: ' a' })).toThrow();
    expect(docIdProblem('a b')).toBeNull();
    expect(docIdProblem(' a ')).toBeNull();
    expect(docIdProblem(' a ', true)).not.toBeNull();
    expect(calls).toHaveLength(0);
  });
});
