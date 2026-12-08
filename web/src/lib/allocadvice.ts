/**
 * Wording of the Allocation screen (ARCHITECTURE 5.40): what each reason code of the advice
 * catalog (`crates/ap-es/src/allocadvice.rs`) says in plain words, the fix, and how sure the
 * diagnosis is. The server decides WHAT was found (a code, the setting, the numbers); this file
 * only words it, like the force merge reasons. `allocadvice.test.ts` and the Rust test
 * `every_code_has_wording` keep the two lists in step. Pure and DOM free.
 */
import type { Advice } from '../api-types/Advice';
import type { AdviceVerdict } from '../api-types/AdviceVerdict';
import type { AllocationQuery } from '../api-types/AllocationQuery';
import type { AllocationRow } from '../api-types/AllocationRow';
import type { Finding } from '../api-types/Finding';
import type { Uncertainty } from '../api-types/Uncertainty';
import { EM_DASH } from './format';
import { clusterHash } from './route';

type Text = string | ((f: Finding) => string);

interface Entry {
  /** The reason in a few words, for the table. */
  short: Text;
  /** What it means, for the expanded row. */
  detail: Text;
  /** What to do about it. */
  fix: Text;
}

/** The value of a named detail of the finding, or the dash. */
function p(f: Finding, name: string): string {
  return f.params.find((x) => x.name === name)?.value ?? EM_DASH;
}

const settingKind = (f: Finding): string => (f.setting_scope === 'cluster' ? 'cluster setting' : 'index setting');
const key = (f: Finding): string => f.setting ?? 'the setting';
const remain = (f: Finding): boolean => f.part === 'remain';

