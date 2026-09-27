/**
 * Pure helpers of the Snapshots screen: query parameters and sort rules, the repository forms and
 * the bodies they build, name checks that mirror the server's early validation (Elasticsearch has
 * the last word), the create and restore drafts with their bodies and the exact request shown in
 * the review, the restore preview summary, and progress numbers. No texts live here: problems are
 * codes the components turn into sentences.
 */
import type { IndexList } from '../api-types/IndexList';
import type { RepositoryRow } from '../api-types/RepositoryRow';
import type { RestorePreview } from '../api-types/RestorePreview';
import type { RunningSnapshot } from '../api-types/RunningSnapshot';
import type { SnapshotCreate } from '../api-types/SnapshotCreate';
import type { SnapshotRestore } from '../api-types/SnapshotRestore';

/** The mask the server puts in place of a secret value. */
export const MASK = '********';

/** The server accepts at most this many snapshots in one delete request. */
export const MAX_DELETE = 1000;

// ---- list query ----

export type Dir = 'asc' | 'desc';

export interface SnapshotListQuery {
  /** `start` (default), `name`, `state`, `duration`, `indices`, or `shards`; empty keeps the default. */
  sort: string;
  dir: Dir;
  q: string;
  /** Selected states (empty: all). */
  states: string[];
}

export const SNAPSHOT_STATES = ['SUCCESS', 'PARTIAL', 'FAILED', 'IN_PROGRESS', 'INCOMPATIBLE'] as const;

export function snapshotParams(
  query: SnapshotListQuery,
  offset: number,
  limit: number,
): Record<string, string | number | boolean | undefined> {
  return {
    offset,
    limit,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    q: query.q.trim() || undefined,
    state: query.states.length ? query.states.join(',') : undefined,
  };
}

const DESCENDING_FIRST = new Set(['start', 'duration', 'indices', 'shards']);

