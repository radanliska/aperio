// The time until the planned moves are done, as a range (see `estimate.ts`). Two bases:
//
// - "settings", before anything is moving: the recovery limits of the cluster. Moves read from one
//   source node share that node's `indices.recovery.max_bytes_per_sec`, and every move costs a fixed
//   overhead, so a set of moves takes roughly
//       max over source nodes of (bytes / rate + overhead x moves / outgoing concurrency)
//   When the planned moves are rebalancing moves the whole cluster also runs only
//   `cluster_concurrent_rebalance` of them at once; the app cannot tell rebalancing from forced
//   moves, so that cap only widens the upper end of the range.
// - "measured", once recoveries run: the speed the browser measures over the active recoveries
//   replaces the setting, and the range follows the variation of that speed.
//
// Constants come from a live check on ES 8.19 and 9.3 (docs/ARCHITECTURE.md 5.16): a single large
// move takes bytes / rate within about 5-10 %; the shard sizes of the snapshot are a few percent
// above the bytes a recovery copies; many small shards cost 0.1-0.4 s per move. They are margins,
// not promises: a range is never narrower than what was measured.
import type { PlannedResponse } from '../api-types/PlannedResponse';
import type { RelocationSetting } from '../api-types/RelocationSetting';
import { EstimateTracker, type EstimateRange } from './estimate';
import { parseBytes } from './settingscat';

/** Margin on the byte time with the speed taken from the setting (verified: 5-10 %; the wider one). */
export const SETTINGS_SPREAD = 0.1;
/** Narrowest margin on the byte time even with a steady measured speed. */
export const MEASURED_SPREAD_FLOOR = 0.05;
/** Widest margin; a measured speed that varies more than this is shown with this margin. */
export const MEASURED_SPREAD_CAP = 0.5;
/** Fixed cost of one move in seconds, low and high end (verified: 0.1-0.4 s). */
export const OVERHEAD_LOW_S = 0.1;
export const OVERHEAD_HIGH_S = 0.4;
/** The Elasticsearch default when the settings do not say. */
export const DEFAULT_RECOVERY_RATE = 40 * 1024 * 1024;
export const DEFAULT_CONCURRENCY = 2;
/** Fewer measured speed samples than this give no variation, so the margin of the setting stays. */
const MIN_PACE_SAMPLES = 3;
const MAX_PACE_SAMPLES = 8;

// ---- the settings that bound the speed ----

export interface RecoveryLimits {
  /** Bytes per second one node spends on recoveries; null when unlimited (0 or -1). */
  rate: number | null;
  /** The setting did not say and the default is assumed. */
  rateAssumed: boolean;
  /** Outgoing recoveries per source node. */
  outgoing: number;
  /** Rebalancing moves the whole cluster runs at once. */
  rebalance: number;
  rebalanceEnable: string;
  allocationEnable: string;
}

function setting(settings: readonly RelocationSetting[], key: string): string | null {
  return settings.find((s) => s.key === key)?.value ?? null;
}

function count(text: string | null, fallback: number): number {
  const n = text === null ? Number.NaN : Number.parseInt(text, 10);
  return Number.isFinite(n) && n >= 0 ? n : fallback;
}

/** The limits from `GET relocations/settings`; null while the settings are unknown. */
export function recoveryLimits(settings: readonly RelocationSetting[] | null | undefined): RecoveryLimits | null {
  if (!settings || settings.length === 0) return null;
  const rateText = setting(settings, 'indices.recovery.max_bytes_per_sec');
  const parsed = rateText === null ? null : parseBytes(rateText);
  const common = count(setting(settings, 'cluster.routing.allocation.node_concurrent_recoveries'), DEFAULT_CONCURRENCY);
  return {
    rate: parsed === null ? DEFAULT_RECOVERY_RATE : parsed > 0 ? parsed : null,
    rateAssumed: parsed === null,
    // The outgoing limit defaults to the combined one.
    outgoing: Math.max(1, count(setting(settings, 'cluster.routing.allocation.node_concurrent_outgoing_recoveries'), common)),
    rebalance: count(setting(settings, 'cluster.routing.allocation.cluster_concurrent_rebalance'), DEFAULT_CONCURRENCY),
    rebalanceEnable: setting(settings, 'cluster.routing.rebalance.enable') ?? 'all',
    allocationEnable: setting(settings, 'cluster.routing.allocation.enable') ?? 'all',
  };
}

