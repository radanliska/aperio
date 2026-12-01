/**
 * Pure logic of the Health check screen: status order and labels, the summary line, filters,
 * the "why it matters" sentences, links to the screens that fix a problem, and the refresh
 * interval. No DOM and no stores, so it can be unit tested on its own.
 */
import type { HealthCheckCounts } from '../api-types/HealthCheckCounts';
import type { HealthCheckItem } from '../api-types/HealthCheckItem';
import type { HealthCheckLink } from '../api-types/HealthCheckLink';
import type { HealthCheckNeed } from '../api-types/HealthCheckNeed';
import { TEXT as ACCESS_TEXT, fill, needSentence } from './access';
import type { HealthCheckStatus } from '../api-types/HealthCheckStatus';
import { clusterHash } from './route';

export type StatusFilter = 'all' | HealthCheckStatus;

/** Most severe first; "not checked" before OK because it is an unknown, never a pass. */
export const STATUS_ORDER: readonly HealthCheckStatus[] = ['critical', 'warning', 'not_checked', 'ok', 'not_used'];

/** The filter chips, in display order. */
export const FILTERS: readonly StatusFilter[] = ['all', ...STATUS_ORDER];

/** Shortest time between two automatic runs, in milliseconds (the server caches a run for 15 s). */
export const MIN_REFRESH_MS = 30_000;

const LABELS: Record<HealthCheckStatus, string> = {
  critical: 'Critical',
  warning: 'Warning',
  ok: 'OK',
  not_checked: 'Not checked',
  not_used: 'Not used',
};

export function statusLabel(status: HealthCheckStatus): string {
  return LABELS[status];
}

export function filterLabel(filter: StatusFilter): string {
  return filter === 'all' ? 'All' : LABELS[filter];
}

export function statusRank(status: HealthCheckStatus): number {
  return STATUS_ORDER.indexOf(status);
}

/** Checks sorted by severity, then by title; the input is not changed. */
export function sortChecks(checks: readonly HealthCheckItem[]): HealthCheckItem[] {
  return [...checks].sort((a, b) => statusRank(a.status) - statusRank(b.status) || a.title.localeCompare(b.title));
}

export function filterChecks(checks: readonly HealthCheckItem[], filter: StatusFilter): HealthCheckItem[] {
  return filter === 'all' ? [...checks] : checks.filter((c) => c.status === filter);
}

/** The counts of a list of checks (the server sends them too; this is for a filtered view and tests). */
export function countStatuses(checks: readonly HealthCheckItem[]): HealthCheckCounts {
  const counts: HealthCheckCounts = { ok: 0, warning: 0, critical: 0, not_checked: 0, not_used: 0 };
  for (const c of checks) counts[c.status] += 1;
  return counts;
}

/** The number behind a filter chip. */
export function filterCount(counts: HealthCheckCounts, filter: StatusFilter): number {
  return filter === 'all' ? counts.ok + counts.warning + counts.critical + counts.not_checked + counts.not_used : counts[filter];
}

/** `3 critical, 5 warnings, 10 OK, 2 not checked` (a status without a check is left out; `not used` only when present). */
export function summaryText(counts: HealthCheckCounts): string {
  const parts: string[] = [];
  if (counts.critical > 0) parts.push(`${counts.critical} critical`);
  if (counts.warning > 0) parts.push(`${counts.warning} ${counts.warning === 1 ? 'warning' : 'warnings'}`);
  if (counts.ok > 0) parts.push(`${counts.ok} OK`);
  if (counts.not_checked > 0) parts.push(`${counts.not_checked} not checked`);
  if (counts.not_used > 0) parts.push(`${counts.not_used} not used`);
  return parts.length > 0 ? parts.join(', ') : 'No check ran';
}

/** The status of the whole run: the worst one that is a verdict (critical, warning, else ok); unknown when nothing passed. */
export function overallStatus(counts: HealthCheckCounts): HealthCheckStatus {
  if (counts.critical > 0) return 'critical';
  if (counts.warning > 0) return 'warning';
  if (counts.ok > 0) return 'ok';
  return counts.not_checked > 0 ? 'not_checked' : 'not_used';
}

/** One check: its id, the title the server gives it, and one sentence on what it looks at and why it matters. */
export interface CheckInfo {
  id: string;
  title: string;
  why: string;
}

/**
 * Every check the server can run, in display order of the hint. This is the single source of the
 * "why it matters" sentences, the hint at the top of the screen, and the titles of checks that
 * the configuration switched off. A new check needs a row here (a test compares it with the
 * ids the server knows).
 */
