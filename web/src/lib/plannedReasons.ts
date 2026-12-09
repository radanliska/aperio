/**
 * Why a planned move has not started (ARCHITECTURE 5.16): the logic and the wording around the rows
 * of `GET relocations/planned-reasons`, which are the Allocation screen's rows. The catalog decides
 * what was found (`crates/ap-es/src/allocadvice.rs`), `allocadvice.ts` words it; this file only picks
 * the headline of a row, says what is missing when there is none, and counts the moves blocked by an
 * `enable` setting. Pure and DOM free.
 */
import type { AllocationRow } from '../api-types/AllocationRow';
import type { Finding } from '../api-types/Finding';
import type { PlannedMove } from '../api-types/PlannedMove';
import type { PlannedReasonsResponse } from '../api-types/PlannedReasonsResponse';
import { findingShort, headline } from './allocadvice';

/** The most moves one request explains (the server refuses more). */
export const MAX_REASONS = 30;

/** The copy that is explained when the plan does not say which one moves: the server does the same. */
export const moveKey = (m: Pick<PlannedMove, 'index' | 'shard' | 'primary'>): string =>
  `${m.index}:${m.shard}:${m.primary === false ? 'r' : 'p'}`;

/** The `moves` parameter for the visible rows (at most {@link MAX_REASONS}, duplicates dropped). */
export function reasonsParam(moves: readonly Pick<PlannedMove, 'index' | 'shard' | 'primary'>[]): string {
  return [...new Set(moves.map(moveKey))].slice(0, MAX_REASONS).join(',');
}

export const TEXT = {
  clean: 'No rule in the way was found',
  failed: 'Could not be explained',
  denied: 'Elasticsearch did not let this account explain shards, so the reasons are not shown.',
  deniedNeed: 'The reasons need the cluster privilege "monitor" (action cluster:monitor/allocation/explain).',
  failedNote: '{n} planned moves could not be explained; open a row to see why.',
  columnHint:
    'Why the move has not started. Elasticsearch is asked to explain only the planned moves you can see (at most 30 at a time, six calls at once, answers kept for 10 seconds). A planned move is listed because Elasticsearch will carry it out, so one that has not started is usually waiting for a free recovery slot (the node limits, or cluster_concurrent_rebalance) or is held by a rule the plan does not know about (for example cluster.routing.allocation.enable, a filter, awareness, or a disk watermark on the target). The badge says how sure the reason is; open the move for the details per node.',
  columnExempt: 'Known only for the moves in view (Elasticsearch explains them on demand), so the server has nothing to sort by.',
  notInCatalog: 'not in the catalog',
  blocked: '{n} of the {m} planned moves in view are blocked by {setting}.',
} as const;

/**
 * What a blocked notice says about its setting. Each statement was checked on a live Elasticsearch
 * 9.3 (docs/ARCHITECTURE.md 5.16): with `cluster.routing.allocation.enable` at `none` or
 * `new_primaries` the desired balance kept listing forced moves and none of them started (no
 * recovery for over 20 seconds, the shards stayed on the node they had to leave); at `primaries` a
 * primary move ran at once while replica moves stayed planned and waiting; with
 * `cluster.routing.rebalance.enable` at `none` forced moves ran (the plan then holds forced moves
 * only).
 */
export function blockedHelp(setting: string, value: string | null): string {
  if (setting.endsWith('rebalance.enable')) {
    return 'This setting stops rebalancing moves only. The moves in this list are ones Elasticsearch is forced to make, and in a live check they ran with the setting at "none".';
  }
  if (value === 'primaries') {
    return 'The plan lists these moves, but with "primaries" Elasticsearch moves only primary copies: in a live check a primary move ran at once and the replica moves stayed planned without starting. A replica move starts when the setting is changed.';
  }
  return 'The plan still lists these moves, but Elasticsearch does not carry them out while this setting is on: in a live check, forced moves stayed in the plan and no recovery started until the setting was set back to "all".';
}

/** What a row's explanation amounts to. */
export type ReasonState = 'loading' | 'reason' | 'clean' | 'failed' | 'denied';

export interface ReasonView {
  state: ReasonState;
  /** The headline in words (empty while loading). */
  text: string;
  /** The finding behind it, when there is one. */
  finding: Finding | null;
  /** True when the catalog does not know the decider text: it is shown as Elasticsearch said it. */
  raw: boolean;
}

/**
 * The cell of one move. `row` is undefined until its explanation arrives; `denied` is the answer's
 * "the account may not explain". A row without a finding says so in words (it never shows a bare
 * dash that could be read as "no reason").
 */
export function reasonView(row: AllocationRow | undefined, denied: boolean): ReasonView {
  if (denied) return { state: 'denied', text: TEXT.denied, finding: null, raw: false };
  if (!row) return { state: 'loading', text: '', finding: null, raw: false };
  if (!row.explained) return { state: 'failed', text: row.explain_error ?? TEXT.failed, finding: null, raw: false };
  const f = headline(row);
  if (!f) return { state: 'clean', text: TEXT.clean, finding: null, raw: false };
  const raw = f.code === 'unknown';
  const text = raw && f.raw ? `${TEXT.notInCatalog}: ${f.raw}` : findingShort(f);
  return { state: 'reason', text, finding: f, raw };
}

/** The settings that stop every move at once, in the order they are named. */
const ENABLE_CODES: ReadonlySet<string> = new Set(['enable_allocation', 'enable_rebalance']);

export interface BlockedGroup {
  setting: string;
  value: string | null;
  count: number;
}

/**
 * How many of the explained moves are blocked by an `enable` setting (allocation or rebalance). The
 * rows are those of the window in view, so the counts say "of the moves you see".
 */
export function blockedByEnable(rows: Iterable<AllocationRow>): { groups: BlockedGroup[]; explained: number } {
  const by = new Map<string, BlockedGroup>();
  let explained = 0;
  for (const row of rows) {
    if (!row.explained) continue;
    explained += 1;
    const f = row.advice?.findings.find((x) => ENABLE_CODES.has(x.code) && x.setting);
    if (!f?.setting) continue;
    const g = by.get(f.setting) ?? { setting: f.setting, value: f.setting_value ?? null, count: 0 };
    g.count += 1;
    by.set(f.setting, g);
  }
  return { groups: [...by.values()].sort((a, b) => b.count - a.count || a.setting.localeCompare(b.setting)), explained };
}

/** One notice line per group: "2 of the 20 planned moves in view are blocked by cluster.routing.rebalance.enable=none." */
export function blockedNotices(groups: readonly BlockedGroup[], explained: number): string[] {
  return groups.map((g) =>
    TEXT.blocked
      .replace('{n}', String(g.count))
      .replace('{m}', String(explained))
      .replace('{setting}', g.value ? `${g.setting}=${g.value}` : g.setting),
  );
}

export interface BlockedItem {
  line: string;
  help: string;
}

/** The notice lines with the statement about their setting. */
export function blockedItems(groups: readonly BlockedGroup[], explained: number): BlockedItem[] {
  const lines = blockedNotices(groups, explained);
  return groups.map((g, i) => ({ line: lines[i] ?? '', help: blockedHelp(g.setting, g.value) }));
}

/** Rows by move key, from an answer. */
export function rowsByKey(r: PlannedReasonsResponse): Map<string, AllocationRow> {
  const m = new Map<string, AllocationRow>();
  for (const row of r.rows) m.set(`${row.index}:${row.shard}:${row.primary ? 'p' : 'r'}`, row);
  return m;
}
