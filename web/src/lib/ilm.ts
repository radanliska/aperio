/**
 * Pure helpers of the ILM screen: the route argument, query parameters and sort rules of the two
 * tables, the phase summary and timeline of a policy, the starter policies, the checks of a
 * hand-written policy, and the bodies and review text of every write. No texts live here that the
 * user reads as sentences: problems are codes the components turn into words.
 */
import type { IlmIndexQuery } from '../api-types/IlmIndexQuery';
import type { IlmIndexRow } from '../api-types/IlmIndexRow';
import type { IlmMoveRequest } from '../api-types/IlmMoveRequest';
import type { IlmPhaseSummary } from '../api-types/IlmPhaseSummary';
import type { IlmStepKey } from '../api-types/IlmStepKey';
import { clusterHash } from './route';

// ---- the route ----

export type IlmTab = 'policies' | 'indices';

/**
 * `policies` (default), `view:<policy>` (the Policies tab with that policy opened), `indices`, `indices:<index>`, or `policy:<policy>` (the Indices tab filtered to one
 * policy), or `unmanaged` (the Indices tab with only the indices that have no policy). An index name never holds a colon; a policy name may, so everything after the first colon is the name.
 */
export function parseIlmArg(arg: string | undefined): { tab: IlmTab; index: string | undefined; policy?: string | undefined; unmanaged?: boolean; view?: string | undefined } {
  if (arg === undefined || arg === '') return { tab: 'policies', index: undefined };
  const colon = arg.indexOf(':');
  const head = colon < 0 ? arg : arg.slice(0, colon);
  const rest = colon < 0 ? '' : arg.slice(colon + 1);
  if (head === 'indices') return { tab: 'indices', index: rest === '' ? undefined : rest };
  if (arg === 'unmanaged') return { tab: 'indices', index: undefined, unmanaged: true };
  if (head === 'policy') return { tab: 'indices', index: undefined, policy: rest === '' ? undefined : rest };
  // `view:<policy>` opens the policy of that name on the Policies tab (cross-links from other tables).
  if (head === 'view') return rest === '' ? { tab: 'policies', index: undefined } : { tab: 'policies', index: undefined, view: rest };
  return { tab: 'policies', index: undefined };
}

export function ilmHash(cluster: string, tab: IlmTab, index?: string): string {
  if (tab === 'policies') return clusterHash(cluster, 'ilm');
  return clusterHash(cluster, 'ilm', index === undefined ? 'indices' : `indices:${index}`);
}

/** The Indices tab showing only the indices that have no policy. */
export function ilmUnmanagedHash(cluster: string): string {
  return clusterHash(cluster, 'ilm', 'unmanaged');
}

/** The Indices tab filtered to the indices a policy manages. */
export function ilmPolicyIndicesHash(cluster: string, policy: string): string {
  return clusterHash(cluster, 'ilm', `policy:${policy}`);
}

// ---- phases ----

/** The phases of a policy in the order they run. */
export const POLICY_PHASES: readonly string[] = ['hot', 'warm', 'cold', 'frozen', 'delete'];
/** Every phase an index can be in. */
export const INDEX_PHASES: readonly string[] = ['new', 'hot', 'warm', 'cold', 'frozen', 'delete', 'completed'];

export function phaseRank(name: string): number {
  const i = INDEX_PHASES.indexOf(name);
  return i < 0 ? INDEX_PHASES.length : i;
}

/** A chip: `warm 7d`, or just `hot` when the phase starts at once. */
export function phaseChipLabel(p: IlmPhaseSummary): string {
  return p.min_age === '0ms' || p.min_age === '' ? p.name : `${p.name} ${p.min_age}`;
}

// ---- the list queries ----

export interface PolicyListQuery {
  /** A column of `IlmPolicyRow`; empty keeps the name order. */
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
  /** Ask for the size of the indices that use each policy (the Usage view; loads the cluster snapshot). */
  usage?: boolean;
}

export const POLICY_SORT_FIELDS: readonly string[] = ['name', 'version', 'modified', 'phases', 'indices', 'data_streams', 'templates', 'retention', 'hot', 'warm', 'cold', 'frozen', 'delete', 'data'];

type Params = Record<string, string | number | boolean | undefined>;

export function policyParams(query: PolicyListQuery, offset: number, limit: number): Params {
  return {
    offset,
    limit,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    q: query.q.trim() || undefined,
    usage: query.usage ? true : undefined,
  };
}

export interface IndexListQuery {
  /** The index name filter (text, or a pattern with `*`). */
  q: string;
  /** Exact policy name; empty for any. */
  policy: string;
  /** A phase name; empty for any. */
  phase: string;
  onlyErrors: boolean;
  includeUnmanaged: boolean;
  /** Only the indices that have no policy (replaces `includeUnmanaged`). */
  onlyUnmanaged: boolean;
  /** A column of `IlmIndexRow`; empty keeps the name order. */
  sort: string;
  dir: 'asc' | 'desc';
}

