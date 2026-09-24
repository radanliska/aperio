/**
 * Pure logic of the Create index screen (ARCHITECTURE 5.20): the form model, the request body it
 * builds and the way back from JSON text, the validation (codes only, the texts live in the
 * components), the read-only setting keys, the settings the editor knows, and the mapping templates.
 * No Svelte in here.
 */
import type { CatalogEntry } from '../api-types/CatalogEntry';
import type { CreateIndexAck } from '../api-types/CreateIndexAck';
import { parseFilter } from './aliases';

// ---- names ----

export type NameProblem = 'empty' | 'too_long' | 'dot' | 'leading' | 'uppercase' | 'wildcard' | 'chars';

const FORBIDDEN = new Set([' ', '"', '\\', '<', '|', ',', '>', '/', '?', '#', ':']);

/** Every rule the name breaks, in a fixed order (an empty list means the name is fine). Elasticsearch has the last word. */
export function nameProblems(name: string): NameProblem[] {
  if (name === '') return ['empty'];
  const out: NameProblem[] = [];
  if (new TextEncoder().encode(name).length > 255) out.push('too_long');
  if (name === '.' || name === '..') out.push('dot');
  if (/^[_\-+]/.test(name)) out.push('leading');
  if (name !== name.toLowerCase()) out.push('uppercase');
  if (name.includes('*')) out.push('wildcard');
  for (const ch of name) {
    const code = ch.codePointAt(0) ?? 0;
    if (code < 0x20 || code === 0x7f || FORBIDDEN.has(ch)) {
      out.push('chars');
      break;
    }
  }
  return out;
}

/** The characters of `name` that Elasticsearch refuses (without duplicates), for the message. */
export function forbiddenChars(name: string): string[] {
  const seen = new Set<string>();
  for (const ch of name) {
    const code = ch.codePointAt(0) ?? 0;
    if (code < 0x20 || code === 0x7f || FORBIDDEN.has(ch)) seen.add(ch === ' ' ? 'space' : code < 0x20 ? `U+${code.toString(16).padStart(4, '0')}` : ch);
  }
  return [...seen];
}

// ---- shards and replicas ----

export const SHARDS_MAX = 1024;
export const REPLICAS_MAX = 100;

export type CountProblem = 'not_integer' | 'too_low' | 'too_high';

/** Empty means "not set" (the template or the Elasticsearch default of 1 applies). */
export function countProblem(text: string, min: number, max: number): CountProblem | null {
  const t = text.trim();
  if (t === '') return null;
  if (!/^\d+$/.test(t)) return 'not_integer';
  const n = Number(t);
  if (n < min) return 'too_low';
  if (n > max) return 'too_high';
  return null;
}

// ---- read-only settings ----

/** Exact keys that Elasticsearch fills in or refuses at creation; mirrors `READ_ONLY_SETTING_KEYS` of crates/ap-es/src/create.rs. */
export const READ_ONLY_KEYS: readonly string[] = [
  'index.uuid',
  'index.creation_date',
  'index.provided_name',
  'index.version.created',
  'index.version.upgraded',
  'index.version.created_string',
  'index.version.upgraded_string',
  'index.verified_before_close',
  'index.history.uuid',
];

/** Prefixes of such keys; mirrors `READ_ONLY_SETTING_PREFIXES` of the same file. */
export const READ_ONLY_PREFIXES: readonly string[] = [
  'index.resize.source.',
  'index.shrink.source.',
  'index.routing.allocation.initial_recovery.',
  'index.store.snapshot.',
];

export function isReadOnlySetting(key: string): boolean {
  const k = key.startsWith('index.') ? key : `index.${key}`;
  return READ_ONLY_KEYS.includes(k) || READ_ONLY_PREFIXES.some((p) => k.startsWith(p));
}

/** Settings without the read-only keys, and the keys that were left out. */
export function stripReadOnly(settings: Record<string, unknown>): { kept: Record<string, unknown>; removed: string[] } {
  const kept: Record<string, unknown> = {};
  const removed: string[] = [];
  for (const [k, v] of Object.entries(settings)) {
    if (isReadOnlySetting(k)) removed.push(k);
    else kept[k] = v;
  }
  return { kept, removed };
}

