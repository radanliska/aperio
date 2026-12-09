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
const MAX_PACE_SAMPLES = 6;
/** The move flow needs at least this many finished moves over at least this many seconds. */
export const MIN_FLOW_MOVES = 10;
export const MIN_FLOW_SECONDS = 10;
const MAX_FLOW_SAMPLES = 12;
/** Narrowest and widest margin on the time from the move flow. */
export const FLOW_SPREAD_FLOOR = 0.1;
export const FLOW_SPREAD_CAP = 0.5;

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
 * refreshes. The speed is the bytes of the last few refreshes over their time (not an average of
 * averages, and not a smoothing that lags behind a speed that settled), and the margin of the
 * measured estimate is how much the speed of the single refreshes varied over those, as a share of
 * the mean (none before three samples).
 *
 * Three kinds of interval are unusable and skipped, but the speed measured so far is kept: one in which
 * a recovery finished (it leaves the sum, so the sum falls), the one that follows a snapshot with no
 * recovery at all (the recoveries started somewhere inside that interval, so its length says nothing
 * about the copy time), and one in which the set of recoveries changed (the sum of the bytes to copy
 * differs: the growth of the sum then compares different recoveries; measured live with 1 MB shards,
 * where it gave 0.1 MB/s on a link that carried 4 MB/s). With many small moves almost every interval
 * is such a one, which is why `MoveFlow` exists.
 */
export class MeasuredPace {
  private lastAt: number | null = null;
  private lastBytes = 0;
  private lastCopy: number | null = null;
  private win: { dt: number; bytes: number }[] = [];

  /** Bytes per second over the last refreshes, or null until two usable samples exist. */
  get rate(): number | null {
    if (this.win.length === 0) return null;
    const dt = this.win.reduce((a, w) => a + w.dt, 0);
    return dt > 0 ? this.win.reduce((a, w) => a + w.bytes, 0) / dt : null;
  }

  /** Half the range of the recent speeds over their mean, between the floor and the cap; null with too few samples. */
  get spread(): number | null {
    if (this.win.length < MIN_PACE_SAMPLES) return null;
    const speeds = this.win.map((w) => w.bytes / w.dt);
    const mean = speeds.reduce((a, b) => a + b, 0) / speeds.length;
    if (mean <= 0) return null;
    const half = (Math.max(...speeds) - Math.min(...speeds)) / 2 / mean;
    return Math.min(MEASURED_SPREAD_CAP, Math.max(MEASURED_SPREAD_FLOOR, half));
  }

  /** The number of speed samples behind the spread. */
  get samples(): number {
    return this.win.length;
  }

  /** `running` is false for a snapshot without any recovery; `toCopy` is the sum of the bytes the recoveries have to copy. */
  push(takenAt: number, recovered: number, running = true, toCopy: number | null = null): void {
    if (!Number.isFinite(takenAt) || !Number.isFinite(recovered)) return;
    if (!running) {
      this.lastAt = null;
      return;
    }
    if (this.lastAt !== null && takenAt === this.lastAt) return;
    const sameSet = toCopy === null || this.lastCopy === null || toCopy === this.lastCopy;
    if (this.lastAt !== null && takenAt > this.lastAt && recovered >= this.lastBytes && sameSet) {
      this.win.push({ dt: (takenAt - this.lastAt) / 1000, bytes: recovered - this.lastBytes });
      if (this.win.length > MAX_PACE_SAMPLES) this.win.shift();
    }
    this.lastAt = takenAt;
    this.lastBytes = recovered;
    this.lastCopy = toCopy;
  }
}

/**
 * How fast moves leave the work: the planned moves plus the running ones, counted at every answer.
 * With many small shards a move costs a fixed time rather than bytes (`OVERHEAD_*` is only a range),
 * and a recovery is rarely running at the moment of a snapshot, so the speed over the bytes is
 * missing; the number of moves that disappeared over the last answers is measured instead, as the
 * slope of a line fitted through all of them (not as an average of single intervals). It is used only when at least
 * `MIN_FLOW_MOVES` moves finished over `MIN_FLOW_SECONDS`, so it stays silent for a few large moves.
 */
export class MoveFlow {
  private pts: { at: number; left: number }[] = [];

  /** Adds the number of moves left at `atMs`; a plan that grew starts the history again. */
  push(atMs: number, movesLeft: number): void {
    if (!Number.isFinite(atMs) || !Number.isFinite(movesLeft)) return;
    const last = this.pts[this.pts.length - 1];
    if (last && atMs <= last.at) return;
    if (last && movesLeft > last.left + Math.max(2, last.left * 0.05)) this.pts = [];
    this.pts.push({ at: atMs, left: movesLeft });
    while (this.pts.length > MAX_FLOW_SAMPLES) this.pts.shift();
  }

