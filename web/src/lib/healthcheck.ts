/**
 * Pure logic of the Health check screen: status order and labels, the summary line, filters,
 * the "why it matters" sentences, links to the screens that fix a problem, and the refresh
 * interval. No DOM and no stores, so it can be unit tested on its own.
 */
import type { HealthCheckCounts } from '../api-types/HealthCheckCounts';
import type { HealthCheckItem } from '../api-types/HealthCheckItem';
import type { HealthCheckLink } from '../api-types/HealthCheckLink';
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

/** One sentence per check: why it matters. Unknown ids get no sentence. */
const WHY: Record<string, string> = {
  cluster_status: 'Red means a primary shard is missing and its data cannot be read or written; yellow means a replica is missing and one node failure could lose data.',
  unassigned_shards: 'Unassigned shards are not searchable or not protected; the reason says what keeps Elasticsearch from placing them.',
  disk_watermarks: 'Past the low watermark no new shards arrive, past the high one shards are moved away, and at flood stage indices become read only.',
  shards_per_node: 'Every shard costs memory and cluster state; a node over the limit refuses new indices.',
  shards_per_heap: 'More than about 20 shards per GB of heap makes a node slow and fragile under memory pressure.',
  tiny_shards: 'Thousands of tiny shards waste heap and slow every search that has to visit them; merge them or use fewer shards.',
  huge_shards: 'Very large shards recover slowly after a failure and are hard to rebalance; split the index or roll it over earlier.',
  zero_replicas: 'An index without replicas loses data when a node is lost and stops serving when its node restarts.',
  heap: 'A heap that stays near full means long garbage collections and, in the end, circuit breaker trips or out of memory errors.',
  cpu: 'A node that is out of CPU slows searches and indexing and can fall out of the cluster.',
  master_nodes: 'The cluster needs a majority of master-eligible nodes to elect a master; three is the smallest number that survives a loss.',
  versions: 'Mixed versions are only supported during a rolling upgrade; a long mixed state blocks features and shard moves.',
  pending_tasks: 'The master handles cluster state changes one by one; a long queue delays mappings, settings, and shard moves.',
  thread_pool_rejections: 'A rejection means a request was refused because the node was too busy; clients see errors or retries.',
  indexing_pressure: 'When indexing memory is full, Elasticsearch rejects bulk requests with HTTP 429 even if the thread pools look fine.',
  file_descriptors: 'A node that runs out of file descriptors cannot open shard files or connections and fails in odd ways.',
  circuit_breakers: 'A tripped breaker refused a request to protect the node from running out of memory.',
  read_only_blocks: 'A read-only block makes every write to the index fail until it is lifted.',
  allocation_settings: 'A forgotten allocation or exclude setting keeps shards from being assigned or moved, and a cluster block stops writes.',
  ilm: 'An index stuck in an ILM error step never rolls over, shrinks, or gets deleted, so storage keeps growing; a stopped ILM does nothing at all.',
  slm: 'Without recent successful snapshots a lost cluster cannot be restored.',
  license: 'An expired license switches paid features off, and security stops working on some license types.',
};

export function whyText(id: string): string {
  return WHY[id] ?? '';
}

/** The names of the screens a check can point to. */
const TAB_LABELS: Record<string, string> = {
  indices: 'Indices',
  nodes: 'Nodes',
  ops: 'Tasks and thread pools',
  ilm: 'ILM',
  snapshots: 'Snapshots',
  settings: 'Settings',
  relocating: 'Relocating',
  grid: 'Overview',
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
