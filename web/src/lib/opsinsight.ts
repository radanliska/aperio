/**
 * Pure logic of the "Performance" screen (tasks and thread pools): finding sentences, number and duration
 * formatting, query building, sort rules, task id handling, sparkline geometry. No DOM and no
 * stores, so it can be unit tested on its own.
 */
import type { CancelTaskResponse } from '../api-types/CancelTaskResponse';
import type { FindingSeverity } from '../api-types/FindingSeverity';
import type { OpsFinding } from '../api-types/OpsFinding';
import type { ThreadPoolPoint } from '../api-types/ThreadPoolPoint';
import { EM_DASH, formatBytes, formatInt } from './format';
import { formatRatio, tierLabel } from './hotspots';

// ---------------------------------------------------------------- numbers

/** `1.5 s`, `2 min 5 s`, `1 h 3 min`; milliseconds below one second; a dash for no value. */
export function formatDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return EM_DASH;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const s = ms / 1000;
  if (s < 10) return `${s.toFixed(1)} s`;
  if (s < 60) return `${Math.round(s)} s`;
  const total = Math.round(s);
  const m = Math.floor(total / 60);
  if (m < 60) return total % 60 === 0 ? `${m} min` : `${m} min ${total % 60} s`;
  const h = Math.floor(m / 60);
  if (h < 48) return m % 60 === 0 ? `${h} h` : `${h} h ${m % 60} min`;
  return `${Math.floor(h / 24)} d ${h % 24} h`;
}

/** A rate per second: a dash while unknown (first sample), `0` for none, one decimal under 10. */
export function formatRate(perS: number | null | undefined): string {
  if (perS === null || perS === undefined || !Number.isFinite(perS)) return EM_DASH;
  if (perS <= 0) return '0/s';
  if (perS < 0.1) return '<0.1/s';
  if (perS < 10) return `${perS.toFixed(1)}/s`;
  return `${formatInt(Math.round(perS))}/s`;
}

/** A percent with one decimal below 10, whole above. */
export function formatPct(p: number | null | undefined): string {
  if (p === null || p === undefined || !Number.isFinite(p)) return EM_DASH;
  return p < 10 ? `${p.toFixed(1)}%` : `${Math.round(p)}%`;
}

/** The configured queue size: `-1` and null both mean unknown or unbounded. */
export function formatQueueSize(size: number | null | undefined): string {
  return size === null || size === undefined || size < 0 ? EM_DASH : formatInt(size);
}

/** Bar width in percent, clamped to 0..100; 0 for an unknown value. */
export function barWidth(p: number | null | undefined): number {
  if (p === null || p === undefined || !Number.isFinite(p)) return 0;
  return Math.max(0, Math.min(100, p));
}

export type Level = 'ok' | 'warn' | 'crit';

/** Colour level of a combined-memory percent. */
export function pressureLevel(p: number | null | undefined): Level {
  if (p === null || p === undefined) return 'ok';
  return p >= 90 ? 'crit' : p >= 70 ? 'warn' : 'ok';
}

/** A non-empty queue is a warning; one above 80 % of a known limit is critical. */
export function queueLevel(queue: number, queueSize: number | null | undefined): Level {
  if (queue <= 0) return 'ok';
  if (queueSize !== null && queueSize !== undefined && queueSize > 0 && queue / queueSize >= 0.8) return 'crit';
  return 'warn';
}

/** Rejections: any growth now is critical, an old non-zero total is a warning. */
export function rejectionLevel(total: number, perS: number | null | undefined): Level {
  if (perS !== null && perS !== undefined && perS > 0) return 'crit';
  return total > 0 ? 'warn' : 'ok';
}

// ---------------------------------------------------------------- findings

export function severityLabel(s: FindingSeverity): string {
  return s === 'crit' ? 'Critical' : s === 'warn' ? 'Warning' : 'Note';
}

const SEVERITY_RANK: Record<FindingSeverity, number> = { crit: 0, warn: 1, info: 2 };

