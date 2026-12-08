/** Pure helpers of the Relocating tab: sub-tabs, queries, sorting, labels, and the strips. */
import type { ExplainResponse } from '../api-types/ExplainResponse';
import type { PlannedMove } from '../api-types/PlannedMove';
import type { PlannedStats } from '../api-types/PlannedStats';
import type { PlannedTargetNode } from '../api-types/PlannedTargetNode';
import type { RelocationNode } from '../api-types/RelocationNode';
import type { RelocationRow } from '../api-types/RelocationRow';
import type { RelocationSetting } from '../api-types/RelocationSetting';
import { EM_DASH, formatBytes, formatInt } from './format';

export type SubTab = 'active' | 'planned';

/** What the side panel shows: an active recovery or a planned move. */
export type PanelTarget = { kind: 'active'; row: RelocationRow } | { kind: 'planned'; move: PlannedMove };

/** `#/c/<id>/relocating` is the active moves, `#/c/<id>/relocating/planned` the planned ones. */
export function subTabOf(arg: string | undefined): SubTab {
  return arg === 'planned' ? 'planned' : 'active';
}

export interface MoveQuery {
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
}

/** Query-string parameters of `GET relocations` and `GET relocations/planned`. */
export function moveParams(
  query: MoveQuery,
  offset: number,
  limit: number,
): Record<string, string | number | boolean | undefined> {
  return { offset, limit, sort: query.sort, dir: query.dir, q: query.q.trim() || undefined };
}

export const REASON_LABELS: Record<string, string> = {
  relocation: 'relocation',
  replica_recovery: 'replica copy',
  primary_recovery: 'primary from store',
  snapshot_restore: 'snapshot restore',
  new_shard: 'new shard',
  other: 'other',
};

export const REASON_HELP: Record<string, string> = {
  relocation: 'A shard copy moving from one node to another (the cluster snapshot lists it as relocating).',
  replica_recovery:
    'A peer recovery that is not a known relocation, usually a new or rebuilt replica copying from its primary. A move that started in the last few seconds can show up here until the next refresh.',
  primary_recovery: 'A primary shard recovering from the files on its own node, for example after a restart.',
  snapshot_restore: 'A shard restored from a snapshot repository.',
  new_shard: 'A new, empty shard.',
  other: 'Another recovery type, such as shrink, split, or clone.',
};

export function reasonLabel(reason: string): string {
  return REASON_LABELS[reason] ?? reason;
}

export function progressOf(row: Pick<RelocationRow, 'bytes_percent'>): number | null {
  const p = row.bytes_percent;
  if (p === null || !Number.isFinite(p)) return null;
  return Math.min(100, Math.max(0, p));
}