  reset(): void {
    this.pts = [];
  }

  private get window(): { moves: number; seconds: number } | null {
    if (this.pts.length < 2) return null;
    const first = this.pts[0]!;
    const last = this.pts[this.pts.length - 1]!;
    const moves = first.left - last.left;
    const seconds = (last.at - first.at) / 1000;
    return moves >= MIN_FLOW_MOVES && seconds >= MIN_FLOW_SECONDS ? { moves, seconds } : null;
  }

  /**
   * The line through the points (moves left over seconds): its slope is the speed and the scatter of
   * the points around it gives the error of the slope. Answers come in bursts, so single intervals
   * vary a lot while the line over all of them does not.
   */
  private fit(): { rate: number; se: number | null } | null {
    if (!this.window) return null;
    const n = this.pts.length;
    const t0 = this.pts[0]!.at;
    const xs = this.pts.map((p) => (p.at - t0) / 1000);
    const ys = this.pts.map((p) => p.left);
    const xm = xs.reduce((a, b) => a + b, 0) / n;
    const ym = ys.reduce((a, b) => a + b, 0) / n;
    const sxx = xs.reduce((a, x) => a + (x - xm) ** 2, 0);
    if (sxx <= 0) return null;
    const slope = xs.reduce((a, x, i) => a + (x - xm) * (ys[i]! - ym), 0) / sxx;
    if (slope >= 0) return null;
    if (n < 3) return { rate: -slope, se: null };
    const intercept = ym - slope * xm;
    const rss = xs.reduce((a, x, i) => a + (ys[i]! - (intercept + slope * x)) ** 2, 0);
    return { rate: -slope, se: Math.sqrt(rss / (n - 2) / sxx) };
  }

  /** Moves per second (the slope of the line), or null while too few moves finished. */
  get rate(): number | null {
    return this.fit()?.rate ?? null;
  }

