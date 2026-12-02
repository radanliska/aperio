/**
 * Pure logic of the "Search analysis" screen: the wording of findings and caveats, number and time
 * formatting, query building, the inspector's request check, and flattening of profile trees. No
 * DOM and no stores, so it can be unit tested on its own.
 */
import type { FindingSeverity } from '../api-types/FindingSeverity';
import type { ProfileNode } from '../api-types/ProfileNode';
import type { ProfileRequest } from '../api-types/ProfileRequest';
import type { QueryFinding } from '../api-types/QueryFinding';
import type { SearchShape } from '../api-types/SearchShape';
import type { SearchShapesResponse } from '../api-types/SearchShapesResponse';
import type { SlowlogResponse } from '../api-types/SlowlogResponse';
import type { SlowlogThresholdsResponse } from '../api-types/SlowlogThresholdsResponse';
import { EM_DASH, formatInt } from './format';
import { lintJson } from './jsonlint';
import { formatDuration } from './opsinsight';
import type { SortDir } from './sorting';

export type Query = Record<string, string | number>;

/** Shapes and index rows the server serves at most. */
export const MAX_LIMIT = 100;
/** Shortest auto refresh of the live shapes, in ms. */
export const MIN_SHAPES_REFRESH_MS = 5000;

// ---------------------------------------------------------------- findings

const SEVERITY_RANK: Record<FindingSeverity, number> = { crit: 0, warn: 1, info: 2 };

export function severityLabel(s: FindingSeverity): string {
  return s === 'crit' ? 'Critical' : s === 'warn' ? 'Warning' : 'Note';
}

/** Most serious first; the server order is kept within one severity. */
export function sortQueryFindings(list: readonly QueryFinding[]): QueryFinding[] {
  return list
    .map((f, i) => ({ f, i }))
    .sort((a, b) => SEVERITY_RANK[a.f.severity] - SEVERITY_RANK[b.f.severity] || a.i - b.i)
    .map((x) => x.f);
}

function num(n: number | null | undefined): string {
  return n === null || n === undefined ? '' : formatInt(Math.round(n));
}

/** The sentence for a finding: what is wrong and what to do. The path, when there is one, is shown by the caller. */
export function findingSentence(f: QueryFinding): string {
  const v = num(f.value);
  const l = num(f.limit);
  switch (f.code) {
    case 'leading_wildcard':
      return 'A wildcard that starts with * or ? cannot use the term index and has to scan every term of the field. Index the reversed text, use an ngram or wildcard field type, or search by prefix.';
    case 'wildcard_query':
      return 'A wildcard query is slow on large fields. Prefer a prefix query, a keyword field with a term query, or the wildcard field type.';
    case 'regexp_query':
      return 'A regexp query is expensive. Use it only on small keyword fields, or replace it with a prefix or term query.';
    case 'script_query':
      return 'A script query runs a script for every candidate document. Move the condition into the query DSL or into an indexed field.';
    case 'script_score':
      return 'A script_score runs a script for every matching document. Narrow the matching set with a filter first, or precompute the score into a field.';
    case 'script_other':
      return 'A script in a sort, a script field, or an aggregation runs for every document it touches. Precompute the value at index time when you can.';
    case 'query_string_many_fields':
      return `A query_string or multi_match over ${v ? `${v} fields` : 'many fields (or a * pattern)'} expands to a query per field. List only the fields you need${l ? ` (more than ${l} is slow)` : ''}.`;
    case 'query_string_default_fields':
      return 'A query_string without fields searches every field by default. Name the fields to search.';
    case 'deep_pagination':
      return f.severity === 'crit'
        ? `from + size is ${v}: above ${l}, Elasticsearch refuses it unless index.max_result_window was raised. Use search_after with a point in time instead.`
        : `Paging this deep (from + size is ${v}) makes every shard collect and sort that many hits. Use search_after with a point in time.`;
    case 'huge_size':
      return `size is ${v}: a big page costs memory on every shard and in the response. Fetch fewer hits, or page with search_after.`;
    case 'big_terms_list':
      return `A terms query with ${v} values is heavy to parse and to run (the guide is under ${l}). Use a terms lookup, a join at index time, or filter in the application.`;
    case 'join_query':
      return 'has_child, has_parent, and parent_id joins are much slower than a flat query. Denormalize the data when you can.';
    case 'nested_query':
      return 'A nested query is slower than a flat one. Fine when needed; consider flattening if the nested objects are always searched together.';
    case 'big_terms_agg':
      return `A terms aggregation with size ${v} builds a huge bucket list on every shard${f.severity === 'crit' ? ` (above ${l}, consider a composite aggregation to page through the buckets)` : ''}. Use a smaller size or a composite aggregation.`;
    case 'must_instead_of_filter':
      return `${v ? `The ${v} clause${f.value === 1 ? '' : 's'}` : 'The clauses'} in must only match, they do not need a score. Move them to filter: filters skip scoring and are cached.`;
    case 'search_all_indices':
      return 'The search targets every index. Name the indices or a narrow pattern: every shard of the cluster is searched otherwise.';
    case 'many_indices':
      return `The search targets ${v} indices or patterns (the guide is under ${l}). Every shard of every one is searched; narrow it down or use an alias.`;
    case 'exact_total_hits':
      return 'track_total_hits: true counts every match exactly, which cannot stop early. Use false, or a number such as 10000, unless you need the exact total.';
    case 'track_total_hits_unset':
      return `With size ${v} and no track_total_hits, Elasticsearch still counts up to 10,000 matches. Set track_total_hits to false if the total is not shown.`;
    case 'full_source':
      return `Returning ${v} full documents. Restrict the fields with _source filtering or fields when you only need some of them.`;
    case 'aggs_with_hits':
      return 'The request has aggregations and also fetches hits (size is not 0). Set size to 0 when only the aggregations are used.';
    default:
      return f.code;
  }
}