export interface Gates {
  /** Why no move can start at all, or null. */
  blocksAll: string | null;
  /** Why rebalancing is off (forced moves still run), or null. */
  rebalanceOff: string | null;
}

/** The cluster-wide switches that stop moves, as one sentence each. */
export function gatesOf(limits: RecoveryLimits | null): Gates {
  if (!limits) return { blocksAll: null, rebalanceOff: null };
  const alloc = limits.allocationEnable.toLowerCase();
  const reb = limits.rebalanceEnable.toLowerCase();
  const off: string[] = [];
  if (reb === 'none') off.push('cluster.routing.rebalance.enable is "none"');
  if (limits.rebalance === 0) off.push('cluster_concurrent_rebalance is 0');
  return {
    blocksAll:
      alloc === 'none' || alloc === 'new_primaries'
        ? `cluster.routing.allocation.enable is "${alloc}", so Elasticsearch starts no shard move (an index setting can override this for single indices)`
        : null,
    rebalanceOff: off.length > 0 ? off.join(' and ') : null,
  };
}

// ---- the speed measured over the active recoveries ----

/**
 * The aggregate speed of the active recoveries: the growth of the summed `bytes_recovered` between
 * refreshes, smoothed the way `ThroughputTracker` does (`relocating.ts`), plus how much the
 * instantaneous speed varied over the last refreshes as a share of the mean, which is the margin of
 * the measured estimate (none before three samples).
 *
 * One difference from `ThroughputTracker`: when a recovery finishes it leaves the sum, which makes
 * that interval unusable, but the speed measured so far is kept. With many small moves a recovery
 * finishes at almost every refresh, and dropping the speed each time would leave no estimate.
 */
export class MeasuredPace {
  private lastAt: number | null = null;
  private lastBytes = 0;
  private inst: number[] = [];
  private smoothed: number | null = null;

  /** Bytes per second, or null until two usable samples exist. */
  get rate(): number | null {
    return this.smoothed;
  }

  /** Half the range of the recent speeds over their mean, between the floor and the cap; null with too few samples. */
  get spread(): number | null {
    if (this.inst.length < MIN_PACE_SAMPLES) return null;
    const mean = this.inst.reduce((a, b) => a + b, 0) / this.inst.length;
    if (mean <= 0) return null;
    const half = (Math.max(...this.inst) - Math.min(...this.inst)) / 2 / mean;
    return Math.min(MEASURED_SPREAD_CAP, Math.max(MEASURED_SPREAD_FLOOR, half));
  }

  /** The number of speed samples behind the spread. */
  get samples(): number {
    return this.inst.length;
  }

  push(takenAt: number, recovered: number): void {
    if (!Number.isFinite(takenAt) || !Number.isFinite(recovered)) return;
    if (this.lastAt !== null && takenAt === this.lastAt) return;
    if (this.lastAt !== null && takenAt > this.lastAt && recovered >= this.lastBytes) {
      const rate = (recovered - this.lastBytes) / ((takenAt - this.lastAt) / 1000);
      this.inst.push(rate);
      if (this.inst.length > MAX_PACE_SAMPLES) this.inst.shift();
      this.smoothed = this.smoothed === null ? rate : this.smoothed * 0.6 + rate * 0.4;
    }
    this.lastAt = takenAt;
    this.lastBytes = recovered;
  }
}

// ---- the model ----

export interface PlannedFacts {
  totalMoves: number;
  /** Estimated bytes of all moves (unknown sizes count 0). */
  bytesTotal: number;
  /** Moves whose size is unknown. */
  unknownMoves: number;
  /** What leaves each source node. */
  sources: readonly { moves: number; bytes: number }[];
}