/** Most serious first; the server order is kept within one severity. */
export function sortFindings(list: readonly OpsFinding[]): OpsFinding[] {
  return list
    .map((f, i) => ({ f, i }))
    .sort((a, b) => SEVERITY_RANK[a.f.severity] - SEVERITY_RANK[b.f.severity] || a.i - b.i)
    .map((x) => x.f);
}

/** Findings of several responses in one list, without exact duplicates. */
export function mergeFindings(...lists: ReadonlyArray<readonly OpsFinding[] | undefined>): OpsFinding[] {
  const seen = new Set<string>();
  const out: OpsFinding[] = [];
  for (const list of lists) {
    for (const f of list ?? []) {
      const key = JSON.stringify([f.code, f.node, f.pool, f.index, f.shard, f.tier, f.metric, f.value]);
      if (seen.has(key)) continue;
      seen.add(key);
      out.push(f);
    }
  }
  return sortFindings(out);
}

const num = (n: number | null | undefined) => formatInt(n === null || n === undefined ? null : Math.round(n));
const rate = (n: number) => (n < 10 ? n.toFixed(1) : formatInt(Math.round(n)));

/** One short sentence for a finding. Unknown codes fall back to a generic sentence. */
export function findingSentence(f: OpsFinding): string {
  const node = f.node ?? 'a node';
  const pool = f.pool ?? 'a';
  const win = f.window_s ? ` in the last ${formatDuration(f.window_s * 1000)}` : '';
  switch (f.code) {
    case 'queue_growing':
      return f.node
        ? `The ${pool} queue on ${node} grew from ${num(f.reference)} to ${num(f.value)}${win}.`
        : `The ${pool} queue grew from ${num(f.reference)} to ${num(f.value)}${win}.`;
    case 'queue_near_limit':
      return `The ${pool} queue on ${node} holds ${num(f.value)} of ${num(f.reference)} items; more will be rejected.`;
    case 'rejections_rising':
      return `The ${pool} pool on ${node} rejects ${rate(f.value)} requests per second${win}.`;
    case 'hot_node_queue':
      return `${node} holds ${formatShare(f.share_percent)} of the ${pool} queue (${num(f.value)} of ${num(f.reference)}).`;
    case 'hot_node_rejections':
      return `${node} causes ${formatShare(f.share_percent)} of the ${pool} rejections (${rate(f.value)} per second).`;
    case 'long_bulk':
      return `A bulk request on ${node} has been running for ${formatDuration(f.value)} (threshold ${formatDuration(f.reference)}).`;
    case 'indexing_pressure_high':
      return `Indexing memory on ${node} is at ${formatPct(f.value)} of its limit${f.reference ? ` (${formatBytes(f.reference)})` : ''}; new bulk requests may get 429.`;
    case 'indexing_rejections':
      return `Indexing pressure on ${node} rejects ${rate(f.value)} requests per second${win}.`;
    case 'hot_node_indexing':
      return `${node} carries ${Math.round(f.value)}% of the indexing in the cluster; the average node of its ${tierLabel(f.tier ?? 'data')} tier carries ${Math.round(f.reference ?? 0)}%${f.value > 0 && f.reference ? ` (${formatRatio(f.value / f.reference)} the average)` : ''}.`;
    case 'hot_shard':
      return `Shard ${f.shard ?? '?'} of ${f.index ?? 'an index'} on ${node} receives ${f.reference ? formatRatio(f.value / f.reference) : 'much more than'} the average indexing rate of its sampled copies (${rate(f.value)} docs/s against ${rate(f.reference ?? 0)} docs/s).`;
    case 'shard_skew':
      return `Index ${f.index ?? ''} is skewed: its largest primary shard (${f.shard ?? '?'}${f.node ? ` on ${f.node}` : ''}) holds ${formatRatio(f.value)} the average ${f.metric === 'docs' ? 'document count' : 'size'} of its primaries.`;
    case 'uneven_shard_count':
      return `${node} holds ${num(f.value)} shards, ${f.reference ? formatRatio(f.value / f.reference) : 'much more than'} the average of the ${tierLabel(f.tier ?? 'data')} tier (${num(f.reference)}).`;
    case 'idle_nodes_for_write_index':
      return `Write index ${f.index ?? ''} has ${num(f.value)} ${f.value === 1 ? 'primary' : 'primaries'} but its ${tierLabel(f.tier ?? 'data')} tier has ${num(f.reference)} data nodes, so ${num((f.reference ?? 0) - f.value)} of them take no part in writing it.`;
    default:
      return `${f.code.replace(/_/g, ' ')}${f.node ? ` on ${f.node}` : ''}${f.pool ? ` (${f.pool})` : ''}.`;
  }
}