// ---- the settings the editor knows ----

const entry = (key: string, type: CatalogEntry['type'], desc: string, extra: Partial<CatalogEntry> = {}): CatalogEntry => ({
  key,
  type,
  desc,
  ...extra,
});

/**
 * Index settings with a typed control. The server's catalog (`GET settings/catalog`) lists cluster
 * settings only, so the index settings that make sense at creation are listed here, with the same
 * entry type. A key that is not listed is plain text, and Elasticsearch decides.
 */
export const INDEX_SETTING_ENTRIES: readonly CatalogEntry[] = [
  entry('index.refresh_interval', 'duration', 'How often changes become searchable (-1 turns refresh off).'),
  entry('index.max_result_window', 'integer', 'Largest from + size of a search.', { min: 1 }),
  entry('index.max_inner_result_window', 'integer', 'Largest size of inner hits and top hits.', { min: 1 }),
  entry('index.max_terms_count', 'integer', 'Most terms in a terms query.', { min: 1 }),
  entry('index.max_script_fields', 'integer', 'Most script fields in a search.', { min: 0 }),
  entry('index.max_regex_length', 'integer', 'Longest regular expression of a regexp query.', { min: 1 }),
  entry('index.number_of_routing_shards', 'integer', 'Routing shards: how far the index can be split later.', { min: 1 }),
  entry('index.codec', 'enum', 'Compression of stored fields.', { values: ['default', 'best_compression', 'zstd', 'zstd_no_dict'] }),
  entry('index.hidden', 'boolean', 'Leave the index out of wildcard expressions.'),
  entry('index.auto_expand_replicas', 'string', 'Replicas follow the number of nodes, for example 0-5 or 0-all.'),
  entry('index.priority', 'integer', 'Recovery priority: higher recovers first.', { min: 0 }),
  entry('index.mode', 'enum', 'The kind of index.', { values: ['standard', 'time_series', 'logsdb', 'lookup'] }),
  entry('index.blocks.read_only', 'boolean', 'Block writes and metadata changes.'),
  entry('index.blocks.read_only_allow_delete', 'boolean', 'Like read_only, but deleting stays possible.'),
  entry('index.blocks.read', 'boolean', 'Block reads.'),
  entry('index.blocks.write', 'boolean', 'Block writes.'),
  entry('index.blocks.metadata', 'boolean', 'Block metadata reads and changes.'),
  entry('index.translog.durability', 'enum', 'Sync the transaction log on every request or in the background.', { values: ['request', 'async'] }),
  entry('index.translog.sync_interval', 'duration', 'Background sync interval of the transaction log.'),
  entry('index.translog.flush_threshold_size', 'bytes', 'Size of the transaction log that triggers a flush.'),
  entry('index.gc_deletes', 'duration', 'How long the version of a deleted document is kept.'),
  entry('index.search.idle.after', 'duration', 'How long a shard may be searched less before it counts as idle.'),
  entry('index.mapping.total_fields.limit', 'integer', 'Most fields in the mappings.', { min: 0 }),
  entry('index.mapping.depth.limit', 'integer', 'Deepest nesting of fields.', { min: 1 }),
  entry('index.mapping.nested_fields.limit', 'integer', 'Most nested field types.', { min: 0 }),
  entry('index.mapping.ignore_malformed', 'boolean', 'Ignore a malformed value instead of rejecting the document.'),
  entry('index.mapping.coerce', 'boolean', 'Convert values to the field type when possible.'),
  entry('index.default_pipeline', 'string', 'Ingest pipeline run on every indexing request.'),
  entry('index.final_pipeline', 'string', 'Ingest pipeline run after the others.'),
  entry('index.lifecycle.name', 'string', 'The ILM policy of the index.'),
  entry('index.lifecycle.rollover_alias', 'string', 'The alias a rollover moves.'),
  entry('index.sort.field', 'string', 'Fields to sort segments by (set at creation only).'),
  entry('index.sort.order', 'string', 'asc or desc, one per sort field (set at creation only).'),
  entry('index.routing_path', 'string', 'Dimension fields of a time series index.'),
  entry('index.routing.allocation.include._tier_preference', 'string', 'Data tiers the shards prefer, for example data_hot.'),
  entry('index.search.slowlog.threshold.query.warn', 'duration', 'Slow query log: warn threshold.'),
  entry('index.indexing.slowlog.threshold.index.warn', 'duration', 'Slow indexing log: warn threshold.'),
];

