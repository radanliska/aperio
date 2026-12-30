/**
 * The Data explorer's API calls and pure helpers (ARCHITECTURE 5.38). Nothing here runs until a
 * screen calls it: the explorer is lazy. Mutations go through `request`, which adds the CSRF header.
 */
import type { DocColumn } from '../api-types/DocColumn';
import type { DocColumns } from '../api-types/DocColumns';
import type { DocDetail } from '../api-types/DocDetail';
import type { DocRefresh } from '../api-types/DocRefresh';
import type { DocRow } from '../api-types/DocRow';
import type { DocSearchMode } from '../api-types/DocSearchMode';
import type { DocWindow } from '../api-types/DocWindow';
import type { DocWriteRequest } from '../api-types/DocWriteRequest';
import type { DocWriteResult } from '../api-types/DocWriteResult';
import type { Column } from '../components/VirtualTable.svelte';
import type { ActionId } from './access';
import { api, request } from './api';
import { EM_DASH } from './format';
import { ariaSortOf, type SortDir, type SortKind } from './sorting';
import type { WindowResult } from './windowed.svelte';

/** The window the list asks for and the most the server lets a search reach (`index.max_result_window`). */
export const DOC_PAGE_SIZE = 200;
export const DOC_REACHABLE = 10_000;
/** At most this many mapping columns are asked for at once. */
export const MAX_DOC_COLUMNS = 30;
/** The three windows the screen keeps in memory. */
export const DOC_HELD_ROWS = DOC_PAGE_SIZE * 3;

export const SEARCH_MODES: ReadonlyArray<{ id: DocSearchMode; label: string; hint: string }> = [
  { id: 'simple', label: 'Simple', hint: 'Plain words; "quoted phrases", + and - and * as in a search engine. Never a syntax error.' },
  { id: 'query_string', label: 'Query string', hint: 'Lucene syntax: field:value, AND / OR / NOT, ranges, and so on. A syntax error is reported by Elasticsearch.' },
  { id: 'id', label: 'Document id', hint: 'One or more document ids separated by spaces or commas (up to 100).' },
];

/** The query of the document list (the `WindowedList` query). */
export interface DocListQuery {
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
  mode: DocSearchMode;
  /** Mapping columns to return, in table order (the pseudo columns `_id` and `_index` are never sent). */
  cols: string[];
  /** Bumped to reload every window (after a write, or on Refresh); it is not sent to the server. */
  nonce: number;
}

export function emptyDocQuery(cols: string[]): DocListQuery {
  return { sort: '', dir: 'asc', q: '', mode: 'simple', cols, nonce: 0 };
}

const enc = encodeURIComponent;
const base = (apiBase: string, target: string) => `${apiBase}/indices/${enc(target)}/docs`;

export const fetchDocColumns = (apiBase: string, target: string, signal?: AbortSignal) =>
  api.get<DocColumns>(`${base(apiBase, target)}/columns`, undefined, signal);

/** Query-string parameters of `GET .../docs`; defaults are left out. */
export function docWindowParams(query: DocListQuery, offset: number, limit: number): Record<string, string | number | undefined> {
  return {
    offset,
    limit,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    q: query.q.trim() || undefined,
    mode: query.q.trim() && query.mode !== 'simple' ? query.mode : undefined,
    cols: query.cols.length > 0 ? query.cols.join(',') : undefined,
  };
}

/** What the screen shows about the last window besides its rows. */
export interface DocWindowMeta {
  total: number;
  totalRelation: string;
  reachable: number;
  tookMs: number;
  timedOut: boolean;
  shardsFailed: number;
}

export function windowMeta(w: DocWindow): DocWindowMeta {
  return { total: w.total, totalRelation: w.total_relation, reachable: w.reachable, tookMs: w.took_ms, timedOut: w.timed_out, shardsFailed: w.shards_failed };
}

/**
 * The page fetcher of the `WindowedList`: live data has no snapshot version, so it is a constant
 * (the list is dropped by a query change or `refresh`, never by a version); `matched` is what can
 * be paged to (`reachable`), the exact total is in the meta.
 */
export function fetchDocPage(apiBase: string, target: string, onMeta: (m: DocWindowMeta) => void) {
  return async (query: DocListQuery, offset: number, limit: number, signal: AbortSignal): Promise<WindowResult<DocRow>> => {
    const w = await api.get<DocWindow>(base(apiBase, target), docWindowParams(query, offset, limit), signal);
    onMeta(windowMeta(w));
    return { version: 0, total: w.total, matched: w.reachable, offset: w.offset, rows: w.rows };
  };
}

/**
 * Why `id` cannot be a document id, or null. `.` and `..` would be dot segments of the URL.
 * `strict` (an id typed for an insert) also refuses whitespace around the id: it is never trimmed.
 */
export function docIdProblem(id: string, strict = false): string | null {
  if (id === '.' || id === '..') return 'A document id must not be . or ..';
  if (strict && id !== id.trim()) return 'The document id must not start or end with a space.';
  return null;
}