function formatShare(p: number | null | undefined): string {
  return p === null || p === undefined ? 'most' : `${Math.round(p)}%`;
}

// ---------------------------------------------------------------- findings sources

export interface FindingSource {
  id: string;
  label: string;
  /** Route below the cluster API base. */
  path: string;
  /** The smallest window that still returns every finding. */
  query?: Record<string, string | number>;
  /** Heavy calls load only after the user asked for them. */
  heavy: boolean;
}

export const FINDING_SOURCES: readonly FindingSource[] = [
  { id: 'pools', label: 'Thread pools', path: 'threadpools', query: { limit: 1 }, heavy: false },
  { id: 'tasks', label: 'Running tasks', path: 'tasks', query: { limit: 1 }, heavy: true },
  { id: 'pressure', label: 'Indexing pressure', path: 'indexing-pressure', heavy: false },
  { id: 'hotspots', label: 'Hot spots', path: 'hotspots/nodes', heavy: false },
];

/** Tasks findings need the heavy `_tasks` call: only after the tab was opened or automatic refresh is on. */
export function loadTasksFindings(tasksOpened: boolean, auto: boolean): boolean {
  return tasksOpened || auto;
}

/** Sources the strip loader fetches now: not the active panel's (it loads its own), not heavy ones unless allowed, not ones refreshed within `minGapMs`. */
export function sourcesToLoad(
  opts: { active: string; tasksOpened: boolean; auto: boolean; last: Readonly<Record<string, number>>; now: number; minGapMs: number },
): FindingSource[] {
  return FINDING_SOURCES.filter((s) => {
    if (s.id === opts.active) return false;
    if (s.heavy && !loadTasksFindings(opts.tasksOpened, opts.auto)) return false;
    return opts.now - (opts.last[s.id] ?? -Infinity) >= opts.minGapMs;
  });
}

/** All sources in one sorted list; a source without data (not loaded or failed) contributes nothing. */
export function mergeSources(bySource: Readonly<Record<string, readonly OpsFinding[] | undefined>>): OpsFinding[] {
  return mergeFindings(...Object.values(bySource));
}

/** Note for sources that could not be read, or an empty string. */
export function unavailableText(failed: readonly string[]): string {
  return failed.length === 0 ? '' : `${formatInt(failed.length)} ${failed.length === 1 ? 'source' : 'sources'} unavailable`;
}

export const NO_FINDINGS = 'No problems found in the current sample.';

// ---------------------------------------------------------------- thread pools: query and sort

export const POOL_SORT_KEYS = [
  'queue',
  'node',
  'pool',
  'active',
  'threads',
  'queue_size',
  'rejected',
  'rejected_per_s',
  'completed',
  'completed_per_s',
  'largest',
  'approx_wait_ms',
] as const;
export type PoolSortKey = (typeof POOL_SORT_KEYS)[number];
export type SortDir = 'asc' | 'desc';

export interface PoolsState {
  pool: string;
  node: string;
  sort: PoolSortKey;
  dir: SortDir;
  offset: number;
  limit: number;
}

export const POOLS_PAGE = 100;

/** Rows-per-page choices; the server caps a page at 500 rows. */
export const PAGE_SIZES: readonly number[] = [50, 100, 250, 500];

/** A page size from the select: anything not offered falls back to 100. */
export function normalizePageSize(n: number): number {
  return PAGE_SIZES.includes(n) ? n : 100;
}

/** Offset after a page-size change: the page that holds the first row now shown. */
export function offsetForPageSize(offset: number, limit: number): number {
  return Math.floor(Math.max(0, offset) / limit) * limit;
}