const ENTRY_BY_KEY = new Map(INDEX_SETTING_ENTRIES.map((e) => [e.key, e]));

/** The editor's entry for a key (with or without the `index.` prefix), or null. */
export function indexSettingEntry(key: string): CatalogEntry | null {
  const k = key.trim();
  return ENTRY_BY_KEY.get(k.startsWith('index.') ? k : `index.${k}`) ?? null;
}

// ---- the form ----

export interface SettingRow {
  id: number;
  key: string;
  value: string;
}

export interface AliasEntry {
  id: number;
  name: string;
  /** The filter as JSON text; blank for none. */
  filter: string;
  indexRouting: string;
  searchRouting: string;
  writeIndex: boolean;
  hidden: boolean;
}

export interface CreateForm {
  name: string;
  /** Empty: not set. */
  shards: string;
  replicas: string;
  settings: SettingRow[];
  /** The mappings as JSON text; blank for none. */
  mappings: string;
  aliases: AliasEntry[];
  /** Top-level keys of a JSON body that are none of settings, mappings, aliases: kept, never sent. */
  extra: Record<string, unknown>;
}

export type StartFrom = 'none' | 'index' | 'template';
export type EditMode = 'form' | 'json';
export type Step = 'edit' | 'review' | 'done';

/** Everything the screen keeps while the user visits other tabs (never stored). */
export interface CreateState {
  form: CreateForm;
  mode: EditMode;
  /** The JSON text of the JSON mode. */
  jsonText: string;
  step: Step;
  startFrom: StartFrom;
  /** The index to copy from. */
  source: string;
  /** Set after a successful create. */
  created: { name: string; ack: CreateIndexAck } | null;
}

let counter = 0;
export const nextId = (): number => ++counter;

export function emptyForm(): CreateForm {
  return { name: '', shards: '', replicas: '', settings: [], mappings: '', aliases: [], extra: {} };
}

export function defaultCreateState(): CreateState {
  return { form: emptyForm(), mode: 'form', jsonText: '', step: 'edit', startFrom: 'none', source: '', created: null };
}

export function newRow(key = '', value = ''): SettingRow {
  return { id: nextId(), key, value };
}

export function newAlias(): AliasEntry {
  return { id: nextId(), name: '', filter: '', indexRouting: '', searchRouting: '', writeIndex: false, hidden: false };
}

// ---- body from the form ----

type Json = Record<string, unknown>;

const SHARDS_KEY = 'index.number_of_shards';
const REPLICAS_KEY = 'index.number_of_replicas';
const withPrefix = (key: string): string => (key.startsWith('index.') ? key : `index.${key}`);

/** The value of a row as JSON: booleans and numbers where the setting is known to be one. */
export function rowValue(row: SettingRow): unknown {
  const e = indexSettingEntry(row.key);
  const t = row.value.trim();
  if (e?.type === 'boolean' && (t === 'true' || t === 'false')) return t === 'true';
  if ((e?.type === 'integer' || e?.type === 'float') && /^-?\d+(\.\d+)?$/.test(t)) return Number(t);
  return row.value;
}

function aliasBody(a: AliasEntry): Json {
  const out: Json = {};
  const filter = parseFilter(a.filter);
  if (filter.ok && filter.value !== undefined) out['filter'] = filter.value;
  if (a.indexRouting.trim() !== '') out['index_routing'] = a.indexRouting.trim();
  if (a.searchRouting.trim() !== '') out['search_routing'] = a.searchRouting.trim();
  if (a.writeIndex) out['is_write_index'] = true;
  if (a.hidden) out['is_hidden'] = true;
  return out;
}

