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
  | 'connection.test'
  | 'cluster.read'
  | 'settings.write'
  | 'allocation.write'
  | 'relocating.limits'
  | 'shards.relocate'
  | 'ilm.read'
  | 'ilm.policy.write'
  | 'ilm.operate'
  | 'ilm.index'
  | 'ilm.bulk'
  | 'slm.read'
  | 'slm.policy.write'
  | 'slm.execute'
  | 'slm.operate'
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
  | 'datastreams.rollover'
  | 'datastreams.delete'
  | 'tasks.cancel'
  | 'search.profile'
  | 'overview.read'
  | 'index.read'
  | 'aliases.read'
  | 'datastreams.read'
  | 'nodestats.read'
  | 'tasks.read'
  | 'pending.read'
  | 'hotthreads.read'
  | 'rates.read'
  | 'nodes.network'
  | 'nodes.diskfill'
  | 'hotspots.read'
  | 'healthcheck.read'
  | 'healthcheck.dated'
  | 'forcemerge.read'
  | 'forcemerge.running'
  | 'relocations.read'
  | 'relocations.reasons'
  | 'allocation.read'
  | 'ilm.explain.read'
  | 'searchstats.read'
  | 'slowlog.read'
  | 'capacity.read'
  | 'templates.simulate'
  | 'analyze.run'
  | 'docs.read'
  | 'console.fields'
  | 'docs.insert'
  | 'docs.edit'
  | 'docs.delete';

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
  /**
   * A screen that makes several calls lists them here, each with its own privilege and action;
   * `need` and `ror` are then the summary. The sentence shows "Needs:" and one line per call.
   */
  parts?: readonly NeedPart[];
}

/** One call of a screen and what grants it. */
export interface NeedPart {
  call: string;
  need: string;
  ror: string;
}

const MON = 'the cluster privilege "monitor"';
const IDX_MON = 'the index privilege "monitor"';

/**
 * The calls that load the cluster snapshot every screen is built on, as the real 403s of Elasticsearch 8.19
 * named them for an account without roles: `_cluster/health` cluster:monitor/health, `_cat/nodes` cluster:monitor/state,
 * `_cat/indices` indices:monitor/settings/get, `_cat/shards` indices:monitor/stats.
 */
const SNAPSHOT_PARTS: readonly NeedPart[] = [
  { call: 'GET _cluster/health', need: MON, ror: 'cluster:monitor/health' },
  { call: 'GET _cat/nodes', need: MON, ror: 'cluster:monitor/*' },
  { call: 'GET _cat/indices', need: `${MON} and ${IDX_MON}`, ror: 'cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats' },
  { call: 'GET _cat/shards', need: `${MON} and ${IDX_MON}`, ror: 'cluster:monitor/state and indices:monitor/stats' },
];