const ENTRIES: Record<string, Entry> = {
  filter_require: {
    short: 'A node filter (require) rules out the nodes',
    detail: (f) =>
      `The ${settingKind(f)} ${key(f)} lets only nodes that match ${p(f, 'filters')} hold this copy, and ${remain(f) ? 'this node does not match it' : 'no node that is otherwise allowed matches it'}.`,
    fix: (f) => `Change ${key(f)} so that a suitable node matches it, or remove it. Check the node names and attributes in the filter for typos.`,
  },
  filter_include: {
    short: 'A node filter (include) rules out the nodes',
    detail: (f) => `The ${settingKind(f)} ${key(f)} lets only nodes that match one of ${p(f, 'filters')} hold this copy.`,
    fix: (f) => `Add a suitable node to ${key(f)}, or remove the filter.`,
  },
  filter_exclude: {
    short: (f) => (remain(f) ? 'The node is excluded by a filter' : 'A node filter (exclude) bans the nodes'),
    detail: (f) =>
      remain(f)
        ? `The ${settingKind(f)} ${key(f)} bans ${p(f, 'filters')}, so Elasticsearch wants this copy to leave its node.`
        : `The ${settingKind(f)} ${key(f)} bans ${p(f, 'filters')}, so those nodes may not hold this copy.`,
    fix: (f) =>
      remain(f)
        ? `This is usually on purpose (draining a node): the copy moves when recovery slots are free. If it is not, remove the node from ${key(f)}.`
        : `Remove the nodes from ${key(f)} if they should hold shards again.`,
  },
  data_tier_missing: {
    short: 'No node on the tier the index wants',
    detail: (f) => `The index prefers the tier ${p(f, 'preferred')}; a node needs the role ${p(f, 'required')} to hold it.`,
    fix: 'Add nodes with that tier role, or change the tier preference of the index. If ILM manages the index, its migrate action sets the preference.',
  },
  data_tier_none: {
    short: 'No node of the preferred tiers exists',
    detail: (f) => `The index prefers the tiers ${p(f, 'preferred')}, and the cluster has no node with any of those roles.`,
    fix: 'Add nodes with one of those tier roles, or change the tier preference of the index.',
  },
  same_shard: {
    short: 'A node cannot hold two copies of a shard',
    detail: 'Every node that is otherwise allowed already holds a copy of this shard. A replica never shares a node with its primary or another replica.',
    fix: 'Add a data node that may hold the shard, or lower index.number_of_replicas.',
  },
  shards_limit_index: {
    short: 'Too many shards of this index on the node',
    detail: (f) => `The index allows at most ${f.setting_value ?? EM_DASH} of its shards per node (${key(f)}) and ${p(f, 'count')} are on the node already.`,
    fix: (f) => `Raise ${key(f)} on the index, or add nodes.`,
  },
  shards_limit_cluster: {
    short: 'Too many shards on the node',
    detail: (f) => `The cluster allows at most ${f.setting_value ?? EM_DASH} shards per node (${key(f)}) and ${p(f, 'count')} are on the node already.`,
    fix: (f) => `Raise ${key(f)}, or add nodes.`,
  },
  enable_allocation: {
    short: 'Shard allocation is switched off',
    detail: (f) => `The ${settingKind(f)} ${key(f)} is "${f.setting_value ?? EM_DASH}", so Elasticsearch does not allocate this kind of shard.`,
    fix: (f) => `Set ${key(f)} back to "all" (the default) when the maintenance is over. The allocation menu in the top bar does it for the cluster setting.`,
  },
  enable_rebalance: {
    short: 'Rebalancing is switched off',
    detail: (f) => `The ${settingKind(f)} ${key(f)} is "${f.setting_value ?? EM_DASH}", so Elasticsearch does not move shards to even out the cluster.`,
    fix: (f) => `Set ${key(f)} back to "all" (the default) if the cluster should rebalance again.`,
  },
  disk_low: {
    short: 'Node disk is above the low watermark',
    detail: (f) =>
      `Elasticsearch does not allocate new replicas to a node with less than ${p(f, 'required')} free; the node has ${p(f, 'free')} free (${p(f, 'used')} used). A new primary is still allowed past the low watermark.`,
    fix: (f) => `Free disk space or add nodes. The watermark is ${key(f)} = ${f.setting_value ?? EM_DASH}; raising it only hides the shortage.`,
  },
  disk_high: {
    short: (f) => (remain(f) ? 'Node disk is above the high watermark' : 'Node disk is above the high watermark'),
    detail: (f) =>
      remain(f)
        ? `The node has ${p(f, 'free')} free (${p(f, 'used')} used), less than the required ${p(f, 'required')}, so Elasticsearch wants to move shards off it.`
        : `The node has ${p(f, 'free')} free (${p(f, 'used')} used), less than the required ${p(f, 'required')}.`,
    fix: (f) => `Free disk space or add nodes. The watermark is ${key(f)} = ${f.setting_value ?? EM_DASH}.`,
  },
  disk_flood: {
    short: 'Node disk is above the flood stage',
    detail: (f) => `The node has ${p(f, 'free')} free (${p(f, 'used')} used), below the flood stage watermark, which makes its indices read-only.`,
    fix: 'Free disk space or add nodes; the read-only block of the indices must be removed afterwards.',
  },
  awareness_attribute_missing: {
    short: 'Nodes lack the awareness attribute',
    detail: (f) => `Allocation awareness uses the attribute "${p(f, 'attribute')}" (${key(f)}), and the node has no value for it, so it cannot hold this copy.`,
    fix: (f) => `Give the nodes the attribute (node.attr.${p(f, 'attribute')} in elasticsearch.yml, which needs a restart), or take it out of ${key(f)}.`,
  },
  awareness_too_many_copies: {
    short: 'Too many copies in one awareness zone',
    detail: (f) => `Awareness would put too many copies of the shard on the nodes that share one value of "${p(f, 'attribute')}".`,
    fix: 'Add nodes in the other zones, or reduce the number of replicas.',
  },
  throttle_incoming: {
    short: 'Waiting for a free recovery slot (incoming)',
    detail: (f) => `The node already receives ${f.setting_value ?? EM_DASH} recoveries, the limit set by ${key(f)}. This is temporary.`,
    fix: (f) => `Usually nothing: it goes on when running recoveries finish. Raise ${key(f)} only if the nodes can take the load.`,
  },
  throttle_outgoing: {
    short: 'Waiting for a free recovery slot (outgoing)',
    detail: (f) => `The node that holds the source copy already sends ${f.setting_value ?? EM_DASH} recoveries, the limit set by ${key(f)}. This is temporary.`,
    fix: (f) => `Usually nothing: it goes on when running recoveries finish. Raise ${key(f)} only if the nodes can take the load.`,
  },
  throttle_initial_primaries: {
    short: 'Waiting for a free recovery slot (primaries)',
    detail: (f) => `The node already recovers ${f.setting_value ?? EM_DASH} primaries from its disk, the limit set by ${key(f)}. This is temporary.`,
    fix: 'Usually nothing: the primaries start as the running ones finish.',
  },
  rebalance_concurrent: {
    short: (f) => (f.setting_value === '0' ? 'Rebalancing is limited to zero moves' : 'Too many shards are rebalancing at once'),
    detail: (f) =>
      f.setting_value === '0'
        ? `${key(f)} is 0, so the cluster never starts a rebalancing move.`
        : `${p(f, 'limit')} shards are rebalancing already, the limit set by ${key(f)}. This is temporary.`,
    fix: (f) => (f.setting_value === '0' ? `Raise ${key(f)} (the default is 2) if the cluster should rebalance.` : 'Usually nothing: the move starts when a rebalance finishes.'),
  },
  rebalance_wait_active: {
    short: 'Rebalancing waits for all copies of the index',
    detail: 'Elasticsearch does not rebalance a shard of an index until every copy of that shard is active, and a copy of this shard is not.',
    fix: 'Get the unassigned copy of this shard allocated (look for it in the list with the same index); rebalancing resumes afterwards.',
  },
  rebalance_cluster_inactive: {
    short: 'The cluster waits for all shards before rebalancing',
    detail: (f) => `The setting ${key(f)} disallows rebalancing while some shards are not active.`,
    fix: (f) => `Get the inactive shards allocated, or change ${key(f)}.`,
  },
  max_retry: {
    short: 'Allocation failed too many times',
    detail: (f) => `Elasticsearch gave up after ${p(f, 'retries')} failed attempts to allocate this copy. The failure details (if any) say what went wrong.`,
    fix: 'Fix the cause named in the failure details, then ask Elasticsearch to retry (POST _cluster/reroute?retry_failed=true, for example from the REST console).',
  },
  replica_waits_primary: {
    short: 'The replica waits for its primary',
    detail: 'A replica is allocated only after its primary is active.',
    fix: 'Get the primary of this shard allocated first.',
  },
  allocation_delayed: {
    short: 'Waiting for the node that left to return',
    detail: 'The node that held this copy recently left the cluster. The master waits on purpose, so a node that restarts does not cause a needless copy of its data.',
    fix: 'Wait, or start the node again. The wait is index.unassigned.node_left.delayed_timeout (default 1m).',
  },
  awaiting_info: {
    short: 'Waiting for information from the nodes',
    detail: 'Elasticsearch is still asking the nodes what copies of this shard they hold.',
    fix: 'Wait a moment and refresh; if it stays, check that every data node is up.',
  },
  no_valid_shard_copy: {
    short: 'No copy of the data in the cluster',
    detail: 'A copy of this primary existed, but no node holds a usable one any more.',
    fix: 'Start the node that held it, or restore the index from a snapshot. Forcing an empty or stale primary loses data and is a last resort.',
  },
  undesired_waiting: {
    short: 'Waiting its turn to move',
    detail: 'The master wants this copy on another node, and no decider stands in the way. The move is probably waiting for a free recovery or rebalance slot. This is inferred from the desired balance, not stated by Elasticsearch.',
    fix: 'Usually nothing. The Relocating screen shows the limits and the moves that run now.',
  },
  reason_code: {
    short: (f) => `Became unassigned: ${p(f, 'code')}`,
    detail: (f) => `${UNASSIGNED_CODES[p(f, 'code')] ?? 'Elasticsearch gave this reason code when the copy became unassigned.'} That says how the copy lost its node, not why it stays unassigned; the account may not call the explain API, which would say.`,
    fix: 'Ask for the privilege that allows the allocation explain API (see the note above the table), or explain the shard from the REST console.',
  },
  unknown: {
    short: 'Not in the catalog',
    detail: 'Aperio does not know this Elasticsearch text, so it shows it as it is and suggests nothing.',
    fix: 'Read the text of Elasticsearch below; it names the decider that said no.',
  },
};