/** The mappings text as an object, or null when blank or not an object. */
export function parseObject(text: string): Json | null {
  if (text.trim() === '') return null;
  try {
    const v: unknown = JSON.parse(text);
    return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Json) : null;
  } catch {
    return null;
  }
}

/** The body the form stands for, with only the parts that have content. Invalid parts are left out (see `formProblems`). */
export function formToBody(form: CreateForm): Json {
  const body: Json = { ...form.extra };
  delete body['settings'];
  delete body['mappings'];
  delete body['aliases'];
  const settings: Json = {};
  if (form.shards.trim() !== '') settings[SHARDS_KEY] = Number(form.shards.trim());
  if (form.replicas.trim() !== '') settings[REPLICAS_KEY] = Number(form.replicas.trim());
  for (const row of form.settings) {
    if (row.key.trim() !== '') settings[row.key.trim()] = rowValue(row);
  }
  const out: Json = {};
  if (Object.keys(settings).length > 0) out['settings'] = settings;
  const mappings = parseObject(form.mappings);
  if (mappings !== null) out['mappings'] = mappings;
  const aliases: Json = {};
  for (const a of form.aliases) {
    if (a.name.trim() !== '') aliases[a.name.trim()] = aliasBody(a);
  }
  if (Object.keys(aliases).length > 0) out['aliases'] = aliases;
  return { ...out, ...body };
}

/** What goes over the wire: the extra keys are not sent (the server refuses them; see `formProblems`). */
export function sentBody(form: CreateForm): Json {
  return formToBody({ ...form, extra: {} });
}

export function formToJson(form: CreateForm): string {
  return JSON.stringify(formToBody(form), null, 2);
}

// ---- the form from a body ----

export type FitReason =
  | { code: 'invalid_json' }
  | { code: 'not_object' }
  | { code: 'part_not_object'; part: string }
  | { code: 'setting_value'; key: string }
  | { code: 'alias_not_object'; alias: string }
  | { code: 'alias_key'; alias: string; key: string };

export type Fit = { ok: true; form: CreateForm } | { ok: false; reasons: FitReason[] };

function scalarText(v: unknown): string | null {
  if (typeof v === 'string') return v;
  if (typeof v === 'number' || typeof v === 'boolean') return String(v);
  return null;
}

/** Nested settings objects become dotted keys; anything that is not a scalar is reported. */
function flatten(prefix: string, v: unknown, out: Array<[string, unknown]>): void {
  if (typeof v === 'object' && v !== null && !Array.isArray(v) && Object.keys(v).length > 0) {
    for (const [k, inner] of Object.entries(v)) flatten(prefix === '' ? k : `${prefix}.${k}`, inner, out);
  } else {
    out.push([prefix, v]);
  }
}

const ALIAS_KEYS = new Set(['filter', 'routing', 'index_routing', 'search_routing', 'is_write_index', 'is_hidden']);

function aliasEntries(aliases: Json, reasons: FitReason[]): AliasEntry[] {
  const out: AliasEntry[] = [];
  for (const [name, def] of Object.entries(aliases)) {
    if (typeof def !== 'object' || def === null || Array.isArray(def)) {
      reasons.push({ code: 'alias_not_object', alias: name });
      continue;
    }
    const d = def as Json;
    for (const key of Object.keys(d)) if (!ALIAS_KEYS.has(key)) reasons.push({ code: 'alias_key', alias: name, key });
    if (d['is_write_index'] === false) reasons.push({ code: 'alias_key', alias: name, key: 'is_write_index' });
    const routing = scalarText(d['routing']) ?? '';
    out.push({
      id: nextId(),
      name,
      filter: d['filter'] === undefined ? '' : JSON.stringify(d['filter'], null, 2),
      indexRouting: scalarText(d['index_routing']) ?? routing,
      searchRouting: scalarText(d['search_routing']) ?? routing,
      writeIndex: d['is_write_index'] === true,
      hidden: d['is_hidden'] === true,
    });
  }
  return out;
}