export const INDEX_SORT_FIELDS: readonly string[] = ['index', 'policy', 'phase', 'action', 'step', 'age', 'failed', 'docs', 'pri_size', 'size'];

export function emptyIndexQuery(): IndexListQuery {
  return { q: '', policy: '', phase: '', onlyErrors: false, includeUnmanaged: false, onlyUnmanaged: false, sort: '', dir: 'asc' };
}

/** Query-string parameters of `GET ilm/indices`; defaults are left out (managed only is the server's default). */
export function indexParams(query: IndexListQuery, offset: number, limit: number): Params {
  return {
    offset,
    limit,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    q: query.q.trim() || undefined,
    policy: query.policy.trim() || undefined,
    phase: query.phase || undefined,
    only_errors: query.onlyErrors ? true : undefined,
    only_managed: query.includeUnmanaged && !query.onlyUnmanaged ? false : undefined,
    only_unmanaged: query.onlyUnmanaged ? true : undefined,
  };
}

/** The filters of the table as the server's `IlmIndexQuery` (no paging or sorting): the target of a bulk change. */
export function bulkFilter(query: IndexListQuery): IlmIndexQuery {
  return {
    offset: null,
    limit: null,
    sort: null,
    dir: null,
    q: query.q.trim() || null,
    only_managed: query.includeUnmanaged && !query.onlyUnmanaged ? false : null,
    only_unmanaged: query.onlyUnmanaged ? true : null,
    only_errors: query.onlyErrors ? true : null,
    phase: query.phase || null,
    policy: query.policy.trim() || null,
  };
}

/** True when any filter narrows the table (the "Reset filters" button shows then). */
export function hasIndexFilters(query: IndexListQuery): boolean {
  return query.q.trim() !== '' || query.policy.trim() !== '' || query.phase !== '' || query.onlyErrors || query.includeUnmanaged || query.onlyUnmanaged;
}

// ---- policies ----

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** The policy with its phases in the order they run (Elasticsearch answers them in any order). */
export function orderPolicy(policy: unknown): unknown {
  if (!isRecord(policy) || !isRecord(policy['phases'])) return policy;
  const phases = policy['phases'];
  const ordered: Record<string, unknown> = {};
  for (const name of [...Object.keys(phases)].sort((a, b) => phaseRank(a) - phaseRank(b))) ordered[name] = phases[name];
  return { ...policy, phases: ordered };
}

/** The body `PUT ilm/policies/{name}` takes, as text: `{"policy": {...}}` with the phases in order. */
export function policyBodyText(policy: unknown): string {
  return JSON.stringify({ policy: orderPolicy(policy) }, null, 2);
}

export type PolicyProblem = 'syntax' | 'not_object' | 'extra_field' | 'no_policy' | 'no_phases';

export interface PolicyCheck {
  problem: PolicyProblem | null;
  /** The policy object (`{"phases": ...}`) when the text is a valid body. */
  policy: Record<string, unknown> | null;
  /** The name of the offending extra field. */
  field?: string;
}

/** The checks the server makes on a policy body, so the editor can say what is wrong before sending. */
export function checkPolicyText(text: string): PolicyCheck {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return { problem: 'syntax', policy: null };
  }
  if (!isRecord(value)) return { problem: 'not_object', policy: null };
  const extra = Object.keys(value).find((k) => k !== 'policy');
  if (extra !== undefined) return { problem: 'extra_field', policy: null, field: extra };
  const policy = value['policy'];
  if (!isRecord(policy)) return { problem: 'no_policy', policy: null };
  if (!isRecord(policy['phases'])) return { problem: 'no_phases', policy: null };
  return { problem: null, policy };
}

export interface PhaseAction {
  name: string;
  /** `max_age 7d, max_primary_shard_size 50gb`: the settings of the action, flat. */
  detail: string;
}

export interface PhaseView {
  name: string;
  minAge: string;
  actions: PhaseAction[];
}

function settingText(v: unknown): string {
  if (isRecord(v) || Array.isArray(v)) return JSON.stringify(v);
  return String(v);
}