/** `850 ms`, `4.2 s`, `3 m 05 s`, `2 h 10 m`. */
export function formatDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return EM_DASH;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(s < 10 ? 1 : 0)} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} m ${String(Math.floor(s % 60)).padStart(2, '0')} s`;
  const h = Math.floor(m / 60);
  return `${h} h ${String(m % 60).padStart(2, '0')} m`;
}

/** `42%`, or `3.5%` below ten; an em dash when there is no value. */
export function formatProgress(p: number | null | undefined): string {
  if (p === null || p === undefined || !Number.isFinite(p)) return EM_DASH;
  return p < 10 && p > 0 ? `${p.toFixed(1)}%` : `${Math.round(p)}%`;
}

/** A recovery younger than this has no usable pace yet. */
export const MIN_ESTIMATE_AGE_MS = 5000;

/**
 * Time left of one recovery, extrapolated from its progress so far: `elapsed * (1 - p) / p` with
 * `p = bytes_recovered / bytes_to_copy`. Null when the progress is zero or unknown, or the recovery is
 * too young to say; zero when it has copied everything.
 */
export function remainingMs(
  row: Pick<RelocationRow, 'bytes_recovered' | 'bytes_to_copy' | 'time_ms'>,
): number | null {
  const { bytes_recovered: done, bytes_to_copy: total, time_ms: elapsed } = row;
  if (done === null || total === null || elapsed === null) return null;
  if (!Number.isFinite(done) || !Number.isFinite(total) || !Number.isFinite(elapsed)) return null;
  if (total <= 0 || done <= 0 || elapsed < MIN_ESTIMATE_AGE_MS) return null;
  const p = Math.min(1, done / total);
  if (p >= 1) return 0;
  return (elapsed * (1 - p)) / p;
}

/** `~3 m 05 s`; an em dash when there is no estimate. */
export function formatEstimate(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) return EM_DASH;
  if (ms < 1000) return '~0 s';
  return `~${formatDuration(Math.round(ms / 1000) * 1000)}`;
}

/**
 * Observed aggregate copy speed over all active recoveries, from the growth of the summed
 * `bytes_recovered` between two refreshes, smoothed. A recovery that finishes leaves the sum, so a
 * drop restarts the measurement instead of giving a negative speed.
 */
export class ThroughputTracker {
  private lastAt: number | null = null;
  private lastBytes = 0;
  /** Bytes per second, or null until two usable samples exist. */
  rate: number | null = null;

  push(takenAt: number, recovered: number): number | null {
    if (!Number.isFinite(takenAt) || !Number.isFinite(recovered)) return this.rate;
    if (this.lastAt !== null && takenAt === this.lastAt) return this.rate;
    if (this.lastAt === null || takenAt < this.lastAt || recovered < this.lastBytes) {
      if (this.lastAt !== null && takenAt >= this.lastAt && recovered < this.lastBytes) this.rate = null;
      this.lastAt = takenAt;
      this.lastBytes = recovered;
      return this.rate;
    }
    const seconds = (takenAt - this.lastAt) / 1000;
    const inst = (recovered - this.lastBytes) / seconds;
    this.rate = this.rate === null ? inst : this.rate * 0.6 + inst * 0.4;
    this.lastAt = takenAt;
    this.lastBytes = recovered;
    return this.rate;
  }
}

/** Approximate time to finish every active recovery: bytes left over the observed speed. Null when unknown. */
export function overallEstimateMs(bytesRemaining: number, rate: number | null): number | null {
  if (!Number.isFinite(bytesRemaining) || bytesRemaining < 0) return null;
  if (bytesRemaining === 0) return 0;
  if (rate === null || !Number.isFinite(rate) || rate <= 0) return null;
  return (bytesRemaining / rate) * 1000;
}

export interface NodeBar {
  name: string;
  incoming: number;
  outgoing: number;
  /** Bar widths in percent of the busiest node's count, at least 8 when the count is not zero. */
  inPct: number;
  outPct: number;
}

/** Widths for the per-node strip: both bars share one scale so they compare across nodes. */
export function nodeBars(nodes: readonly RelocationNode[]): NodeBar[] {
  const max = Math.max(1, ...nodes.map((n) => Math.max(n.incoming, n.outgoing)));
  const width = (n: number) => (n === 0 ? 0 : Math.max(8, Math.round((n / max) * 100)));
  return nodes.map((n) => ({ ...n, inPct: width(n.incoming), outPct: width(n.outgoing) }));
}

export const NODE_STRIP_COLLAPSED = 12;

// ---- settings strip ----

interface SettingInfo {
  label: string;
  help: string;
  /** The default, to mark deviations. */
  normal?: string;
}

export const SETTING_INFO: Record<string, SettingInfo> = {
  'cluster.routing.allocation.node_concurrent_recoveries': {
    label: 'recoveries per node',
    help: 'cluster.routing.allocation.node_concurrent_recoveries: shard recoveries a node runs at once, incoming and outgoing.',
    normal: '2',
  },
  'cluster.routing.allocation.node_concurrent_incoming_recoveries': {
    label: 'incoming per node',
    help: 'cluster.routing.allocation.node_concurrent_incoming_recoveries: incoming recoveries per node (defaults to the value above).',
    normal: '2',
  },
  'cluster.routing.allocation.node_concurrent_outgoing_recoveries': {
    label: 'outgoing per node',
    help: 'cluster.routing.allocation.node_concurrent_outgoing_recoveries: outgoing recoveries per node (defaults to the value above).',
    normal: '2',
  },
  'cluster.routing.allocation.cluster_concurrent_rebalance': {
    label: 'concurrent rebalances',
    help: 'cluster.routing.allocation.cluster_concurrent_rebalance: rebalancing moves the whole cluster runs at once (moves forced by allocation rules are not counted).',
    normal: '2',
  },
  'cluster.routing.rebalance.enable': {
    label: 'rebalance',
    help: 'cluster.routing.rebalance.enable: which shards may be rebalanced (all, primaries, replicas, none).',
    normal: 'all',
  },
  'cluster.routing.allocation.enable': {
    label: 'allocation',
    help: 'cluster.routing.allocation.enable: which shards may be allocated (all, primaries, new_primaries, none).',
    normal: 'all',
  },
  'indices.recovery.max_bytes_per_sec': {
    label: 'recovery speed per node',
    help: 'indices.recovery.max_bytes_per_sec: bytes per second a node may spend on recoveries, incoming and outgoing.',
  },
  'indices.recovery.max_concurrent_operations': {
    label: 'recovery operations',
    help: 'indices.recovery.max_concurrent_operations: concurrent file chunk and translog operations per recovery.',
    normal: '1',
  },
};

export interface SettingItem {
  key: string;
  label: string;
  help: string;
  value: string;
  source: string;
  /** The value differs from the default or was set explicitly. */
  changed: boolean;
  /** A value that stops or slows moves, worth a warning. */
  blocking: boolean;
}

export function settingItems(settings: readonly RelocationSetting[]): SettingItem[] {
  return settings.map((s) => {
    const info = SETTING_INFO[s.key];
    const value = s.value ?? EM_DASH;
    const changed = s.source === 'persistent' || s.source === 'transient';
    const blocking =
      (s.key === 'cluster.routing.rebalance.enable' || s.key === 'cluster.routing.allocation.enable') &&
      s.value !== null &&
      s.value !== 'all';
    return {
      key: s.key,
      label: info?.label ?? s.key,
      help: info?.help ?? s.key,
      value,
      source: s.source,
      changed,
      blocking,
    };
  });
}

/** A one-line reason why nothing moves, from the settings (empty when they do not explain it). */
export function whyNothingMoves(items: readonly SettingItem[]): string {
  const blocking = items.filter((i) => i.blocking);
  if (blocking.length === 0) return '';
  return blocking.map((i) => `${i.label} is "${i.value}"`).join(' and ') + ', which can stop shards from moving.';
}

// ---- explain ----

/** The decisions that are not a plain yes, which is what explains a "no". */
export function blockingDeciders<T extends { decision: string }>(deciders: readonly T[]): T[] {
  return deciders.filter((d) => d.decision.toUpperCase() !== 'YES');
}

export function explainTitle(e: ExplainResponse): string {
  const copy = e.primary ? 'primary' : 'replica';
  return `${e.index} [${e.shard}] ${copy}${e.current_state ? ` (${e.current_state})` : ''}`;
}

export const FACT_LABELS: Record<string, string> = {
  can_allocate: 'May it be allocated?',
  can_remain_on_current_node: 'May it stay on its node?',
  can_rebalance_cluster: 'Is the cluster allowed to rebalance?',
  can_rebalance_to_other_node: 'Would a move to another node help?',
  can_move_to_other_node: 'May it move to another node?',
};

/** CSS class of a decision chip: yes is fine, throttled and awaiting are waiting, the rest is a no. */
export function decisionClass(decision: string | null | undefined): 'yes' | 'wait' | 'no' | 'none' {
  const d = (decision ?? '').toLowerCase();
  if (d === '') return 'none';
  if (d === 'yes' || d === 'not_applicable') return 'yes';
  if (d === 'throttled' || d === 'awaiting_info' || d === 'allocation_delayed' || d === 'worse_balance') return 'wait';
  return 'no';
}

export function emptyActiveText(q: string): string {
  return q.trim() ? 'No active move matches the filter.' : 'Nothing is relocating.';
}

// ---- planned moves ----

export interface StatItem {
  label: string;
  value: string;
  tone: '' | 'warn' | 'crit';
  help: string;
  /** A muted remark after the label (for example how many sizes are unknown). */
  note?: string;
}

/** The size estimate of the planned moves, as the server reports it (over ALL moves). */
export interface PlannedSize {
  bytesTotal: number;
  /** Moves whose copy was not found in the snapshot (they add 0 to the total). */
  unknown: number;
  /** The list is a sample (the master plans more moves than the 5,000 kept); the total is not. */
  truncated: boolean;
}

/** The hint of the size figure: it is an estimate, and where it comes from. */
export function estimateHelp(totalMoves: number, truncated: boolean): string {
  const sample = truncated
    ? ` The list below is a sample of the first 5,000 moves, but this figure covers all ${formatInt(totalMoves)} planned moves.`
    : '';
  return (
    'An ESTIMATE of the data the planned moves would copy: the sum of the store sizes of the shard copies that move, taken from the last cluster snapshot (a primary and a replica count separately). ' +
    'A replica may find part of its data already on the target node, so the real transfer can be smaller, and sizes change while data is written.' +
    sample
  );
}

/**
 * What the list is, and what it leaves out. Elasticsearch computes the desired balance with its own
 * rules and keeps no moves it would not carry out, so there is nothing to filter out of the list:
 * these are the moves that are missing from it, and why (the omitted cases were captured live on
 * ES 8.19 and 9.3; that forced moves are exempt from the rebalancing switches follows the reconciler source).
 */
export const PLANNED_MOVES_HELP =
  'Shard copies whose current node differs from the node of the desired allocation: the moves Elasticsearch will carry out, ' +
  'each when the recovery limits give it a turn (the Active tab shows the ones running). ' +
  'The list leaves out moves Elasticsearch does not plan: a small imbalance whose gain is below cluster.routing.allocation.balance.threshold (default 1.0), ' +
  'rebalancing while cluster.routing.rebalance.enable is none or cluster_concurrent_rebalance is 0, ' +
  'and rebalancing of a shard whose index has an unassigned copy. Moves a shard is forced to make (it may not stay on its node) do not depend on these rebalancing rules.';

/** The numbers above the planned list, from the desired-balance stats (every field may be missing). */
export function plannedStatsLine(stats: PlannedStats | null, totalMoves: number, size?: PlannedSize): StatItem[] {
  const items: StatItem[] = [
    {
      label: 'planned moves',
      value: formatInt(totalMoves),
      tone: '',
      help: PLANNED_MOVES_HELP,
    },
  ];
  if (size && totalMoves > 0) {
    items.push({
      label: 'to move',
      value: `about ${formatBytes(size.bytesTotal)}`,
      tone: '',
      help: estimateHelp(totalMoves, size.truncated),
      ...(size.unknown > 0
        ? { note: `${formatInt(size.unknown)} of ${formatInt(totalMoves)} sizes unknown` }
        : {}),
    });
  }
  if (!stats) return items;
  if (stats.undesired_allocations !== null) {
    const of = stats.total_allocations !== null ? ` of ${formatInt(stats.total_allocations)}` : '';
    items.push({
      label: `undesired allocations${of}`,
      value: formatInt(stats.undesired_allocations),
      tone: stats.undesired_allocations > 0 ? 'warn' : '',
      help: 'Shard copies that are not on the node the desired balance chose for them.',
    });
  }
  if (stats.unassigned_shards !== null) {
    items.push({
      label: 'unassigned',
      value: formatInt(stats.unassigned_shards),
      tone: stats.unassigned_shards > 0 ? 'crit' : '',
      help: 'Shard copies the desired balance could not place.',
    });
  }
  if (stats.converged !== null) {
    items.push({
      label: 'balance computation',
      value: stats.converged ? 'converged' : 'computing',
      tone: '',
      help: stats.converged
        ? 'The master finished computing the desired balance for the current cluster state.'
        : 'The master is still computing the desired balance; the list can change.',
    });
  }
  return items;
}

/** A move's estimated size for the table: a question mark when the copy was not found in the snapshot. */
export function moveSizeText(bytes: number | null | undefined): string {
  return bytes === null || bytes === undefined ? '?' : formatBytes(bytes);
}

export const MOVE_SIZE_UNKNOWN_HELP =
  'The size of this copy is unknown: it was not found on the source node in the last cluster snapshot, so it adds nothing to the estimate.';

/** Target nodes shown before "Show all". */
export const TARGET_COLLAPSED = 8;

export interface TargetBar {
  name: string;
  moves: number;
  bytes: number;
  /** Bar width in percent of the biggest target (by bytes; by moves when no size is known). At least 3 when not empty. */
  pct: number;
}

/** Bars of the per-target-node summary, all on one scale so the nodes compare. */
export function targetBars(nodes: readonly PlannedTargetNode[]): TargetBar[] {
  const byBytes = nodes.some((n) => n.bytes > 0);
  const value = (n: PlannedTargetNode) => (byBytes ? n.bytes : n.moves);
  const max = Math.max(1, ...nodes.map(value));
  return nodes.map((n) => {
    const v = value(n);
    return { ...n, pct: v === 0 ? 0 : Math.max(3, Math.round((v / max) * 100)) };
  });
}

/** The heading of the per-target-node summary. */
export function targetSummaryTitle(shown: number, more: number): string {
  const total = shown + more;
  return `Incoming data per target node (${formatInt(total)} ${total === 1 ? 'node' : 'nodes'})`;
}
