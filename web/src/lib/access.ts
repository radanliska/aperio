/**
 * What the account may do, as far as the UI can tell (ARCHITECTURE 5.25): the action ids, how a
 * request that was refused maps to an action, and the sentences that say why a control is off.
 * Pure and DOM free; the store that holds the verdicts is `access.svelte.ts`.
 *
 * The rule: a control is disabled only when the answer is a known "no" (the `capabilities`
 * endpoint said so, or Elasticsearch refused the same action earlier in this browser session). An
 * unknown action stays enabled; Elasticsearch decides.
 */

import { ApiError } from './api';

export type ActionId =
  | 'cluster.read'
  | 'settings.write'
  | 'allocation.write'
  | 'relocating.limits'
  | 'shards.relocate'
  | 'ilm.read'
  | 'ilm.policy.write'
  | 'ilm.operate'
  | 'ilm.index'
  | 'templates.read'
  | 'templates.write'
  | 'snapshots.read'
  | 'snapshots.create'
  | 'snapshots.delete'
  | 'snapshots.restore'
  | 'repositories.write'
  | 'index.open'
  | 'index.close'
  | 'index.delete'
  | 'index.maintenance'
  | 'index.settings'
  | 'index.create'
  | 'aliases.write'
  | 'datastreams.assign'
  | 'tasks.cancel'
  | 'search.profile';

export interface ActionInfo {
  /** What the action is, for sentences: "change cluster settings". */
  what: string;
  /** Short name of the privilege that grants it (Elasticsearch's), for sentences. */
  need: string;
  /** ReadonlyREST action pattern, for the hint under the panel. */
  ror: string;
  /** True for actions on an index (the verdict depends on the index name). */
  indexScoped: boolean;
  /** Index privilege of an index-scoped action, as `capabilities/indices` names it. */
  indexPrivilege?: string;
}