/** The structured view of a policy (`{"phases": ...}` or the whole body): one entry per phase, in run order. */
export function phaseTimeline(value: unknown): PhaseView[] {
  let policy = value;
  if (isRecord(policy) && isRecord(policy['policy'])) policy = policy['policy'];
  if (!isRecord(policy) || !isRecord(policy['phases'])) return [];
  const phases = policy['phases'];
  return Object.keys(phases)
    .sort((a, b) => phaseRank(a) - phaseRank(b) || a.localeCompare(b))
    .map((name) => {
      const phase = phases[name];
      const minAge = isRecord(phase) && typeof phase['min_age'] === 'string' && phase['min_age'] !== '' ? phase['min_age'] : '0ms';
      const actions = isRecord(phase) && isRecord(phase['actions']) ? phase['actions'] : {};
      return {
        name,
        minAge,
        actions: Object.keys(actions).map((a) => {
          const settings = actions[a];
          const detail = isRecord(settings)
            ? Object.entries(settings)
                .map(([k, v]) => `${k} ${settingText(v)}`)
                .join(', ')
            : '';
          return { name: a, detail };
        }),
      };
    });
}

// ---- starter policies ----

export type StarterId = 'hot-warm-delete' | 'rollover-only' | 'delete-after';

export interface Starter {
  id: StarterId;
  /** Whether the starter asks for a number of days. */
  days: boolean;
}

export const STARTERS: readonly Starter[] = [
  { id: 'hot-warm-delete', days: false },
  { id: 'rollover-only', days: false },
  { id: 'delete-after', days: true },
];

export const DEFAULT_DELETE_DAYS = 30;

/** The text of the editor for a starter; `days` is only used by `delete-after` (at least 1). */
export function starterText(id: StarterId, days: number = DEFAULT_DELETE_DAYS): string {
  const n = Math.max(1, Math.floor(Number.isFinite(days) ? days : DEFAULT_DELETE_DAYS));
  const phases: Record<StarterId, Record<string, unknown>> = {
    'hot-warm-delete': {
      hot: {
        actions: { rollover: { max_age: '7d', max_primary_shard_size: '50gb' }, set_priority: { priority: 100 } },
      },
      warm: { min_age: '7d', actions: { set_priority: { priority: 50 }, forcemerge: { max_num_segments: 1 } } },
      delete: { min_age: '30d', actions: { delete: {} } },
    },
    'rollover-only': {
      hot: { actions: { rollover: { max_age: '7d', max_primary_shard_size: '50gb' } } },
    },
    'delete-after': {
      delete: { min_age: `${n}d`, actions: { delete: {} } },
    },
  };
  return policyBodyText({ phases: phases[id] });
}

/** An empty policy to start from. */
export const EMPTY_POLICY_TEXT = policyBodyText({ phases: { hot: { actions: {} } } });

/** A free name for a copy: `name-copy`, `name-copy-2`, ... */
export function cloneName(name: string, existing: ReadonlySet<string>): string {
  const base = `${name}-copy`;
  if (!existing.has(base)) return base;
  for (let i = 2; i < 1000; i++) if (!existing.has(`${base}-${i}`)) return `${base}-${i}`;
  return base;
}

export type PolicyNameProblem = 'empty' | 'too_long' | 'leading' | 'chars';

