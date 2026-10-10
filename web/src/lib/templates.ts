/**
 * Pure helpers of the Templates screen: the three kinds, list queries and sort rules, the name
 * check that mirrors the server's early validation (Elasticsearch has the last word), starter
 * bodies, clone naming, the body check, the structured summary of a template body, the paths and
 * request previews of the write review, and the components that use a component template. No
 * texts live here: problems are codes the components turn into sentences.
 */
import { refusalText } from './access';
import { ApiError } from './api';

export type TemplateKind = 'composable' | 'component' | 'legacy';

export const KINDS: readonly TemplateKind[] = ['composable', 'component', 'legacy'];

export interface TemplateListQuery {
  /** A `TemplateRow` column; empty keeps the default order (name). */
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
}

export const TEMPLATE_SORT_FIELDS: readonly string[] = [
  'name',
  'index_patterns',
  'priority',
  'order',
  'composed_of',
  'data_stream',
  'version',
  'has_meta',
  'allow_auto_create',
  'overlaps',
  'used_by',
];

export function emptyQuery(): TemplateListQuery {
  return { sort: '', dir: 'asc', q: '' };
}

/** Query-string parameters of `GET templates/{kind}`; an empty sort and filter are left out. */
export function templateParams(
  query: TemplateListQuery,
  offset: number,
  limit: number,
): Record<string, string | number | boolean | undefined> {
  return {
    offset,
    limit,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    q: query.q.trim() || undefined,
  };
}

/** Sort state after a click on a header: the same column flips the direction, a new one starts ascending. */
export function nextTemplateSort(
  current: { sort: string; dir: 'asc' | 'desc' },
  field: string,
): { sort: string; dir: 'asc' | 'desc' } {
  if (current.sort === field) return { sort: field, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  return { sort: field, dir: 'asc' };
}

// ---- names ----

export type NameProblem = 'empty' | 'too_long' | 'dot' | 'leading' | 'chars';

const FORBIDDEN = new Set([' ', '/', '\\', '*', '?', '"', '<', '>', '|', ',', '#']);

/** The same rules as the server: 1 to 255 bytes, not `.` or `..`, no control character or any of
 * space / \ * ? " < > | , #, not starting with `_`, `-`, or `+`. */
export function templateNameProblem(name: string): NameProblem | null {
  if (name === '') return 'empty';
  if (new TextEncoder().encode(name).length > 255) return 'too_long';
  if (name === '.' || name === '..') return 'dot';
  if (/^[_\-+]/.test(name)) return 'leading';
  for (const ch of name) {
    const code = ch.codePointAt(0) ?? 0;
    if (code < 0x20 || code === 0x7f || FORBIDDEN.has(ch)) return 'chars';
  }
  return null;
}

/** The name proposed for a clone. */
export function cloneName(name: string, taken: ReadonlySet<string> = new Set()): string {
  const base = `${name}-copy`;
  if (!taken.has(base)) return base;
  for (let n = 2; n < 1000; n++) {
    if (!taken.has(`${base}-${n}`)) return `${base}-${n}`;
  }
  return base;
}

// ---- starter bodies ----

export type StarterKind = 'composable' | 'datastream' | 'component';

const STARTERS: Record<StarterKind, unknown> = {
  composable: {
    index_patterns: ['my-index-*'],
    priority: 100,
    composed_of: [],
    template: {
      settings: { index: { number_of_shards: 1, number_of_replicas: 1 } },
      mappings: { properties: { '@timestamp': { type: 'date' } } },
      aliases: {},
    },
    _meta: { description: 'Describe what this template is for' },
  },
  datastream: {
    index_patterns: ['my-stream-*'],
    priority: 200,
    data_stream: {},
    composed_of: [],
    template: {
      settings: { index: { number_of_replicas: 1 } },
      mappings: { properties: { '@timestamp': { type: 'date' }, message: { type: 'text' } } },
    },
    _meta: { description: 'Describe what this template is for' },
  },
  component: {
    template: {
      settings: { index: { number_of_shards: 1 } },
      mappings: { properties: {} },
    },
    version: 1,
    _meta: { description: 'Describe what this component is for' },
  },
};

/** The text of a starter body, formatted like the editor shows it. */
export function starterBody(kind: StarterKind): string {
  return JSON.stringify(STARTERS[kind], null, 2);
}

// ---- the body ----

export type BodyCheck =
  | { ok: true; body: Record<string, unknown> }
  | { ok: false; problem: 'invalid_json' | 'not_object' };

/** The body in the editor as an object, or what is wrong with it. */
export function checkBody(text: string): BodyCheck {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return { ok: false, problem: 'invalid_json' };
  }
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return { ok: false, problem: 'not_object' };
  return { ok: true, body: value as Record<string, unknown> };
}

