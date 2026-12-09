import type { IndexRow } from '../api-types/IndexRow';
import type { NodeRow } from '../api-types/NodeRow';
import type { Window } from '../api-types/Window';
import { api } from './api';
import { zoneParams } from './nodeZones';

export interface IndexQuery {
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
  health: string[];
  status: string[];
  /**
   * Shard state: keep the indices that have a shard in it. The matching indices keep all their
   * shards. Empty = no shard-state filter. The four chips choose one state (0 or 1 entries); the
   * "affected only" toggle (`AFFECTED_STATES`) sets the three problem states at once (any of them
   * matches, as the server accepts a comma-separated list).
   */
  shardState: string[];
  /** Show the indexing and search rate columns (the server then reads the shared counters). */
  rates?: boolean;
  /** Keep only the indices that are indexing documents now (rate above zero); needs `rates`. */
  writing?: boolean;
}

/** The shard-state chips, in display order; the names are what `shard_state=` accepts. */
export const SHARD_STATES = ['unassigned', 'relocating', 'initializing', 'started'] as const;

/** The states of a shard that is not (yet) where it should be: what "affected indices" means. */
export const AFFECTED_STATES = ['unassigned', 'relocating', 'initializing'] as const;

/** The health chips, in display order. */
export const HEALTHS = ['green', 'yellow', 'red'] as const;

/** The status chips, in display order. */
export const STATUSES = ['open', 'close'] as const;

/**
 * The selection after a click on a chip of an exclusive group: the value alone, or nothing when it
 * was the active one. A value outside `allowed` leaves the selection as it is. The selection stays
 * a list (length 0 or 1) so the API and URL code is the same as for multi-value filters.
 */
export function toggleSingle(selected: readonly string[], value: string, allowed: readonly string[]): string[] {
  if (!allowed.includes(value)) return [...selected];
  return selected.length === 1 && selected[0] === value ? [] : [value];
}

/** The selection after a click on a shard-state chip (one state at most). */
export function toggleShardState(selected: readonly string[], state: string): string[] {
  return toggleSingle(selected, state, SHARD_STATES);
}

/** True while the filter is exactly the three affected states (the "affected only" toggle is on). */
export function affectedOnly(v: Pick<IndexQuery, 'shardState'>): boolean {
  return v.shardState.length === AFFECTED_STATES.length && AFFECTED_STATES.every((s) => v.shardState.includes(s));
}

/** Click on the "affected only" toggle: on sets the three states, off clears the shard-state filter. */
export function toggleAffected(v: Pick<IndexQuery, 'status' | 'shardState'>): void {
  if (closedSelected(v)) return;
  v.shardState = affectedOnly(v) ? [] : [...AFFECTED_STATES];
}

/** True when the chip of `state` is the active single choice (never while the affected toggle holds three states). */
export function shardChipPressed(v: Pick<IndexQuery, 'shardState'>, state: string): boolean {
  return v.shardState.length === 1 && v.shardState[0] === state;
}

/** The selection after a click on a health chip (one value at most). */
export function toggleHealth(selected: readonly string[], health: string): string[] {
  return toggleSingle(selected, health, HEALTHS);
}

/** True while status `close` is selected: closed indices have no health and no shards. */
export function closedSelected(v: Pick<IndexQuery, 'status'>): boolean {
  return v.status.includes('close');
}

/** Click on a status chip. Selecting `close` clears the health and shard-state groups. */
export function toggleStatus(v: Pick<IndexQuery, 'status' | 'health' | 'shardState'>, status: string): void {
  v.status = toggleSingle(v.status, status, STATUSES);
  if (closedSelected(v)) {
    v.health = [];
    v.shardState = [];
  }
}

/** Click on a health chip; ignored while the group is disabled by `close`. */
export function clickHealth(v: Pick<IndexQuery, 'status' | 'health'>, health: string): void {
  if (!closedSelected(v)) v.health = toggleHealth(v.health, health);
}

/** Click on a shard-state chip; ignored while the group is disabled by `close`. */
export function clickShardState(v: Pick<IndexQuery, 'status' | 'shardState'>, state: string): void {
  if (!closedSelected(v)) v.shardState = toggleShardState(v.shardState, state);
}

/** True when anything narrows the index list. */
export function hasIndexFilter(v: Pick<IndexQuery, 'q' | 'health' | 'status' | 'shardState' | 'writing'>): boolean {
  return v.q.trim() !== '' || v.health.length > 0 || v.status.length > 0 || v.shardState.length > 0 || v.writing === true;
}

/** Clears the name filter, the chips, the shard states, and "writing now" (sorting stays). */
export function resetIndexFilter(v: IndexQuery): void {
  v.q = '';
  v.health = [];
  v.status = [];
  v.shardState = [];
  if (v.writing) v.writing = false;
}

/** Sort keys that exist only while the rate columns are on. */
export const INDEX_RATE_SORTS: readonly string[] = ['indexing', 'search'];

/**
 * The query parameters for the rates of `GET indices`: `rates` whenever the columns are on (or the
 * "writing now" filter, which needs them), `writing` only with them. Nothing is sent when off, so
 * the server reads no counter.
 */
export function indexRateParams(v: Pick<IndexQuery, 'rates' | 'writing'>): { rates?: true; writing?: true } {
  const rates = v.rates === true || v.writing === true;
  return { rates: rates || undefined, writing: v.writing === true ? true : undefined };
}

/**
 * Shows the indices that have a shard in one of `states` on every tab that uses the shared index
 * filter (Overview shards, density map, Indices): the other index filters are cleared so nothing
 * hides a match. The caller navigates to the tab. Used by links such as the summary counters.
 */