export const ACTIONS: Readonly<Record<ActionId, ActionInfo>> = {
  'cluster.read': { what: 'read cluster data', need: 'the cluster privilege "monitor"', ror: 'cluster:monitor/*', indexScoped: false },
  'settings.write': { what: 'change cluster settings', need: 'the cluster privilege "manage"', ror: 'cluster:admin/settings/update', indexScoped: false },
  'allocation.write': { what: 'change shard allocation', need: 'the cluster privilege "manage"', ror: 'cluster:admin/settings/update', indexScoped: false },
  'relocating.limits': { what: 'change the relocation limits', need: 'the cluster privilege "manage"', ror: 'cluster:admin/settings/update', indexScoped: false },
  'shards.relocate': { what: 'move shards', need: 'the cluster privilege "manage"', ror: 'cluster:admin/reroute', indexScoped: false },
  'ilm.read': { what: 'read ILM policies', need: 'the cluster privilege "read_ilm"', ror: 'cluster:admin/ilm/get', indexScoped: false },
  'ilm.policy.write': { what: 'change ILM policies', need: 'the cluster privilege "manage_ilm"', ror: 'cluster:admin/ilm/put and cluster:admin/ilm/delete', indexScoped: false },
  'ilm.operate': { what: 'start or stop ILM', need: 'the cluster privilege "manage_ilm"', ror: 'cluster:admin/ilm/start and cluster:admin/ilm/stop', indexScoped: false },
  'ilm.index': { what: 'change the ILM state of an index', need: 'the index privilege "manage_ilm"', ror: 'indices:admin/ilm/*', indexScoped: true, indexPrivilege: 'manage_ilm' },
  'templates.read': { what: 'read templates', need: 'the cluster privilege "monitor"', ror: 'indices:admin/index_template/get', indexScoped: false },
  'templates.write': { what: 'change templates', need: 'the cluster privilege "manage_index_templates"', ror: 'indices:admin/index_template/put and indices:admin/index_template/delete', indexScoped: false },
  'snapshots.read': { what: 'read repositories and snapshots', need: 'the cluster privilege "monitor_snapshot"', ror: 'cluster:admin/repository/get and cluster:admin/snapshot/get', indexScoped: false },
  'snapshots.create': { what: 'create snapshots', need: 'the cluster privilege "create_snapshot"', ror: 'cluster:admin/snapshot/create', indexScoped: false },
  'snapshots.delete': { what: 'delete snapshots', need: 'the cluster privilege "manage"', ror: 'cluster:admin/snapshot/delete', indexScoped: false },
  'snapshots.restore': { what: 'restore snapshots', need: 'the cluster privilege "manage"', ror: 'cluster:admin/snapshot/restore', indexScoped: false },
  'repositories.write': { what: 'change repositories', need: 'the cluster privilege "manage"', ror: 'cluster:admin/repository/*', indexScoped: false },
  'index.open': { what: 'open an index', need: 'the index privilege "manage"', ror: 'indices:admin/open', indexScoped: true, indexPrivilege: 'manage' },
  'index.close': { what: 'close an index', need: 'the index privilege "manage"', ror: 'indices:admin/close', indexScoped: true, indexPrivilege: 'manage' },
  'index.delete': { what: 'delete an index', need: 'the index privilege "delete_index"', ror: 'indices:admin/delete', indexScoped: true, indexPrivilege: 'delete_index' },
  'index.maintenance': { what: 'refresh, flush, force merge or clear caches of an index', need: 'the index privilege "manage"', ror: 'indices:admin/refresh*, indices:admin/flush*, indices:admin/forcemerge, indices:admin/cache/clear', indexScoped: true, indexPrivilege: 'manage' },
  'index.settings': { what: 'change index settings', need: 'the index privilege "manage"', ror: 'indices:admin/settings/update', indexScoped: true, indexPrivilege: 'manage' },
  'index.create': { what: 'create an index', need: 'the index privilege "create_index"', ror: 'indices:admin/create', indexScoped: true, indexPrivilege: 'create_index' },
  'tasks.cancel': { what: 'cancel running tasks', need: 'the cluster privilege "manage"', ror: 'cluster:admin/tasks/cancel', indexScoped: false },
  'search.profile': { what: 'run a profiled search', need: 'the index privilege "read" on the searched indices', ror: 'indices:data/read/search', indexScoped: false },
  'datastreams.assign': { what: 'add indices to a data stream', need: 'the index privilege "manage" on the data stream and the indices', ror: 'indices:admin/data_stream/modify', indexScoped: false },
  'aliases.write': { what: 'change aliases of an index', need: 'the index privilege "manage"', ror: 'indices:admin/aliases', indexScoped: true, indexPrivilege: 'manage' },
};

/** True for the actions that only read (`cluster.read`, `ilm.read`, ...). */
export function isReadAction(id: ActionId): boolean {
  return id.endsWith('.read');
}

export function isActionId(v: string): v is ActionId {
  return Object.prototype.hasOwnProperty.call(ACTIONS, v);
}

export type Allowed = true | false | 'unknown';

/** The answer of `access.can`. */
export interface Verdict {
  allowed: Allowed;
  /** Why not, when `allowed` is false: one sentence, Elasticsearch's own words included. */
  reason?: string;
  /** What would grant it: "the cluster privilege "manage"". */
  need?: string;
  /** Where the verdict comes from. */
  source?: 'capabilities' | 'refusal';
}

/** What one refusal of Elasticsearch looked like. */
export interface Refusal {
  status: number;
  /** Elasticsearch's reason (or the application's message), truncated. */
  message: string;
  /** `read` for a refused GET, `write` for anything else. */
  kind: 'read' | 'write';
  /** The path that was refused, without the cluster prefix and the query. */
  path: string;
}

