/**
 * What the snapshot `limits` mean for the screens (ARCHITECTURE 5.24): which sources the account
 * may not read, what was worked out instead, and the sentences that say so. Pure and DOM free.
 */
import type { Limits } from '../api-types/Limits';
import type { Unavailable } from '../api-types/Unavailable';

export type SourceId = 'indices' | 'shards' | 'nodes' | 'health';

export interface SourceInfo {
  /** Short name of the data. */
  label: string;
  /** What is missing for the user while it is refused. */
  effect: string;
  /** What would grant it with Elasticsearch security. */
  need: string;
  /** The ReadonlyREST action (pattern or list) that an ACL block has to allow. */
  ror: string;
}

export const TEXT = {
  sourceLine: '{label} ({path}, {status})',
  scope: 'These figures count only the indices your account can see.',
  scopeShort: 'Counts for the indices you can see',
  healthDerived: 'Health is the worst health of the indices you can see; Elasticsearch did not report the cluster health to your account.',
  nodesDerived: 'Node names come from the shard list. Capacity details (address, roles, heap, RAM, CPU, disk) are not available to your account.',
  nodesNone: 'Nodes are not available to your account.',
  indicesNone: 'The index list is not available to your account.',
  shardsNone: 'The shard list is not available to your account.',
  notAvailable: 'n/a',
  noSignOut: 'aperio does not sign you out because of missing permissions. Elasticsearch decides every request; the rest of the application keeps working.',
} as const;

export const SOURCES: Readonly<Record<SourceId, SourceInfo>> = {
  indices: {
    label: 'Index list',
    effect: 'The Indices list, the shard matrix and the density map need it.',
    need: 'the cluster privilege "monitor" and the index privilege "monitor" on the indices to list',
    ror: 'cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats',
  },
  shards: {
    label: 'Shard list',
    effect: 'Shard counts, the shard matrix and the density map need it.',
    need: 'the cluster privilege "monitor" and the index privilege "monitor" on the indices to list',
    ror: 'cluster:monitor/state and indices:monitor/stats',
  },
  nodes: {
    label: 'Node list',
    effect: 'Node capacity figures (heap, RAM, CPU, disk) are missing; node names are taken from the shard list.',
    need: 'the cluster privilege "monitor"',
    ror: 'cluster:monitor/*',
  },
  health: {
    label: 'Cluster health',
    effect: 'The health and the node totals are worked out from the indices you can see.',
    need: 'the cluster privilege "monitor"',
    ror: 'cluster:monitor/health',
  },
};

export function isSourceId(v: string): v is SourceId {
  return v === 'indices' || v === 'shards' || v === 'nodes' || v === 'health';
}

export function fill(template: string, vars: Readonly<Record<string, string>>): string {
  return template.replace(/\{(\w+)\}/g, (_, k: string) => vars[k] ?? '');
}

/** True when anything is restricted. */
export function isLimited(limits: Limits | null | undefined): boolean {
  return !!limits && ((limits.unavailable?.length ?? 0) > 0 || (limits.derived?.length ?? 0) > 0 || !!limits.scope);
}

/** The refused sources, as a set. */
export function refusedSources(limits: Limits | null | undefined): ReadonlySet<SourceId> {
  const out = new Set<SourceId>();
  for (const u of limits?.unavailable ?? []) if (isSourceId(u.source)) out.add(u.source);
  return out;
}

export function isDerived(limits: Limits | null | undefined, what: 'nodes' | 'health'): boolean {
  return !!limits?.derived?.includes(what);
}

/** `Index list (/_cat/indices, 403)`. */
export function sourceLine(u: Unavailable): string {
  const info = isSourceId(u.source) ? SOURCES[u.source] : undefined;
  return fill(TEXT.sourceLine, { label: info?.label ?? u.source, path: u.path, status: String(u.status) });
}

/** What the Nodes screen says: the view of the node list the account has. */
export type NodesView =
  /** The full node list. */
  | { kind: 'full' }
  /** Names from the shard list, no capacity figures. */
  | { kind: 'names' }
  /** Nothing: the node list and the shard list were both refused. */
  | { kind: 'none'; refusal: Unavailable | undefined };

export function nodesView(limits: Limits | null | undefined): NodesView {
  if (isDerived(limits, 'nodes')) return { kind: 'names' };
  const refused = refusedSources(limits);
  if (refused.has('nodes')) return { kind: 'none', refusal: limits?.unavailable?.find((u) => u.source === 'nodes') };
  return { kind: 'full' };
}

/**
 * Which figures of the summary strip are not available (shown as "n/a" instead of a misleading
 * zero): a refused source takes its own figures with it.
 */
export interface StripGaps {
  indices: boolean;
  shards: boolean;
  nodes: boolean;
}

export function stripGaps(limits: Limits | null | undefined): StripGaps {
  const refused = refusedSources(limits);
  return {
    indices: refused.has('indices'),
    shards: refused.has('shards'),
    nodes: refused.has('nodes') && !isDerived(limits, 'nodes'),
  };
}

/** The refusal of one source, if any. */
export function refusalOf(limits: Limits | null | undefined, source: SourceId): Unavailable | undefined {
  return limits?.unavailable?.find((u) => u.source === source);
}