export function plannedFacts(p: Pick<PlannedResponse, 'total_moves' | 'moves_bytes_total' | 'moves_unknown_size' | 'source_nodes'>): PlannedFacts {
  return {
    totalMoves: p.total_moves,
    bytesTotal: p.moves_bytes_total,
    unknownMoves: p.moves_unknown_size,
    sources: p.source_nodes,
  };
}

export interface ActiveFacts {
  /** Active recoveries. */
  count: number;
  bytesRemaining: number;
}

export interface Pace {
  rate: number | null;
  spread: number | null;
}

/** What one evaluation says. */
export type PlannedEta =
  | { kind: 'nothing' }
  /** No move can start; `text` says why. */
  | { kind: 'blocked'; text: string }
  /** There is no basis yet; `text` says what is missing. */
  | { kind: 'pending'; text: string }
  | {
      kind: 'estimate';
      /** Seconds left, low and high end, before the spread between samples is added. */
      lowMs: number;
      highMs: number;
      basis: 'settings' | 'measured';
      /** Margin on the byte time (a share, 0.1 is 10 %). */
      spread: number;
      /** Remarks the hint repeats. */
      notes: string[];
    };

/** The model's time left for `facts` (one evaluation, no history). */
export function plannedEta(facts: PlannedFacts, active: ActiveFacts | null, pace: Pace, limits: RecoveryLimits | null): PlannedEta {
  if (facts.totalMoves <= 0) return { kind: 'nothing' };
  const gates = gatesOf(limits);
  if (gates.blocksAll) return { kind: 'blocked', text: `Nothing will move: ${gates.blocksAll}.` };
  if (facts.unknownMoves * 2 >= facts.totalMoves) {
    return { kind: 'pending', text: 'The sizes of most planned moves are unknown (they are not in the last cluster snapshot), so no time can be estimated.' };
  }
  const notes: string[] = [];
  if (facts.unknownMoves > 0) notes.push(`${facts.unknownMoves} of ${facts.totalMoves} sizes are unknown and count as zero`);
  const running = active !== null && active.count > 0;

  if (running && pace.rate !== null && pace.rate > 0) {
    const spread = pace.spread ?? SETTINGS_SPREAD;
    const lanes = Math.max(1, active.count);
    const bytes = facts.bytesTotal + active.bytesRemaining;
    if (gates.rebalanceOff) notes.push(`rebalancing is off (${gates.rebalanceOff}), so these are moves Elasticsearch is forced to make`);
    return {
      kind: 'estimate',
      basis: 'measured',
      spread,
      notes,
      lowMs: ((bytes * (1 - spread)) / pace.rate + (OVERHEAD_LOW_S * facts.totalMoves) / lanes) * 1000,
      highMs: ((bytes * (1 + spread)) / pace.rate + (OVERHEAD_HIGH_S * facts.totalMoves) / lanes) * 1000,
    };
  }
  if (running) return { kind: 'pending', text: 'Measuring the speed of the running recoveries (two refreshes).' };
  if (gates.rebalanceOff) {
    return {
      kind: 'pending',
      text: `Rebalancing is off (${gates.rebalanceOff}), so Elasticsearch plans no rebalancing; the moves listed are only those it is forced to make. No time is estimated until one runs.`,
    };
  }
  if (!limits) return { kind: 'pending', text: 'The recovery limits are not known yet.' };
  if (limits.rate === null) {
    return { kind: 'pending', text: 'The recovery speed limit is off, so the speed depends on disks and network; the time can be estimated once a move runs.' };
  }
  if (limits.rateAssumed) notes.push('the recovery speed limit is not reported, the Elasticsearch default of 40 MB/s is assumed');

  const spread = SETTINGS_SPREAD;
  const rate = limits.rate;
  // Recoveries leaving one node share its speed limit, so its bytes are not divided by the
  // concurrency; the fixed cost of a move is, because the recoveries overlap.
  const perSource = (factor: number, overheadS: number, bytes: number, moves: number) =>
    (bytes * factor) / rate + (overheadS * moves) / limits.outgoing;
  let low = 0;
  let high = 0;
  for (const s of facts.sources) {
    low = Math.max(low, perSource(1 - spread, OVERHEAD_LOW_S, s.bytes, s.moves));
    high = Math.max(high, perSource(1 + spread, OVERHEAD_HIGH_S, s.bytes, s.moves));
  }
  // Rebalancing moves also share the cluster-wide cap, so at most that many recoveries (each at the
  // speed limit) run at once; forced moves do not. The app cannot tell them apart, so only the
  // upper end allows for it.
  if (limits.rebalance > 0) {
    const capped = ((facts.bytesTotal * (1 + spread)) / rate + OVERHEAD_HIGH_S * facts.totalMoves) / limits.rebalance;
    high = Math.max(high, capped);
  }
  return { kind: 'estimate', basis: 'settings', spread, notes, lowMs: low * 1000, highMs: high * 1000 };
}

