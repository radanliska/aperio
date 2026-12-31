/**
 * Pure helpers of the SLM tab (snapshot lifecycle policies): the route argument, the list query,
 * the reading of a cron schedule in words, the policy form with its checks and the request body it
 * builds, the bodies and review text of every write, and relative times. No sentences the user
 * reads live here except the schedule reading and the times: problems are codes the components
 * turn into words.
 */
import type { SlmPolicyDetail } from '../api-types/SlmPolicyDetail';
import { policyNameProblem } from './ilm';
import { clusterHash } from './route';

// ---- the route ----

export function slmHash(cluster: string): string {
  return clusterHash(cluster, 'snapshots', 'policies');
}

// ---- the list query ----

export interface SlmListQuery {
  /** A column of the table; empty keeps the name order. */
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
}

export const SLM_SORT_FIELDS: readonly string[] = ['name', 'schedule', 'repository', 'indices', 'last_success', 'last_failure', 'next_run', 'retention', 'taken', 'failed'];

type Params = Record<string, string | number | boolean | undefined>;

export function slmParams(query: SlmListQuery, offset: number, limit: number): Params {
  return {
    offset,
    limit,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    q: query.q.trim() || undefined,
  };
}

/** The sort direction a column starts with when first clicked: dates and counts newest or biggest first. */
export function slmDefaultDir(field: string): 'asc' | 'desc' {
  return ['last_success', 'last_failure', 'taken', 'failed'].includes(field) ? 'desc' : 'asc';
}

// ---- the schedule in words ----

const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
const DAY_CODES = ['SUN', 'MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT'];
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
const MONTH_CODES = ['JAN', 'FEB', 'MAR', 'APR', 'MAY', 'JUN', 'JUL', 'AUG', 'SEP', 'OCT', 'NOV', 'DEC'];

/** Name of a day: Quartz numbers days 1 (Sunday) to 7 (Saturday); names are also accepted. */
function dayName(token: string): string | null {
  const t = token.toUpperCase();
  const byCode = DAY_CODES.indexOf(t);
  if (byCode >= 0) return DAYS[byCode] ?? null;
  if (/^[1-7]$/.test(t)) return DAYS[Number(t) - 1] ?? null;
  return null;
}

function monthName(token: string): string | null {
  const t = token.toUpperCase();
  const byCode = MONTH_CODES.indexOf(t);
  if (byCode >= 0) return MONTHS[byCode] ?? null;
  if (/^(?:[1-9]|1[0-2])$/.test(t)) return MONTHS[Number(t) - 1] ?? null;
  return null;
}

/** `MON-FRI` as "Monday to Friday", `MON,WED` as "Monday, Wednesday"; null for anything else. */
function nameList(field: string, name: (t: string) => string | null): string | null {
  const parts: string[] = [];
  for (const part of field.split(',')) {
    const range = part.split('-');
    if (range.length === 2) {
      const a = name(range[0] ?? '');
      const b = name(range[1] ?? '');
      if (a === null || b === null) return null;
      parts.push(`${a} to ${b}`);
    } else if (range.length === 1) {
      const a = name(part);
      if (a === null) return null;
      parts.push(a);
    } else {
      return null;
    }
  }
  return parts.join(', ');
}

const pad = (n: number | string) => String(n).padStart(2, '0');
const isNum = (s: string, max: number) => /^\d+$/.test(s) && Number(s) <= max;
const isOpen = (s: string) => s === '*' || s === '?';

/** `*\/5` or `0\/5`: every 5; the step, or null. */
function stepOf(field: string): number | null {
  const m = /^(?:\*|0)\/(\d+)$/.exec(field);
  const n = m ? Number(m[1]) : 0;
  return n > 0 ? n : null;
}

/** Splits a cron expression into its 6 or 7 fields; null when it has another count. */
export function cronFields(expr: string): string[] | null {
  const fields = expr.trim().split(/\s+/);
  return fields.length === 6 || fields.length === 7 ? fields : null;
}