  /** Twice the error of the slope as a share of the speed, between the floor and the cap (the cap with two points). */
  get spread(): number | null {
    const f = this.fit();
    if (!f) return null;
    return f.se === null ? FLOW_SPREAD_CAP : Math.min(FLOW_SPREAD_CAP, Math.max(FLOW_SPREAD_FLOOR, (2 * f.se) / f.rate));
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
      /** What the measured basis follows: the copied bytes, or how fast moves finish. */
      speed?: 'bytes' | 'moves';
      /** Margin on the byte time (a share, 0.1 is 10 %). */
      spread: number;
      /** Remarks the hint repeats. */
      notes: string[];
    };

/** The model's time left for `facts` (one evaluation, no history). */
export function plannedEta(facts: PlannedFacts, active: ActiveFacts | null, pace: Pace, limits: RecoveryLimits | null, flow: Pace = { rate: null, spread: null }): PlannedEta {
  const running = active !== null && active.count > 0;
  // Nothing waits, but recoveries still run: the time is what they have left to copy.
  if (facts.totalMoves <= 0 && !running) return { kind: 'nothing' };
  const gates = gatesOf(limits);
  if (gates.blocksAll && facts.totalMoves > 0) return { kind: 'blocked', text: `Nothing will move: ${gates.blocksAll}.` };
  if (facts.totalMoves > 0 && facts.unknownMoves * 2 >= facts.totalMoves) {
    return { kind: 'pending', text: 'The sizes of most planned moves are unknown (they are not in the last cluster snapshot), so no time can be estimated.' };
  }
  const notes: string[] = [];
  // Checked live (ES 9.3): with "primaries" a primary move runs at once, a replica move stays planned.
  if (limits && limits.allocationEnable.toLowerCase() === 'primaries') {
    notes.push('cluster.routing.allocation.enable is "primaries", so moves of replica copies do not start until it is changed (the time counts them anyway)');
  }
  if (facts.unknownMoves > 0) notes.push(`${facts.unknownMoves} of ${facts.totalMoves} sizes are unknown and count as zero`);
  // What was measured: the bytes of the running recoveries, and how fast moves finish.
  const byBytes =
    running && pace.rate !== null && pace.rate > 0
      ? (() => {
          const spread = pace.spread ?? SETTINGS_SPREAD;
          const lanes = Math.max(1, active.count);
          const bytes = facts.bytesTotal + active.bytesRemaining;
          return {
            spread,
            lowMs: ((bytes * (1 - spread)) / pace.rate + (OVERHEAD_LOW_S * facts.totalMoves) / lanes) * 1000,
            highMs: ((bytes * (1 + spread)) / pace.rate + (OVERHEAD_HIGH_S * facts.totalMoves) / lanes) * 1000,
          };
        })()
      : null;
  const byMoves =
    flow.rate !== null && flow.rate > 0
      ? (() => {
          const spread = flow.spread ?? FLOW_SPREAD_CAP;
          const left = facts.totalMoves + (active?.count ?? 0);
          return { spread, lowMs: ((left * (1 - spread)) / flow.rate) * 1000, highMs: ((left * (1 + spread)) / flow.rate) * 1000 };
        })()
      : null;
  if (byBytes || byMoves) {
    // The slower of the two is the bottleneck.
    const useMoves = byMoves !== null && (byBytes === null || byMoves.lowMs + byMoves.highMs > byBytes.lowMs + byBytes.highMs);
    const m = useMoves ? byMoves! : byBytes!;
    if (gates.rebalanceOff) notes.push(`rebalancing is off (${gates.rebalanceOff}), so these are moves Elasticsearch is forced to make`);
    return { kind: 'estimate', basis: 'measured', speed: useMoves ? 'moves' : 'bytes', spread: m.spread, notes, lowMs: m.lowMs, highMs: m.highMs };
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
  readonly flow = new MoveFlow();
  private basis: 'settings' | 'measured' | null = null;
  /** The last evaluation. */
  eta: PlannedEta = { kind: 'pending', text: 'Measuring.' };

  /** Feeds the active recoveries' progress (their `taken_at` and the summed `bytes_recovered`). */
  pushActive(takenAt: number, recovered: number, running = true, toCopy: number | null = null): void {
    this.pace.push(takenAt, recovered, running, toCopy);
  }

  /** Evaluates the model and, when it has an estimate, adds it as a sample taken at `nowMs`. */
  update(nowMs: number, facts: PlannedFacts, active: ActiveFacts | null, limits: RecoveryLimits | null): PlannedEta {
    this.flow.push(nowMs, facts.totalMoves + (active?.count ?? 0));
    const eta = plannedEta(facts, active, { rate: this.pace.rate, spread: this.pace.spread }, limits, { rate: this.flow.rate, spread: this.flow.spread });
    if (eta.kind === 'estimate') {
      // Estimates of the two bases predict the end differently (the plan alone, or the plan plus
      // what runs): their disagreement is not the uncertainty of one model, so history starts again.
      if (this.basis !== null && this.basis !== eta.basis) this.tracker.reset();
      this.basis = eta.basis;
      this.tracker.pushRange(nowMs, eta.lowMs, eta.highMs);
    } else if (eta.kind === 'nothing' || eta.kind === 'blocked') {
      this.tracker.reset();
      this.flow.reset();
      this.basis = null;
    }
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
    'The range is the margin of the model plus the spread between the successive estimates, and it narrows as moves finish. ' +
    'Measured live on Elasticsearch 9.3 (three runs: two of six large moves, one of 300 shards of 1 MB): every range shown contained the time left when it appeared, ' +
    'the range was 18-40 % of the time left until about 15 s before the end and 4-6 s wide after that, and it first appeared after 19-26 s (it needs three estimates, one per refresh of 5 s, from the first measurement). ';
  if (eta.kind !== 'estimate') {
    return base + (eta.kind === 'nothing' ? 'Nothing is planned.' : eta.text);
  }
  const pct = Math.round(eta.spread * 100);
  const how =
    eta.basis === 'measured' && eta.speed === 'moves'
      ? `Basis: how fast moves finished over the last answers (the moves left, as a line over time, which suits many small shards where the cost of a move is not its bytes); margin +-${pct} % (twice the error of that speed, at least ${Math.round(FLOW_SPREAD_FLOOR * 100)} %). `
      : eta.basis === 'measured'
        ? `Basis: the speed measured over the running recoveries; margin on the copy time +-${pct} %${samples !== null && samples >= MIN_PACE_SAMPLES ? ` (the variation of the last ${samples} measurements, at least 5 %)` : ' (not enough measurements yet to show less)'}, plus ${OVERHEAD_LOW_S}-${OVERHEAD_HIGH_S} s per move still waiting. `
      : `Basis: the recovery limits (indices.recovery.max_bytes_per_sec is shared by the moves leaving one node, ${OVERHEAD_LOW_S}-${OVERHEAD_HIGH_S} s are added per move); margin on the copy time +-${pct} %, which is what a single large move showed on a real cluster. The upper end also allows for cluster_concurrent_rebalance, which limits rebalancing moves cluster-wide. Once a move runs, the measured speed takes over. `;
  const sizes = 'Sizes are the store sizes of the last snapshot, a few percent above the bytes a recovery copies. ';
  const notes = eta.notes.length > 0 ? `Note: ${eta.notes.join('; ')}. ` : '';
  return base + how + sizes + notes + 'The real speed depends on disks, network, and load.';
}