/** What the reason codes of an unassigned copy mean (`UnassignedInfo.Reason`, from the Elasticsearch documentation). */
const UNASSIGNED_CODES: Record<string, string> = {
  INDEX_CREATED: 'The index was created and the copy has not been allocated yet.',
  CLUSTER_RECOVERED: 'The whole cluster was recovered after a full restart.',
  INDEX_REOPENED: 'The index was opened or closed.',
  DANGLING_INDEX_IMPORTED: 'A dangling index was imported.',
  NEW_INDEX_RESTORED: 'The index is being restored from a snapshot.',
  EXISTING_INDEX_RESTORED: 'The index is being restored from a snapshot over a closed one.',
  REPLICA_ADDED: 'A replica was added to the index.',
  ALLOCATION_FAILED: 'An allocation of the copy failed on a node.',
  NODE_LEFT: 'The node that held the copy left the cluster.',
  REROUTE_CANCELLED: 'The allocation was cancelled by a reroute command.',
  REINITIALIZED: 'The copy was moved from started back to initializing.',
  REALLOCATED_REPLICA: 'A better location for the replica was found, so it was cancelled.',
  PRIMARY_FAILED: 'The primary failed while the replica was initializing.',
  FORCED_EMPTY_PRIMARY: 'The primary was forced to be empty.',
  MANUAL_ALLOCATION: 'The copy was allocated by a reroute command.',
  NODE_RESTARTING: 'The node that held the copy is restarting.',
};