function checkId(id: string, strict = false): void {
  const problem = docIdProblem(id, strict);
  if (problem) throw new Error(problem);
}

export function fetchDoc(apiBase: string, target: string, row: Pick<DocRow, 'id' | 'index' | 'routing'>, signal?: AbortSignal) {
  checkId(row.id);
  return api.get<DocDetail>(`${base(apiBase, target)}/${enc(row.id)}`, { index: row.index, routing: row.routing }, signal);
}

export interface WriteOptions {
  refresh?: DocRefresh;
  signal?: AbortSignal;
}

/** Insert (`op_type=create`): the answer is 201; an existing id is a 409 and never overwrites. */
export function insertDoc(apiBase: string, target: string, body: { index: string; source: Record<string, unknown>; id?: string; routing?: string }, opts: WriteOptions = {}) {
  const req: DocWriteRequest = { index: body.index, source: body.source, confirmed: true };
  // The id is sent as typed (never trimmed); an empty one means "generate".
  if (body.id) {
    checkId(body.id, true);
    req.id = body.id;
  }
  if (body.routing) req.routing = body.routing;
  if (opts.refresh) req.refresh = opts.refresh;
  return request<DocWriteResult>(base(apiBase, target), { method: 'POST', body: req, signal: opts.signal });
}

/** Replace the `_source` of one document under the tokens of the version the editor opened. */
export function replaceDoc(apiBase: string, target: string, doc: DocDetail, source: Record<string, unknown>, opts: WriteOptions = {}) {
  checkId(doc.id);
  const req: DocWriteRequest = { index: doc.index, source, if_seq_no: doc.seq_no, if_primary_term: doc.primary_term, confirmed: true };
  if (doc.routing) req.routing = doc.routing;
  if (opts.refresh) req.refresh = opts.refresh;
  return request<DocWriteResult>(`${base(apiBase, target)}/${enc(doc.id)}`, { method: 'PUT', body: req, signal: opts.signal });
}

/** Delete one document (a body on DELETE: the tokens, the confirmation, and the id the user typed, which the server compares with the path). */
export function deleteDoc(apiBase: string, target: string, doc: DocDetail, typedId: string, opts: WriteOptions = {}) {
  checkId(doc.id);
  const req: DocWriteRequest = { index: doc.index, if_seq_no: doc.seq_no, if_primary_term: doc.primary_term, confirmed: true, confirm_id: typedId };
  if (doc.routing) req.routing = doc.routing;
  if (opts.refresh) req.refresh = opts.refresh;
  return request<DocWriteResult>(`${base(apiBase, target)}/${enc(doc.id)}`, { method: 'DELETE', body: req, signal: opts.signal });
}

// ---------------------------------------------------------------------------------------
// Columns
// ---------------------------------------------------------------------------------------

/** The sort key a click on the header of `col` sends, or null for a column that cannot be sorted. */
export function sortKeyOf(col: DocColumn): string | null {
  return col.sortable ? (col.sort_field ?? col.name) : null;
}

/** The header marker of an unsortable column: the server's reason, with a fallback. */
export function unsortableText(col: DocColumn): string {
  return col.unsortable_reason ?? 'This column cannot be sorted.';
}

export const PSEUDO_COLUMNS: readonly string[] = ['_id', '_index'];
export const isPseudoColumn = (name: string) => PSEUDO_COLUMNS.includes(name);

const NUMERIC_TYPES = new Set(['long', 'integer', 'short', 'byte', 'unsigned_long', 'double', 'float', 'half_float', 'scaled_float']);

/** Numbers and dates start descending (largest, newest first), text ascending. */
export function sortKindOf(col: DocColumn): SortKind {
  if (col.type === 'date' || col.type === 'date_nanos') return 'date';
  return NUMERIC_TYPES.has(col.type) ? 'number' : 'text';
}

/**
 * The table columns of the shared virtualized header: a sortable column carries the sort key the
 * server wants (`sort_field`), an unsortable one the explicit marker with the server's reason
 * (`exempt`, which the header exposes as `data-sort-exempt` and its tooltip).
 */
export function tableColumns(columns: readonly DocColumn[], visible: readonly string[]): Column[] {
  return shownColumns(columns, visible).map((c): Column => {
    const key = sortKeyOf(c);
    const width = c.name === '_id' ? 'minmax(220px, 1.2fr)' : c.name === '_index' ? 'minmax(180px, 1fr)' : 'minmax(150px, 1fr)';
    const base: Column = { key: c.name, label: c.name, width };
    if (key === null) return { ...base, exempt: unsortableText(c) };
    return { ...base, sort: key, kind: sortKindOf(c) };
  });
}

/** `aria-sort` of a column header for the current sort (undefined for an unsortable column: no sort state to announce). */
export function columnAriaSort(col: Column, sort: string, dir: SortDir): 'ascending' | 'descending' | 'none' | undefined {
  return col.sort ? ariaSortOf({ sort, dir }, col.sort) : undefined;
}