/** Sort state after a click on a header: the same column flips, a new one starts with its natural direction. */
export function nextSnapshotSort(current: { sort: string; dir: Dir }, field: string): { sort: string; dir: Dir } {
  if (current.sort === field) return { sort: field, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  return { sort: field, dir: DESCENDING_FIRST.has(field) ? 'desc' : 'asc' };
}

/** Adds or removes a state from the filter, keeping the canonical order. */
export function toggleState(states: readonly string[], state: string): string[] {
  const next = states.includes(state) ? states.filter((s) => s !== state) : [...states, state];
  return SNAPSHOT_STATES.filter((s) => next.includes(s));
}

export type Tone = 'ok' | 'warn' | 'bad' | 'run' | 'muted';

export function stateTone(state: string): Tone {
  switch (state) {
    case 'SUCCESS':
      return 'ok';
    case 'PARTIAL':
    case 'INCOMPATIBLE':
      return 'warn';
    case 'FAILED':
      return 'bad';
    case 'IN_PROGRESS':
    case 'STARTED':
      return 'run';
    default:
      return 'muted';
  }
}

// ---- names ----

export type NameProblem = 'empty' | 'too_long' | 'leading' | 'uppercase' | 'chars';

const FORBIDDEN = new Set([' ', '"', '\\', '/', '*', '?', '<', '>', '|', ',', '#']);

function utf8Length(s: string): number {
  return new TextEncoder().encode(s).length;
}

function plainNameProblem(name: string): NameProblem | null {
  if (name === '') return 'empty';
  if (utf8Length(name) > 255) return 'too_long';
  if (name.startsWith('_') || name === '.' || name === '..') return 'leading';
  for (const ch of name) {
    const code = ch.codePointAt(0) ?? 0;
    if (code < 0x20 || code === 0x7f || FORBIDDEN.has(ch)) return 'chars';
  }
  return null;
}

/** A repository name (uppercase is allowed). */
export function repositoryNameProblem(name: string): NameProblem | null {
  return plainNameProblem(name);
}

/** `<nightly-{now/d}>`: Elasticsearch resolves the date math when the snapshot is created. */
export function isDateMath(name: string): boolean {
  return name.length > 2 && name.startsWith('<') && name.endsWith('>');
}

/** A snapshot name; a date-math name is fine for creating. */
export function snapshotNameProblem(name: string, dateMath: boolean): NameProblem | null {
  if (dateMath && isDateMath(name)) {
    if (utf8Length(name) > 255) return 'too_long';
    for (const ch of name) {
      const code = ch.codePointAt(0) ?? 0;
      if (code < 0x20 || code === 0x7f) return 'chars';
    }
    return null;
  }
  const p = plainNameProblem(name);
  if (p) return p;
  return name !== name.toLowerCase() ? 'uppercase' : null;
}

/** Splits a list typed as commas or lines into trimmed, non-empty entries without duplicates. */
export function splitList(text: string): string[] {
  const out: string[] = [];
  for (const part of text.split(/[,\n]/)) {
    const p = part.trim();
    if (p && !out.includes(p)) out.push(p);
  }
  return out;
}

// ---- repositories ----

export type RepoKind = 'fs' | 's3' | 'other';

export interface FsForm {
  location: string;
  compress: boolean;
  chunk_size: string;
  max_snapshot_bytes_per_sec: string;
  max_restore_bytes_per_sec: string;
}

export interface S3Form {
  bucket: string;
  base_path: string;
  client: string;
  compress: boolean;
  storage_class: string;
}

export const S3_STORAGE_CLASSES = ['standard', 'reduced_redundancy', 'standard_ia', 'onezone_ia', 'intelligent_tiering'] as const;

export const emptyFs = (): FsForm => ({
  location: '',
  compress: true,
  chunk_size: '',
  max_snapshot_bytes_per_sec: '',
  max_restore_bytes_per_sec: '',
});

export const emptyS3 = (): S3Form => ({ bucket: '', base_path: '', client: '', compress: true, storage_class: '' });

export interface RepoDraft {
  name: string;
  kind: RepoKind;
  fs: FsForm;
  s3: S3Form;
  /** The whole body (`{"type": ..., "settings": ...}`) as text, for the JSON mode and the other types. */
  json: string;
  jsonMode: boolean;
  verify: boolean;
}

export const emptyRepoDraft = (): RepoDraft => ({
  name: '',
  kind: 'fs',
  fs: emptyFs(),
  s3: emptyS3(),
  json: '',
  jsonMode: false,
  verify: true,
});

const FS_KEYS = ['location', 'compress', 'chunk_size', 'max_snapshot_bytes_per_sec', 'max_restore_bytes_per_sec'] as const;
const S3_KEYS = ['bucket', 'base_path', 'client', 'compress', 'storage_class'] as const;

function put(settings: Record<string, unknown>, key: string, value: string): void {
  const v = value.trim();
  if (v) settings[key] = v;
}

export function fsSettings(f: FsForm): Record<string, unknown> {
  const s: Record<string, unknown> = {};
  put(s, 'location', f.location);
  s['compress'] = f.compress;
  put(s, 'chunk_size', f.chunk_size);
  put(s, 'max_snapshot_bytes_per_sec', f.max_snapshot_bytes_per_sec);
  put(s, 'max_restore_bytes_per_sec', f.max_restore_bytes_per_sec);
  return s;
}

export function s3Settings(f: S3Form): Record<string, unknown> {
  const s: Record<string, unknown> = {};
  put(s, 'bucket', f.bucket);
  put(s, 'base_path', f.base_path);
  put(s, 'client', f.client);
  s['compress'] = f.compress;
  put(s, 'storage_class', f.storage_class);
  return s;
}

/** The request body of a repository form (`type` and `settings`; `verify` only when switched off). */
export function repoFormBody(kind: 'fs' | 's3', fs: FsForm, s3: S3Form, verify: boolean): Record<string, unknown> {
  const body: Record<string, unknown> = { type: kind, settings: kind === 'fs' ? fsSettings(fs) : s3Settings(s3) };
  if (!verify) body['verify'] = false;
  return body;
}

const asText = (v: unknown): string => (typeof v === 'string' ? v : typeof v === 'number' || typeof v === 'boolean' ? String(v) : '');
const asBool = (v: unknown): boolean => v === true || v === 'true' || v === undefined;

export interface FormFromSettings<F> {
  form: F;
  /** Settings the form has no field for: the form cannot represent this repository without losing them. */
  extra: string[];
}

export function fsFromSettings(settings: Record<string, unknown>): FormFromSettings<FsForm> {
  const known = new Set<string>(FS_KEYS);
  return {
    form: {
      location: asText(settings['location']),
      compress: asBool(settings['compress']),
      chunk_size: asText(settings['chunk_size']),
      max_snapshot_bytes_per_sec: asText(settings['max_snapshot_bytes_per_sec']),
      max_restore_bytes_per_sec: asText(settings['max_restore_bytes_per_sec']),
    },
    extra: Object.keys(settings).filter((k) => !known.has(k)),
  };
}

export function s3FromSettings(settings: Record<string, unknown>): FormFromSettings<S3Form> {
  const known = new Set<string>(S3_KEYS);
  return {
    form: {
      bucket: asText(settings['bucket']),
      base_path: asText(settings['base_path']),
      client: asText(settings['client']),
      compress: asBool(settings['compress']),
      storage_class: asText(settings['storage_class']),
    },
    extra: Object.keys(settings).filter((k) => !known.has(k)),
  };
}

/** A draft to edit an existing repository: the form when it has one for the type and fits, else the JSON. */
export function draftFromRepository(row: RepositoryRow): RepoDraft {
  const draft = emptyRepoDraft();
  draft.name = row.name;
  const settings = row.settings as Record<string, unknown>;
  const body = JSON.stringify({ type: row.type, settings }, null, 2);
  if (row.type === 'fs') {
    const r = fsFromSettings(settings);
    draft.kind = 'fs';
    draft.fs = r.form;
    draft.json = body;
    draft.jsonMode = r.extra.length > 0;
  } else if (row.type === 's3') {
    const r = s3FromSettings(settings);
    draft.kind = 's3';
    draft.s3 = r.form;
    draft.json = body;
    draft.jsonMode = r.extra.length > 0;
  } else {
    draft.kind = 'other';
    draft.json = body;
    draft.jsonMode = true;
  }
  return draft;
}

export type JsonBodyProblem = 'syntax' | 'not_object' | 'no_type' | 'no_settings';

export type ParsedBody = { ok: true; body: Record<string, unknown> } | { ok: false; problem: JsonBodyProblem };

/** Checks that a text is `{"type": "...", "settings": {...}}`. */
export function parseRepoJson(text: string): ParsedBody {
  let v: unknown;
  try {
    v = JSON.parse(text);
  } catch {
    return { ok: false, problem: 'syntax' };
  }
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return { ok: false, problem: 'not_object' };
  const o = v as Record<string, unknown>;
  if (typeof o['type'] !== 'string' || o['type'] === '') return { ok: false, problem: 'no_type' };
  const s = o['settings'];
  if (typeof s !== 'object' || s === null || Array.isArray(s)) return { ok: false, problem: 'no_settings' };
  return { ok: true, body: o };
}

/** True when a text still holds the mask in place of a secret (the server refuses to save it). */
export function hasMasked(text: string): boolean {
  return text.includes(`"${MASK}"`);
}

/** The JSON mode can go back to the form only for a type with a form and settings the form knows. */
export function jsonFitsForm(kind: 'fs' | 's3', text: string): boolean {
  const p = parseRepoJson(text);
  if (!p.ok || p.body['type'] !== kind) return false;
  const settings = p.body['settings'] as Record<string, unknown>;
  return (kind === 'fs' ? fsFromSettings(settings) : s3FromSettings(settings)).extra.length === 0;
}

export type FormProblem = 'location' | 'bucket' | 'size';

const SIZE = /^\d+(\.\d+)?\s*(b|kb|mb|gb|tb|pb)?$/i;

/** `10mb`, `1gb`, `0`; empty is fine (the setting is left out). */
export function validSize(text: string): boolean {
  const t = text.trim();
  return t === '' || SIZE.test(t);
}

/** Problems of a repository form, by field; an empty map means the form is complete. */
export function repoFormProblems(kind: 'fs' | 's3', fs: FsForm, s3: S3Form): Partial<Record<string, FormProblem>> {
  const out: Partial<Record<string, FormProblem>> = {};
  if (kind === 'fs') {
    if (fs.location.trim() === '') out['location'] = 'location';
    for (const k of ['chunk_size', 'max_snapshot_bytes_per_sec', 'max_restore_bytes_per_sec'] as const) {
      if (!validSize(fs[k])) out[k] = 'size';
    }
  } else if (s3.bucket.trim() === '') {
    out['bucket'] = 'bucket';
  }
  return out;
}

// ---- the requests Elasticsearch gets (shown in every review) ----

export interface EsRequest {
  method: 'PUT' | 'POST' | 'DELETE';
  path: string;
  /** Pretty JSON, or empty when the request has no body. */
  body: string;
}

const seg = (s: string) => encodeURIComponent(s);
const pretty = (v: unknown) => JSON.stringify(v, null, 2);

export function repoPutRequest(name: string, body: Record<string, unknown>): EsRequest {
  const { verify, ...rest } = body;
  return {
    method: 'PUT',
    path: `/_snapshot/${seg(name)}${verify === false ? '?verify=false' : ''}`,
    body: pretty(rest),
  };
}

export function snapshotCreateRequest(repo: string, name: string, body: SnapshotCreate): EsRequest {
  return {
    method: 'PUT',
    path: `/_snapshot/${seg(repo)}/${seg(name)}?wait_for_completion=false`,
    body: pretty(body),
  };
}

export function restoreRequest(repo: string, snapshot: string, body: SnapshotRestore): EsRequest {
  return {
    method: 'POST',
    path: `/_snapshot/${seg(repo)}/${seg(snapshot)}/_restore?wait_for_completion=false`,
    body: pretty(body),
  };
}

export function deleteRequest(repo: string, names: readonly string[]): EsRequest {
  return { method: 'DELETE', path: `/_snapshot/${seg(repo)}/${names.map(seg).join(',')}`, body: '' };
}

export function repoDeleteRequest(name: string): EsRequest {
  return { method: 'DELETE', path: `/_snapshot/${seg(name)}`, body: '' };
}

// ---- create ----

export interface CreateDraft {
  name: string;
  /** Index patterns, comma or line separated; empty means every index. */
  indices: string;
  ignore_unavailable: boolean;
  include_global_state: boolean;
  partial: boolean;
  /** A JSON object as text; empty means none. */
  metadata: string;
}

export const emptyCreateDraft = (): CreateDraft => ({
  name: '',
  indices: '',
  ignore_unavailable: false,
  include_global_state: true,
  partial: false,
  metadata: '',
});

export type MetadataCheck = { ok: true; value: Record<string, unknown> | undefined } | { ok: false };

export function parseMetadata(text: string): MetadataCheck {
  if (text.trim() === '') return { ok: true, value: undefined };
  try {
    const v: unknown = JSON.parse(text);
    if (typeof v === 'object' && v !== null && !Array.isArray(v)) return { ok: true, value: v as Record<string, unknown> };
  } catch {
    /* fall through */
  }
  return { ok: false };
}

const listOf = (patterns: string[]): IndexList => patterns;

/** The body of a create: every option is stated, so the review shows what Elasticsearch will do. */
export function createBody(d: CreateDraft): SnapshotCreate {
  const body: SnapshotCreate = {};
  const patterns = splitList(d.indices);
  if (patterns.length) body.indices = listOf(patterns);
  body.ignore_unavailable = d.ignore_unavailable;
  body.include_global_state = d.include_global_state;
  body.partial = d.partial;
  const m = parseMetadata(d.metadata);
  if (m.ok && m.value) body.metadata = m.value;
  return body;
}

// ---- restore ----

export interface RestoreDraft {
  indices: string;
  rename_pattern: string;
  rename_replacement: string;
  include_global_state: boolean;
  include_aliases: boolean;
  partial: boolean;
  ignore_unavailable: boolean;
  /** A JSON object as text; empty means none. */
  index_settings: string;
  /** Setting keys, comma or line separated. */
  ignore_index_settings: string;
}

export const emptyRestoreDraft = (): RestoreDraft => ({
  indices: '',
  rename_pattern: '',
  rename_replacement: '',
  include_global_state: false,
  include_aliases: true,
  partial: false,
  ignore_unavailable: false,
  index_settings: '',
  ignore_index_settings: '',
});

/** A restore needs both parts of a rename or neither. */
export function renameIncomplete(d: RestoreDraft): boolean {
  return (d.rename_pattern.trim() === '') !== (d.rename_replacement === '');
}

export function restoreBody(d: RestoreDraft): SnapshotRestore {
  const body: SnapshotRestore = {};
  const patterns = splitList(d.indices);
  if (patterns.length) body.indices = listOf(patterns);
  if (d.rename_pattern !== '' && d.rename_replacement !== '') {
    body.rename_pattern = d.rename_pattern;
    body.rename_replacement = d.rename_replacement;
  }
  body.include_global_state = d.include_global_state;
  body.include_aliases = d.include_aliases;
  body.partial = d.partial;
  body.ignore_unavailable = d.ignore_unavailable;
  const settings = parseMetadata(d.index_settings);
  if (settings.ok && settings.value) body.index_settings = settings.value;
  const ignored = splitList(d.ignore_index_settings);
  if (ignored.length) body.ignore_index_settings = ignored;
  return body;
}

/** Query of `GET .../restore-preview` for what is typed. */
export function previewParams(d: RestoreDraft): Record<string, string | undefined> {
  return {
    indices: splitList(d.indices).join(',') || undefined,
    rename_pattern: d.rename_pattern !== '' ? d.rename_pattern : undefined,
    rename_replacement: d.rename_pattern !== '' ? d.rename_replacement : undefined,
  };
}

export interface PreviewSummary {
  matched: number;
  /** Would collide with an open index: Elasticsearch refuses to restore these. */
  conflicts: number;
  /** Replace a closed index of the same name. */
  replacing: number;
  /** Rows in the table (the server sends at most 500). */
  shown: number;
  truncated: boolean;
}

export function summarizePreview(p: RestorePreview): PreviewSummary {
  return {
    matched: p.matched,
    conflicts: p.conflicts,
    replacing: p.rows.filter((r) => r.exists && !r.open).length,
    shown: p.rows.length,
    truncated: p.truncated,
  };
}

// ---- delete ----

/** The names to delete, in the order the user picked them, without duplicates. */
export function deleteNames(selected: Iterable<string>): string[] {
  return [...new Set(selected)];
}

export function deleteBody(names: readonly string[]): { names: string[]; confirm_names: string[] } {
  return { names: [...names], confirm_names: [...names] };
}

// ---- progress ----

/** 0 to 100 from the bytes when the snapshot knows its size, else from the shards. */
export function snapshotPercent(r: RunningSnapshot): number | null {
  if (r.bytes_total !== null && r.bytes_total > 0 && r.bytes_processed !== null) {
    return Math.min(100, (r.bytes_processed / r.bytes_total) * 100);
  }
  if (r.shards.total > 0) return Math.min(100, (r.shards.done / r.shards.total) * 100);
  return null;
}

/** `1 h 02 min`, `3 min 05 s`, `12 s`, `340 ms`. */
export function formatElapsed(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return '—';
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const s = Math.floor(ms / 1000);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  if (h > 0) return `${h} h ${String(m).padStart(2, '0')} min`;
  if (m > 0) return `${m} min ${String(sec).padStart(2, '0')} s`;
  return `${sec} s`;
}