/** Where a finding sits in the query, for display (a dash when it is about the request as a whole). */
export function findingPath(f: QueryFinding): string {
  return f.path ?? EM_DASH;
}

// ---------------------------------------------------------------- caveats

/** One sentence per caveat code of the shapes answer. */
export function caveatSentence(code: string): string {
  switch (code) {
    case 'only_running_searches':
      return 'Only searches that are running at the moment of a sample are seen. Short queries are missed, and Elasticsearch keeps no history of past queries.';
    case 'truncated_sources':
      return 'Some request sources were cut short; those shapes are built from the part that was visible.';
    case 'no_source':
      return 'Some running searches had no request source in the task list (for example a request without a body), so they are not counted.';
    case 'tasks_truncated':
      return 'The task list was longer than the server keeps; some searches are missing.';
    case 'few_samples':
      return 'Only a few samples so far. Leave this page open (with auto refresh on) to see more.';
    default:
      return code;
  }
}

/** The coverage line: how many samples, over how long, and how many searches the last one had. */
export function coverageText(r: Pick<SearchShapesResponse, 'sample_count' | 'span_s' | 'searches_in_last_sample'>): string {
  const samples = `${formatInt(r.sample_count)} ${r.sample_count === 1 ? 'sample' : 'samples'}`;
  const span = r.sample_count > 1 ? ` over ${formatDuration(r.span_s * 1000)}` : '';
  const last = `${formatInt(r.searches_in_last_sample)} ${r.searches_in_last_sample === 1 ? 'search' : 'searches'} running in the last sample`;
  return `${samples}${span}; ${last}.`;
}

// ---------------------------------------------------------------- shapes

export type ShapeSortKey = 'count' | 'total_ms' | 'max_ms';
export const SHAPE_SORTS: ReadonlyArray<{ id: ShapeSortKey; label: string }> = [
  { id: 'count', label: 'Seen most' },
  { id: 'total_ms', label: 'Total time' },
  { id: 'max_ms', label: 'Longest' },
];

export function buildShapesQuery(sort: ShapeSortKey, limit: number): Query {
  return { sort, limit: Math.max(1, Math.min(MAX_LIMIT, Math.floor(limit))) };
}

/** `a, b and 3 more` for a list the server cut at `shown` out of `total`. */
export function listText(items: readonly string[], total = items.length): string {
  if (items.length === 0) return EM_DASH;
  const more = total - items.length;
  return more > 0 ? `${items.join(', ')} and ${formatInt(more)} more` : items.join(', ');
}

/** Pretty text of a masked shape (the server sends it compact). */
export function prettyShape(example: string): string {
  try {
    return JSON.stringify(JSON.parse(example), null, 2);
  } catch {
    return example;
  }
}

