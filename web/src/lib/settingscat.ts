/**
 * The cluster settings catalog on the client: lookup of a key (exact or pattern), the control
 * and the validation per value type, and the row model of the cluster settings editor.
 *
 * The catalog itself comes from `GET /api/c/{c}/settings/catalog` (ARCHITECTURE 5.9). It lists
 * the DYNAMIC cluster settings the app knows; a key that is not in it is not claimed to be
 * dynamic. Pure functions, no DOM.
 */
import type { CatalogEntry } from '../api-types/CatalogEntry';
import type { CatalogType } from '../api-types/CatalogType';
import type { SettingsCatalog } from '../api-types/SettingsCatalog';
import { formatBytes } from './format';
import { displayValue } from './settingsedit.svelte';
import { formatDuration } from './units';

// ---- catalog lookup ----

/** `*` matches one or more characters, the rest literally (same rule as the server). */
export function patternToRegExp(pattern: string): RegExp {
  const parts = pattern.split('*').map((p) => p.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  return new RegExp(`^${parts.join('.+')}$`);
}

export interface CompiledCatalog {
  major: number;
  /** The entry that applies to `key` (exact first, then the first matching pattern), or null. */
  lookup(key: string): CatalogEntry | null;
  /** Documentation page of an entry, or null. */
  docUrl(entry: CatalogEntry): string | null;
  size: number;
}

export function compileCatalog(c: SettingsCatalog): CompiledCatalog {
  const exact = new Map<string, CatalogEntry>();
  const patterns: Array<{ re: RegExp; entry: CatalogEntry }> = [];
  for (const e of c.entries) {
    if (e.key.includes('*')) patterns.push({ re: patternToRegExp(e.key), entry: e });
    else exact.set(e.key, e);
  }
  const statics = new Set(c.static_exceptions);
  const cache = new Map<string, CatalogEntry | null>();
  return {
    major: c.major,
    size: c.entries.length,
    lookup(key) {
      if (statics.has(key)) return null;
      const e = exact.get(key);
      if (e) return e;
      if (cache.has(key)) return cache.get(key) ?? null;
      const hit = patterns.find((p) => p.re.test(key))?.entry ?? null;
      cache.set(key, hit);
      return hit;
    },
    docUrl(entry) {
      const page = entry.doc ? c.docs[entry.doc] : undefined;
      return page ? `${c.doc_base}${page}` : null;
    },
  };
}

/** The major version of an Elasticsearch version string (`8.19.12` is 8), or undefined. */
export function majorOf(version: string | null | undefined): number | undefined {
  const m = /^(\d+)\./.exec(version ?? '');
  return m ? Number(m[1]) : undefined;
}

// ---- value types ----

export type ControlKind = 'switch' | 'select' | 'number' | 'text' | 'list';

/** The control the editor shows for a catalog entry; a key outside the catalog gets plain text. */
export function controlFor(entry: CatalogEntry | null): ControlKind {
  switch (entry?.type) {
    case 'boolean':
      return 'switch';
    case 'enum':
      return 'select';
    case 'integer':
    case 'float':
      return 'number';
    case 'list':
      return 'list';
    default:
      return 'text';
  }
}

const DURATION = /^-?\d+(\.\d+)?(nanos|micros|ms|s|m|h|d)$/;
const BYTES = /^-?\d+(\.\d+)?(b|kb?|mb?|gb?|tb?|pb?)$/i;
const PERCENT = /^\d+(\.\d+)?%$/;
const RATIO = /^(\d*\.)?\d+$/;
const INTEGER = /^-?\d+$/;
const FLOAT = /^-?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$/;

const DURATION_MS: Record<string, number> = { nanos: 1e-6, micros: 1e-3, ms: 1, s: 1000, m: 60_000, h: 3_600_000, d: 86_400_000 };

/** A duration text in milliseconds (`-1` and `0` are valid without a unit), or null. */
export function parseDurationMs(text: string): number | null {
  const t = text.trim();
  if (t === '0' || t === '-1') return Number(t);
  const m = DURATION.exec(t);
  if (!m) return null;
  const unit = /[a-z]+$/.exec(t)?.[0] ?? 'ms';
  return Number.parseFloat(t) * (DURATION_MS[unit] ?? 1);
}

const BYTE_POWER: Record<string, number> = { b: 0, k: 1, m: 2, g: 3, t: 4, p: 5 };

/** A byte size text in bytes (`-1` and `0` are valid without a unit), or null. */
export function parseBytes(text: string): number | null {
  const t = text.trim();
  if (t === '0' || t === '-1') return Number(t);
  if (!BYTES.test(t)) return null;
  const unit = (/[a-z]+$/i.exec(t)?.[0] ?? 'b').toLowerCase()[0] ?? 'b';
  return Number.parseFloat(t) * 1024 ** (BYTE_POWER[unit] ?? 0);
}

function isPercent(t: string): boolean {
  if (PERCENT.test(t)) return Number.parseFloat(t) <= 100;
  return RATIO.test(t) && Number.parseFloat(t) <= 1;
}

/** Short help for the expected format, shown under the input. */
export function typeHint(entry: CatalogEntry | null): string {
  if (!entry) return 'text';
  switch (entry.type) {
    case 'boolean':
      return 'true or false';
    case 'integer':
      return range('whole number', entry);
    case 'float':
      return range('number', entry);
    case 'duration':
      return 'time, e.g. 30s, 5m, 1h (-1 = off)';
    case 'bytes':
      return 'size, e.g. 512mb, 1gb (-1 = unlimited)';
    case 'percent':
      return 'percentage (85%) or ratio (0.85)';
    case 'bytes_or_percent':
      return 'percentage (85%), ratio or size (10gb)';
    case 'enum':
      return (entry.values ?? []).join(' | ');
    case 'list':
      return 'comma separated list';
    default:
      return 'text';
  }
}

function range(what: string, e: CatalogEntry): string {
  if (e.min !== undefined && e.max !== undefined) return `${what}, ${e.min} to ${e.max}`;
  if (e.min !== undefined) return `${what}, at least ${e.min}`;
  if (e.max !== undefined) return `${what}, at most ${e.max}`;
  return what;
}

/** Client-side check of a typed value; null when it is fine. Elasticsearch stays the judge. */
export function validateValue(entry: CatalogEntry | null, text: string): string | null {
  const t = text.trim();
  if (entry === null) return null;
  if (t === '') return 'The value is empty. Use "Reset" to restore the default.';
  switch (entry.type) {
    case 'boolean':
      return t === 'true' || t === 'false' ? null : 'Use true or false.';
    case 'integer':
    case 'float': {
      const ok = entry.type === 'integer' ? INTEGER.test(t) : FLOAT.test(t);
      if (!ok) return entry.type === 'integer' ? 'Enter a whole number.' : 'Enter a number.';
      const n = Number(t);
      if (entry.min !== undefined && n < entry.min) return `The minimum is ${entry.min}.`;
      if (entry.max !== undefined && n > entry.max) return `The maximum is ${entry.max}.`;
      return null;
    }
    case 'duration':
      return parseDurationMs(t) === null ? 'Enter a time with a unit: nanos, micros, ms, s, m, h, d (for example 30s). -1 and 0 need no unit.' : null;
    case 'bytes':
      return parseBytes(t) === null ? 'Enter a size with a unit: b, kb, mb, gb, tb, pb (for example 512mb). -1 and 0 need no unit.' : null;
    case 'percent':
      return isPercent(t) ? null : 'Enter a percentage like 85% or a ratio from 0 to 1.';
    case 'bytes_or_percent':
      return isPercent(t) || parseBytes(t) !== null ? null : 'Enter a percentage (85%), a ratio (0.85) or a size (10gb).';
    case 'enum':
      return (entry.values ?? []).includes(t) ? null : `Use one of: ${(entry.values ?? []).join(', ')}.`;
    default:
      return null;
  }
}

/** A readable form of a duration or size value (`5m 00s`, `512 MB`), or null for other types. */
export function valueHint(entry: CatalogEntry | null, text: string): string | null {
  if (!entry) return null;
  const t = text.trim();
  if (entry.type === 'duration') {
    const ms = parseDurationMs(t);
    if (ms === null) return null;
    if (ms < 0) return 'disabled or unlimited';
    return `= ${formatDuration(ms)}`;
  }
  if (entry.type === 'bytes' || entry.type === 'bytes_or_percent') {
    const b = parseBytes(t);
    if (b === null) return null;
    if (b < 0) return 'unlimited';
    return `= ${formatBytes(b)}`;
  }
  return null;
}

/** Text of an enum control: the values, plus the current one when it is not among them. */
export function selectOptions(entry: CatalogEntry, current: string): string[] {
  const values = entry.values ?? [];
  return current === '' || values.includes(current) ? values : [current, ...values];
}

/** Editor text of a stored value: lists are shown comma separated, the rest as stored. */
export function editText(entry: CatalogEntry | null, raw: unknown, shown: string): string {
  if (entry?.type === 'list' && Array.isArray(raw)) return raw.map((v) => displayValue(v)).join(', ');
  return shown;
}

// ---- rows of the cluster editor ----

export type Source = 'default' | 'persistent' | 'transient';

export interface ClusterRow {
  key: string;
  group: string;
  entry: CatalogEntry | null;
  /** The catalog says dynamic, or the key is set explicitly (ES only stores dynamic ones). */
  dynamic: boolean;
  /** Where the effective value comes from: transient wins over persistent over the default. */
  source: Source;
  /** The effective value as displayed. */
  value: string;
  /** The effective value as sent by the server (arrays stay arrays). */
  raw: unknown;
  persistent?: string;
  transient?: string;
}

/** Section of a key: its parent path, at most two segments (`cluster.routing`, `indices.recovery`). */
export function groupOf(key: string): string {
  const parts = key.split('.');
  if (parts.length <= 1) return key;
  return parts.slice(0, Math.min(2, parts.length - 1)).join('.');
}

export interface RowSources {
  persistent: Record<string, unknown>;
  transient: Record<string, unknown>;
  /** Defaults (keys set explicitly are not in it); null while loading. */
  defaults: Record<string, unknown> | null;
  catalog: CompiledCatalog | null;
  /** Keys that exist only because an edit was staged (an added setting). */
  extraKeys?: string[];
}

const cmp = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);

