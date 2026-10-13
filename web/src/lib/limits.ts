/**
 * Editing the throttling and rebalancing limits of the Relocating tab in place (backlog item 12).
 *
 * The eight settings of `GET relocations/settings` are edited with the building blocks of the
 * Settings tab: staged edits (`SettingsEdits`), the type checks and controls of the catalog
 * (`settingscat`), `computeChanges` against the explicit values of the chosen target, and the
 * review dialog. The catalog entries of these eight keys are listed here, so the strip needs no
 * extra request; `limits.test.ts` compares them with `cluster-settings-catalog.json`. Pure
 * functions, no DOM.
 */
import type { CatalogEntry } from '../api-types/CatalogEntry';
import type { RelocationSetting } from '../api-types/RelocationSetting';
import { SETTING_INFO } from './relocating';
import { computeChanges, type ChangeSet, type ClusterTarget, type SettingsEdits } from './settingsedit.svelte';
import { validateValue } from './settingscat';

/** The catalog entries of the editable limits (same keys, types, values, and bounds as the catalog file). */
export const LIMIT_ENTRIES: Readonly<Record<string, CatalogEntry>> = {
  'cluster.routing.allocation.node_concurrent_recoveries': {
    key: 'cluster.routing.allocation.node_concurrent_recoveries',
    type: 'integer',
    min: 0,
    desc: 'Shorthand that sets both the incoming and outgoing concurrent recoveries per node.',
  },
  'cluster.routing.allocation.node_concurrent_incoming_recoveries': {
    key: 'cluster.routing.allocation.node_concurrent_incoming_recoveries',
    type: 'integer',
    min: 0,
    desc: 'Incoming shard recoveries a node may run at once (allocation and rebalancing).',
  },
  'cluster.routing.allocation.node_concurrent_outgoing_recoveries': {
    key: 'cluster.routing.allocation.node_concurrent_outgoing_recoveries',
    type: 'integer',
    min: 0,
    desc: 'Outgoing shard recoveries a node may run at once (allocation and rebalancing).',
  },
  'cluster.routing.allocation.cluster_concurrent_rebalance': {
    key: 'cluster.routing.allocation.cluster_concurrent_rebalance',
    type: 'integer',
    min: -1,
    desc: 'How many shard rebalances may run at once cluster-wide (-1 for unlimited).',
  },
  'cluster.routing.rebalance.enable': {
    key: 'cluster.routing.rebalance.enable',
    type: 'enum',
    values: ['all', 'primaries', 'replicas', 'none'],
    desc: 'Which kinds of shards may be rebalanced between nodes.',
  },
  'cluster.routing.allocation.enable': {
    key: 'cluster.routing.allocation.enable',
    type: 'enum',
    values: ['all', 'primaries', 'new_primaries', 'none'],
    desc: 'Which kinds of shards may be allocated: all, only primaries, only primaries of new indices, or none.',
  },
  'indices.recovery.max_bytes_per_sec': {
    key: 'indices.recovery.max_bytes_per_sec',
    type: 'bytes',
    desc: 'Per node limit on incoming and outgoing recovery traffic, per second.',
  },
  'indices.recovery.max_concurrent_operations': {
    key: 'indices.recovery.max_concurrent_operations',
    type: 'integer',
    min: 1,
    desc: 'Concurrent operations replayed per recovering shard.',
  },
};

export const entryOf = (key: string): CatalogEntry | null => LIMIT_ENTRIES[key] ?? null;

/** One setting of the strip in edit mode. */
export interface LimitRow {
  key: string;
  label: string;
  /** What the setting does (the tooltip of the view mode). */
  help: string;
  entry: CatalogEntry | null;
  /** The effective value as ES reports it; empty when none is known. */
  value: string;
  /** Where the effective value comes from: `transient`, `persistent`, `default`, or `unset`. */
  source: string;
}

export function limitRows(settings: readonly RelocationSetting[]): LimitRow[] {
  return settings.map((s) => {
    const info = SETTING_INFO[s.key];
    return {
      key: s.key,
      label: info?.label ?? s.key,
      help: info?.help ?? s.key,
      entry: entryOf(s.key),
      value: s.value ?? '',
      source: s.source,
    };
  });
}

/**
 * Stages the text typed or chosen for a setting. The text it already has (the effective value) is
 * no change and drops the staged edit, as in the Settings tab.
 */
export function stageLimit(edits: SettingsEdits, row: Pick<LimitRow, 'key' | 'value'>, text: string): void {
  if (text === row.value) edits.discard(row.key);
  else edits.setText(row.key, text);
}

/** The real changes of the staged edits against the explicit values of `target`, with the type checks. */
export function limitChanges(
  edits: SettingsEdits,
  target: ClusterTarget,
  persistent: Record<string, unknown>,
  transient: Record<string, unknown>,
): ChangeSet {
  return computeChanges(target === 'persistent' ? persistent : transient, edits.edits, (key, text) =>
    validateValue(entryOf(key), text),
  );
}

export type ResetState = { kind: 'none' } | { kind: 'enabled' } | { kind: 'disabled'; reason: string };

/**
 * Whether "Reset" (remove the key from the chosen target, back to the default) applies: only to a
 * key that is set in that target. A value that lives in the other target gets a disabled button
 * that says where to switch to.
 */
export function resetState(
  key: string,
  target: ClusterTarget,
  persistent: Record<string, unknown>,
  transient: Record<string, unknown>,
): ResetState {
  const here = target === 'persistent' ? persistent : transient;
  if (Object.hasOwn(here, key)) return { kind: 'enabled' };
  const other: ClusterTarget = target === 'persistent' ? 'transient' : 'persistent';
  if (Object.hasOwn(other === 'persistent' ? persistent : transient, key)) {
    return { kind: 'disabled', reason: `The value is set in the ${other} settings: switch the target to ${other} to reset it.` };
  }
  return { kind: 'none' };
}

/** Why the controls are greyed out when the account lacks the cluster privilege `manage`. */
export const CANNOT_EDIT_HELP =
  'Your account does not hold the cluster privilege "manage", which Elasticsearch requires to change cluster settings. Ask an administrator to change these limits, or sign in with an account that has it.';

/** The note under the target select. */
export function targetNote(target: ClusterTarget): string {
  return target === 'persistent'
    ? 'Persistent settings survive a full cluster restart.'
    : 'Elastic no longer recommends transient settings: they can clear unexpectedly and take precedence over persistent values, which can mask them.';
}