function timePart(sec: string, min: string, hour: string): string | null {
  if (sec !== '0') return null;
  const minStep = stepOf(min);
  if (minStep !== null && hour === '*') return `every ${minStep} ${minStep === 1 ? 'minute' : 'minutes'}`;
  if (min === '*' && hour === '*') return 'every minute';
  const hourStep = stepOf(hour);
  if (hourStep !== null && isNum(min, 59)) {
    const at = min === '0' ? 'on the hour' : `at minute ${Number(min)}`;
    return `every ${hourStep} ${hourStep === 1 ? 'hour' : 'hours'}, ${at}`;
  }
  if (hour === '*' && isNum(min, 59)) return min === '0' ? 'every hour, on the hour' : `every hour at minute ${Number(min)}`;
  if (isNum(min, 59) && hour.split(',').every((h) => isNum(h, 23))) {
    const times = hour.split(',').map((h) => `${pad(h)}:${pad(min)}`);
    return `at ${times.join(', ')}`;
  }
  return null;
}

function dayPart(dom: string, dow: string): string | null {
  if (isOpen(dom) && isOpen(dow)) return 'every day';
  if (isOpen(dom)) {
    const names = nameList(dow, dayName);
    return names === null ? null : `on ${names}`;
  }
  if (isOpen(dow)) {
    if (dom === 'L') return 'on the last day of the month';
    if (dom.split(',').every((d) => isNum(d, 31))) {
      const days = dom.split(',').map(Number);
      return `on day ${days.join(', ')} of the month`;
    }
  }
  return null;
}

/**
 * A cron schedule of Elasticsearch (Quartz style: seconds minutes hours day-of-month month
 * day-of-week [year]) in words, for the common shapes: every N minutes or hours, at fixed times,
 * on days of the week or of the month, in given months. Returns null for any other shape; the
 * expression itself is always shown next to it.
 */
export function describeCron(expr: string): string | null {
  const f = cronFields(expr);
  if (f === null) return null;
  const [sec = '', min = '', hour = '', dom = '', mon = '', dow = '', year] = f;
  const time = timePart(sec, min, hour);
  const day = dayPart(dom, dow);
  if (time === null || day === null) return null;
  let month = '';
  if (mon !== '*' && mon !== '?') {
    const names = nameList(mon, monthName);
    if (names === null) return null;
    month = ` in ${names}`;
  }
  let yearText = '';
  if (year !== undefined && year !== '*') {
    if (!/^\d{4}(?:[,-]\d{4})*$/.test(year)) return null;
    yearText = ` in ${year}`;
  }
  const head = `${time.charAt(0).toUpperCase()}${time.slice(1)}`;
  return `${head}, ${day}${month}${yearText}`;
}

/** Schedules offered as starting points of the editor. */
export const SCHEDULE_PRESETS: readonly { id: string; label: string; cron: string }[] = [
  { id: 'hourly', label: 'Every hour', cron: '0 0 * * * ?' },
  { id: 'daily', label: 'Every day at 01:30', cron: '0 30 1 * * ?' },
  { id: 'weekly', label: 'Every Sunday at 03:00', cron: '0 0 3 ? * SUN' },
  { id: 'monthly', label: 'On the 1st at 02:00', cron: '0 0 2 1 * ?' },
];

// ---- relative times ----

/** `3h ago`, `in 5h`, `just now`: the two largest units are not needed, one is enough in a table. */
export function relativeTime(epochMs: number, now: number): string {
  const diff = epochMs - now;
  const abs = Math.abs(diff);
  if (abs < 60_000) return diff <= 0 ? 'just now' : 'in under a minute';
  const unit = abs < 3_600_000 ? [60_000, 'm'] : abs < 86_400_000 ? [3_600_000, 'h'] : [86_400_000, 'd'];
  const n = Math.floor(abs / (unit[0] as number));
  return diff < 0 ? `${n}${unit[1]} ago` : `in ${n}${unit[1]}`;
}

// ---- the policy form ----

export type Flag = '' | 'true' | 'false';

export interface SlmForm {
  name: string;
  schedule: string;
  snapshotName: string;
  repository: string;
  /** Comma-separated names or patterns; empty leaves `indices` out (all indices). */
  indices: string;
  includeGlobalState: Flag;
  partial: Flag;
  expireAfter: string;
  minCount: string;
  maxCount: string;
}

export const DEFAULT_SNAPSHOT_NAME = '<snap-{now/d}>';