/** Every reason code the screen has wording for (the Rust catalog emits these). */
export const REASON_CODES: readonly string[] = Object.keys(ENTRIES);

const call = (t: Text, f: Finding): string => (typeof t === 'function' ? t(f) : t);

function entryOf(f: Finding): Entry {
  return ENTRIES[f.code] ?? ENTRIES['unknown']!;
}

/** The reason in a few words. */
export function findingShort(f: Finding): string {
  return call(entryOf(f).short, f);
}
/** What it means. */
export function findingDetail(f: Finding): string {
  return call(entryOf(f).detail, f);
}
/** What to do about it. */
export function findingFix(f: Finding): string {
  return call(entryOf(f).fix, f);
}

/** How many nodes a finding stops: "stops 8 of 8 nodes, the only cause on 4". Empty for a finding about the shard as a whole. */
export function nodeCountText(f: Finding): string {
  if (f.nodes_total === 0 || f.nodes === 0) return '';
  const nodes = (n: number) => `${n} ${n === 1 ? 'node' : 'nodes'}`;
  const stops = `stops ${f.nodes} of ${nodes(f.nodes_total)}`;
  return f.nodes_sole > 0 ? `${stops}, the only cause on ${f.nodes_sole}` : stops;
}

// ---- uncertainty ----

export const UNCERTAINTY_LABEL: Record<Uncertainty, string> = {
  U1: 'Confirmed',
  U2: 'Very likely',
  U3: 'Likely',
  U4: 'Possible',
  U5: 'Guess',
};

export const UNCERTAINTY_HELP: Record<Uncertainty, string> = {
  U1: 'Confirmed: Elasticsearch names this cause for the shard as a whole, or lifting this one cause would open at least one node, according to its own node-by-node verdicts.',
  U2: 'Very likely: this cause stops every node, but another cause stops them too, so fixing it alone will probably not be enough.',
  U3: 'Likely: this cause stops some of the nodes only, or it comes from the documentation and was never seen on a live cluster.',
  U4: 'Possible: inferred from more than Elasticsearch said, for example from the reason code alone.',
  U5: 'Guess: Aperio does not know this text (not in the catalog), so it only shows what Elasticsearch said.',
};

export const UNCERTAINTY_HINT =
  'How sure the diagnosis is. U1 Confirmed: Elasticsearch names the cause for the shard as a whole, or lifting this one cause opens at least one node. U2 Very likely: it stops every node, but another cause does too. U3 Likely: it stops some nodes only, or it comes from the documentation and was never seen on a live cluster. U4 Possible: inferred from more than Elasticsearch said. U5 Guess: not in the catalog, shown as Elasticsearch said it. The level rates the diagnosis, not the fix.';

// ---- verdicts ----

export const VERDICT_LABEL: Record<AdviceVerdict, string> = {
  will_allocate: 'Will be allocated',
  blocked: 'Cannot be allocated',
  throttled: 'Waiting for a recovery slot',
  delayed: 'Waiting on purpose',
  no_copy: 'No copy of the data',
  cannot_remain: 'May not stay on its node',
  stuck: 'May not stay, cannot move',
  wont_rebalance: 'Not rebalanced',
  balanced: 'Balanced',
  unknown: 'Unknown',
};

export const VERDICT_HELP: Record<AdviceVerdict, string> = {
  will_allocate: 'Elasticsearch says it can allocate this copy; it has not done so yet (it retries when the cluster changes).',
  blocked: 'No node may take this copy.',
  throttled: 'Every node that may take it is busy with other recoveries.',
  delayed: 'The master waits on purpose, for example for a node that left to come back.',
  no_copy: 'No node holds a usable copy of the primary.',
  cannot_remain: 'A rule forbids the copy to stay where it is; it can move.',
  stuck: 'A rule forbids the copy to stay where it is, and no node may take it.',
  wont_rebalance: 'The copy may stay, but the cluster is not allowed to rebalance it now.',
  balanced: 'The copy is where it should be.',
  unknown: 'Aperio could not read a verdict from the answer.',
};