/** The form for a body object, or why the form cannot show it. Keys other than the three parts are kept in `extra`. */
export function bodyToForm(body: unknown, keepName = ''): Fit {
  if (typeof body !== 'object' || body === null || Array.isArray(body)) return { ok: false, reasons: [{ code: 'not_object' }] };
  const reasons: FitReason[] = [];
  const root = body as Json;
  const form = emptyForm();
  form.name = keepName;
  for (const [k, v] of Object.entries(root)) {
    if (k !== 'settings' && k !== 'mappings' && k !== 'aliases') form.extra[k] = v;
  }
  const part = (name: string): Json | null => {
    const v = root[name];
    if (v === undefined || v === null) return null;
    if (typeof v === 'object' && !Array.isArray(v)) return v as Json;
    reasons.push({ code: 'part_not_object', part: name });
    return null;
  };
  const settings = part('settings');
  if (settings) {
    const flat: Array<[string, unknown]> = [];
    flatten('', settings, flat);
    for (const [key, value] of flat) {
      const text = scalarText(value);
      if (text === null) {
        reasons.push({ code: 'setting_value', key });
        continue;
      }
      const full = withPrefix(key);
      if (full === SHARDS_KEY) form.shards = text;
      else if (full === REPLICAS_KEY) form.replicas = text;
      else form.settings.push({ id: nextId(), key, value: text });
    }
  }
  const mappings = part('mappings');
  if (mappings) form.mappings = JSON.stringify(mappings, null, 2);
  const aliases = part('aliases');
  if (aliases) form.aliases = aliasEntries(aliases, reasons);
  return reasons.length > 0 ? { ok: false, reasons } : { ok: true, form };
}

/** The form for JSON text; `keepName` is carried over (the name is not part of the body). */
export function jsonToForm(text: string, keepName: string): Fit {
  if (text.trim() === '') return { ok: true, form: { ...emptyForm(), name: keepName } };
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return { ok: false, reasons: [{ code: 'invalid_json' }] };
  }
  return bodyToForm(parsed, keepName);
}

// ---- starting from something ----

/** Merges settings (flat or nested, read-only keys already dropped or not) into the form: shards, replicas, and the rows. */
export function applySettings(form: CreateForm, settings: Record<string, unknown>): CreateForm {
  const flat: Array<[string, unknown]> = [];
  flatten('', settings, flat);
  const next: CreateForm = { ...form, settings: [] };
  for (const [key, value] of flat) {
    if (isReadOnlySetting(key)) continue;
    const text = scalarText(value) ?? JSON.stringify(value);
    const full = withPrefix(key);
    if (full === SHARDS_KEY) next.shards = text;
    else if (full === REPLICAS_KEY) next.replicas = text;
    else next.settings.push({ id: nextId(), key, value: text });
  }
  return next;
}

export interface Definition {
  settings: Record<string, unknown>;
  mappings: unknown;
}

/** "Copy from existing": the settings and mappings of an index replace those of the form; the name and aliases stay. */
export function applyDefinition(form: CreateForm, def: Definition): CreateForm {
  const next = applySettings({ ...form, shards: '', replicas: '' }, def.settings);
  const mappings = typeof def.mappings === 'object' && def.mappings !== null ? (def.mappings as Json) : {};
  next.mappings = Object.keys(mappings).length > 0 ? JSON.stringify(mappings, null, 2) : '';
  return next;
}

export interface PreviewContent {
  settings: Record<string, unknown>;
  mappings: unknown;
  aliases: unknown;
}

/** "The template that would apply": its settings, mappings, and aliases replace those of the form (the name stays). */
export function applyPreview(form: CreateForm, p: PreviewContent): CreateForm {
  const next = applyDefinition(form, p);
  const aliases = typeof p.aliases === 'object' && p.aliases !== null ? (p.aliases as Json) : {};
  next.aliases = aliasEntries(aliases, []);
  return next;
}