/** Offset that keeps the current page across a refresh, stepping back when the table shrank below it. */
export function offsetAfterRefresh(offset: number, total: number, limit: number): number {
  if (offset <= 0 || offset < total) return Math.max(0, offset);
  return total <= 0 ? 0 : Math.floor((total - 1) / limit) * limit;
}

/** Page number text: `Page 2 of 13`. */
export function pageLabel(offset: number, total: number, limit: number): string {
  const pages = Math.max(1, Math.ceil(total / limit));
  return `Page ${formatInt(Math.floor(offset / limit) + 1)} of ${formatInt(pages)}`;
}

export function initialPoolsState(): PoolsState {
  return { pool: '', node: '', sort: 'queue', dir: 'desc', offset: 0, limit: POOLS_PAGE };
}

/** Default direction of a column: names ascend, numbers descend (largest first). */
export function defaultDir(key: string): SortDir {
  return key === 'node' || key === 'pool' ? 'asc' : 'desc';
}

/** The sort after a click on a header: the same column flips, a new one starts at its default. */
export function nextSort(current: { sort: string; dir: SortDir }, key: string): { sort: string; dir: SortDir } {
  if (current.sort === key) return { sort: key, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  return { sort: key, dir: defaultDir(key) };
}

/** `aria-sort` of a header. */
export function ariaSort(current: { sort: string; dir: SortDir }, key: string): 'ascending' | 'descending' | 'none' {
  if (current.sort !== key) return 'none';
  return current.dir === 'asc' ? 'ascending' : 'descending';
}

type Query = Record<string, string | number | undefined>;

/** Query of `GET threadpools`: empty filters are left out. */
export function buildPoolsQuery(s: PoolsState): Query {
  const q: Query = { sort: s.sort, dir: s.dir, offset: s.offset, limit: s.limit };
  if (s.pool) q['pool'] = s.pool;
  if (s.node.trim()) q['node'] = s.node.trim();
  return q;
}

// ---------------------------------------------------------------- sparkline

export interface Spark {
  /** `points` attribute of an SVG polyline, empty with fewer than two points. */
  line: string;
  max: number;
}

/** Polyline of the queue history scaled into `width` x `height` (y grows downwards). */
export function sparkline(history: readonly ThreadPoolPoint[], width: number, height: number): Spark {
  const max = history.reduce((m, p) => Math.max(m, p.queue), 0);
  if (history.length < 2) return { line: '', max };
  const t0 = history[0]!.t;
  const span = Math.max(1, history[history.length - 1]!.t - t0);
  const pad = 2;
  const line = history
    .map((p) => {
      const x = ((p.t - t0) / span) * (width - 2 * pad) + pad;
      const y = max === 0 ? height - pad : height - pad - (p.queue / max) * (height - 2 * pad);
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(' ');
  return { line, max };
}

/** Text alternative of a sparkline. */
export function sparkText(pool: string, history: readonly ThreadPoolPoint[]): string {
  if (history.length < 2) return `${pool} queue history: not enough samples yet`;
  const max = history.reduce((m, p) => Math.max(m, p.queue), 0);
  const last = history[history.length - 1]!.queue;
  return `${pool} queue history: now ${last}, highest ${max}`;
}

// ---------------------------------------------------------------- tasks

export interface TaskPreset {
  id: string;
  label: string;
}

export const TASK_PRESETS: readonly TaskPreset[] = [
  { id: 'all', label: 'All' },
  { id: 'bulk', label: 'Bulk writes' },
  { id: 'search', label: 'Searches' },
  { id: 'reindex', label: 'Reindex and by-query' },
  { id: 'snapshots', label: 'Snapshots and recoveries' },
  { id: 'merge', label: 'Force merge' },
  { id: 'long', label: 'Longer than 30 s' },
];

export const TASKS_PAGE = 100;

export interface TasksState {
  preset: string;
  node: string;
  action: string;
  /** Minimum running time in seconds as typed; empty for none. */
  minSeconds: string;
  parent: string;
  opaque: string;
  /** A server sort key: `running` (default), `node`, `action`, `description`, `parent`, `opaque`, or `cancellable`. */
  sort: string;
  dir: SortDir;
  offset: number;
  limit: number;
}

export function initialTasksState(): TasksState {
  return { preset: 'all', node: '', action: '', minSeconds: '', parent: '', opaque: '', sort: 'running', dir: 'desc', offset: 0, limit: TASKS_PAGE };
}

/** Typed seconds to milliseconds; null for empty or invalid input. */
export function minSecondsToMs(text: string): number | null {
  const t = text.trim().replace(',', '.');
  if (t === '') return null;
  const n = Number(t);
  return Number.isFinite(n) && n > 0 ? Math.round(n * 1000) : null;
}

/** Query of `GET tasks`: empty filters are left out. */
export function buildTasksQuery(s: TasksState): Query {
  const q: Query = { offset: s.offset, limit: s.limit, sort: s.sort, dir: s.dir };
  if (s.preset && s.preset !== 'all') q['preset'] = s.preset;
  if (s.node.trim()) q['node'] = s.node.trim();
  if (s.action.trim()) q['action'] = s.action.trim();
  const ms = minSecondsToMs(s.minSeconds);
  if (ms !== null) q['min_ms'] = ms;
  if (s.parent.trim()) q['parent'] = s.parent.trim();
  if (s.opaque.trim()) q['opaque_id'] = s.opaque.trim();
  return q;
}

/** True when any filter besides the preset is set. */
export function hasTaskFilters(s: TasksState): boolean {
  return Boolean(s.node.trim() || s.action.trim() || minSecondsToMs(s.minSeconds) !== null || s.parent.trim() || s.opaque.trim());
}

/** A task id is `nodeId:number`; the node id is URL safe but the colon is encoded for the path. */
export function isTaskId(id: string): boolean {
  return /^[A-Za-z0-9_-]+:\d+$/.test(id);
}

/** Route (below the cluster API base) that cancels a task. */
export function cancelPath(id: string): string {
  return `tasks/${encodeURIComponent(id)}/cancel`;
}

/** The request Elasticsearch receives, for the confirmation dialog. */
export function cancelEsPath(id: string): string {
  return `/_tasks/${encodeURIComponent(id).replace(/%3A/gi, ':')}/_cancel`;
}

/** Shortens a long text for a table cell; the full text goes into `title`. */
export function truncate(text: string | null | undefined, max = 120): string {
  if (!text) return '';
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}

/** Result sentence after a cancel. */
export function cancelResultText(id: string, r: CancelTaskResponse): string {
  const base =
    r.cancelled > 0
      ? `Cancellation of ${id} was requested for ${formatInt(r.cancelled)} ${r.cancelled === 1 ? 'task' : 'tasks'} (the task and its children).`
      : `Elasticsearch did not cancel any task for ${id}; it may have finished already.`;
  return r.failures.length > 0 ? `${base} ${r.failures.length === 1 ? 'Failure' : 'Failures'}: ${r.failures.join('; ')}` : base;
}

/** True when the cancel reported a problem or nothing was cancelled. */
export function cancelHadProblem(r: CancelTaskResponse): boolean {
  return r.failures.length > 0 || r.cancelled === 0;
}

export function childrenLabel(n: number): string {
  return `${formatInt(n)} ${n === 1 ? 'child' : 'children'}`;
}

/** Page window text: `1-100 of 250`. */
export function pageRange(offset: number, shown: number, total: number): string {
  if (total === 0 || shown === 0) return '0';
  return `${formatInt(offset + 1)}–${formatInt(offset + shown)} of ${formatInt(total)}`;
}

// ---------------------------------------------------------------- master queue

export function priorityLevel(priority: string): Level {
  return priority === 'immediate' || priority === 'urgent' ? 'warn' : 'ok';
}

/** Hot threads node list: unique node names, sorted. */
export function nodeNames(rows: ReadonlyArray<{ node: string }>): string[] {
  return [...new Set(rows.map((r) => r.node))].sort((a, b) => a.localeCompare(b));
}