/** Auto refresh interval of the live shapes: the top bar's interval, never faster than 5 s; 0 while it is off. */
export function shapesRefreshMs(refreshMs: number): number {
  return refreshMs > 0 ? Math.max(MIN_SHAPES_REFRESH_MS, refreshMs) : 0;
}

// ---------------------------------------------------------------- index stats

/** The server sort keys of the index table: one per column. */
export type IndexSortKey = 'index' | 'avg_ms' | 'queries' | 'query_ms' | 'fetches' | 'fetch_ms' | 'scrolls' | 'open_contexts';

export interface IndexStatsState {
  sort: IndexSortKey;
  dir: SortDir;
  q: string;
  limit: number;
}

export function initialIndexStatsState(): IndexStatsState {
  return { sort: 'avg_ms', dir: 'desc', q: '', limit: 25 };
}

export function buildIndexStatsQuery(s: IndexStatsState): Query {
  const out: Query = { sort: s.sort, dir: s.dir, limit: Math.max(1, Math.min(MAX_LIMIT, Math.floor(s.limit))) };
  if (s.q.trim()) out['q'] = s.q.trim();
  return out;
}

/** Average time per event in ms with the unit chosen by size; a dash for no events. */
export function formatAvgMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return EM_DASH;
  if (ms < 10) return `${ms.toFixed(2)} ms`;
  return formatDuration(ms);
}

/** Hit ratio as a percentage; a dash when there were neither hits nor misses. */
export function formatHitRatio(percent: number | null | undefined): string {
  if (percent === null || percent === undefined || !Number.isFinite(percent)) return EM_DASH;
  return `${percent < 10 ? percent.toFixed(1) : Math.round(percent)}%`;
}

/** Words for a hit ratio, so color is never the only signal. */
export function hitRatioWord(percent: number | null | undefined): string {
  if (percent === null || percent === undefined) return 'no data';
  return percent >= 80 ? 'good' : percent >= 40 ? 'fair' : 'poor';
}

// ---------------------------------------------------------------- inspector

export const MAX_QUERY_BYTES = 64 * 1024;

export const EXAMPLE_QUERY = `{
  "query": {
    "bool": {
      "filter": [
        { "term": { "status": "error" } }
      ]
    }
  },
  "size": 10
}`;

export type BuiltRequest = { ok: true; body: ProfileRequest } | { ok: false; error: string };

/** Checks the indices and the JSON text and builds the request body. The server checks everything again. */
export function buildProfileRequest(indices: string, text: string): BuiltRequest {
  const names = indices
    .split(',')
    .map((s) => s.trim())
    .filter((s) => s !== '');
  if (names.length === 0) return { ok: false, error: 'Enter the indices to search, for example logs-* (comma separated).' };
  if (!names.every((n) => /^[A-Za-z0-9._*][A-Za-z0-9._*-]*$/.test(n))) {
    return { ok: false, error: 'Indices may only contain letters, digits, . _ - and *, separated by commas.' };
  }
  const lint = lintJson(text);
  if (lint.empty) return { ok: false, error: 'Paste a search body (a JSON object).' };
  if (!lint.ok) return { ok: false, error: `The query is not valid JSON: line ${lint.line}, column ${lint.column}: ${lint.message}.` };
  if (new Blob([text]).size > MAX_QUERY_BYTES) return { ok: false, error: 'The query is larger than 64 KB.' };
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return { ok: false, error: 'The query is not valid JSON.' };
  }
  if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) return { ok: false, error: 'The query must be a JSON object.' };
  return { ok: true, body: { indices: names.join(','), query: parsed as Record<string, unknown> } };
}

/** Nanoseconds as a readable time. */
export function formatNs(ns: number | null | undefined): string {
  if (ns === null || ns === undefined || !Number.isFinite(ns) || ns < 0) return EM_DASH;
  if (ns < 1_000) return `${Math.round(ns)} ns`;
  if (ns < 1_000_000) return `${(ns / 1_000).toFixed(ns < 10_000 ? 1 : 0)} µs`;
  if (ns < 1_000_000_000) return `${(ns / 1_000_000).toFixed(ns < 10_000_000 ? 2 : ns < 100_000_000 ? 1 : 0)} ms`;
  return formatDuration(ns / 1_000_000);
}