/** True when the preview has anything to copy. */
export function previewHasContent(p: PreviewContent): boolean {
  const size = (v: unknown): number => (typeof v === 'object' && v !== null ? Object.keys(v).length : 0);
  return size(p.settings) + size(p.mappings) + size(p.aliases) > 0;
}

// ---- mapping templates ----

export type MappingTemplateId = 'empty' | 'strict' | 'text_keyword' | 'keyword_only' | 'date_numeric' | 'time_series';

export interface MappingTemplate {
  id: MappingTemplateId;
  label: string;
  mappings: Json;
  /** Settings the template needs, added when they are not set yet. */
  settings?: Record<string, string>;
}

export const MAPPING_TEMPLATES: readonly MappingTemplate[] = [
  { id: 'empty', label: 'Empty', mappings: { properties: {} } },
  { id: 'strict', label: 'Strict (dynamic: strict)', mappings: { dynamic: 'strict', properties: { name: { type: 'keyword' } } } },
  {
    id: 'text_keyword',
    label: 'Text with a keyword sub-field',
    mappings: { properties: { title: { type: 'text', fields: { keyword: { type: 'keyword', ignore_above: 256 } } } } },
  },
  {
    id: 'keyword_only',
    label: 'Keyword only',
    mappings: { properties: { status: { type: 'keyword' }, tags: { type: 'keyword' } } },
  },
  {
    id: 'date_numeric',
    label: 'Date and numeric examples',
    mappings: {
      properties: {
        '@timestamp': { type: 'date' },
        created: { type: 'date', format: 'strict_date_optional_time||epoch_millis' },
        count: { type: 'long' },
        price: { type: 'scaled_float', scaling_factor: 100 },
        ratio: { type: 'double' },
      },
    },
  },
  {
    id: 'time_series',
    label: 'Time series skeleton',
    mappings: {
      properties: {
        '@timestamp': { type: 'date' },
        host: { type: 'keyword', time_series_dimension: true },
        cpu: { type: 'double', time_series_metric: 'gauge' },
      },
    },
    settings: { 'index.mode': 'time_series' },
  },
];

/** Puts a template into the mappings; the settings it needs are added when missing. */
export function applyMappingTemplate(form: CreateForm, id: MappingTemplateId): CreateForm {
  const t = MAPPING_TEMPLATES.find((x) => x.id === id);
  if (!t) return form;
  const next: CreateForm = { ...form, mappings: JSON.stringify(t.mappings, null, 2), settings: [...form.settings] };
  for (const [key, value] of Object.entries(t.settings ?? {})) {
    if (!next.settings.some((r) => withPrefix(r.key.trim()) === key)) next.settings.push(newRow(key, value));
  }
  return next;
}

// ---- validation ----

export interface FormProblems {
  name: NameProblem[];
  shards: CountProblem | null;
  replicas: CountProblem | null;
  /** The shards or replicas also appear as a row of the settings. */
  duplicateOfFields: boolean;
  /** Row id to the first problem (a text from the settings catalog check, or a code). */
  rows: Map<number, RowProblem>;
  mappings: 'invalid' | 'not_object' | null;
  /** Alias entry id to its problems. */
  aliases: Map<number, AliasProblems>;
  extraKeys: string[];
}

export type RowProblem = { code: 'empty_key' | 'key_whitespace' | 'duplicate' | 'read_only' | 'fields' } | { code: 'value'; text: string };

export interface AliasProblems {
  name: NameProblem[];
  duplicate: boolean;
  filter: 'invalid' | 'not_object' | null;
}

export function settingProblem(row: SettingRow, validate: (e: CatalogEntry | null, text: string) => string | null): RowProblem | null {
  const key = row.key.trim();
  if (key === '' && row.value.trim() === '') return null;
  if (key === '') return { code: 'empty_key' };
  if (/\s/.test(key)) return { code: 'key_whitespace' };
  if (isReadOnlySetting(key)) return { code: 'read_only' };
  if (row.value.trim() === '') return { code: 'value', text: '' };
  const text = validate(indexSettingEntry(key), row.value);
  return text === null ? null : { code: 'value', text };
}

