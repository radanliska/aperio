/**
 * Editing model for flat settings (index settings and cluster persistent settings).
 *
 * The user stages edits (set a value / reset a key); `computeChanges` turns them into the
 * list of real changes against the settings currently in effect (no-ops drop out), which the
 * review dialog shows as a diff and `toPayload` turns into the PUT body.
 */

export type Scalar = string | number | boolean;
export type SettingValue = Scalar | Scalar[] | null;

/** A staged edit; `list` marks a list setting: the text is a comma separated list, sent as an array. */
export type Edit = { kind: 'set'; text: string; list?: boolean } | { kind: 'reset' };

export interface Change {
  key: string;
  kind: 'add' | 'modify' | 'reset';
  /** The current value as displayed, null when the key is not set explicitly. */
  old: string | null;
  /** The new value as displayed, null for a reset. */
  new: string | null;
  /** What goes into the PUT body. */
  value: SettingValue;
}

/** How a settings value is shown: strings as they are, arrays and objects as compact JSON. */
export function displayValue(v: unknown): string {
  if (v === null || v === undefined) return '';
  if (typeof v === 'string') return v;
  if (typeof v === 'number' || typeof v === 'boolean') return String(v);
  return JSON.stringify(v);
}

export type ParsedInput = { ok: true; value: Scalar | Scalar[] } | { ok: false; error: string };

/**
 * Input text to a value. `[...]` is a JSON array of scalars; otherwise a string (ES accepts
 * numbers and booleans as strings). With `original` an array, a plain comma separated list
 * is accepted as an array too.
 */
export function parseInput(text: string, original?: unknown, list = false): ParsedInput {
  const t = text.trim();
  if (t === '') return { ok: false, error: 'The value is empty. Use "Reset" to restore the default.' };
  if (t.startsWith('[')) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(t);
    } catch {
      return { ok: false, error: 'Not valid JSON. Write an array like ["a", "b"].' };
    }
    if (!Array.isArray(parsed)) return { ok: false, error: 'Expected a JSON array.' };
    const out: Scalar[] = [];
    for (const item of parsed) {
      if (typeof item === 'string' || typeof item === 'number' || typeof item === 'boolean') out.push(item);
      else return { ok: false, error: 'Array items must be strings, numbers, or booleans.' };
    }
    if (out.length === 0) return { ok: false, error: 'The array is empty. Use "Reset" to restore the default.' };
    return { ok: true, value: out };
  }
  if (list || Array.isArray(original)) {
    const items = t.split(',').map((s) => s.trim()).filter((s) => s.length > 0);
    if (items.length === 0) return { ok: false, error: 'The list is empty. Use "Reset" to restore the default.' };
    return { ok: true, value: items };
  }
  return { ok: true, value: t };
}

/** Same rules as the server (1 to 256 characters, no whitespace); null when valid. */
export function validateKey(key: string): string | null {
  if (key.length === 0) return 'Enter a setting name.';
  if (key.length > 256) return 'The name is longer than 256 characters.';
  if (/\s/.test(key)) return 'The name must not contain whitespace.';
  return null;
}

export interface ChangeSet {
  changes: Change[];
  /** Per key: why the staged value cannot be sent (parse errors). */
  errors: Record<string, string>;
}

/**
 * Compares the staged edits with the settings in effect. `explicit` holds only the explicitly set
 * ones (of the target being written). `validate` may refuse a staged text (type checks).
 */
export function computeChanges(
  explicit: Record<string, unknown>,
  edits: Record<string, Edit>,
  validate?: (key: string, text: string) => string | null,
): ChangeSet {
  const changes: Change[] = [];
  const errors: Record<string, string> = {};
  for (const key of Object.keys(edits).sort()) {
    const edit = edits[key];
    if (!edit) continue;
    const isSet = Object.hasOwn(explicit, key);
    const current = isSet ? displayValue(explicit[key]) : null;
    if (edit.kind === 'reset') {
      if (isSet) changes.push({ key, kind: 'reset', old: current, new: null, value: null });
      continue;
    }
    const invalid = validate?.(key, edit.text) ?? null;
    if (invalid) {
      errors[key] = invalid;
      continue;
    }
    const parsed = parseInput(edit.text, explicit[key], edit.list === true);
    if (!parsed.ok) {
      errors[key] = parsed.error;
      continue;
    }
    const next = displayValue(parsed.value);
    if (isSet && next === current) continue;
    changes.push({ key, kind: isSet ? 'modify' : 'add', old: current, new: next, value: parsed.value });
  }
  return { changes, errors };
}