/** Share of `total` in percent, one decimal under 10; a dash when the total is zero. */
export function sharePercent(part: number, total: number): string {
  if (!(total > 0)) return EM_DASH;
  const p = (part * 100) / total;
  return `${p < 10 ? p.toFixed(1) : Math.round(p)}%`;
}

/** `shard 3 of logs-1 on node-a`. */
export function shardLabel(s: { index: string; shard: number | null; node: string }): string {
  const shard = s.shard === null ? '' : ` [${s.shard}]`;
  return `${s.index}${shard} on ${s.node || EM_DASH}`;
}

export interface TreeRow {
  node: ProfileNode;
  depth: number;
  /** Stable key within one tree, such as `0.2.1`. */
  key: string;
  hasChildren: boolean;
  expanded: boolean;
}

/** The rows of a profile tree in display order; a node's children follow it while it is expanded. */
export function flattenTree(
  roots: readonly ProfileNode[],
  expanded: ReadonlySet<string>,
  prefix = '',
  /** Orders the children of one parent: the positions of `nodes` in the order to show (keys keep the original positions). */
  order?: (nodes: readonly ProfileNode[]) => number[],
): TreeRow[] {
  const out: TreeRow[] = [];
  const walk = (nodes: readonly ProfileNode[], depth: number, base: string): void => {
    (order ? order(nodes) : nodes.map((_, i) => i)).forEach((i) => {
      const node = nodes[i]!;
      const key = base === '' ? String(i) : `${base}.${i}`;
      const hasChildren = node.children.length > 0;
      const open = hasChildren && expanded.has(prefix + key);
      out.push({ node, depth, key, hasChildren, expanded: open });
      if (open) walk(node.children, depth + 1, key);
    });
  };
  walk(roots, 0, '');
  return out;
}

/** All keys of nodes that have children, so a whole tree can be opened at once. */
export function allBranchKeys(roots: readonly ProfileNode[], prefix = ''): string[] {
  const out: string[] = [];
  const walk = (nodes: readonly ProfileNode[], base: string): void => {
    nodes.forEach((node, i) => {
      const key = base === '' ? String(i) : `${base}.${i}`;
      if (node.children.length > 0) {
        out.push(prefix + key);
        walk(node.children, key);
      }
    });
  };
  walk(roots, '');
  return out;
}

/** `Name 0.31 ms, other 0.1 ms` for the largest breakdown items of a node. */
export function breakdownText(node: ProfileNode): string {
  return node.breakdown.map((b) => `${b.name} ${formatNs(b.ns)}`).join(', ');
}

// ---------------------------------------------------------------- slow log

/** Windows of the slow-log selector, in hours. */
export const SLOWLOG_HOURS: ReadonlyArray<{ hours: number; label: string }> = [
  { hours: 1, label: '1 h' },
  { hours: 6, label: '6 h' },
  { hours: 24, label: '24 h' },
  { hours: 72, label: '3 d' },
  { hours: 168, label: '7 d' },
];
export const DEFAULT_SLOWLOG_HOURS = 24;

export function buildSlowlogQuery(hours: number, sort: ShapeSortKey, limit: number): Query {
  const h = Number.isFinite(hours) ? Math.max(1, Math.min(720, Math.floor(hours))) : DEFAULT_SLOWLOG_HOURS;
  return { hours: h, sort, limit: Math.max(1, Math.min(MAX_LIMIT, Math.floor(limit))) };
}

/** The TOML that switches the slow-log source on, with the Filebeat field names spelled out. */
export const SLOWLOG_TOML = `[search_analysis]
slowlog_index = "filebeat-*"          # index pattern that holds the slow-log documents
slowlog_time_field = "@timestamp"
slowlog_source_field = "elasticsearch.slowlog.source"
slowlog_took_field = "elasticsearch.slowlog.took"
slowlog_took_unit = "ms"              # unit of a plain number in the took field: ns, us, ms, s
slowlog_index_field = "elasticsearch.index.name"
slowlog_node_field = "elasticsearch.node.name"`;