/** Every setting there is: defaults, explicit persistent and transient values, and staged additions. */
export function buildClusterRows(src: RowSources): ClusterRow[] {
  const keys = new Set<string>();
  for (const k of Object.keys(src.defaults ?? {})) keys.add(k);
  for (const k of Object.keys(src.persistent)) keys.add(k);
  for (const k of Object.keys(src.transient)) keys.add(k);
  for (const k of src.extraKeys ?? []) keys.add(k);
  const rows: ClusterRow[] = [];
  for (const key of keys) {
    const inT = Object.hasOwn(src.transient, key);
    const inP = Object.hasOwn(src.persistent, key);
    const entry = src.catalog?.lookup(key) ?? null;
    const raw = inT ? src.transient[key] : inP ? src.persistent[key] : (src.defaults?.[key] ?? '');
    const row: ClusterRow = {
      key,
      group: groupOf(key),
      entry,
      dynamic: entry !== null || inT || inP || (src.extraKeys?.includes(key) ?? false),
      source: inT ? 'transient' : inP ? 'persistent' : 'default',
      value: displayValue(raw),
      raw,
    };
    if (inP) row.persistent = displayValue(src.persistent[key]);
    if (inT) row.transient = displayValue(src.transient[key]);
    rows.push(row);
  }
  // Sections first: the rows of one section must be adjacent for `toListItems`.
  rows.sort((a, b) => cmp(a.group, b.group) || cmp(a.key, b.key));
  return rows;
}