/** The columns shown first: the server's `default_visible` ones. */
export function defaultVisible(columns: readonly DocColumn[]): string[] {
  return columns.filter((c) => c.default_visible).map((c) => c.name);
}

/** The mapping columns among `names` (what `cols` carries), at most `MAX_DOC_COLUMNS`. */
export function colsParam(names: readonly string[]): string[] {
  return names.filter((n) => !isPseudoColumn(n)).slice(0, MAX_DOC_COLUMNS);
}

/** The columns to draw in `order` of the mapping: `_id` always, `_index` when the server lists it, then the chosen ones. */
export function shownColumns(columns: readonly DocColumn[], visible: readonly string[]): DocColumn[] {
  const chosen = new Set(visible);
  return columns.filter((c) => isPseudoColumn(c.name) || chosen.has(c.name));
}

/** Toggling a column of the chooser: at most `MAX_DOC_COLUMNS` mapping columns; the pseudo columns cannot be hidden. */
export function toggleColumn(visible: readonly string[], name: string): string[] {
  if (isPseudoColumn(name)) return [...visible];
  if (visible.includes(name)) return visible.filter((n) => n !== name);
  return colsParam(visible).length >= MAX_DOC_COLUMNS ? [...visible] : [...visible, name];
}

// ---------------------------------------------------------------------------------------
// Cells and counts
// ---------------------------------------------------------------------------------------

/** The text of one table cell: the value as text (objects as compact JSON), a dash when absent, a mark when cut. */
export function cellText(row: DocRow, name: string): string {
  if (name === '_id') return row.id;
  if (name === '_index') return row.index;
  if (!Object.prototype.hasOwnProperty.call(row.fields, name)) return EM_DASH;
  const v = row.fields[name];
  const text = v === null ? 'null' : typeof v === 'string' ? v : typeof v === 'object' ? JSON.stringify(v) : String(v);
  return row.truncated.includes(name) ? `${text}…` : text;
}

export function isCut(row: DocRow, name: string): boolean {
  return row.truncated.includes(name);
}

/** "1,234 documents" or "10,000+ documents" for the count line. */
export function countLabel(meta: DocWindowMeta | null, fmt: (n: number) => string): string {
  if (!meta) return '';
  const n = meta.totalRelation === 'gte' ? `${fmt(meta.total > DOC_REACHABLE ? DOC_REACHABLE : meta.total)}+` : fmt(meta.total);
  return `${n} ${meta.total === 1 && meta.totalRelation !== 'gte' ? 'document' : 'documents'}`;
}

/** True when more documents match than paging can reach (the UI says to narrow the search or change the sort). */
export function beyondReach(meta: DocWindowMeta | null): boolean {
  return meta !== null && (meta.totalRelation === 'gte' || meta.total > meta.reachable);
}

// ---------------------------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------------------------

/**
 * True when `typed` is the document id, exactly: ids are case sensitive, so a case-insensitive
 * match (as for names of indices) would let `A1` confirm the deletion of `a1`. Pasting works.
 */
export function deleteConfirmed(id: string, typed: string): boolean {
  return id !== '' && typed === id;
}

/** Why a document cannot be edited (the viewer stays and Delete is still possible), or null. */
export function editBlockReason(doc: DocDetail | null, writeAllowed: boolean): string | null {
  if (!doc) return null;
  if (!writeAllowed) return 'The administrator turned off editing in the Data explorer.';
  if (doc.edit_blocked) return doc.edit_blocked;
  if (doc.lossy_numbers) return 'The document holds a number the browser cannot keep exactly (an integer above 2^53 or a decimal with more than 15 digits); saving it here would round it. Use the REST console to edit it.';
  return null;
}

export type ParsedSource = { ok: true; source: Record<string, unknown> } | { ok: false; message: string };

/** The editor text as a document: a JSON object. */
export function parseSource(text: string): ParsedSource {
  let v: unknown;
  try {
    v = JSON.parse(text);
  } catch (e) {
    return { ok: false, message: e instanceof Error ? e.message : 'Not valid JSON.' };
  }
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return { ok: false, message: 'A document must be a JSON object.' };
  return { ok: true, source: v as Record<string, unknown> };
}

/** The message above the editor after a 409 on save (the server's own sentence when it has one). */
export const CONFLICT_FALLBACK = 'The document was changed by someone else after you opened it. Reload it to see the current version; your edit was not saved.';

/** The Data explorer's action ids (`web/src/lib/access.ts`) for the permission guidance. */
export const DOC_ACTIONS: Readonly<Record<'read' | 'insert' | 'edit' | 'delete', ActionId>> = {
  read: 'docs.read' as ActionId,
  insert: 'docs.insert' as ActionId,
  edit: 'docs.edit' as ActionId,
  delete: 'docs.delete' as ActionId,
};