export function emptyForm(): SlmForm {
  return {
    name: '',
    schedule: '0 30 1 * * ?',
    snapshotName: DEFAULT_SNAPSHOT_NAME,
    repository: '',
    indices: '',
    includeGlobalState: '',
    partial: '',
    expireAfter: '',
    minCount: '',
    maxCount: '',
  };
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

const flagOf = (v: unknown): Flag => (v === true ? 'true' : v === false ? 'false' : '');

/** The form of a stored policy (`GET slm/policies/{name}`). */
export function formFromDetail(detail: Pick<SlmPolicyDetail, 'name' | 'policy'>): SlmForm {
  const p = detail.policy;
  const config = isRecord(p['config']) ? p['config'] : {};
  const retention = isRecord(p['retention']) ? p['retention'] : {};
  const indices = config['indices'];
  const text = (v: unknown) => (typeof v === 'string' ? v : '');
  const count = (v: unknown) => (typeof v === 'number' ? String(v) : '');
  return {
    name: detail.name,
    schedule: text(p['schedule']),
    snapshotName: text(p['name']),
    repository: text(p['repository']),
    indices: Array.isArray(indices) ? indices.filter((i): i is string => typeof i === 'string').join(', ') : text(indices),
    includeGlobalState: flagOf(config['include_global_state']),
    partial: flagOf(config['partial']),
    expireAfter: text(retention['expire_after']),
    minCount: count(retention['min_count']),
    maxCount: count(retention['max_count']),
  };
}

export type FormProblem =
  | 'name_empty'
  | 'name_too_long'
  | 'name_leading'
  | 'name_chars'
  | 'schedule_fields'
  | 'snapshot_name_empty'
  | 'snapshot_name_chars'
  | 'snapshot_name_case'
  | 'repository_empty'
  | 'expire_after'
  | 'min_count'
  | 'max_count'
  | 'count_order';

const NAME_PROBLEMS = { empty: 'name_empty', too_long: 'name_too_long', leading: 'name_leading', chars: 'name_chars' } as const;

/** A time value Elasticsearch takes: a number and `d`, `h`, `m`, `s`, `ms`, `micros`, or `nanos`. */
export function isDuration(text: string): boolean {
  const m = /^(\d+(?:\.\d+)?)(d|h|m|s|ms|micros|nanos)$/.exec(text.trim());
  return m !== null && Number(m[1]) > 0;
}

const isCount = (s: string) => /^\d+$/.test(s) && Number(s) >= 1 && Number(s) <= 1_000_000;

/** The checks the server makes, per field, so the editor can say what is wrong before the review. `mode` create also checks the id. */
export function formProblems(form: SlmForm, mode: 'create' | 'edit'): Partial<Record<keyof SlmForm, FormProblem>> {
  const out: Partial<Record<keyof SlmForm, FormProblem>> = {};
  if (mode === 'create') {
    const p = policyNameProblem(form.name.trim());
    if (p !== null) out.name = NAME_PROBLEMS[p];
  }
  const schedule = form.schedule.trim();
  if (cronFields(schedule) === null || schedule.length > 255) out.schedule = 'schedule_fields';
  const snap = form.snapshotName.trim();
  if (snap === '') out.snapshotName = 'snapshot_name_empty';
  else if (!(snap.length > 2 && snap.startsWith('<') && snap.endsWith('>'))) {
    if (/[\s*/\\,?"<>|#:%]/.test(snap) || snap.startsWith('_') || snap.startsWith('-') || snap.startsWith('+')) out.snapshotName = 'snapshot_name_chars';
    else if (snap !== snap.toLowerCase()) out.snapshotName = 'snapshot_name_case';
  }
  if (form.repository.trim() === '') out.repository = 'repository_empty';
  if (form.expireAfter.trim() !== '' && !isDuration(form.expireAfter)) out.expireAfter = 'expire_after';
  if (form.minCount.trim() !== '' && !isCount(form.minCount.trim())) out.minCount = 'min_count';
  if (form.maxCount.trim() !== '' && !isCount(form.maxCount.trim())) out.maxCount = 'max_count';
  if (out.minCount === undefined && out.maxCount === undefined && form.minCount.trim() !== '' && form.maxCount.trim() !== '' && Number(form.minCount) > Number(form.maxCount)) {
    out.maxCount = 'count_order';
  }
  return out;
}

/**
 * The body of `PUT _slm/policy/{id}`. `original` is the policy as stored: config fields the form has no
 * control for (`feature_states`, `metadata`, `expand_wildcards`, `ignore_unavailable`) are kept as they are.
 */
export function buildBody(form: SlmForm, original?: Record<string, unknown>): Record<string, unknown> {
  const oldConfig = original !== undefined && isRecord(original['config']) ? original['config'] : {};
  const config: Record<string, unknown> = { ...oldConfig };
  delete config['indices'];
  delete config['include_global_state'];
  delete config['partial'];
  const indices = form.indices
    .split(',')
    .map((i) => i.trim())
    .filter((i) => i !== '');
  const ordered: Record<string, unknown> = {};
  if (indices.length > 0) ordered['indices'] = indices;
  if (form.includeGlobalState !== '') ordered['include_global_state'] = form.includeGlobalState === 'true';
  if (form.partial !== '') ordered['partial'] = form.partial === 'true';
  Object.assign(ordered, config);
  const retention: Record<string, unknown> = {};
  if (form.expireAfter.trim() !== '') retention['expire_after'] = form.expireAfter.trim();
  if (form.minCount.trim() !== '') retention['min_count'] = Number(form.minCount.trim());
  if (form.maxCount.trim() !== '') retention['max_count'] = Number(form.maxCount.trim());
  const body: Record<string, unknown> = {
    schedule: form.schedule.trim(),
    name: form.snapshotName.trim(),
    repository: form.repository.trim(),
  };
  if (Object.keys(ordered).length > 0) body['config'] = ordered;
  if (Object.keys(retention).length > 0) body['retention'] = retention;
  return body;
}

// ---- writes ----

export interface SlmWrite {
  kind: 'put_policy' | 'delete_policy' | 'execute' | 'start' | 'stop' | 'retention';
  method: 'POST' | 'PUT' | 'DELETE';
  /** The Elasticsearch call, for the review. */
  esPath: string;
  /** The route under `/api/c/{c}/`. */
  apiPath: string;
  body?: unknown;
  /** The policy id, for the review's sentence. */
  subject: string;
}

const seg = encodeURIComponent;

export function putPolicyWrite(name: string, body: unknown): SlmWrite {
  return { kind: 'put_policy', method: 'PUT', esPath: `/_slm/policy/${seg(name)}`, apiPath: `slm/policies/${seg(name)}`, body, subject: name };
}

export function deletePolicyWrite(name: string): SlmWrite {
  return { kind: 'delete_policy', method: 'DELETE', esPath: `/_slm/policy/${seg(name)}`, apiPath: `slm/policies/${seg(name)}`, subject: name };
}

export function executeWrite(name: string): SlmWrite {
  return { kind: 'execute', method: 'POST', esPath: `/_slm/policy/${seg(name)}/_execute`, apiPath: `slm/policies/${seg(name)}/execute`, subject: name };
}

export function startWrite(): SlmWrite {
  return { kind: 'start', method: 'POST', esPath: '/_slm/start', apiPath: 'slm/start', subject: '' };
}

export function stopWrite(): SlmWrite {
  return { kind: 'stop', method: 'POST', esPath: '/_slm/stop', apiPath: 'slm/stop', subject: '' };
}

export function retentionWrite(): SlmWrite {
  return { kind: 'retention', method: 'POST', esPath: '/_slm/_execute_retention', apiPath: 'slm/retention', subject: '' };
}

/** A write that deletes data or stops scheduled work gets the danger look. */
export function isRiskySlmWrite(write: SlmWrite): boolean {
  return write.kind === 'stop' || write.kind === 'delete_policy' || write.kind === 'retention';
}

/** The access action of a write (the review turns Send off for a known refusal). */
export function slmWriteAction(write: Pick<SlmWrite, 'kind'>): 'slm.policy.write' | 'slm.execute' | 'slm.operate' {
  switch (write.kind) {
    case 'put_policy':
    case 'delete_policy':
      return 'slm.policy.write';
    case 'execute':
    case 'retention':
      return 'slm.execute';
    default:
      return 'slm.operate';
  }
}

export { aliasErrorText as slmErrorText } from './aliases';