export const CHECKS: readonly CheckInfo[] = [
  { id: 'cluster_status', title: 'Cluster status', why: 'Red means a primary shard is missing and its data cannot be read or written; yellow means a replica is missing and one node failure could lose data.' },
  { id: 'unassigned_shards', title: 'Unassigned shards', why: 'Unassigned shards are not searchable or not protected; the reason says what keeps Elasticsearch from placing them.' },
  { id: 'disk_watermarks', title: 'Disk watermarks', why: 'Past the low watermark no new shards arrive, past the high one shards are moved away, and at flood stage indices become read only.' },
  { id: 'shards_per_node', title: 'Shards per node', why: 'Every shard costs memory and cluster state; a node over the limit refuses new indices.' },
  { id: 'shards_per_heap', title: 'Shards per GB of heap', why: 'More than about 20 shards per GB of heap makes a node slow and fragile under memory pressure.' },
  { id: 'tiny_shards', title: 'Many tiny shards', why: 'Thousands of tiny shards waste heap and slow every search that has to visit them; merge them or use fewer shards.' },
  { id: 'huge_shards', title: 'Huge shards', why: 'Very large shards recover slowly after a failure and are hard to rebalance; split the index or roll it over earlier.' },
  { id: 'zero_replicas', title: 'Indices without replicas', why: 'An index without replicas loses data when a node is lost and stops serving when its node restarts.' },
  { id: 'heap', title: 'Heap usage', why: 'A heap that stays near full means long garbage collections and, in the end, circuit breaker trips or out of memory errors.' },
  { id: 'cpu', title: 'CPU usage', why: 'A node that is out of CPU slows searches and indexing and can fall out of the cluster.' },
  { id: 'master_nodes', title: 'Master-eligible nodes', why: 'The cluster needs a majority of master-eligible nodes to elect a master; three is the smallest number that survives a loss.' },
  { id: 'versions', title: 'Elasticsearch versions', why: 'Mixed versions are only supported during a rolling upgrade; a long mixed state blocks features and shard moves.' },
  { id: 'pending_tasks', title: 'Master queue', why: 'The master handles cluster state changes one by one; a long queue delays mappings, settings, and shard moves.' },
  { id: 'thread_pool_rejections', title: 'Thread pool rejections', why: 'A rejection means a request was refused because the node was too busy; clients see errors or retries.' },
  { id: 'indexing_pressure', title: 'Indexing pressure', why: 'When indexing memory is full, Elasticsearch rejects bulk requests with HTTP 429 even if the thread pools look fine.' },
  { id: 'file_descriptors', title: 'File descriptors', why: 'A node that runs out of file descriptors cannot open shard files or connections and fails in odd ways.' },
  { id: 'circuit_breakers', title: 'Circuit breakers', why: 'A tripped breaker refused a request to protect the node from running out of memory.' },
  { id: 'read_only_blocks', title: 'Read-only indices', why: 'A read-only block makes every write to the index fail until it is lifted.' },
  { id: 'allocation_settings', title: 'Allocation settings', why: 'A forgotten allocation or exclude setting keeps shards from being assigned or moved, and a cluster block stops writes.' },
  { id: 'ilm', title: 'Index lifecycle management', why: 'An index stuck in an ILM error step never rolls over, shrinks, or gets deleted, so storage keeps growing; a stopped ILM does nothing at all.' },
  { id: 'ilm_unmanaged', title: 'Indices without an ILM policy', why: 'An index without a lifecycle policy is never rolled over, moved to cheaper storage, or deleted, so it grows for ever; this is only a hint, because some indices are meant to be kept by hand.' },
  { id: 'slm', title: 'Snapshots and SLM', why: 'Without recent successful snapshots a lost cluster cannot be restored.' },
  { id: 'license', title: 'License', why: 'An expired license switches paid features off, and security stops working on some license types.' },
  { id: 'total_fields_limit', title: 'Mapping field limit', why: 'An index that reaches its field limit (1000 by default) rejects every document that needs a new field, and a huge mapping slows the cluster state; only the largest indices are examined.' },
  { id: 'upgrade_deprecations', title: 'Upgrade deprecations', why: 'Critical deprecations are settings that stop working in the next major version; fix them before the upgrade, or a node or an index may refuse to start.' },
  { id: 'datastream_dated_names', title: 'Dated data stream names', why: 'A new data stream for every day or month, instead of one stream that rolls over, adds backing indices, shards, mappings, and ILM state with every period; the cluster state grows and the master gets slower. A data stream lifecycle never deletes a stream or its write index, so such a group grows without limit; ILM deletes whole streams, so it levels off. The sizes shown are exact, the forecast is only an estimate.' },
];

const BY_ID = new Map(CHECKS.map((c) => [c.id, c]));

/** One sentence per check: why it matters. Unknown ids get no sentence. */
export function whyText(id: string): string {
  return BY_ID.get(id)?.why ?? '';
}

