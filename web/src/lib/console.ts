/**
 * Pure helpers of the REST console: the method and path rules the UI mirrors from the server
 * (which enforces them: ARCHITECTURE 5.17), the confirmation rule, the `curl` builder, and the
 * examples.
 */
import type { LintMode } from './jsonlint';

export const METHODS = ['GET', 'POST', 'PUT', 'DELETE', 'HEAD'] as const;
export type ConsoleMethod = (typeof METHODS)[number];

/** The longest body shown as pretty-printed, highlighted JSON; longer ones are shown as plain text. */
export const PRETTY_LIMIT_BYTES = 2 * 1024 * 1024;

/** Characters of the body shown in the confirmation dialog. */
export const CONFIRM_BODY_CHARS = 600;

export function normalizeMethod(text: string): ConsoleMethod | null {
  const upper = text.trim().toUpperCase();
  return (METHODS as readonly string[]).includes(upper) ? (upper as ConsoleMethod) : null;
}

/** HEAD has no body; everything else may carry one (a GET search does). */
export function allowsBody(method: ConsoleMethod): boolean {
  return method !== 'HEAD';
}

/** The path without its query. */
export function pathPart(path: string): string {
  const q = path.indexOf('?');
  return q === -1 ? path : path.slice(0, q);
}

/** The non-empty segments of the path part, percent-decoded once and lower-cased (as the server reads them). */
export function segmentsOf(path: string): string[] {
  return pathPart(path)
    .split('/')
    .filter((s) => s !== '')
    .map((s) => {
      try {
        return decodeURIComponent(s).toLowerCase();
      } catch {
        return s.toLowerCase();
      }
    });
}

/** True for the bulk-style endpoints whose body is NDJSON: `_bulk`, `_msearch`, `_msearch/template`. */
export function isNdjsonPath(path: string): boolean {
  const segs = segmentsOf(path);
  const last = segs[segs.length - 1];
  if (last === '_bulk' || last === '_msearch') return true;
  return segs.length >= 2 && segs[segs.length - 2] === '_msearch' && last === 'template';
}

export function bodyMode(path: string): Exclude<LintMode, 'text'> {
  return isNdjsonPath(path) ? 'ndjson' : 'json';
}

export type ConfirmReason = 'delete' | 'delete_by_query';

/** Why a request needs the user's confirmation, or null: method DELETE, or a `_delete_by_query` segment. The server refuses these without `confirmed: true`. */
export function confirmReason(method: ConsoleMethod, path: string): ConfirmReason | null {
  if (segmentsOf(path).includes('_delete_by_query')) return 'delete_by_query';
  if (method === 'DELETE') return 'delete';
  return null;
}

export function needsConfirmation(method: ConsoleMethod, path: string): boolean {
  return confirmReason(method, path) !== null;
}

/** First `max` characters of a body for the confirmation dialog, with a marker when it was cut. */
export function bodyPreview(body: string, max = CONFIRM_BODY_CHARS): { text: string; cut: boolean } {
  if (body.length <= max) return { text: body, cut: false };
  return { text: body.slice(0, max), cut: true };
}

/**
 * Splits a pasted request line such as `GET /_cat/indices?v` (the Kibana form) into the method and
 * the path. Text that does not start with a method word is a plain path.
 */
export function splitRequestLine(text: string): { method: ConsoleMethod | null; path: string } {
  const trimmed = text.trim();
  const m = /^([A-Za-z]+)\s+(\S.*)$/.exec(trimmed);
  if (m) {
    const method = normalizeMethod(m[1]!);
    if (method) return { method, path: m[2]!.trim() };
  }
  return { method: null, path: trimmed };
}

/** The status classes the response header is colored by. */
export type StatusClass = 'ok' | 'redirect' | 'client' | 'server' | 'other';

export function statusClass(status: number): StatusClass {
  if (status >= 200 && status < 300) return 'ok';
  if (status >= 300 && status < 400) return 'redirect';
  if (status >= 400 && status < 500) return 'client';
  if (status >= 500 && status < 600) return 'server';
  return 'other';
}

/** The messages of the `Warning` header (values joined with a newline), without the code, agent, and date: `299 Elasticsearch-8.15.0-abc "text" "date"` gives `text`. */
export function warningMessages(header: string | undefined): string[] {
  if (!header) return [];
  return header
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line !== '')
    .map((line) => {
      const m = /^\d{3}\s+\S+\s+"((?:[^"\\]|\\.)*)"/.exec(line);
      return m ? m[1]!.replace(/\\(.)/g, '$1') : line;
    });
}