/** The PUT body for the changes. */
export function toPayload(changes: Change[]): Record<string, SettingValue> {
  const out: Record<string, SettingValue> = {};
  for (const c of changes) out[c.key] = c.value;
  return out;
}

/** Index settings ES never lets anyone change after creation. */
const FINAL_INDEX_KEYS = new Set([
  'index.number_of_shards',
  'index.uuid',
  'index.creation_date',
  'index.version.created',
  'index.version.upgraded',
  'index.provided_name',
]);

/** Settings that are not dynamic: they can only change on a closed index (or at creation). */
const STATIC_INDEX_KEYS = ['index.codec', 'index.store.type', 'index.number_of_routing_shards', 'index.sort.', 'index.soft_deletes.enabled', 'index.routing_partition_size', 'index.shard.check_on_startup'];

export type KeyHint = { level: 'final' | 'static'; text: string };

/** A client-side hint for index settings that cannot be changed on an open index; ES stays the judge. */
export function indexKeyHint(key: string): KeyHint | null {
  const k = key.startsWith('index.') ? key : `index.${key}`;
  if (FINAL_INDEX_KEYS.has(k)) return { level: 'final', text: 'Fixed when the index is created and cannot be changed.' };
  if (STATIC_INDEX_KEYS.some((p) => (p.endsWith('.') ? k.startsWith(p) : k === p))) {
    return { level: 'static', text: 'Not dynamic: Elasticsearch only accepts it while the index is closed.' };
  }
  return null;
}

/** Keys of `changes` that are also set in `transient`, which wins over persistent settings. */
export function shadowedByTransient(changes: Change[], transient: Record<string, unknown>): string[] {
  return changes.filter((c) => Object.hasOwn(transient, c.key)).map((c) => c.key);
}

/** The settings a cluster change can be written to. */
export type ClusterTarget = 'persistent' | 'transient';

/** Keys of `changes` (a transient write) that mask a persistent value: the transient one wins. */
export function maskingPersistent(changes: Change[], persistent: Record<string, unknown>): string[] {
  return changes.filter((c) => c.kind !== 'reset' && Object.hasOwn(persistent, c.key)).map((c) => c.key);
}

export interface SettingRow {
  key: string;
  /** Current value in effect (explicit or default) as displayed. */
  value: string;
  source: 'set' | 'default';
}

/** The merged, sorted key list of the editor: explicit settings, optional defaults, and keys added by staged edits. */
export function buildRows(
  explicit: Record<string, unknown>,
  defaults: Record<string, unknown> | null,
  edits: Record<string, Edit>,
  search: string,
): SettingRow[] {
  const rows = new Map<string, SettingRow>();
  if (defaults) {
    for (const [k, v] of Object.entries(defaults)) rows.set(k, { key: k, value: displayValue(v), source: 'default' });
  }
  for (const [k, v] of Object.entries(explicit)) rows.set(k, { key: k, value: displayValue(v), source: 'set' });
  for (const k of Object.keys(edits)) {
    if (!rows.has(k)) rows.set(k, { key: k, value: '', source: 'default' });
  }
  const needle = search.trim().toLowerCase();
  const list = [...rows.values()].filter(
    (r) => needle === '' || r.key.toLowerCase().includes(needle) || r.value.toLowerCase().includes(needle),
  );
  list.sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  return list;
}

/** The staged edits of one editor. */
export class SettingsEdits {
  edits = $state<Record<string, Edit>>({});

  get keys(): string[] {
    return Object.keys(this.edits);
  }

  has(key: string): boolean {
    return Object.hasOwn(this.edits, key);
  }

  setText(key: string, text: string, list = false): void {
    this.edits[key] = list ? { kind: 'set', text, list } : { kind: 'set', text };
  }

  reset(key: string): void {
    this.edits[key] = { kind: 'reset' };
  }

  discard(key: string): void {
    delete this.edits[key];
  }

  clear(): void {
    this.edits = {};
  }
}