export const TEXT = {
  /** `{what}` and `{need}` come from `ACTIONS`, `{detail}` from the verdict's source. */
  denied: 'This is not available: your account may not {what}. {detail}',
  detailCapability: 'It needs {need}; ask an administrator to grant it.',
  detailRefusal: 'Elasticsearch refused it: {message}',
  detailRefusalShort: 'Elasticsearch refused it ({status}). It needs {need}.',
  refusalHead: 'Your account may not do this: Elasticsearch refused {method} {path} ({status}) and said:',
  refusalHeadNoPath: 'Your account may not do this: Elasticsearch refused the request ({status}) and said:',
  refusalNeed: 'It needs {need}.',
} as const;

export function fill(template: string, vars: Readonly<Record<string, string>>): string {
  return template.replace(/\{(\w+)\}/g, (_, k: string) => vars[k] ?? '');
}

/** Cuts text to `max` characters. */
export function clip(text: string, max = 300): string {
  const t = text.replace(/\s+/g, ' ').trim();
  return t.length > max ? `${t.slice(0, max - 1)}…` : t;
}

/** The sentence that says why `action` is off. */
export function reasonText(action: ActionId, refusal?: Pick<Refusal, 'status' | 'message'>): string {
  const info = ACTIONS[action];
  const detail = refusal
    ? refusal.message
      ? fill(TEXT.detailRefusal, { message: clip(refusal.message, 240) })
      : fill(TEXT.detailRefusalShort, { status: String(refusal.status), need: info.need })
    : fill(TEXT.detailCapability, { need: info.need });
  return fill(TEXT.denied, { what: info.what, detail });
}

// ---------------------------------------------------------------------------------------
// Which action a request belongs to
// ---------------------------------------------------------------------------------------

/** What a request (method, path, body) stands for. */
export interface Classified {
  action: ActionId;
  /** Index names the action concerned (index-scoped actions), at most 50. */
  scopes: string[];
  kind: 'read' | 'write';
  /** The path below the cluster prefix, without the query: `indices/ops`. */
  path: string;
}

const MAX_SCOPES = 50;