export const ACTIONS: Readonly<Record<ActionId, ActionInfo>> = {
  // The connection test (5.42): the first stages (name, connection, TLS, HTTP) need no privilege; GET / and the minimal read need
  // the cluster privilege "monitor". `cluster:monitor/main` is the action that refuses a native account without cluster privileges
  // (the sign-in check of 5.15 relies on it) and `cluster:monitor/health` is the one a real 403 of `GET _cluster/health` names.
  'connection.test': {
    what: 'test the connection to a cluster',
    need: `${MON} (the name, connection, TLS and HTTP stages need no privilege at all)`,
    ror: 'cluster:monitor/main and cluster:monitor/health',
    indexScoped: false,
    parts: [
      { call: 'GET /', need: MON, ror: 'cluster:monitor/main' },
      { call: 'GET _cluster/health', need: MON, ror: 'cluster:monitor/health' },
    ],
  },
  'cluster.read': { what: 'read cluster data', need: 'the cluster privilege "monitor"', ror: 'cluster:monitor/*', indexScoped: false },
  'settings.write': { what: 'change cluster settings', need: 'the cluster privilege "manage"', ror: 'cluster:admin/settings/update', indexScoped: false },
  'allocation.write': { what: 'change shard allocation', need: 'the cluster privilege "manage"', ror: 'cluster:admin/settings/update', indexScoped: false },
  'relocating.limits': { what: 'change the relocation limits', need: 'the cluster privilege "manage"', ror: 'cluster:admin/settings/update', indexScoped: false },
  'shards.relocate': { what: 'move shards', need: 'the cluster privilege "manage"', ror: 'cluster:admin/reroute', indexScoped: false },
  'ilm.read': { what: 'read ILM policies', need: 'the cluster privilege "read_ilm"', ror: 'cluster:admin/ilm/get and cluster:admin/ilm/operation_mode/get', indexScoped: false },
  'ilm.policy.write': { what: 'change ILM policies', need: 'the cluster privilege "manage_ilm"', ror: 'cluster:admin/ilm/put and cluster:admin/ilm/delete', indexScoped: false },
  'ilm.operate': { what: 'start or stop ILM', need: 'the cluster privilege "manage_ilm"', ror: 'cluster:admin/ilm/start and cluster:admin/ilm/stop', indexScoped: false },
  'ilm.index': { what: 'change the ILM state of an index', need: 'the index privilege "manage_ilm" (retry, remove), the cluster privilege "manage_ilm" (move a step) and the index privilege "manage" (assign a policy)', ror: 'indices:admin/ilm/retry, indices:admin/ilm/remove_policy, cluster:admin/ilm/_move/post and indices:admin/settings/update', indexScoped: true, indexPrivilege: 'manage_ilm' },
  // Read from real 403s of Elasticsearch 8.19: `PUT {indices}/_settings` names indices:admin/settings/update (granted by manage, all) and `POST {indices}/_ilm/remove` names indices:admin/ilm/remove_policy (granted by manage_ilm, manage, all). A bulk change is one request per batch of indices.
  'ilm.bulk': { what: 'change the ILM policy of many indices', need: 'the index privilege "manage" on the indices (assigning a policy) and "manage_ilm" (removing it)', ror: 'indices:admin/settings/update (assign) and indices:admin/ilm/remove_policy (remove)', indexScoped: false },
  // Every SLM action name below was read from a real 403 of Elasticsearch 8.19 (an account with only the cluster privilege "monitor"):
  // get and status are granted by read_slm, manage_slm, manage; stats, put, delete, execute, execute-retention, start and stop only by manage_slm and manage.
  'slm.read': { what: 'read snapshot lifecycle policies', need: 'the cluster privilege "read_slm" (the statistics strip needs "manage_slm")', ror: 'cluster:admin/slm/get, cluster:admin/slm/status and cluster:admin/slm/stats', indexScoped: false },
  'slm.policy.write': { what: 'change snapshot lifecycle policies', need: 'the cluster privilege "manage_slm"', ror: 'cluster:admin/slm/put and cluster:admin/slm/delete', indexScoped: false },
  'slm.execute': { what: 'run a snapshot policy or its retention now', need: 'the cluster privilege "manage_slm"', ror: 'cluster:admin/slm/execute and cluster:admin/slm/execute-retention', indexScoped: false },
  'slm.operate': { what: 'start or stop SLM', need: 'the cluster privilege "manage_slm"', ror: 'cluster:admin/slm/start and cluster:admin/slm/stop', indexScoped: false },
  'templates.read': { what: 'read templates', need: 'the cluster privilege "monitor"', ror: 'indices:admin/index_template/get, cluster:admin/component_template/get and indices:admin/template/get', indexScoped: false },
  'templates.write': { what: 'change templates', need: 'the cluster privilege "manage_index_templates"', ror: 'indices:admin/index_template/put, indices:admin/index_template/delete, cluster:admin/component_template/put, cluster:admin/component_template/delete, indices:admin/template/put and indices:admin/template/delete', indexScoped: false },
  'snapshots.read': { what: 'read repositories and snapshots', need: 'the cluster privilege "monitor_snapshot"', ror: 'cluster:admin/repository/get, cluster:admin/snapshot/get and cluster:admin/snapshot/status', indexScoped: false },
  'snapshots.create': { what: 'create snapshots', need: 'the cluster privilege "create_snapshot"', ror: 'cluster:admin/snapshot/create', indexScoped: false },
  'snapshots.delete': { what: 'delete snapshots', need: 'the cluster privilege "manage"', ror: 'cluster:admin/snapshot/delete', indexScoped: false },
  'snapshots.restore': { what: 'restore snapshots', need: 'the cluster privilege "manage"', ror: 'cluster:admin/snapshot/restore', indexScoped: false },
  'repositories.write': { what: 'change repositories', need: 'the cluster privilege "manage"', ror: 'cluster:admin/repository/*', indexScoped: false },
  'index.open': { what: 'open an index', need: 'the index privilege "manage"', ror: 'indices:admin/open', indexScoped: true, indexPrivilege: 'manage' },
  'index.close': { what: 'close an index', need: 'the index privilege "manage"', ror: 'indices:admin/close', indexScoped: true, indexPrivilege: 'manage' },
  'index.delete': { what: 'delete an index', need: 'the index privilege "delete_index"', ror: 'indices:admin/delete', indexScoped: true, indexPrivilege: 'delete_index' },
  'index.maintenance': { what: 'refresh, flush, force merge or clear caches of an index', need: 'the index privilege "maintenance" (clearing caches needs "manage")', ror: 'indices:admin/refresh*, indices:admin/flush*, indices:admin/forcemerge, indices:admin/cache/clear', indexScoped: true, indexPrivilege: 'manage' },
  'index.settings': { what: 'change index settings', need: 'the index privilege "manage"', ror: 'indices:admin/settings/update', indexScoped: true, indexPrivilege: 'manage' },
  'index.create': { what: 'create an index', need: 'the index privilege "create_index"', ror: 'indices:admin/create', indexScoped: true, indexPrivilege: 'create_index' },
  'tasks.cancel': { what: 'cancel running tasks', need: 'the cluster privilege "cancel_task" (or "manage")', ror: 'cluster:admin/tasks/cancel', indexScoped: false },
  'search.profile': { what: 'run a profiled search', need: 'the index privilege "read" on the searched indices', ror: 'indices:data/read/search', indexScoped: false },
  'datastreams.assign': { what: 'add indices to a data stream', need: 'the index privilege "manage" on the data stream and the indices', ror: 'indices:admin/data_stream/modify', indexScoped: false },
  // Both names below were read from real 403s of Elasticsearch 8.19: indices:admin/rollover (granted by manage, manage_follow_index, all) and
  // indices:admin/data_stream/delete (granted by delete_index, manage, all). An account with delete_index on the stream name alone can delete the
  // stream with its backing indices (verified), so the backing indices need no separate privilege.
  'datastreams.rollover': { what: 'roll over a data stream', need: 'the index privilege "manage" on the data stream', ror: 'indices:admin/rollover', indexScoped: false },
  'datastreams.delete': { what: 'delete a data stream with all its backing indices', need: 'the index privilege "delete_index" on the data stream', ror: 'indices:admin/data_stream/delete', indexScoped: false },
  // Data explorer (5.38). The privilege and ReadonlyREST names are the standard actions, not yet read from a real refusal: correct them here.
  // Console field-name autocomplete (5.17). Read from real 403s of Elasticsearch 8.19: `GET _resolve/index/{target}` names indices:admin/resolve/index (granted by view_index_metadata, manage, read, all) and `GET {target}/_mapping` names indices:admin/mappings/get (view_index_metadata, manage, all).
  'console.fields': { what: 'list the field names of an index for the console autocomplete', need: 'the index privilege "view_index_metadata" on the index', ror: 'indices:admin/mappings/get and indices:admin/resolve/index', indexScoped: true, indexPrivilege: 'view_index_metadata' },
  'docs.read': { what: 'read documents', need: 'the index privileges "read" and "view_index_metadata" on the index', ror: 'indices:data/read/search, indices:data/read/get, indices:admin/mappings/get and indices:admin/resolve/index', indexScoped: true, indexPrivilege: 'read' },
  'docs.insert': { what: 'insert a document', need: 'the index privilege "create_doc" (or "index", "write")', ror: 'indices:data/write/index', indexScoped: true, indexPrivilege: 'write' },
  'docs.edit': { what: 'edit a document', need: 'the index privilege "index" (or "write")', ror: 'indices:data/write/index', indexScoped: true, indexPrivilege: 'write' },
  'docs.delete': { what: 'delete a document', need: 'the index privilege "delete" (or "write")', ror: 'indices:data/write/delete', indexScoped: true, indexPrivilege: 'write' },
  'aliases.write': { what: 'change aliases of an index', need: 'the index privilege "manage"', ror: 'indices:admin/aliases', indexScoped: true, indexPrivilege: 'manage' },
  'overview.read': {
    what: 'read the cluster overview (health, nodes, indices and shards)',
    need: `${MON} and ${IDX_MON} on the indices to list`,
    ror: 'cluster:monitor/*, indices:monitor/settings/get and indices:monitor/stats',
    indexScoped: false,
    parts: SNAPSHOT_PARTS,
  },
  'index.read': {
    what: 'read an index (statistics, settings, mappings)',
    need: `${IDX_MON} and the index privilege "view_index_metadata" on the index, and ${MON}`,
    ror: 'indices:monitor/stats, indices:monitor/settings/get, indices:admin/mappings/get and indices:admin/aliases/get',
    indexScoped: false,
  },
  'aliases.read': { what: 'read aliases', need: 'the index privilege "view_index_metadata"', ror: 'indices:admin/aliases/get', indexScoped: false },
  'datastreams.read': {
    what: 'read data streams',
    need: 'the index privileges "view_index_metadata" and "monitor" on the data streams',
    ror: 'indices:admin/data_stream/get, indices:monitor/data_stream/stats and indices:monitor/settings/get',
    indexScoped: false,
  },
  'nodestats.read': {
    what: 'read node statistics (thread pools, indexing pressure)',
    need: MON,
    ror: 'cluster:monitor/nodes/stats and cluster:monitor/nodes/info',
    indexScoped: false,
  },
  'tasks.read': { what: 'list running tasks', need: MON, ror: 'cluster:monitor/tasks/lists', indexScoped: false },
  'pending.read': { what: 'read the master queue', need: MON, ror: 'cluster:monitor/task', indexScoped: false },
  'hotthreads.read': { what: 'read hot threads', need: MON, ror: 'cluster:monitor/nodes/hot_threads and cluster:monitor/state', indexScoped: false },
  'rates.read': {
    what: 'read indexing and search rates',
    need: `${MON} and ${IDX_MON}`,
    ror: 'cluster:monitor/nodes/stats, cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats',
    indexScoped: false,
    parts: [
      { call: 'GET _nodes/stats', need: MON, ror: 'cluster:monitor/nodes/stats' },
      { call: 'GET _cat/indices', need: `${MON} and ${IDX_MON}`, ror: 'cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats' },
    ],
  },
  'nodes.network': {
    what: 'read the network traffic of the nodes',
    need: MON,
    ror: 'cluster:monitor/nodes/stats',
    indexScoped: false,
    parts: [
      { call: 'GET _nodes/stats/transport', need: MON, ror: 'cluster:monitor/nodes/stats' },
      { call: 'GET _nodes/stats/http', need: MON, ror: 'cluster:monitor/nodes/stats' },
    ],
  },
  'nodes.diskfill': {
    what: 'estimate when the node disks reach their watermarks',
    need: MON,
    ror: 'cluster:monitor/nodes/stats',
    indexScoped: false,
    parts: [{ call: 'GET _nodes/stats/fs', need: MON, ror: 'cluster:monitor/nodes/stats' }],
  },
  'hotspots.read': {
    what: 'find hot spots',
    need: `${MON} and ${IDX_MON}`,
    ror: 'cluster:monitor/nodes/stats, cluster:monitor/nodes/info, cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats',
    indexScoped: false,
    parts: [
      { call: 'GET _nodes/stats', need: MON, ror: 'cluster:monitor/nodes/stats and cluster:monitor/nodes/info' },
      { call: 'GET _cat/nodes', need: MON, ror: 'cluster:monitor/*' },
      { call: 'GET _cat/shards', need: `${MON} and ${IDX_MON}`, ror: 'cluster:monitor/state and indices:monitor/stats' },
      { call: 'GET _cat/indices', need: `${MON} and ${IDX_MON}`, ror: 'cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats' },
    ],
  },
  'healthcheck.read': {
    what: 'run the health check',
    need: 'the cluster privileges "monitor", "monitor_snapshot", "read_ilm", "read_slm" and "manage" (the deprecation report only), and the index privileges "monitor" and "view_index_metadata"; a check that is refused names its own calls',
    ror: 'cluster:monitor/*, cluster:admin/repository/get, cluster:admin/ilm/get, cluster:admin/ilm/operation_mode/get, cluster:admin/slm/get, cluster:admin/slm/status, cluster:admin/xpack/deprecation/info, indices:monitor/*, indices:admin/ilm/explain, indices:admin/mappings/get and indices:admin/data_stream/get',
    indexScoped: false,
  },
  'healthcheck.dated': {
    what: 'list the groups of dated data streams',
    need: 'the cluster privilege "monitor", the index privileges "monitor" and "view_index_metadata", and, for data streams under ILM, the cluster privilege "read_ilm"',
    ror: 'cluster:monitor/state, indices:monitor/settings/get, indices:monitor/stats, indices:admin/data_stream/get and cluster:admin/ilm/get',
    indexScoped: false,
  },
  'forcemerge.read': {
    what: 'read the segments for the force merge advice',
    need: `${MON} and ${IDX_MON}`,
    ror: 'cluster:monitor/nodes/stats, cluster:monitor/state, indices:monitor/segments and indices:monitor/stats',
    indexScoped: false,
    parts: [
      { call: 'GET _cat/segments', need: `${MON} and ${IDX_MON}`, ror: 'cluster:monitor/state and indices:monitor/segments' },
      { call: 'GET _nodes/stats', need: MON, ror: 'cluster:monitor/nodes/stats' },
    ],
  },
  'forcemerge.running': {
    what: 'watch running force merges',
    need: `${MON} and ${IDX_MON}`,
    ror: 'cluster:monitor/tasks/lists and indices:monitor/stats',
    indexScoped: false,
    parts: [
      { call: 'GET _tasks?actions=*forcemerge*', need: MON, ror: 'cluster:monitor/tasks/lists' },
      { call: 'GET <index>/_stats/docs,store,segments,merge', need: IDX_MON, ror: 'indices:monitor/stats' },
    ],
  },
  'relocations.read': {
    what: 'read shard recoveries and relocations',
    need: `${IDX_MON} and ${MON} (the planned moves also need the cluster privilege "manage")`,
    ror: 'indices:monitor/recovery, cluster:monitor/state and, for the planned moves, cluster:admin/desired_balance/get',
    indexScoped: false,
    parts: [
      { call: 'GET _cat/recovery', need: IDX_MON, ror: 'indices:monitor/recovery' },
      ...SNAPSHOT_PARTS,
      { call: 'GET _internal/desired_balance (the planned moves)', need: 'the cluster privilege "manage"', ror: 'cluster:admin/desired_balance/get' },
    ],
  },
  'relocations.reasons': {
    what: 'see why a planned shard move has not started',
    need: MON,
    ror: 'cluster:monitor/allocation/explain',
    indexScoped: false,
  },
  'allocation.read': {
    what: 'find out why shards are not allocated',
    need: `${MON} and ${IDX_MON} (the shards the master wants to move also need the cluster privilege "manage")`,
    ror: 'cluster:monitor/allocation/explain, cluster:monitor/health, cluster:monitor/state, indices:monitor/settings/get, indices:monitor/stats and, for the shards the master wants to move, cluster:admin/desired_balance/get',
    indexScoped: false,
    parts: [
      ...SNAPSHOT_PARTS,
      { call: 'POST _cluster/allocation/explain', need: MON, ror: 'cluster:monitor/allocation/explain' },
      { call: 'GET _internal/desired_balance (the shards the master wants to move; optional)', need: 'the cluster privilege "manage"', ror: 'cluster:admin/desired_balance/get' },
    ],
  },
  'ilm.explain.read': {
    what: 'read the ILM state of indices',
    need: 'the index privilege "view_index_metadata" or "manage_ilm"',
    ror: 'indices:admin/ilm/explain',
    indexScoped: false,
  },
  'searchstats.read': {
    what: 'read search statistics',
    need: `${MON} and ${IDX_MON}`,
    ror: 'cluster:monitor/nodes/stats, cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats',
    indexScoped: false,
    parts: [
      { call: 'GET _cat/indices', need: `${MON} and ${IDX_MON}`, ror: 'cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats' },
      { call: 'GET _nodes/stats', need: MON, ror: 'cluster:monitor/nodes/stats' },
      { call: 'GET {index}/_settings', need: 'the index privilege "monitor" or "view_index_metadata"', ror: 'indices:monitor/settings/get' },
    ],
  },
  'slowlog.read': {
    what: 'read the slow log index',
    need: 'the index privilege "read" on the slow log index',
    ror: 'indices:data/read/search',
    indexScoped: false,
  },
  'capacity.read': {
    what: 'estimate capacity',
    need: `${MON}, the cluster privilege "read_ilm" and ${IDX_MON}`,
    ror: 'cluster:monitor/*, cluster:admin/ilm/get, indices:monitor/settings/get and indices:monitor/stats',
    indexScoped: false,
  },
  'templates.simulate': {
    what: 'simulate templates',
    need: 'the cluster privilege "manage_index_templates"',
    ror: 'indices:admin/index_template/simulate and indices:admin/index_template/simulate_index',
    indexScoped: false,
  },
  'analyze.run': {
    what: 'run the analyze API',
    need: 'the cluster privilege "manage" (on an index: the index privilege "manage")',
    ror: 'cluster:admin/analyze and indices:admin/analyze',
    indexScoped: false,
  },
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
  detailCapability: 'Ask an administrator to grant it. {needs}',
  detailRefusal: 'Elasticsearch refused it: {message}',
  detailRefusalShort: 'Elasticsearch refused it ({status}). {needs}',
  refusalHead: 'Your account may not do this: Elasticsearch refused {method} {path} ({status}) and said:',
  refusalHeadNoPath: 'Your account may not do this: Elasticsearch refused the request ({status}) and said:',
  /** The two variants of what to ask the administrator for. */
  needNative: 'Elastic with security: {need}.',
  needRor: 'ReadonlyREST: allow the {noun} {ror}.',
  /** Heading of the list of a screen that makes several calls. */
  needsHead: 'Needs:',
  needsLine: '{call}: {sentence}',
} as const;