/** The title of a check by id, or the id itself when it is not known. */
export function checkTitle(id: string): string {
  return BY_ID.get(id)?.title ?? id;
}

/** The hint at the top of the screen: what every check looks at and why it matters. */
export const HINT_INTRO =
  'A read-only check of common cluster problems, run with your own account. A check that cannot run is shown as not checked, never as OK. Results are cached for 15 seconds.';

/** The lines of the expandable list in the hint: one per check, title and sentence. */
export function hintLines(): { id: string; title: string; why: string }[] {
  return CHECKS.map((c) => ({ id: c.id, title: c.title, why: c.why }));
}

/** `Disabled by configuration: A, B` (titles; empty text when nothing is disabled). */
export function disabledText(ids: readonly string[]): string {
  return ids.length === 0 ? '' : `Disabled by configuration: ${ids.map(checkTitle).join(', ')}`;
}

// ---- hiding checks in this browser ----

/** `localStorage` key of the ids of the checks this browser hides. */
export const HIDDEN_KEY = 'ap.healthcheck.hidden';

type ReadStorage = Pick<Storage, 'getItem'>;
type WriteStorage = Pick<Storage, 'setItem'>;

function defaultStorage(): Storage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** The hidden ids; any failure of the storage, or a stored value of the wrong shape, gives an empty list. */
export function loadHidden(storage: ReadStorage | null = defaultStorage()): string[] {
  try {
    const raw = storage?.getItem(HIDDEN_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? [...new Set(parsed.filter((x): x is string => typeof x === 'string'))] : [];
  } catch {
    return [];
  }
}

/** Keeps the hidden ids; returns false when the storage refused (the choice then lasts until the page closes). */
export function saveHidden(ids: readonly string[], storage: WriteStorage | null = defaultStorage()): boolean {
  try {
    if (!storage) return false;
    storage.setItem(HIDDEN_KEY, JSON.stringify(ids));
    return true;
  } catch {
    return false;
  }
}

/** The ids with `id` added, or removed when it was there. */
export function toggleHidden(hidden: readonly string[], id: string): string[] {
  return hidden.includes(id) ? hidden.filter((h) => h !== id) : [...hidden, id];
}

/** The checks that are not hidden in this browser. */
export function visibleChecks(checks: readonly HealthCheckItem[], hidden: readonly string[]): HealthCheckItem[] {
  return hidden.length === 0 ? [...checks] : checks.filter((c) => !hidden.includes(c.id));
}

/** How many of the returned checks are hidden (ids of checks that no longer exist do not count). */
export function hiddenCount(checks: readonly HealthCheckItem[], hidden: readonly string[]): number {
  return checks.filter((c) => hidden.includes(c.id)).length;
}

/** The text of the toggle on a check row. */
export function hideToggleLabel(hidden: boolean): string {
  return hidden ? 'Show again' : 'Hide this check';
}

/** `1 check hidden:` / `3 checks hidden:` (a button "show" follows). */
export function hiddenLine(n: number): string {
  return `${n} ${n === 1 ? 'check' : 'checks'} hidden:`;
}

/** The names of the screens a check can point to. */
const TAB_LABELS: Record<string, string> = {
  indices: 'Indices',
  nodes: 'Nodes',
  ops: 'Performance',
  ilm: 'ILM',
  snapshots: 'Snapshots',
  settings: 'Settings',
  relocating: 'Relocating',
  grid: 'Overview',
  datastreams: 'Data Streams',
};

export function linkLabel(link: HealthCheckLink): string {
  return `Open ${TAB_LABELS[link.tab] ?? link.tab}`;
}

/** The route of the screen a check points to (`#/c/<cluster>/<tab>[/<arg>]`). */
export function linkHref(clusterId: string, link: HealthCheckLink): string {
  return clusterHash(clusterId, link.tab, link.arg);
}

/**
 * How often to run again: the interval of the top bar, but never more often than every 30 s;
 * 0 (automatic refresh off) stays 0.
 */
export function refreshIntervalMs(refreshMs: number): number {
  return refreshMs > 0 ? Math.max(refreshMs, MIN_REFRESH_MS) : 0;
}

/** Fixed texts of the screen, one place so a translation has one file to touch. */
export const NOT_RUN_HINT = 'Not checked means the check could not run (no privilege, or the call failed). It is never a pass.';

/**
 * The guidance of a check that was refused: "Needs:" and a line per call with both variants,
 * "Elastic with security: <privilege>. ReadonlyREST: allow the action <action>."
 */
export function needsLines(needs: readonly HealthCheckNeed[] | undefined): string[] {
  if (!needs || needs.length === 0) return [];
  return [
    ACCESS_TEXT.needsHead,
    ...needs.map((n) => fill(ACCESS_TEXT.needsLine, { call: n.call, sentence: needSentence(n.privilege, n.action) })),
  ];
}