/** Keeps the history of estimates so that the range narrows as moves finish. */
export class PlannedEstimator {
  readonly tracker = new EstimateTracker();
  readonly pace = new MeasuredPace();
  /** The last evaluation. */
  eta: PlannedEta = { kind: 'pending', text: 'Measuring.' };

  /** Feeds the active recoveries' progress (their `taken_at` and the summed `bytes_recovered`). */
  pushActive(takenAt: number, recovered: number): void {
    this.pace.push(takenAt, recovered);
  }

  /** Evaluates the model and, when it has an estimate, adds it as a sample taken at `nowMs`. */
  update(nowMs: number, facts: PlannedFacts, active: ActiveFacts | null, limits: RecoveryLimits | null): PlannedEta {
    const eta = plannedEta(facts, active, { rate: this.pace.rate, spread: this.pace.spread }, limits);
    if (eta.kind === 'estimate') this.tracker.pushRange(nowMs, eta.lowMs, eta.highMs);
    else if (eta.kind === 'nothing' || eta.kind === 'blocked') this.tracker.reset();
    this.eta = eta;
    return eta;
  }

  /** The range to show at `nowMs`: null until three samples exist or while there is no estimate. */
  range(nowMs: number): EstimateRange | null {
    return this.eta.kind === 'estimate' ? this.tracker.range(nowMs) : null;
  }
}

/** The hint of the time-to-balance figure: what the range is made of. */
export function plannedEtaHint(eta: PlannedEta, samples: number | null): string {
  const base =
    'The time until the planned moves are done (the ones running now included), shown as a range, never one number. ' +
    'The range is the margin of the model plus the spread between the successive estimates, and it narrows as moves finish. ';
  if (eta.kind !== 'estimate') {
    return base + (eta.kind === 'nothing' ? 'Nothing is planned.' : eta.text);
  }
  const pct = Math.round(eta.spread * 100);
  const how =
    eta.basis === 'measured'
      ? `Basis: the speed measured over the running recoveries; margin on the copy time +-${pct} %${samples !== null && samples >= MIN_PACE_SAMPLES ? ` (the variation of the last ${samples} measurements, at least 5 %)` : ' (not enough measurements yet to show less)'}, plus ${OVERHEAD_LOW_S}-${OVERHEAD_HIGH_S} s per move still waiting. `
      : `Basis: the recovery limits (indices.recovery.max_bytes_per_sec is shared by the moves leaving one node, ${OVERHEAD_LOW_S}-${OVERHEAD_HIGH_S} s are added per move); margin on the copy time +-${pct} %, which is what a single large move showed on a real cluster. The upper end also allows for cluster_concurrent_rebalance, which limits rebalancing moves cluster-wide. Once a move runs, the measured speed takes over. `;
  const sizes = 'Sizes are the store sizes of the last snapshot, a few percent above the bytes a recovery copies. ';
  const notes = eta.notes.length > 0 ? `Note: ${eta.notes.join('; ')}. ` : '';
  return base + how + sizes + notes + 'The real speed depends on disks, network, and load.';
}