export interface RowFilter {
  search: string;
  onlyOverridden: boolean;
  showNonDynamic: boolean;
}

/** Applies the toolbar filters; keys with a staged edit always stay visible. */
export function filterRows(rows: ClusterRow[], f: RowFilter, staged: ReadonlySet<string> = new Set()): ClusterRow[] {
  const needle = f.search.trim().toLowerCase();
  return rows.filter((r) => {
    if (staged.has(r.key)) return true;
    if (!f.showNonDynamic && !r.dynamic) return false;
    if (f.onlyOverridden && r.source === 'default') return false;
    if (needle === '') return true;
    return (
      r.key.toLowerCase().includes(needle) ||
      r.value.toLowerCase().includes(needle) ||
      (r.entry?.desc.toLowerCase().includes(needle) ?? false)
    );
  });
}

export type ListItem =
  | { kind: 'group'; name: string; count: number; overridden: number; collapsed: boolean }
  | { kind: 'row'; row: ClusterRow };

/** Rows in sections with a header each; a collapsed section keeps only its header. */
export function toListItems(rows: ClusterRow[], collapsed: ReadonlySet<string>, ignoreCollapsed: boolean): ListItem[] {
  const out: ListItem[] = [];
  let i = 0;
  while (i < rows.length) {
    const group = rows[i]!.group;
    let j = i;
    let overridden = 0;
    while (j < rows.length && rows[j]!.group === group) {
      if (rows[j]!.source !== 'default') overridden++;
      j++;
    }
    const isCollapsed = !ignoreCollapsed && collapsed.has(group);
    out.push({ kind: 'group', name: group, count: j - i, overridden, collapsed: isCollapsed });
    if (!isCollapsed) for (let k = i; k < j; k++) out.push({ kind: 'row', row: rows[k]! });
    i = j;
  }
  return out;
}

export type { CatalogEntry, CatalogType, SettingsCatalog };