export function formatBody(body: unknown): string {
  return JSON.stringify(body, null, 2);
}

// ---- the structured summary ----

export interface TemplateSummary {
  patterns: string[];
  priority: number | null;
  /** Legacy templates. */
  order: number | null;
  composedOf: string[];
  /** `null` when the kind has no such field. */
  dataStream: boolean | null;
  version: number | null;
  allowAutoCreate: boolean | null;
  /** Settings keys in the body's own `template` (flattened to leaves). */
  settingsCount: number;
  /** Fields declared in the body's own mappings, sub-fields and nested objects included. */
  fieldCount: number;
  aliases: string[];
  /** The `_meta` object, `null` when absent. */
  meta: Record<string, unknown> | null;
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function strings(v: unknown): string[] {
  return Array.isArray(v) ? v.filter((s): s is string => typeof s === 'string') : [];
}

function num(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}

/** Counts the leaves of a settings object (`{"index": {"a": 1}}` and `{"index.a": 1}` are one each). */
export function countSettings(settings: unknown): number {
  if (!isRecord(settings)) return 0;
  let n = 0;
  for (const value of Object.values(settings)) n += isRecord(value) ? Math.max(countSettings(value), 0) : 1;
  return n;
}

/** Counts the fields of a mappings object: every entry of `properties` (recursively) and of `fields`. */
export function countFields(mappings: unknown): number {
  if (!isRecord(mappings)) return 0;
  let n = 0;
  for (const key of ['properties', 'fields'] as const) {
    const group = mappings[key];
    if (!isRecord(group)) continue;
    for (const field of Object.values(group)) n += 1 + countFields(field);
  }
  return n;
}

/** The summary of a body as the editor holds it: settings, mappings, and aliases come from `template`
 * (composable and component) or from the body itself (legacy). */
export function summarizeBody(kind: TemplateKind, body: Record<string, unknown>): TemplateSummary {
  const inner = kind === 'legacy' ? body : isRecord(body['template']) ? body['template'] : {};
  const aliases = isRecord(inner['aliases']) ? Object.keys(inner['aliases']).sort() : [];
  const ds = body['data_stream'];
  return {
    patterns: strings(body['index_patterns']),
    priority: num(body['priority']),
    order: num(body['order']),
    composedOf: strings(body['composed_of']),
    dataStream: kind === 'composable' ? ds !== undefined && ds !== null : null,
    version: num(body['version']),
    allowAutoCreate: typeof body['allow_auto_create'] === 'boolean' ? body['allow_auto_create'] : null,
    settingsCount: countSettings(inner['settings']),
    fieldCount: countFields(inner['mappings']),
    aliases,
    meta: isRecord(body['_meta']) ? body['_meta'] : null,
  };
}

// ---- requests ----

const BASES: Record<TemplateKind, string> = {
  composable: '_index_template',
  component: '_component_template',
  legacy: '_template',
};

/** The Elasticsearch request of a write, shown in the review (the app sends it through its own API). */
export function esRequest(
  method: 'PUT' | 'DELETE',
  kind: TemplateKind,
  name: string,
  create: boolean,
): string {
  const query = method === 'PUT' && create ? '?create=true' : '';
  return `${method} /${BASES[kind]}/${encodeURIComponent(name)}${query}`;
}

export function templatePath(apiBase: string, kind: TemplateKind, name: string): string {
  return `${apiBase}/templates/${kind}/${encodeURIComponent(name)}`;
}

/** The components that are in the template's `composed_of` of a composable body, for links. */
export function componentLinks(body: Record<string, unknown>): string[] {
  return strings(body['composed_of']);
}

/** How many names are not shown when a row lists only the first few of `count`. */
export function hiddenCount(shown: readonly string[], count: number): number {
  return Math.max(0, count - shown.length);
}

/** Priority text: Elasticsearch treats a missing priority as 0. */
export function priorityOf(summary: Pick<TemplateSummary, 'priority'>): number {
  return summary.priority ?? 0;
}

// ---- errors ----

/** What to show for a failed request: Elasticsearch's own words when it answered, else ours. */
export function templateErrorText(e: unknown): string {
  const refused = refusalText(e);
  if (refused) return refused;
  if (e instanceof ApiError) {
    const es = e.es;
    if (es?.reason) return es.type ? `${es.type}: ${es.reason}` : es.reason;
    return e.message;
  }
  return e instanceof Error ? e.message : String(e);
}