/** The verdict badge of a row: what the table shows next to the reason. */
export function verdictOf(advice: Advice | null): AdviceVerdict {
  return advice?.verdict ?? 'unknown';
}

// ---- rows ----

/** The most useful finding of a row, if any. */
export function headline(row: Pick<AllocationRow, 'advice'>): Finding | null {
  return row.advice?.findings[0] ?? null;
}

/** The reason column: the headline in words, or what the verdict says when there is nothing to fix. */
export function reasonText(row: AllocationRow): string {
  const f = headline(row);
  if (f) return findingShort(f);
  if (row.explain_error) return 'Could not be explained';
  if (!row.explained) return EM_DASH;
  return VERDICT_LABEL[verdictOf(row.advice)];
}

/** The setting column: the key of the headline's setting, or the dash. */
export function settingOf(row: AllocationRow): string | null {
  return headline(row)?.setting ?? null;
}

/**
 * Where to change the setting of a finding, in the screens that exist: a cluster setting in the
 * cluster settings editor (with the key in its filter), an index setting in the settings of the
 * index.
 */
export function settingLink(clusterId: string, f: Finding, index: string): string | null {
  if (!f.setting || !f.setting_scope) return null;
  return f.setting_scope === 'cluster'
    ? clusterHash(clusterId, 'settings', undefined, undefined, f.setting)
    : clusterHash(clusterId, 'index', index, 'settings');
}

// ---- table and query ----

/** The columns the server sorts (the whole list). The reason, certainty, and setting columns are known for the explained page only. */
export const SERVER_SORTS: readonly string[] = ['kind', 'index', 'shard', 'copy', 'state', 'node', 'desired'];

export function isServerSort(sort: string): boolean {
  return SERVER_SORTS.includes(sort);
}

/** Rows per request: every row of a page is explained, so the page is small (the server caps it at 30). */
export const PAGE_SIZE = 25;

export interface AllocationView {
  index: string;
  node: string;
  sort: string;
  dir: 'asc' | 'desc';
  offset: number;
  pick: { index: string; shard: number; primary: boolean } | null;
}

/** The query string of `GET allocation-problems`; the browser-sorted columns ask the server for its default order. */
export function allocationParams(v: AllocationView): AllocationQuery & Record<string, string | number | boolean | undefined> {
  const out: Record<string, string | number | boolean | undefined> = { limit: PAGE_SIZE };
  if (v.offset > 0) out['offset'] = v.offset;
  if (v.index.trim()) out['index'] = v.index.trim();
  if (v.node.trim()) out['node'] = v.node.trim();
  if (isServerSort(v.sort)) {
    out['sort'] = v.sort;
    out['dir'] = v.dir;
  }
  if (v.pick) {
    out['pick_index'] = v.pick.index;
    out['pick_shard'] = v.pick.shard;
    out['pick_primary'] = v.pick.primary;
  }
  return out;
}

/** The value a browser-sorted column orders by, or null (sorted last). */
export function sortValue(row: AllocationRow, sort: string): string | number | null {
  const f = headline(row);
  switch (sort) {
    case 'reason':
      return row.explained ? reasonText(row) : null;
    case 'uncertainty':
      return f ? Number(f.uncertainty.slice(1)) : null;
    case 'setting':
      return f?.setting ?? null;
    case 'index':
      return row.index;
    default:
      return null;
  }
}

/** The line under the table: what the lists are made of. */
export function listSummary(r: { total: number; matched: number; unassigned: number }): string {
  const n = (x: number) => x.toLocaleString('en-US');
  const part = r.matched === r.total ? `${n(r.total)} shards` : `${n(r.matched)} of ${n(r.total)} shards`;
  return `${part}, ${n(r.unassigned)} unassigned`;
}

/** The label of the page shown, "1-25 of 80". */
export function rangeText(offset: number, shown: number, matched: number): string {
  if (shown === 0) return '0 shards';
  return `${(offset + 1).toLocaleString('en-US')}-${(offset + shown).toLocaleString('en-US')} of ${matched.toLocaleString('en-US')}`;
}

/** Offsets of the previous and next page, or null. */
export function pageOffsets(offset: number, shown: number, matched: number): { prev: number | null; next: number | null } {
  return {
    prev: offset > 0 ? Math.max(0, offset - PAGE_SIZE) : null,
    next: offset + shown < matched ? offset + PAGE_SIZE : null,
  };
}