/** Quotes a value for a POSIX shell in single quotes. */
export function shellQuote(value: string): string {
  return `'${value.replace(/'/g, `'\\''`)}'`;
}

/** The placeholder for the cluster address in a copied `curl` command: the address of a predefined cluster is not sent to the browser. */
export const CURL_URL_PLACEHOLDER = 'https://ES_HOST:9200';
/** `-u USER:` leaves the password out: curl asks for it. No secret is ever put in the command. */
export const CURL_USER_PLACEHOLDER = 'USER';

export interface CurlOptions {
  method: ConsoleMethod;
  path: string;
  body: string;
  /** The cluster has certificate verification disabled: add `-k`. */
  insecure?: boolean;
  baseUrl?: string;
}

/** A `curl` command for the request. It names the user as `USER:` (curl asks for the password) and holds no credential of the session. */
export function buildCurl(opts: CurlOptions): string {
  const parts = ['curl'];
  if (opts.insecure) parts.push('-k');
  parts.push('-u', `${CURL_USER_PLACEHOLDER}:`);
  if (opts.method === 'HEAD') parts.push('-I');
  else parts.push('-X', opts.method);
  const url = `${(opts.baseUrl ?? CURL_URL_PLACEHOLDER).replace(/\/+$/, '')}${opts.path}`;
  parts.push(shellQuote(url));
  const body = opts.method === 'HEAD' ? '' : opts.body;
  if (body.trim() !== '') {
    const ndjson = isNdjsonPath(opts.path);
    parts.push('-H', shellQuote(ndjson ? 'Content-Type: application/x-ndjson' : 'Content-Type: application/json'));
    // NDJSON must keep its line breaks and end with one; --data-binary sends the text as it is.
    parts.push(ndjson ? '--data-binary' : '-d', shellQuote(ndjson && !body.endsWith('\n') ? `${body}\n` : body));
  }
  return parts.join(' ');
}

export interface Example {
  /** Shown in the examples list. */
  label: string;
  method: ConsoleMethod;
  path: string;
  body: string;
}

export const EXAMPLES: readonly Example[] = [
  { label: 'GET /_cluster/health', method: 'GET', path: '/_cluster/health', body: '' },
  { label: 'GET /_cat/indices?v', method: 'GET', path: '/_cat/indices?v', body: '' },
  { label: 'GET /_cat/nodes?v', method: 'GET', path: '/_cat/nodes?v', body: '' },
  { label: 'GET /_nodes/stats/jvm', method: 'GET', path: '/_nodes/stats/jvm', body: '' },
  {
    label: 'GET /_search',
    method: 'GET',
    path: '/_search',
    body: '{\n  "query": {\n    "match_all": {}\n  },\n  "size": 3\n}',
  },
  {
    label: 'GET /_cluster/allocation/explain',
    method: 'GET',
    path: '/_cluster/allocation/explain',
    body: '',
  },
  {
    label: 'POST /my-index/_bulk',
    method: 'POST',
    path: '/my-index/_bulk',
    body: '{ "index": { "_id": "1" } }\n{ "message": "hello" }\n',
  },
  {
    label: 'PUT /my-index (mappings and settings)',
    method: 'PUT',
    path: '/my-index',
    body: '{\n  "settings": {\n    "number_of_shards": 1,\n    "number_of_replicas": 1\n  },\n  "mappings": {\n    "properties": {\n      "@timestamp": { "type": "date" },\n      "message": { "type": "text" },\n      "host": { "type": "keyword" }\n    }\n  }\n}',
  },
  {
    label: 'PUT /my-index/_settings (replicas)',
    method: 'PUT',
    path: '/my-index/_settings',
    body: '{\n  "index": {\n    "number_of_replicas": 1\n  }\n}',
  },
  {
    label: 'PUT /my-index/_settings (refresh_interval)',
    method: 'PUT',
    path: '/my-index/_settings',
    body: '{\n  "index": {\n    "refresh_interval": "30s"\n  }\n}',
  },
  {
    label: 'PUT /my-index/_settings (ILM policy)',
    method: 'PUT',
    path: '/my-index/_settings',
    body: '{\n  "index": {\n    "lifecycle": {\n      "name": "my-policy"\n    }\n  }\n}',
  },
  {
    label: 'PUT /_index_template/my-template',
    method: 'PUT',
    path: '/_index_template/my-template',
    body: '{\n  "index_patterns": ["my-logs-*"],\n  "priority": 100,\n  "template": {\n    "settings": {\n      "number_of_shards": 1\n    },\n    "mappings": {\n      "properties": {\n        "@timestamp": { "type": "date" },\n        "message": { "type": "text" }\n      }\n    }\n  }\n}',
  },
  {
    label: 'PUT /_cluster/settings',
    method: 'PUT',
    path: '/_cluster/settings',
    body: '{\n  "persistent": {\n    "cluster.routing.allocation.enable": "all"\n  },\n  "transient": {\n    "cluster.routing.rebalance.enable": "all"\n  }\n}',
  },
  {
    label: 'POST /_aliases',
    method: 'POST',
    path: '/_aliases',
    body: '{\n  "actions": [\n    { "add": { "index": "my-index", "alias": "my-alias" } }\n  ]\n}',
  },
  {
    label: 'POST /_reindex',
    method: 'POST',
    path: '/_reindex',
    body: '{\n  "source": { "index": "my-index" },\n  "dest": { "index": "my-index-copy" }\n}',
  },
  {
    label: 'POST /my-index/_doc',
    method: 'POST',
    path: '/my-index/_doc',
    body: '{\n  "@timestamp": "2026-01-01T00:00:00Z",\n  "message": "hello"\n}',
  },
  {
    label: 'POST /_data_stream/_modify',
    method: 'POST',
    path: '/_data_stream/_modify',
    body: '{\n  "actions": [\n    { "add_backing_index": { "data_stream": "my-stream", "index": ".ds-my-stream-2026.01.01-000001" } }\n  ]\n}',
  },
  { label: 'POST /my-index/_forcemerge', method: 'POST', path: '/my-index/_forcemerge?max_num_segments=1', body: '' },
  {
    label: 'POST /my-index/_search',
    method: 'POST',
    path: '/my-index/_search',
    body: '{\n  "query": {\n    "match": { "message": "hello" }\n  },\n  "size": 10\n}',
  },
];