/** "action" for one pattern, "actions" for a list. */
export function rorNoun(ror: string): string {
  return /,| and /.test(ror) ? 'actions' : 'action';
}

/** Both variants for one privilege and one ReadonlyREST action (pattern or list). */
export function needSentence(need: string, ror: string): string {
  const native = fill(TEXT.needNative, { need });
  const readonlyrest = fill(TEXT.needRor, { noun: rorNoun(ror), ror });
  return `${native} ${readonlyrest}`;
}

/** What to ask the administrator for to do `action`: the sentence of both variants. */
export function needsOf(action: ActionId): string {
  const info = ACTIONS[action];
  return needSentence(info.need, info.ror);
}

/**
 * The lines of the guidance of `action`: one sentence, or for a screen that makes several calls
 * "Needs:" and a line per call.
 */
export function needLines(action: ActionId): string[] {
  const info = ACTIONS[action];
  if (!info.parts || info.parts.length === 0) return [needsOf(action)];
  return [
    TEXT.needsHead,
    ...info.parts.map((p) => fill(TEXT.needsLine, { call: p.call, sentence: needSentence(p.need, p.ror) })),
  ];
}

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
      : fill(TEXT.detailRefusalShort, { status: String(refusal.status), needs: needsOf(action) })
    : fill(TEXT.detailCapability, { needs: needsOf(action) });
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
  if (method.toUpperCase() === 'POST' && /^\/*api\/connection-test\/?(?:[?#].*)?$/.test(path)) {
    return { action: 'connection.test', scopes: [], kind: 'read', path: 'connection-test' };
  }
  const m = /^\/*api\/c\/[^/?#]+\/([^?#]*)/.exec(path);
  if (!m) return null;
  const rest = (m[1] ?? '').replace(/\/+$/, '');
  const parts = rest.split('/').map(seg);
  const verb = method.toUpperCase();
  const write = (action: ActionId, scopes: string[] = []): Classified => ({ action, scopes, kind: 'write', path: rest });
  const read = (action: ActionId): Classified => ({ action, scopes: [], kind: 'read', path: rest });
  const [a, b, c, d, e] = parts;

  if (verb === 'GET' || verb === 'HEAD') {
    switch (a) {
      case 'summary':
      case 'grid':
      case 'overview':
      case 'shards':
      case 'events':
        return read('overview.read');
      case 'nodes':
        return read(!b || c === 'shards' ? 'overview.read' : 'cluster.read');
      case 'indices':
        if (!b) return read('overview.read');
        if (c === 'aliases') return read('aliases.read');
        if (c === 'docs') return read('docs.read');
        if (c === 'ilm') return read('ilm.explain.read');
        return read('index.read');
      case 'analysis':
        return b ? read('index.read') : null;
      case 'index-template-preview':
        return read('templates.simulate');
      case 'aliases':
        return read('aliases.read');
      case 'mapping-fields':
        return read('console.fields');
      case 'data-streams':
        return read('datastreams.read');
      case 'ilm':
        return read(b === 'indices' ? 'ilm.explain.read' : 'ilm.read');
      case 'slm':
        return read('slm.read');
      case 'templates':
      case 'template-simulate':
        return read('templates.read');
      case 'repositories':
      case 'snapshot-status':
        return read('snapshots.read');
      case 'restores':
        return read('relocations.read');
      case 'relocations':
        return read(b === 'settings' || b === 'explain' ? 'cluster.read' : b === 'planned-reasons' ? 'relocations.reasons' : 'relocations.read');
      case 'allocation-problems':
        return read('allocation.read');
      case 'settings':
        return b === 'catalog' ? null : read('cluster.read');
      case 'cat':
      case 'allocation':
        return read('cluster.read');
      case 'healthcheck':
        return read(b === 'dated-streams' ? 'healthcheck.dated' : 'healthcheck.read');
      case 'forcemerge':
        return read(b === 'ilm' ? 'ilm.read' : b === 'running' ? 'forcemerge.running' : 'forcemerge.read');
      case 'threadpools':
      case 'indexing-pressure':
        return read('nodestats.read');
      case 'tasks':
        return read('tasks.read');
      case 'pending-tasks':
        return read('pending.read');
      case 'hot-threads':
        return read('hotthreads.read');
      case 'rates':
        return read('rates.read');
      case 'node-network':
        return read('nodes.network');
      case 'node-disk-fill':
        return read('nodes.diskfill');
      case 'hotspots':
        return read('hotspots.read');
      case 'searchanalysis':
        return read(b === 'slowlog' ? 'slowlog.read' : 'searchstats.read');
      default:
        return null;
    }
  }
  if (a === 'capacity' && verb === 'POST') return read('capacity.read');
  if (a === 'analyze' && verb === 'POST') return write('analyze.run');
  if (a === 'template-simulate' && verb === 'POST') return write('templates.simulate');
  if (a === 'templates' && b && c && d === 'simulate' && verb === 'POST') return write('templates.simulate');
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
    if (b && c === 'docs') {
      const index = isRecord(body) && typeof body['index'] === 'string' ? [body['index']] : [];
      if (!d && verb === 'POST') return write('docs.insert', index);
      if (d && verb === 'PUT') return write('docs.edit', index);
      if (d && verb === 'DELETE') return write('docs.delete', index);
      return null;
    }
    if (b && c === 'settings' && verb === 'PUT') return write('index.settings', [b]);
    if (b && !c && verb === 'PUT') return write('index.create', [b]);
    return null;
  }
  if (a === 'ilm') {
    if (b === 'bulk') return c === 'apply' ? write('ilm.bulk') : read(c === 'template-plan' ? 'templates.read' : 'ilm.explain.read');
    if (b === 'start' || b === 'stop') return write('ilm.operate');
    if (b === 'policies' && c && (verb === 'PUT' || verb === 'DELETE')) return write('ilm.policy.write');
    if (b === 'indices' && c && d) return write('ilm.index', [c]);
    return null;
  }
  if (a === 'slm') {
    if (b === 'start' || b === 'stop') return write('slm.operate');
    if (b === 'retention') return write('slm.execute');
    if (b === 'policies' && c && d === 'execute') return write('slm.execute');
    if (b === 'policies' && c && !d && (verb === 'PUT' || verb === 'DELETE')) return write('slm.policy.write');
    return null;
  }
  if (a === 'tasks' && b && c === 'cancel' && verb === 'POST') return write('tasks.cancel');
  if (a === 'searchanalysis' && b === 'profile' && verb === 'POST') return write('search.profile');
  if (a === 'data-streams' && b && c === 'assign' && verb === 'POST') return write('datastreams.assign');
  if (a === 'data-streams' && b && c === 'rollover' && verb === 'POST') return write('datastreams.rollover');
  if (a === 'data-streams' && b && !c && verb === 'DELETE') return write('datastreams.delete');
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
  const need = c ? ` ${needLines(c.action).join(' ')}` : '';
  return `${head} ${clip(said, 300)}${need}`;
}