/** One sentence for a reason code of an unavailable slow log. */
export function slowlogReasonSentence(reason: string | null | undefined, pattern?: string | null): string {
  const p = pattern ? ` (${pattern})` : '';
  switch (reason) {
    case 'not_configured':
      return 'The slow-log source is not configured. Elasticsearch writes the search slow log to files, so Aperio can only read it from an index that Filebeat (the elasticsearch module) or Elastic Agent fills. Add this to the configuration file and restart Aperio:';
    case 'forbidden':
      return `Your Elasticsearch account may not read the slow-log index${p}. It needs the read privilege on it.`;
    case 'not_found':
      return `The slow-log index${p} does not exist on this cluster. Check slowlog_index in the configuration and that the shipper writes there.`;
    default:
      return `The slow log cannot be read${reason ? ` (${reason})` : ''}.`;
  }
}

/** The cap and unusable-document notes of a slow-log answer, as sentences. */
export function slowlogNotes(r: Pick<SlowlogResponse, 'capped' | 'cap' | 'documents' | 'unparsed' | 'hours'>): string[] {
  const out: string[] = [];
  if (r.capped) {
    out.push(`The window held more than ${formatInt(r.cap)} slow-log documents: only the ${formatInt(r.cap)} most recent are used, so the counts cover a shorter time than the last ${formatHours(r.hours)}.`);
  }
  if (r.unparsed > 0) {
    out.push(`${formatInt(r.unparsed)} of ${formatInt(r.documents)} documents could not be used (no request source, no took, or the source is not JSON).`);
  }
  return out;
}

export function formatHours(hours: number): string {
  if (hours < 48) return `${hours} ${hours === 1 ? 'hour' : 'hours'}`;
  return `${Math.round(hours / 24)} days`;
}

/** Average logged took of a slow-log shape in ms. */
export function avgTookMs(s: Pick<SearchShape, 'count' | 'total_ms'>): number | null {
  return s.count > 0 ? s.total_ms / s.count : null;
}

// ---------------------------------------------------------------- slow-log thresholds

export const THRESHOLD_PREFIX = 'index.search.slowlog.';
/** The keys the helper lists, with the example value to try. */
export const THRESHOLD_KEYS: ReadonlyArray<{ key: string; example: string }> = [
  { key: 'index.search.slowlog.threshold.query.warn', example: '10s' },
  { key: 'index.search.slowlog.threshold.query.info', example: '5s' },
  { key: 'index.search.slowlog.threshold.query.debug', example: '2s' },
  { key: 'index.search.slowlog.threshold.query.trace', example: '500ms' },
  { key: 'index.search.slowlog.threshold.fetch.warn', example: '10s' },
  { key: 'index.search.slowlog.threshold.fetch.info', example: '5s' },
  { key: 'index.search.slowlog.threshold.fetch.debug', example: '2s' },
  { key: 'index.search.slowlog.threshold.fetch.trace', example: '500ms' },
];

/** An exact index name: no wildcard, no list. Returns an error sentence, or null when it is fine. */
export function checkThresholdIndex(name: string): string | null {
  const n = name.trim();
  if (n === '') return 'Enter the name of one index.';
  if (/[*,\s]/.test(n)) return 'Enter one exact index name, without wildcards or commas.';
  if (n.length > 255 || n === '.' || n === '..' || /^[_+-]/.test(n) || !/^[A-Za-z0-9._-]+$/.test(n)) {
    return 'Index names may only contain letters, digits, . _ - and cannot start with _ - or +.';
  }
  return null;
}

export interface ThresholdRow {
  key: string;
  /** The value Elasticsearch uses, or null when the slow log is off for it. */
  value: string | null;
  /** The index sets it; false means the Elasticsearch default (off). */
  explicit: boolean;
  example: string;
}

/** A threshold of -1 (or none) means the slow log is off for that level. */
export function thresholdOn(value: string | null | undefined): boolean {
  return value !== null && value !== undefined && value.trim() !== '' && value.trim() !== '-1';
}

/** The eight threshold keys in a fixed order, from the answer (a key the answer lacks is off by default). */
export function thresholdRows(r: Pick<SlowlogThresholdsResponse, 'settings'>): ThresholdRow[] {
  const byKey = new Map(r.settings.map((s) => [s.key, s]));
  return THRESHOLD_KEYS.map(({ key, example }) => {
    const s = byKey.get(key);
    return { key, value: s && thresholdOn(s.value) ? (s.value ?? null) : null, explicit: s?.explicit ?? false, example };
  });
}

/** Display text of a threshold value. */
export function thresholdText(row: Pick<ThresholdRow, 'value'>): string {
  return thresholdOn(row.value) ? (row.value as string) : 'off (-1)';
}
