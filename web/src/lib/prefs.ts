import type { AccountCheck } from '../api-types/AccountCheck';
import { storage } from './storage';

export const REFRESH_OPTIONS: ReadonlyArray<{ ms: number; label: string }> = [
  { ms: 0, label: 'Off' },
  { ms: 5_000, label: '5 s' },
  { ms: 10_000, label: '10 s' },
  { ms: 30_000, label: '30 s' },
  { ms: 60_000, label: '1 min' },
  { ms: 300_000, label: '5 min' },
];

export const DEFAULT_REFRESH_MS = 10_000;

const KEY_REFRESH = 'ap.refreshMs';
const KEY_LAST_CLUSTER = 'ap.lastCluster';
const KEY_MANUAL = 'ap.manualConnect';

export function loadRefreshMs(): number {
  const v = storage.getJson<unknown>(KEY_REFRESH, DEFAULT_REFRESH_MS);
  return typeof v === 'number' && REFRESH_OPTIONS.some((o) => o.ms === v) ? v : DEFAULT_REFRESH_MS;
}

export function saveRefreshMs(ms: number): void {
  storage.setJson(KEY_REFRESH, ms);
}

/** Last connected cluster id (a predefined id or `m.<token>`; tokens hold no credentials). */
export function loadLastCluster(): string | null {
  const v = storage.get(KEY_LAST_CLUSTER);
  return v && v.length > 0 ? v : null;
}

export function saveLastCluster(id: string): void {
  storage.set(KEY_LAST_CLUSTER, id);
}

export function clearLastCluster(): void {
  storage.remove(KEY_LAST_CLUSTER);
}

export interface ManualForm {
  url: string;
  insecure: boolean;
  ca_bundle: string;
  /** The "Account check" choice of the Connect form: one global choice, remembered with the form. */
  account_check: AccountCheck;
}

export function loadManualForm(): ManualForm {
  const v = storage.getJson<Partial<ManualForm> | null>(KEY_MANUAL, null);
  return {
    url: typeof v?.url === 'string' ? v.url : '',
    insecure: v?.insecure === true,
    ca_bundle: typeof v?.ca_bundle === 'string' ? v.ca_bundle : '',
    account_check: v?.account_check === 'root' ? 'root' : 'authenticate',
  };
}

export function saveManualForm(form: ManualForm): void {
  storage.setJson(KEY_MANUAL, form);
}

// --- stage 5: Events tab ---
const KEY_EVENT_GROUPS = 'ap.eventGroups';

/** Enabled event groups of the Events tab (`index`, `node`, `cluster`, `shard`); unknown values are dropped. */
export function loadEventGroups(all: readonly string[]): string[] {
  const v = storage.getJson<unknown>(KEY_EVENT_GROUPS, null);
  if (!Array.isArray(v)) return [...all];
  return v.filter((g): g is string => typeof g === 'string' && all.includes(g));
}

export function saveEventGroups(groups: readonly string[]): void {
  storage.setJson(KEY_EVENT_GROUPS, groups);
}

// --- Overview tab: which of its two views is shown ---
const KEY_OVERVIEW_VIEW = 'ap.overviewView';

/** `shards` is the Cerebro-style paged matrix, `density` the zoomable heat map for thousands of indices. */
export type OverviewMode = 'shards' | 'density';

export function loadOverviewMode(): OverviewMode {
  const v = storage.getJson<unknown>(KEY_OVERVIEW_VIEW, 'shards');
  return v === 'density' ? 'density' : 'shards';
}

export function saveOverviewMode(mode: OverviewMode): void {
  storage.setJson(KEY_OVERVIEW_VIEW, mode);
}

// --- Nodes tab: percent or absolute figures ---
const KEY_NODE_UNITS = 'ap.nodeUnits';

/** `percent` shows the use as a percentage (default); `absolute` shows used / capacity. */
export type NodeUnits = 'percent' | 'absolute';

export function loadNodeUnits(): NodeUnits {
  const v = storage.getJson<unknown>(KEY_NODE_UNITS, 'percent');
  return v === 'absolute' ? 'absolute' : 'percent';
}

export function saveNodeUnits(units: NodeUnits): void {
  storage.setJson(KEY_NODE_UNITS, units);
}

// --- Indices table: the indexing and search rate columns (they cost one extra counter read per refresh) ---
const KEY_INDEX_RATES = 'ap.indexRates';

export function loadIndexRates(): boolean {
  return storage.getJson<unknown>(KEY_INDEX_RATES, false) === true;
}

export function saveIndexRates(on: boolean): void {
  storage.setJson(KEY_INDEX_RATES, on);
}

// --- Nodes: the network traffic columns (one extra `_nodes/stats` read per refresh) ---
const KEY_NODE_NET = 'ap.nodeNet';

/** Which network traffic the Nodes table and the Relocating node cards show: `off`, `transport` (node-to-node), or `http` (client payload). */
export type NodeNetMode = 'off' | 'transport' | 'http';

export function loadNodeNet(): NodeNetMode {
  const v = storage.getJson<unknown>(KEY_NODE_NET, 'transport');
  return v === 'off' || v === 'http' ? v : 'transport';
}

export function saveNodeNet(mode: NodeNetMode): void {
  storage.setJson(KEY_NODE_NET, mode);
}

// --- ILM policies: retention as one bar column or as one column per tier ---
const KEY_RETENTION_VIEW = 'ap.ilmRetention';

/** `bar` is one Retention column (a proportional bar and the durations), `tiers` is Hot, Warm, Cold, Frozen, and Delete after. */
export type RetentionView = 'bar' | 'tiers';

export function loadRetentionView(): RetentionView {
  const v = storage.getJson<unknown>(KEY_RETENTION_VIEW, 'bar');
  return v === 'tiers' ? 'tiers' : 'bar';
}

export function saveRetentionView(view: RetentionView): void {
  storage.setJson(KEY_RETENTION_VIEW, view);
}

// --- ILM policies: the retention columns or the usage columns (indices and their size) ---
const KEY_POLICY_VIEW = 'ap.ilmPolicyView';

/** `retention` is the phases and the retention columns, `usage` the counts of what uses a policy and the size of its indices. */
export type PolicyView = 'retention' | 'usage';

export function loadPolicyView(): PolicyView {
  const v = storage.getJson<unknown>(KEY_POLICY_VIEW, 'retention');
  return v === 'usage' ? 'usage' : 'retention';
}

export function savePolicyView(view: PolicyView): void {
  storage.setJson(KEY_POLICY_VIEW, view);
}

// --- Browser notifications when a long action ends (opt-in, off by default) ---
const KEY_NOTIFY = 'ap.notifyEnded';

export function loadNotifyEnabled(): boolean {
  return storage.getJson<unknown>(KEY_NOTIFY, false) === true;
}

export function saveNotifyEnabled(on: boolean): void {
  storage.setJson(KEY_NOTIFY, on);
}