function seg(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function strings(v: unknown): string[] {
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : typeof v === 'string' ? [v] : [];
}

/** Index names an alias actions body talks about. */
export function aliasScopes(body: unknown): string[] {
  const out = new Set<string>();
  const actions = isRecord(body) && Array.isArray(body['actions']) ? body['actions'] : [];
  for (const a of actions) {
    if (!isRecord(a)) continue;
    for (const key of ['add', 'remove']) {
      const item = a[key];
      if (!isRecord(item)) continue;
      for (const n of [...strings(item['index']), ...strings(item['indices'])]) out.add(n);
    }
  }
  return [...out].slice(0, MAX_SCOPES);
}

/** Index names an `indices/ops` body targets (an explicit list; a filter has none). */
export function opsScopes(body: unknown): string[] {
  const target = isRecord(body) ? body['target'] : undefined;
  if (!isRecord(target)) return [];
  return [...strings(target['names']), ...strings(target['indices'])].slice(0, MAX_SCOPES);
}

/**
 * Maps a request to the action it stands for, or null when it is not one that the access store
 * tracks (the REST console, the cluster session, analysis, reads of indices, ...).
 */
export function classifyRequest(method: string, path: string, body?: unknown): Classified | null {
  const m = /^\/*api\/c\/[^/?#]+\/([^?#]*)/.exec(path);
  if (!m) return null;
  const rest = (m[1] ?? '').replace(/\/+$/, '');
  const parts = rest.split('/').map(seg);
  const verb = method.toUpperCase();
  const write = (action: ActionId, scopes: string[] = []): Classified => ({ action, scopes, kind: 'write', path: rest });
  const read = (action: ActionId): Classified => ({ action, scopes: [], kind: 'read', path: rest });
  const [a, b, c, d, e] = parts;

  if (verb === 'GET' || verb === 'HEAD') {
    if (a === 'ilm') return read('ilm.read');
    if (a === 'templates' || a === 'template-simulate') return read('templates.read');
    if (a === 'repositories' || a === 'snapshot-status' || a === 'restores') return read('snapshots.read');
    if (a === 'relocations' || a === 'cat' || a === 'settings' || a === 'allocation') return read('cluster.read');
    if (a === 'nodes' && b) return read('cluster.read');
    return null;
  }
  if (a === 'settings' && verb === 'PUT') return write('settings.write');
  if (a === 'allocation' && verb === 'PUT') return write('allocation.write');
  if (a === 'shards' && b === 'relocate') return write('shards.relocate');
  if (a === 'aliases' && verb === 'POST') return write('aliases.write', aliasScopes(body));
  if (a === 'indices') {
    if (b === 'ops' && verb === 'POST') {
      const action = isRecord(body) ? body['action'] : undefined;
      const id: ActionId =
        action === 'open' ? 'index.open' : action === 'close' ? 'index.close' : action === 'delete' ? 'index.delete' : 'index.maintenance';
      return write(id, opsScopes(body));
    }
    if (b && c === 'settings' && verb === 'PUT') return write('index.settings', [b]);
    if (b && !c && verb === 'PUT') return write('index.create', [b]);
    return null;
  }
  if (a === 'ilm') {
    if (b === 'start' || b === 'stop') return write('ilm.operate');
    if (b === 'policies' && c && (verb === 'PUT' || verb === 'DELETE')) return write('ilm.policy.write');
    if (b === 'indices' && c && d) return write('ilm.index', [c]);
    return null;
  }
  if (a === 'tasks' && b && c === 'cancel' && verb === 'POST') return write('tasks.cancel');
  if (a === 'searchanalysis' && b === 'profile' && verb === 'POST') return write('search.profile');
  if (a === 'data-streams' && b && c === 'assign' && verb === 'POST') return write('datastreams.assign');
  if (a === 'templates' && b && c && (verb === 'PUT' || verb === 'DELETE')) return write('templates.write');
  if (a === 'repositories' && b) {
    if (!c) return write('repositories.write');
    if (c === 'verify' || c === 'cleanup') return write('repositories.write');
    if (c === 'snapshots' && d === '_delete') return write('snapshots.delete');
    if (c === 'snapshots' && d && e === 'restore') return write('snapshots.restore');
    if (c === 'snapshots' && d && !e && verb === 'PUT') return write('snapshots.create');
  }
  return null;
}

/** Storage key of a verdict: the action id, plus the index name for an index-scoped one. */
export function verdictKey(action: ActionId, scope?: string): string {
  return scope !== undefined && ACTIONS[action].indexScoped ? `${action}@${scope}` : action;
}

/** DOM id of the sentence that explains a disabled control (`aria-describedby` points at it). */
export function reasonId(action: ActionId, scope?: string, suffix?: string): string {
  const clean = (t: string) => t.replace(/[^a-zA-Z0-9_-]+/g, '_');
  return ['why', action.replace(/\./g, '-'), scope !== undefined ? clean(scope) : '', suffix ? clean(suffix) : ''].filter(Boolean).join('-');
}

/**
 * One sentence for a refused request of a valid account (a 403 `forbidden` ApiError), or null for
 * any other error: what was refused, Elasticsearch's words, and what would grant it.
 */
export function refusalText(e: unknown): string | null {
  if (!(e instanceof ApiError) || e.kind !== 'forbidden') return null;
  const path = e.path ? `/${e.path.replace(/^\/*api\/c\/[^/]+\//, '')}` : '';
  const c = e.path ? classifyRequest(e.method ?? 'GET', e.path) : null;
  const said = e.es?.reason ?? e.message;
  const head = path
    ? fill(TEXT.refusalHead, { method: e.method ?? 'GET', path, status: String(e.status) })
    : fill(TEXT.refusalHeadNoPath, { status: String(e.status) });
  const need = c ? ` ${fill(TEXT.refusalNeed, { need: ACTIONS[c.action].need })}` : '';
  return `${head} ${clip(said, 300)}${need}`;
}