export function presetShardStateFilter(
  ctx: { indexView: IndexQuery; indexSelection?: { clear(): void } },
  states: readonly string[],
): void {
  Object.assign(ctx.indexView, {
    q: '',
    health: [],
    status: [],
    shardState: SHARD_STATES.filter((s) => states.includes(s)).slice(0, 1),
  });
  ctx.indexSelection?.clear();
}

/** Filter of `GET overview`: the index filter plus the node rows filter (shared with the Nodes tab). */
export interface OverviewFilter extends IndexQuery {
  /** Node name, substring or glob (`NodeQuery.q`). */
  node?: string;
  role?: string[];
  roleMode?: RoleMode;
  /** Values of the `zone` node attribute (any of them), as `NodeQuery.zone`. */
  zone?: string[];
}

export type RoleMode = 'or' | 'and';

export interface NodeQuery {
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
  /** Role names (a subset of `NODE_ROLES`); empty = no role filter. */
  role: string[];
  /** `or`: a node with any selected role; `and`: with all of them. */
  roleMode: RoleMode;
  /** Selected values of the `zone` node attribute (any of them); empty or absent = no zone filter. */
  zone?: string[];
  /**
   * The traffic the network sorts (`net_rx`, `net_tx`, `net_rx_total`, `net_tx_total`) order by:
   * `transport` (node-to-node) or `http` (client payload). Absent while the network columns are off.
   */
  net?: 'transport' | 'http';
  /**
   * The sampled column groups the screen shows (`rates`, `net`, `fill`), joined by commas. The free-text
   * filter searches them too when named here. Only set while the filter text is not empty.
   */
  with?: string;
}

/** The role buttons of the Nodes tab, in display order; the names are what `GET nodes?role=` accepts. */
export const NODE_ROLES = [
  'hot',
  'warm',
  'cold',
  'frozen',
  'content',
  'data',
  'ingest',
  'master',
  'ml',
  'transform',
  'remote',
  'coordinating',
] as const;

/** The selection after a click on a role button, kept in display order. */
export function toggleRole(selected: readonly string[], role: string): string[] {
  const next = selected.includes(role) ? selected.filter((r) => r !== role) : [...selected, role];
  return NODE_ROLES.filter((r) => next.includes(r));
}

/** True when anything narrows the node list. */
export function hasNodeFilter(v: Pick<NodeQuery, 'q' | 'role' | 'zone'>): boolean {
  return v.q.trim() !== '' || v.role.length > 0 || (v.zone?.length ?? 0) > 0;
}

/** Clears the name filter, the roles, and the AND/OR switch (sorting stays). */
export function resetNodeFilter(v: NodeQuery): void {
  v.q = '';
  v.role = [];
  v.roleMode = 'or';
  v.zone = [];
}

export function fetchIndexWindow(apiBase: string) {
  return (query: IndexQuery, offset: number, limit: number, signal: AbortSignal): Promise<Window<IndexRow>> =>
    api.get<Window<IndexRow>>(
      `${apiBase}/indices`,
      {
        offset,
        limit,
        sort: query.sort,
        dir: query.dir,
        q: query.q.trim() || undefined,
        health: query.health.join(',') || undefined,
        status: query.status.join(',') || undefined,
        shard_state: query.shardState.join(',') || undefined,
        ...indexRateParams(query),
      },
      signal,
    );
}

export function fetchNodeWindow(apiBase: string) {
  return (query: NodeQuery, offset: number, limit: number, signal: AbortSignal): Promise<Window<NodeRow>> =>
    api.get<Window<NodeRow>>(
      `${apiBase}/nodes`,
      {
        offset,
        limit,
        sort: query.sort,
        dir: query.dir,
        q: query.q.trim() || undefined,
        role: query.role.join(',') || undefined,
        // The mode only matters with at least two roles; `or` is the server default.
        role_mode: query.role.length > 1 && query.roleMode === 'and' ? 'and' : undefined,
        ...zoneParams(query.zone),
        net: query.net,
        with: query.q.trim() ? query.with || undefined : undefined,
      },
      signal,
    );
}

/** Plain copies of the (reactive) view state. Reads every field, so effects that call these track them. */
export function copyIndexQuery(v: IndexQuery): IndexQuery {
  return {
    sort: v.sort,
    dir: v.dir,
    q: v.q,
    health: [...v.health],
    status: [...v.status],
    shardState: [...v.shardState],
    rates: v.rates === true,
    writing: v.writing === true,
  };
}

/**
 * The overview filter: the index view plus the node view's name filter. The role filter is the
 * node view's own, or `roles` (the shard matrix keeps its own selection, separate from the Nodes tab).
 */
export function copyOverviewFilter(
  v: IndexQuery,
  nodes: Pick<NodeQuery, 'q' | 'role' | 'roleMode'>,
  roles: Pick<NodeQuery, 'role' | 'roleMode'> = nodes,
  zone: readonly string[] = [],
): OverviewFilter {
  return { ...copyIndexQuery(v), node: nodes.q, role: [...roles.role], roleMode: roles.roleMode, zone: [...zone] };
}

export function copyNodeQuery(v: NodeQuery): NodeQuery {
  const out: NodeQuery = { sort: v.sort, dir: v.dir, q: v.q, role: [...v.role], roleMode: v.roleMode, zone: [...(v.zone ?? [])] };
  if (v.net) out.net = v.net;
  if (v.with) out.with = v.with;
  return out;
}
