/**
 * Pure helpers of the Aliases screen: query parameters and sort rules, name checks that mirror
 * the server's early validation (Elasticsearch has the last word), the form to `add` action
 * conversion, the guided "move alias" actions, and a check of a hand-written action list. No
 * texts live here: problems are codes the components turn into sentences.
 */
import type { AliasAction } from '../api-types/AliasAction';
import type { AliasAdd } from '../api-types/AliasAdd';
import type { AliasInfo } from '../api-types/AliasInfo';
import type { AliasRemove } from '../api-types/AliasRemove';
import { refusalText } from './access';
import { ApiError } from './api';

/** The server accepts at most this many actions in one request. */
export const MAX_ACTIONS = 100;

export interface AliasListQuery {
  /** An `AliasRow` column; empty keeps the default order (alias, then index). */
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
}

export const ALIAS_SORT_FIELDS: readonly string[] = [
  'alias',
  'index',
  'filter',
  'index_routing',
  'search_routing',
  'is_write_index',
  'is_hidden',
];

/** Query-string parameters of `GET aliases`; an empty sort and filter are left out. */
export function aliasParams(
  query: AliasListQuery,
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
export function nextAliasSort(
  current: { sort: string; dir: 'asc' | 'desc' },
  field: string,
): { sort: string; dir: 'asc' | 'desc' } {
  if (current.sort === field) return { sort: field, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  return { sort: field, dir: 'asc' };
}

// ---- names ----

export type NameProblem = 'empty' | 'too_long' | 'dot' | 'leading' | 'uppercase' | 'chars' | 'wildcard';

const FORBIDDEN = new Set([' ', '"', '\\', '<', '|', ',', '>', '/', '?', '#', ':']);

function utf8Length(s: string): number {
  return new TextEncoder().encode(s).length;
}

function nameProblem(name: string, pattern: boolean, lowercase: boolean): NameProblem | null {
  if (name === '') return 'empty';
  if (utf8Length(name) > 255) return 'too_long';
  if (name === '.' || name === '..') return 'dot';
  if (/^[_\-+]/.test(name) && !(pattern && name === '_all')) return 'leading';
  for (const ch of name) {
    const code = ch.codePointAt(0) ?? 0;
    if (code < 0x20 || code === 0x7f || FORBIDDEN.has(ch)) return 'chars';
    if (ch === '*' && !pattern) return 'wildcard';
  }
  if (lowercase && name !== name.toLowerCase()) return 'uppercase';
  return null;
}

/** The name of an alias being created: lowercase, no wildcard. */
export function aliasNameProblem(name: string): NameProblem | null {
  return nameProblem(name, false, true);
}

/** An index name; `pattern` allows `*` (in a hand-written action). */
export function indexNameProblem(name: string, pattern = false): NameProblem | null {
  return nameProblem(name, pattern, false);
}

// ---- the form and the actions ----

export interface AliasForm {
  index: string;
  alias: string;
  /** The filter as JSON text; blank for none. */
  filter: string;
  indexRouting: string;
  searchRouting: string;
  writeIndex: boolean;
  hidden: boolean;
  /** The alias was explicitly not the write index before (edit): keep saying so. */
  keepWriteFalse: boolean;
}

export function emptyForm(): AliasForm {
  return {
    index: '',
    alias: '',
    filter: '',
    indexRouting: '',
    searchRouting: '',
    writeIndex: false,
    hidden: false,
    keepWriteFalse: false,
  };
}

export function formFromInfo(index: string, info: AliasInfo): AliasForm {
  return {
    index,
    alias: info.alias,
    filter: info.filter === null ? '' : JSON.stringify(info.filter, null, 2),
    indexRouting: info.index_routing,
    searchRouting: info.search_routing,
    writeIndex: info.is_write_index === true,
    hidden: info.is_hidden,
    keepWriteFalse: info.is_write_index === false,
  };
}

export type FilterParse =
  | { ok: true; value: Record<string, unknown> | undefined }
  | { ok: false; reason: 'invalid' | 'not_object' };

/** Blank is "no filter"; anything else must be a JSON object. */
export function parseFilter(text: string): FilterParse {
  if (text.trim() === '') return { ok: true, value: undefined };
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return { ok: false, reason: 'invalid' };
  }
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return { ok: false, reason: 'not_object' };
  return { ok: true, value: value as Record<string, unknown> };
}

/** Everything wrong with the form, as codes: empty when the form can be reviewed. */
export interface FormProblems {
  index: NameProblem | null;
  alias: NameProblem | null;
  filter: 'invalid' | 'not_object' | null;
}

export function formProblems(form: AliasForm, editing: boolean): FormProblems {
  const filter = parseFilter(form.filter);
  return {
    index: indexNameProblem(form.index.trim()),
    // An existing alias is not renamed: its name is not checked again.
    alias: editing ? null : aliasNameProblem(form.alias.trim()),
    filter: filter.ok ? null : filter.reason,
  };
}

export function formIsValid(p: FormProblems): boolean {
  return p.index === null && p.alias === null && p.filter === null;
}

/** The `add` action of the form. The filter must already be valid (see `formProblems`). */
export function addAction(form: AliasForm): AliasAction {
  const filter = parseFilter(form.filter);
  const add: AliasAdd = { index: form.index.trim(), alias: form.alias.trim() };
  if (filter.ok && filter.value !== undefined) add.filter = filter.value;
  if (form.indexRouting.trim() !== '') add.index_routing = form.indexRouting.trim();
  if (form.searchRouting.trim() !== '') add.search_routing = form.searchRouting.trim();
  if (form.writeIndex) add.is_write_index = true;
  else if (form.keepWriteFalse) add.is_write_index = false;
  if (form.hidden) add.is_hidden = true;
  return { add };
}

export function removeAction(index: string, alias: string): AliasAction {
  const remove: AliasRemove = { index, alias };
  return { remove };
}

export interface MoveOptions {
  alias: string;
  from: string;
  to: string;
  /** The new index becomes the write index of the alias. */
  makeWrite: boolean;
  /** The alias on the old index, to carry its filter and routing over; null to move it bare. */
  copy: AliasInfo | null;
}

/** The atomic swap: remove from the old index, add to the new one, in this order. */
export function moveActions(o: MoveOptions): AliasAction[] {
  const add: AliasAdd = { index: o.to, alias: o.alias };
  if (o.copy) {
    if (o.copy.filter !== null) add.filter = o.copy.filter;
    if (o.copy.index_routing !== '') add.index_routing = o.copy.index_routing;
    if (o.copy.search_routing !== '') add.search_routing = o.copy.search_routing;
    if (o.copy.is_hidden) add.is_hidden = true;
  }
  if (o.makeWrite) add.is_write_index = true;
  return [removeAction(o.from, o.alias), { add }];
}

export type MoveProblem = 'same' | 'to_index' | 'no_alias' | 'no_from';

export function moveProblem(o: Pick<MoveOptions, 'alias' | 'from' | 'to'>): MoveProblem | null {
  if (o.alias === '') return 'no_alias';
  if (o.from === '') return 'no_from';
  if (indexNameProblem(o.to.trim()) !== null) return 'to_index';
  if (o.from === o.to.trim()) return 'same';
  return null;
}

// ---- the review ----

export interface ActionSummary {
  kind: 'add' | 'remove';
  indices: string[];
  aliases: string[];
  /** `add` only. */
  filter: boolean;
  routing: string;
  write: boolean | null;
  hidden: boolean;
}

function listOf(one: string | undefined, many: string[] | undefined): string[] {
  return one !== undefined ? [one] : (many ?? []);
}

/** What one action does, as data for the review sentence. */
export function summarize(action: AliasAction): ActionSummary {
  if ('add' in action) {
    const a = action.add;
    const routing = [a.routing, a.index_routing, a.search_routing].filter((r): r is string => !!r);
    return {
      kind: 'add',
      indices: listOf(a.index, a.indices),
      aliases: listOf(a.alias, a.aliases),
      filter: a.filter !== undefined,
      routing: [...new Set(routing)].join(' / '),
      write: a.is_write_index ?? null,
      hidden: a.is_hidden === true,
    };
  }
  const r = action.remove;
  return {
    kind: 'remove',
    indices: listOf(r.index, r.indices),
    aliases: listOf(r.alias, r.aliases),
    filter: false,
    routing: '',
    write: null,
    hidden: false,
  };
}

export function hasRemove(actions: readonly AliasAction[]): boolean {
  return actions.some((a) => 'remove' in a);
}

/** The body that will be sent. */
export function actionsBody(actions: readonly AliasAction[]): { actions: AliasAction[] } {
  return { actions: [...actions] };
}

/** The body as read-only review text. */
export function actionsJson(actions: readonly AliasAction[]): string {
  return JSON.stringify(actionsBody(actions), null, 2);
}

// ---- a hand-written action list ----

export type ActionsCheck =
  | { ok: true; actions: AliasAction[] }
  | {
      ok: false;
      code: 'empty' | 'json' | 'shape' | 'no_actions' | 'too_many' | 'one_key' | 'remove_index' | 'unknown_action' | 'bad_name';
      /** The 1-based action the problem is in, when it is about one. */
      n?: number;
    };

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function namesOf(o: Record<string, unknown>, one: string, many: string): unknown[] {
  if (typeof o[one] === 'string') return [o[one]];
  const list = o[many];
  return Array.isArray(list) ? list : [];
}

/**
 * Checks what the "edit actions" dialog holds before it goes to the review: the shape the
 * server wants, and the names. The server checks again; this only spares a round trip.
 */
export function checkActionsText(text: string): ActionsCheck {
  if (text.trim() === '') return { ok: false, code: 'empty' };
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return { ok: false, code: 'json' };
  }
  if (!isObject(value) || !Array.isArray(value['actions'])) return { ok: false, code: 'shape' };
  const items: unknown[] = value['actions'];
  if (items.length === 0) return { ok: false, code: 'no_actions' };
  if (items.length > MAX_ACTIONS) return { ok: false, code: 'too_many' };
  for (const [i, item] of items.entries()) {
    const n = i + 1;
    if (!isObject(item) || Object.keys(item).length !== 1) return { ok: false, code: 'one_key', n };
    const kind = Object.keys(item)[0]!;
    if (kind === 'remove_index') return { ok: false, code: 'remove_index', n };
    if (kind !== 'add' && kind !== 'remove') return { ok: false, code: 'unknown_action', n };
    const body = item[kind];
    if (!isObject(body)) return { ok: false, code: 'shape', n };
    const indices = namesOf(body, 'index', 'indices');
    const aliases = namesOf(body, 'alias', 'aliases');
    const creating = kind === 'add';
    const bad =
      indices.length === 0 ||
      aliases.length === 0 ||
      indices.some((x) => typeof x !== 'string' || indexNameProblem(x, true) !== null) ||
      aliases.some((x) =>
        typeof x !== 'string' ? true : (creating ? aliasNameProblem(x) : indexNameProblem(x, true)) !== null,
      );
    if (bad) return { ok: false, code: 'bad_name', n };
  }
  return { ok: true, actions: items as AliasAction[] };
}

/** A starting point for the "edit actions" dialog. */
export const ACTIONS_TEMPLATE = JSON.stringify(
  { actions: [{ add: { index: 'my-index', alias: 'my-alias' } }] },
  null,
  2,
);

// ---- errors ----

/** What to show for a failed request: Elasticsearch's own words when it answered, else ours. */
export function aliasErrorText(e: unknown): string {
  const refused = refusalText(e);
  if (refused) return refused;
  if (e instanceof ApiError) {
    const es = e.es;
    if (es?.reason) return es.type ? `${es.type}: ${es.reason}` : es.reason;
    return e.message;
  }
  return e instanceof Error ? e.message : String(e);
}