/** The name checks of the server (Elasticsearch has the last word). */
export function policyNameProblem(name: string): PolicyNameProblem | null {
  if (name === '') return 'empty';
  if (new TextEncoder().encode(name).length > 255) return 'too_long';
  if (/^[_\-+]/.test(name) || name === '.' || name === '..') return 'leading';
  if (/[\s*/\\,?"<>|#:%]/.test(name) || [...name].some((ch) => (ch.codePointAt(0) ?? 0) < 0x20)) return 'chars';
  return null;
}

// ---- index states ----

/** The step key an index is on, from its row; null when a part is missing (an unmanaged index). */
export function currentStep(row: Pick<IlmIndexRow, 'phase' | 'action' | 'step'>): IlmStepKey | null {
  if (!row.phase || !row.action || !row.step) return null;
  return { phase: row.phase, action: row.action, name: row.step };
}

export interface MoveForm {
  phase: string;
  action: string;
  name: string;
}

export type MoveProblem = 'phase' | 'name_needs_action' | 'chars';

const STEP_PART = /^[A-Za-z0-9_.-]{1,128}$/;

export function moveProblem(form: MoveForm): MoveProblem | null {
  if (!INDEX_PHASES.includes(form.phase)) return 'phase';
  const action = form.action.trim();
  const name = form.name.trim();
  if (name !== '' && action === '') return 'name_needs_action';
  if ((action !== '' && !STEP_PART.test(action)) || (name !== '' && !STEP_PART.test(name))) return 'chars';
  return null;
}

/** The body of the move: blank action and name are left out (the phase alone means its first step). */
export function moveBody(current: IlmStepKey, form: MoveForm): IlmMoveRequest {
  const next: IlmMoveRequest['next_step'] = { phase: form.phase };
  if (form.action.trim() !== '') next.action = form.action.trim();
  if (form.name.trim() !== '') next.name = form.name.trim();
  return { current_step: { ...current }, next_step: next };
}

/** The request of a write as the review shows it (what Elasticsearch gets) and as it is sent (this server's route). */
export interface IlmWrite {
  kind: 'start' | 'stop' | 'put_policy' | 'delete_policy' | 'retry' | 'move' | 'remove' | 'assign';
  method: 'POST' | 'PUT' | 'DELETE';
  /** The Elasticsearch call, for the review. */
  esPath: string;
  /** The route under `/api/c/{c}/`. */
  apiPath: string;
  body?: unknown;
  /** The subject: a policy or an index name, for the review's sentence. */
  subject: string;
  /** For `move` and `assign`: the readable target. */
  detail?: string;
}

const seg = encodeURIComponent;

export function startWrite(): IlmWrite {
  return { kind: 'start', method: 'POST', esPath: '/_ilm/start', apiPath: 'ilm/start', subject: '' };
}

export function stopWrite(): IlmWrite {
  return { kind: 'stop', method: 'POST', esPath: '/_ilm/stop', apiPath: 'ilm/stop', subject: '' };
}

export function putPolicyWrite(name: string, body: unknown): IlmWrite {
  return { kind: 'put_policy', method: 'PUT', esPath: `/_ilm/policy/${seg(name)}`, apiPath: `ilm/policies/${seg(name)}`, body, subject: name };
}

export function deletePolicyWrite(name: string): IlmWrite {
  return { kind: 'delete_policy', method: 'DELETE', esPath: `/_ilm/policy/${seg(name)}`, apiPath: `ilm/policies/${seg(name)}`, subject: name };
}

export function retryWrite(index: string): IlmWrite {
  return { kind: 'retry', method: 'POST', esPath: `/${seg(index)}/_ilm/retry`, apiPath: `ilm/indices/${seg(index)}/retry`, subject: index };
}

export function removeWrite(index: string): IlmWrite {
  return { kind: 'remove', method: 'POST', esPath: `/${seg(index)}/_ilm/remove`, apiPath: `ilm/indices/${seg(index)}/remove`, subject: index };
}

export function moveWrite(index: string, request: IlmMoveRequest): IlmWrite {
  const n = request.next_step;
  const detail = [n.phase, n.action, n.name].filter((p) => p !== undefined && p !== '').join(' / ');
  return { kind: 'move', method: 'POST', esPath: `/_ilm/move/${seg(index)}`, apiPath: `ilm/indices/${seg(index)}/move`, body: request, subject: index, detail };
}

/** The settings update Elasticsearch gets; the server builds it from `{policy, rollover_alias?}`. */
export function assignWrite(index: string, policy: string, rolloverAlias: string): IlmWrite {
  const alias = rolloverAlias.trim();
  const esBody: Record<string, string> = { 'index.lifecycle.name': policy };
  if (alias !== '') {
    esBody['index.lifecycle.rollover_alias'] = alias;
  }
  return {
    kind: 'assign',
    method: 'PUT',
    esPath: `/${seg(index)}/_settings`,
    apiPath: `ilm/indices/${seg(index)}/assign`,
    // The review shows what Elasticsearch gets; `sendBody` below is what this server takes.
    body: esBody,
    subject: index,
    detail: policy,
  };
}

/** The body this server's route takes for a write (differs from the review body for `assign`). */
export function sendBody(write: IlmWrite): unknown {
  if (write.kind !== 'assign') return write.body ?? undefined;
  const body = write.body as Record<string, string>;
  const alias = body['index.lifecycle.rollover_alias'];
  return alias === undefined ? { policy: body['index.lifecycle.name'] } : { policy: body['index.lifecycle.name'], rollover_alias: alias };
}

/** A write that can stop or lose lifecycle work gets the danger look and a confirmation. */
export function isRiskyWrite(write: IlmWrite): boolean {
  return write.kind === 'stop' || write.kind === 'delete_policy' || write.kind === 'remove' || write.kind === 'move';
}

// ---- the global mode ----

export type ModeTone = 'ok' | 'warn' | 'off' | 'unknown';

export function modeTone(mode: string | null): ModeTone {
  if (mode === 'RUNNING') return 'ok';
  if (mode === 'STOPPING') return 'warn';
  if (mode === 'STOPPED') return 'off';
  return 'unknown';
}

/** What a pending mode change leads to: `STOPPING` and `STOPPED` can be started, `RUNNING` stopped. */
export function canStart(mode: string | null): boolean {
  return mode === 'STOPPING' || mode === 'STOPPED';
}

export function canStop(mode: string | null): boolean {
  return mode === 'RUNNING';
}

// ---- errors ----

export { aliasErrorText as ilmErrorText } from './aliases';