export function formProblems(form: CreateForm, validate: (e: CatalogEntry | null, text: string) => string | null): FormProblems {
  const rows = new Map<number, RowProblem>();
  const seen = new Set<string>();
  let duplicateOfFields = false;
  for (const row of form.settings) {
    let p = settingProblem(row, validate);
    const key = withPrefix(row.key.trim());
    if (p === null && row.key.trim() !== '') {
      if (seen.has(key)) p = { code: 'duplicate' };
      seen.add(key);
      if (key === SHARDS_KEY || key === REPLICAS_KEY) {
        p = { code: 'fields' };
        duplicateOfFields = true;
      }
    }
    if (p) rows.set(row.id, p);
  }
  let mappings: FormProblems['mappings'] = null;
  if (form.mappings.trim() !== '') {
    try {
      const v: unknown = JSON.parse(form.mappings);
      if (typeof v !== 'object' || v === null || Array.isArray(v)) mappings = 'not_object';
    } catch {
      mappings = 'invalid';
    }
  }
  const aliases = new Map<number, AliasProblems>();
  const names = new Set<string>();
  for (const a of form.aliases) {
    const name = a.name.trim();
    const filter = parseFilter(a.filter);
    const problem: AliasProblems = {
      name: name === '' && a.filter.trim() === '' && a.indexRouting === '' && a.searchRouting === '' ? [] : nameProblems(name),
      duplicate: name !== '' && names.has(name),
      filter: filter.ok ? null : filter.reason,
    };
    names.add(name);
    if (problem.name.length > 0 || problem.duplicate || problem.filter) aliases.set(a.id, problem);
  }
  return {
    name: nameProblems(form.name.trim()),
    shards: countProblem(form.shards, 1, SHARDS_MAX),
    replicas: countProblem(form.replicas, 0, REPLICAS_MAX),
    duplicateOfFields,
    rows,
    mappings,
    aliases,
    extraKeys: Object.keys(form.extra),
  };
}

/** True when nothing blocks the review. */
export function canReview(p: FormProblems): boolean {
  return (
    p.name.length === 0 &&
    p.shards === null &&
    p.replicas === null &&
    p.rows.size === 0 &&
    p.mappings === null &&
    p.aliases.size === 0 &&
    p.extraKeys.length === 0
  );
}

// ---- the request ----

/** The request Elasticsearch gets: method, path, and the pretty body (`{}` when nothing is set). */
export function requestPreview(name: string, form: CreateForm): { method: 'PUT'; path: string; body: string } {
  return { method: 'PUT', path: `/${encodeURIComponent(name.trim())}`, body: JSON.stringify(sentBody(form), null, 2) };
}

// ---- the JSON mode ----

export type JsonIssue = 'invalid' | 'not_object' | 'extra_keys' | 'part_not_object';

export type JsonCheck = { ok: true; body: Json } | { ok: false; issue: JsonIssue; detail: string[] };

/** What the JSON mode would send: valid JSON that is an object with only the three parts, each an object. Blank is `{}`. */
export function checkJson(text: string): JsonCheck {
  if (text.trim() === '') return { ok: true, body: {} };
  let v: unknown;
  try {
    v = JSON.parse(text);
  } catch {
    return { ok: false, issue: 'invalid', detail: [] };
  }
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return { ok: false, issue: 'not_object', detail: [] };
  const root = v as Json;
  const extra = Object.keys(root).filter((k) => k !== 'settings' && k !== 'mappings' && k !== 'aliases');
  if (extra.length > 0) return { ok: false, issue: 'extra_keys', detail: extra };
  const bad = ['settings', 'mappings', 'aliases'].filter((k) => {
    const part = root[k];
    return part !== undefined && part !== null && (typeof part !== 'object' || Array.isArray(part));
  });
  if (bad.length > 0) return { ok: false, issue: 'part_not_object', detail: bad };
  const body: Json = {};
  for (const k of ['settings', 'mappings', 'aliases']) if (root[k] !== undefined && root[k] !== null) body[k] = root[k];
  return { ok: true, body };
}
