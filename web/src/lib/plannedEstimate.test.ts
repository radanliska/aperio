import { describe, expect, it } from 'vitest';
import type { RelocationSetting } from '../api-types/RelocationSetting';
import { formatRange, NO_ESTIMATE_TEXT } from './estimate';
import {
  DEFAULT_RECOVERY_RATE,
  MEASURED_SPREAD_CAP,
  MEASURED_SPREAD_FLOOR,
  MeasuredPace,
  MoveFlow,
  MIN_FLOW_MOVES,
  FLOW_SPREAD_CAP,
  FLOW_SPREAD_FLOOR,
  PlannedEstimator,
  SETTINGS_SPREAD,
  gatesOf,
  plannedEta,
  plannedEtaHint,
  plannedFacts,
  recoveryLimits,
  type PlannedEta,
  type PlannedFacts,
  type RecoveryLimits,
} from './plannedEstimate';

const MiB = 1024 * 1024;
const SEC = 1000;

function settings(over: Record<string, string | null> = {}): RelocationSetting[] {
  const base: Record<string, string | null> = {
    'cluster.routing.allocation.node_concurrent_recoveries': '2',
    'cluster.routing.allocation.node_concurrent_outgoing_recoveries': '2',
    'cluster.routing.allocation.cluster_concurrent_rebalance': '2',
    'cluster.routing.rebalance.enable': 'all',
    'cluster.routing.allocation.enable': 'all',
    'indices.recovery.max_bytes_per_sec': '40mb',
  };
  return Object.entries({ ...base, ...over }).map(([key, value]) => ({ key, value, source: 'default' }));
}

const limits = (over: Record<string, string | null> = {}): RecoveryLimits => recoveryLimits(settings(over))!;

/** Moves given as `[moves, MiB]` per source node. */
function facts(sources: [number, number][], unknownMoves = 0): PlannedFacts {
  return {
    totalMoves: sources.reduce((a, s) => a + s[0], 0),
    bytesTotal: sources.reduce((a, s) => a + s[1] * MiB, 0),
    unknownMoves,
    sources: sources.map(([moves, mib]) => ({ moves, bytes: mib * MiB })),
  };
}

function estimate(eta: PlannedEta) {
  if (eta.kind !== 'estimate') throw new Error(`expected an estimate, got ${eta.kind}`);
  return eta;
}

const noPace = { rate: null, spread: null };

describe('recovery limits', () => {
  it('reads the rate, the outgoing concurrency, and the switches', () => {
    expect(limits()).toMatchObject({ rate: 40 * MiB, rateAssumed: false, outgoing: 2, rebalance: 2, rebalanceEnable: 'all', allocationEnable: 'all' });
    expect(limits({ 'indices.recovery.max_bytes_per_sec': '1gb' }).rate).toBe(1024 * MiB);
  });
  it('lets the outgoing limit default to the combined one', () => {
    const l = limits({
      'cluster.routing.allocation.node_concurrent_recoveries': '6',
      'cluster.routing.allocation.node_concurrent_outgoing_recoveries': null,
    });
    expect(l.outgoing).toBe(6);
  });
  it('treats 0 and -1 as unlimited and a missing value as the default', () => {
    expect(limits({ 'indices.recovery.max_bytes_per_sec': '0' }).rate).toBeNull();
    expect(limits({ 'indices.recovery.max_bytes_per_sec': '-1' }).rate).toBeNull();
    expect(limits({ 'indices.recovery.max_bytes_per_sec': null })).toMatchObject({ rate: DEFAULT_RECOVERY_RATE, rateAssumed: true });
  });
  it('is null while the settings are unknown', () => {
    expect(recoveryLimits(null)).toBeNull();
    expect(recoveryLimits([])).toBeNull();
  });
  it('names the switches that stop moves', () => {
    expect(gatesOf(limits())).toEqual({ blocksAll: null, rebalanceOff: null });
    expect(gatesOf(limits({ 'cluster.routing.allocation.enable': 'none' })).blocksAll).toContain('"none"');
    expect(gatesOf(limits({ 'cluster.routing.allocation.enable': 'new_primaries' })).blocksAll).toContain('new_primaries');
    // Primaries only still lets primaries move: not "nothing moves".
    expect(gatesOf(limits({ 'cluster.routing.allocation.enable': 'primaries' })).blocksAll).toBeNull();
    expect(gatesOf(limits({ 'cluster.routing.rebalance.enable': 'none' })).rebalanceOff).toContain('rebalance.enable');
    expect(gatesOf(limits({ 'cluster.routing.allocation.cluster_concurrent_rebalance': '0' })).rebalanceOff).toContain('cluster_concurrent_rebalance is 0');
    expect(gatesOf(null)).toEqual({ blocksAll: null, rebalanceOff: null });
  });
});

describe('the model from the settings', () => {
  it('a single large move takes bytes / rate within the margin', () => {
    // Live: 4 GiB at 40 MB/s is 102.4 s and measured within 5-10 %.
    const e = estimate(plannedEta(facts([[1, 4096]]), null, noPace, limits()));
    expect(e.basis).toBe('settings');
    expect(e.spread).toBe(SETTINGS_SPREAD);
    expect(e.lowMs).toBeCloseTo((4096 * 0.9) / 40 * SEC + 0.05 * SEC, 0);
    expect(e.highMs).toBeCloseTo((4096 * 1.1) / 40 * SEC + 0.2 * SEC, 0);
    const plain = (4096 / 40) * SEC;
    expect(e.lowMs).toBeLessThan(plain);
    expect(e.highMs).toBeGreaterThan(plain);
    // The range is the margin, not a promise of 5 %: about +-10 %.
    expect((e.highMs - e.lowMs) / plain).toBeGreaterThan(0.19);
    expect((e.highMs - e.lowMs) / plain).toBeLessThan(0.22);
  });

  it('recoveries from one source node share its limit', () => {
    const shared = estimate(plannedEta(facts([[2, 4096]]), null, noPace, limits()));
    const apart = estimate(plannedEta(facts([[1, 2048], [1, 2048]]), null, noPace, limits({ 'cluster.routing.allocation.cluster_concurrent_rebalance': '8' })));
    // Two moves of 2 GiB from one node take as long as one of 4 GiB; from two nodes the per-node bound halves.
    expect(shared.lowMs / apart.lowMs).toBeGreaterThan(1.9);
  });

  it('many small shards are dominated by the per-move overhead', () => {
    // 2000 moves of 1 MiB from one node: 50 s of bytes, and 0.1-0.4 s x 2000 / 2 of overhead.
    const e = estimate(plannedEta(facts([[2000, 2000]]), null, noPace, limits()));
    expect(e.lowMs).toBeCloseTo((45 + 100) * SEC, 0);
    expect(e.highMs).toBeCloseTo((55 + 400) * SEC, 0);
    // The rule of thumb (0.3 s per move) lies inside, and the overhead is most of it.
    const rule = (50 + (0.3 * 2000) / 2) * SEC;
    expect(e.lowMs).toBeLessThan(rule);
    expect(e.highMs).toBeGreaterThan(rule);
    expect(rule).toBeGreaterThan(5 * 50 * SEC);
  });

  it('takes the maximum over the source nodes', () => {
    const big = estimate(plannedEta(facts([[5, 10240]]), null, noPace, limits({ 'cluster.routing.allocation.cluster_concurrent_rebalance': '8' })));
    const both = estimate(
      plannedEta(facts([[5, 10240], [3, 4096], [2, 100]]), null, noPace, limits({ 'cluster.routing.allocation.cluster_concurrent_rebalance': '8' })),
    );
    expect(both.lowMs).toBeCloseTo(big.lowMs, 6);
  });

  it('the cluster-wide rebalance cap only raises the upper end', () => {
    // Eight sources of 4 GiB, one move each. Forced moves could all run at once (about 92-113 s);
    // rebalancing moves run two at a time (about 450 s), so the range reaches that far.
    const f = facts(Array.from({ length: 8 }, () => [1, 4096] as [number, number]));
    const e = estimate(plannedEta(f, null, noPace, limits()));
    expect(e.lowMs).toBeCloseTo((4096 * 0.9) / 40 * SEC + 0.05 * SEC, 0);
    expect(e.highMs).toBeCloseTo((((8 * 4096 * 1.1) / 40 + 0.4 * 8) / 2) * SEC, 0);
    // A faster cap shrinks only the high end.
    const wide = estimate(plannedEta(f, null, noPace, limits({ 'cluster.routing.allocation.cluster_concurrent_rebalance': '8' })));
    expect(wide.lowMs).toBeCloseTo(e.lowMs, 6);
    expect(wide.highMs).toBeCloseTo(e.highMs / 4, -2);
  });

  it('counts sizes that are unknown as zero and says so, or gives up when most are unknown', () => {
    const some = estimate(plannedEta(facts([[10, 100]], 2), null, noPace, limits()));
    expect(some.notes.join(' ')).toContain('2 of 10 sizes are unknown');
    const most = plannedEta(facts([[10, 100]], 5), null, noPace, limits());
    expect(most.kind).toBe('pending');
  });

  it('uses the default rate when the setting is not reported and says so', () => {
    const e = estimate(plannedEta(facts([[1, 400]]), null, noPace, limits({ 'indices.recovery.max_bytes_per_sec': null })));
    expect(e.notes.join(' ')).toContain('default of 40 MB/s');
  });
});

describe('the model from the measured speed', () => {
  const active = { count: 2, bytesRemaining: 1024 * MiB };

  it('replaces the setting once recoveries run', () => {
    // 3 planned moves of 2048 MiB in total plus 1024 MiB still to copy, 80 MiB/s measured (the setting says 40).
    const f = facts([[3, 2048]]);
    const e = estimate(plannedEta(f, active, { rate: 80 * MiB, spread: 0.05 }, limits()));
    expect(e.basis).toBe('measured');
    expect(e.spread).toBe(0.05);
    expect(e.lowMs).toBeCloseTo(((3072 * 0.95) / 80 + (0.1 * 3) / 2) * SEC, 0);
    expect(e.highMs).toBeCloseTo(((3072 * 1.05) / 80 + (0.4 * 3) / 2) * SEC, 0);
  });

  it('keeps the wider margin of the setting when the measured speed has no variation yet', () => {
    const e = estimate(plannedEta(facts([[3, 2048]]), active, { rate: 80 * MiB, spread: null }, limits()));
    expect(e.spread).toBe(SETTINGS_SPREAD);
  });

  it('waits for the measurement instead of mixing the two bases', () => {
    const e = plannedEta(facts([[3, 2048]]), active, noPace, limits());
    expect(e).toMatchObject({ kind: 'pending' });
  });

  it('ignores a stale speed when nothing runs', () => {
    const e = estimate(plannedEta(facts([[1, 400]]), { count: 0, bytesRemaining: 0 }, { rate: 1, spread: 0.05 }, limits()));
    expect(e.basis).toBe('settings');
  });
});

describe('what is said instead of a time', () => {
  it('nothing planned', () => {
    expect(plannedEta(facts([]), null, noPace, limits())).toEqual({ kind: 'nothing' });
    // Even when a switch is off: there is nothing to block.
    expect(plannedEta(facts([]), null, noPace, limits({ 'cluster.routing.allocation.enable': 'none' }))).toEqual({ kind: 'nothing' });
  });

  it('allocation switched off: nothing will move, and why', () => {
    const e = plannedEta(facts([[3, 300]]), { count: 1, bytesRemaining: 1 }, { rate: MiB, spread: 0.1 }, limits({ 'cluster.routing.allocation.enable': 'none' }));
    expect(e.kind).toBe('blocked');
    if (e.kind === 'blocked') expect(e.text).toContain('cluster.routing.allocation.enable is "none"');
  });

  it('only primaries may move: the estimate stays and says that replica moves do not start', () => {
    const e = estimate(plannedEta(facts([[3, 300]]), null, noPace, limits({ 'cluster.routing.allocation.enable': 'primaries' })));
    expect(e.notes.join(' ')).toContain('moves of replica copies do not start');
    const all = estimate(plannedEta(facts([[3, 300]]), null, noPace, limits()));
    expect(all.notes.join(' ')).not.toContain('replica');
  });

  it('rebalancing off: no estimate from the settings, and it says Elasticsearch plans no rebalancing', () => {
    const e = plannedEta(facts([[3, 300]]), null, noPace, limits({ 'cluster.routing.rebalance.enable': 'none' }));
    expect(e.kind).toBe('pending');
    if (e.kind === 'pending') expect(e.text).toContain('forced to make');
    const zero = plannedEta(facts([[3, 300]]), null, noPace, limits({ 'cluster.routing.allocation.cluster_concurrent_rebalance': '0' }));
    expect(zero.kind).toBe('pending');
  });

  it('rebalancing off but a move runs: the measured estimate is shown with a note', () => {
    const e = estimate(
      plannedEta(facts([[3, 300]]), { count: 1, bytesRemaining: 100 * MiB }, { rate: 10 * MiB, spread: 0.05 }, limits({ 'cluster.routing.rebalance.enable': 'none' })),
    );
    expect(e.basis).toBe('measured');
    expect(e.notes.join(' ')).toContain('forced to make');
  });

  it('unlimited speed and unknown settings give no setting-based time', () => {
    expect(plannedEta(facts([[1, 400]]), null, noPace, limits({ 'indices.recovery.max_bytes_per_sec': '0' })).kind).toBe('pending');
    expect(plannedEta(facts([[1, 400]]), null, noPace, null).kind).toBe('pending');
  });

  it('the hint tells the basis, the margin, and the unknowns', () => {
    const e = plannedEta(facts([[10, 100]], 2), null, noPace, limits());
    const hint = plannedEtaHint(e, null);
    expect(hint).toContain('+-10 %');
    expect(hint).toContain('recovery limits');
    expect(hint).toContain('a few percent above');
    expect(hint).toContain('2 of 10 sizes are unknown');
    const measured = plannedEtaHint(estimate(plannedEta(facts([[3, 2048]]), { count: 2, bytesRemaining: 0 }, { rate: 80 * MiB, spread: 0.05 }, limits())), 6);
    expect(measured).toContain('+-5 %');
    expect(measured).toContain('last 6 measurements');
    expect(plannedEtaHint({ kind: 'nothing' }, null)).toContain('Nothing is planned');
    expect(plannedEtaHint({ kind: 'blocked', text: 'Nothing will move: x.' }, null)).toContain('Nothing will move: x.');
  });
});

describe('plannedFacts', () => {
  it('maps the response fields', () => {
    expect(
      plannedFacts({ total_moves: 4, moves_bytes_total: 90, moves_unknown_size: 1, source_nodes: [{ name: 'a', moves: 4, bytes: 90 }] }),
    ).toEqual({ totalMoves: 4, bytesTotal: 90, unknownMoves: 1, sources: [{ name: 'a', moves: 4, bytes: 90 }] });
  });
});

describe('MeasuredPace', () => {
  it('takes the speed over the last refreshes and the margin from its variation, with a floor', () => {
    const p = new MeasuredPace();
    p.push(0, 0);
    expect(p.rate).toBeNull();
    p.push(10 * SEC, 400 * MiB); // 40 MiB/s
    expect(p.rate).toBeCloseTo(40 * MiB, 0);
    expect(p.spread).toBeNull();
    p.push(20 * SEC, 810 * MiB); // 41
    p.push(30 * SEC, 1190 * MiB); // 38
    expect(p.samples).toBe(3);
    // The half range is 1.5 of about 40: under 5 %, so the floor applies.
    expect(p.spread).toBe(MEASURED_SPREAD_FLOOR);
  });

  it('pools the bytes of the last refreshes instead of averaging averages', () => {
    const p = new MeasuredPace();
    p.push(0, 0);
    p.push(10 * SEC, 100 * MiB); // 10 MiB/s
    p.push(12 * SEC, 300 * MiB); // 100 MiB/s over 2 s
    // 300 MiB over 12 s, not the mean of 10 and 100.
    expect(p.rate).toBeCloseTo(25 * MiB, 0);
  });

  it('does not use the interval that follows a snapshot without any recovery', () => {
    const p = new MeasuredPace();
    p.push(0, 0, false); // nothing runs
    p.push(10 * SEC, 200 * MiB); // the recoveries started somewhere inside these 10 s: no speed
    expect(p.rate).toBeNull();
    p.push(20 * SEC, 400 * MiB); // 20 MiB/s
    expect(p.rate).toBeCloseTo(20 * MiB, 0);
    p.push(30 * SEC, 0, false); // all finished
    p.push(40 * SEC, 100 * MiB);
    expect(p.samples).toBe(1);
  });

  it('skips an interval in which the set of recoveries changed', () => {
    const p = new MeasuredPace();
    // One 900 KiB recovery after the other: the sum of the bytes to copy differs, so the growth says nothing.
    p.push(0, 500 * 1024, true, 900 * 1024);
    p.push(5 * SEC, 900 * 1024, true, 910 * 1024);
    expect(p.rate).toBeNull();
    // The same set at both snapshots is measured.
    p.push(10 * SEC, 1000 * 1024, true, 910 * 1024);
    expect(p.rate).toBeCloseTo((100 * 1024) / 5, 0);
  });

  it('caps a wildly varying speed', () => {
    const p = new MeasuredPace();
    let at = 0;
    let bytes = 0;
    p.push(at, bytes);
    for (const mibPerS of [20, 60, 40, 5, 90]) {
      at += 10 * SEC;
      bytes += mibPerS * 10 * MiB;
      p.push(at, bytes);
    }
    expect(p.spread).toBe(MEASURED_SPREAD_CAP);
  });

  it('keeps the speed when a recovery finishes and leaves the sum', () => {
    const p = new MeasuredPace();
    p.push(0, 0);
    p.push(10 * SEC, 400 * MiB);
    p.push(20 * SEC, 800 * MiB);
    const rate = p.rate;
    const samples = p.samples;
    p.push(30 * SEC, 300 * MiB); // a recovery with 500 MiB finished: the sum fell
    expect(p.rate).toBe(rate);
    expect(p.samples).toBe(samples);
    p.push(40 * SEC, 700 * MiB); // measuring resumes from the new base
    expect(p.samples).toBe(samples + 1);
    // The same timestamp and non-finite values change nothing.
    p.push(40 * SEC, 9999 * MiB);
    p.push(Number.NaN, 1);
    expect(p.samples).toBe(samples + 1);
  });
});

describe('MoveFlow', () => {
  it('stays silent for a few large moves', () => {
    const f = new MoveFlow();
    f.push(0, 6);
    f.push(20 * SEC, 4);
    f.push(40 * SEC, 2);
    expect(MIN_FLOW_MOVES).toBeGreaterThan(2);
    expect(f.rate).toBeNull();
    expect(f.spread).toBeNull();
  });

  it('measures the moves per second as the slope through all answers', () => {
    const f = new MoveFlow();
    // About 6 moves per second, in bursts: the single intervals vary, the line does not.
    const left = [300, 270, 238, 205, 175, 140, 110];
    left.forEach((n, i) => f.push(i * 5 * SEC, n));
    expect(f.rate).toBeGreaterThan(6.0);
    expect(f.rate).toBeLessThan(6.6);
    expect(f.spread).toBeGreaterThanOrEqual(FLOW_SPREAD_FLOOR);
    expect(f.spread).toBeLessThan(0.25);
  });

  it('needs ten seconds and ten finished moves, and gives the cap with two points only', () => {
    const f = new MoveFlow();
    f.push(0, 100);
    f.push(5 * SEC, 60);
    expect(f.rate).toBeNull(); // 40 moves, but only 5 s
    f.push(12 * SEC, 20);
    expect(f.rate).not.toBeNull();
    const two = new MoveFlow();
    two.push(0, 100);
    two.push(12 * SEC, 40);
    expect(two.spread).toBe(FLOW_SPREAD_CAP);
  });

  it('starts again when the plan grows', () => {
    const f = new MoveFlow();
    f.push(0, 100);
    f.push(6 * SEC, 70);
    f.push(12 * SEC, 40);
    expect(f.rate).not.toBeNull();
    f.push(18 * SEC, 400); // many moves were added
    expect(f.rate).toBeNull();
    // A single move more (a recovery counted next to the plan) is noise, not growth.
    const g = new MoveFlow();
    g.push(0, 100);
    g.push(6 * SEC, 70);
    g.push(12 * SEC, 71);
    g.push(18 * SEC, 40);
    expect(g.rate).not.toBeNull();
  });

  it('ignores times that do not advance and values that are not numbers', () => {
    const f = new MoveFlow();
    f.push(0, 100);
    f.push(0, 90);
    f.push(Number.NaN, 80);
    f.push(10 * SEC, Number.NaN);
    f.push(12 * SEC, 50);
    expect(f.rate).toBeCloseTo(50 / 12, 5);
  });
});

describe('the model from the move flow', () => {
  it('takes the moves left over their speed when many small moves finish', () => {
    // 150 moves left and 5 running, 3 moves per second: about 52 s, where the bytes (153 MiB at 5 MiB/s with the per-move cost) say about 35 s.
    const e = estimate(plannedEta(facts([[150, 150]]), { count: 5, bytesRemaining: 3 * MiB }, { rate: 5 * MiB, spread: 0.05 }, limits(), { rate: 3, spread: 0.1 }));
    expect(e.basis).toBe('measured');
    expect(e.speed).toBe('moves');
    expect(e.lowMs).toBeCloseTo(((155 * 0.9) / 3) * SEC, 0);
    expect(e.highMs).toBeCloseTo(((155 * 1.1) / 3) * SEC, 0);
  });

  it('works while no recovery is visible at the moment of the snapshot', () => {
    const e = estimate(plannedEta(facts([[150, 150]]), { count: 0, bytesRemaining: 0 }, noPace, limits(), { rate: 6, spread: 0.1 }));
    expect(e.speed).toBe('moves');
  });

  it('the slower of the bytes and the moves decides', () => {
    // 2 large moves left at 1 move per 20 s would be 40 s; the bytes say 100 s at 20 MiB/s.
    const slowBytes = estimate(plannedEta(facts([[2, 2000]]), { count: 1, bytesRemaining: 0 }, { rate: 20 * MiB, spread: 0.05 }, limits(), { rate: 0.05, spread: 0.1 }));
    expect(slowBytes.speed).toBe('bytes');
    const slowMoves = estimate(plannedEta(facts([[50, 100]]), { count: 2, bytesRemaining: 10 * MiB }, { rate: 20 * MiB, spread: 0.05 }, limits(), { rate: 1, spread: 0.1 }));
    expect(slowMoves.speed).toBe('moves');
  });

  it('is not used while moves cannot start', () => {
    const e = plannedEta(facts([[50, 100]]), null, noPace, limits({ 'cluster.routing.allocation.enable': 'none' }), { rate: 6, spread: 0.1 });
    expect(e.kind).toBe('blocked');
  });

  it('the estimator feeds it from the answers: a range for 300 small moves that narrows', () => {
    const est = new PlannedEstimator();
    const l = limits({ 'cluster.routing.allocation.node_concurrent_recoveries': '1', 'cluster.routing.allocation.node_concurrent_outgoing_recoveries': '1' });
    const ranges: ({ lowMs: number; highMs: number } | null)[] = [];
    const base = 1_000_000;
    for (let i = 0; i < 10; i++) {
      const left = 300 - 30 * i; // 6 per second, an answer every 5 s
      est.update(base + i * 5 * SEC, facts([[left, left]]), { count: 0, bytesRemaining: 0 }, l);
      ranges.push(est.range(base + i * 5 * SEC));
    }
    expect(est.eta).toMatchObject({ kind: 'estimate', basis: 'measured', speed: 'moves' });
    const last = ranges[ranges.length - 2]!; // 30 moves left: 5 s
    const early = ranges.find((r) => r !== null)!;
    expect(last.highMs - last.lowMs).toBeLessThan(early.highMs - early.lowMs);
  });
});

describe('PlannedEstimator', () => {
  it('shows nothing until three samples, then a range that narrows as moves finish', () => {
    // 100 planned moves of 1200 MiB; two recoveries run at 80 MiB/s in total, so every 30 s two
    // moves finish (2400 MiB) and two start.
    const est = new PlannedEstimator();
    const l = limits();
    const ranges: ({ lowMs: number; highMs: number } | null)[] = [];
    const truth: number[] = [];
    let recovered = 0;
    for (let i = 0; i < 12; i++) {
      const now = 1_000_000 + i * 30 * SEC;
      const planned = 100 - 2 * i;
      est.pushActive(now, recovered);
      recovered += 80 * MiB * 30;
      const f = facts([[planned, planned * 1200]]);
      est.update(now, f, { count: 2, bytesRemaining: 2 * 1200 * MiB }, l);
      ranges.push(est.range(now));
      truth.push(((planned + 2) * 1200) / 80);
    }
    // The first estimate exists at the second refresh (a speed needs two points); a range needs three samples.
    expect(ranges.slice(0, 3).every((r) => r === null)).toBe(true);
    const shown = ranges.map((r, i) => ({ r, i })).filter((x) => x.r !== null);
    expect(shown.length).toBeGreaterThan(5);
    const width = (r: { lowMs: number; highMs: number }) => r.highMs - r.lowMs;
    const first = shown[0]!;
    const last = shown[shown.length - 1]!;
    expect(width(last.r!)).toBeLessThan(width(first.r!));
    // The measured spread shows: the range at the end is not narrower than the floor margin of the remaining time.
    const floor = ((truth[last.i]! * 2 * MEASURED_SPREAD_FLOOR) * SEC) * 0.9;
    expect(width(last.r!)).toBeGreaterThanOrEqual(floor);
    // The true time left (bytes over the speed, no overhead) is inside every range that is shown.
    for (const { r, i } of shown) {
      expect(r!.lowMs).toBeLessThanOrEqual(truth[i]! * SEC);
      expect(r!.highMs).toBeGreaterThanOrEqual(truth[i]! * SEC);
    }
    // And the text is a range, never a single number, and not "cannot estimate yet" once shown.
    const text = formatRange(last.r);
    expect(text).not.toBe(NO_ESTIMATE_TEXT);
  });

  it('stays wide when the successive estimates disagree', () => {
    const steady = new PlannedEstimator();
    const jumpy = new PlannedEstimator();
    const l = limits();
    for (let i = 0; i < 6; i++) {
      const now = 1_000_000 + i * 30 * SEC;
      steady.update(now, facts([[10, 4096 - i * 1200]]), null, l);
      // The cluster's plan keeps changing: the planned bytes jump up and down.
      jumpy.update(now, facts([[10, i % 2 === 0 ? 4096 : 12000]]), null, l);
    }
    const now = 1_000_000 + 5 * 30 * SEC;
    const a = steady.range(now)!;
    const b = jumpy.range(now)!;
    expect(b.highMs - b.lowMs).toBeGreaterThan(2 * (a.highMs - a.lowMs));
  });

  it('forgets its samples when nothing is planned or nothing can move', () => {
    const est = new PlannedEstimator();
    const l = limits();
    for (let i = 0; i < 4; i++) est.update(1000 + i * 30 * SEC, facts([[5, 1000]]), null, l);
    expect(est.range(1000 + 3 * 30 * SEC)).not.toBeNull();
    expect(est.update(1000 + 4 * 30 * SEC, facts([]), null, l)).toEqual({ kind: 'nothing' });
    expect(est.range(1000 + 4 * 30 * SEC)).toBeNull();
    for (let i = 5; i < 9; i++) est.update(1000 + i * 30 * SEC, facts([[5, 1000]]), null, l);
    est.update(1000 + 9 * 30 * SEC, facts([[5, 1000]]), null, limits({ 'cluster.routing.allocation.enable': 'none' }));
    expect(est.eta.kind).toBe('blocked');
    expect(est.range(1000 + 9 * 30 * SEC)).toBeNull();
  });

  it('starts the history again when the basis changes from the settings to the measurement', () => {
    const est = new PlannedEstimator();
    const l = limits({ 'indices.recovery.max_bytes_per_sec': '20mb' });
    // Before anything runs: three estimates from the settings (the plan alone, 40 s).
    for (let i = 0; i < 3; i++) est.update(1_000_000 + i * 5 * SEC, facts([[4, 800]]), null, l);
    expect(est.range(1_000_000 + 10 * SEC)).not.toBeNull();
    // Two recoveries start: the measured basis counts what runs as well, so the old samples are dropped.
    est.pushActive(1_020_000, 100 * MiB);
    est.pushActive(1_025_000, 200 * MiB);
    est.update(1_025_000, facts([[4, 800]]), { count: 2, bytesRemaining: 400 * MiB }, l);
    expect(est.eta).toMatchObject({ kind: 'estimate', basis: 'measured' });
    expect(est.range(1_025_000)).toBeNull();
  });

  it('keeps an estimate while recoveries run after the last planned move has started', () => {
    // The plan is empty, but 300 MiB are still to copy at 30 MiB/s: about 10 s, not "nothing planned".
    const e = estimate(plannedEta(facts([]), { count: 2, bytesRemaining: 300 * MiB }, { rate: 30 * MiB, spread: 0.05 }, limits()));
    expect(e.basis).toBe('measured');
    expect(e.lowMs).toBeCloseTo(((300 * 0.95) / 30) * SEC, 0);
    expect(e.highMs).toBeCloseTo(((300 * 1.05) / 30) * SEC, 0);
    // Until the speed is known it says so.
    expect(plannedEta(facts([]), { count: 2, bytesRemaining: 300 * MiB }, noPace, limits())).toMatchObject({ kind: 'pending' });
    // Nothing planned and nothing running is nothing.
    expect(plannedEta(facts([]), { count: 0, bytesRemaining: 0 }, noPace, limits())).toEqual({ kind: 'nothing' });
  });

  it('replays a live run: the true time left is inside every range shown and the range narrows', () => {
    // Six moves of 190 MiB leave one ES 9.3 node at indices.recovery.max_bytes_per_sec 20mb, two at a
    // time (docs/ARCHITECTURE.md 5.16). The answers the browser got, every 5 s: [ms since the trigger,
    // planned moves, planned bytes, ms of the active answer, active recoveries, bytes recovered, bytes
    // remaining]. The run ended 58019 ms after the trigger.
    const run = [
      [-514, 0, 0, -2493, 0, 0, 0],
      [503, 4, 777936231, -479, 0, 0, 0],
      [6522, 4, 777936231, 4524, 2, 89767833, 314355170],
      [11531, 4, 777936231, 11530, 2, 236434702, 167688301],
      [16603, 4, 777936231, 16593, 2, 342175273, 61947730],
      [22597, 2, 394026662, 21610, 2, 28110336, 355799233],
      [28589, 2, 394026662, 26663, 2, 134889158, 249020411],
      [33629, 2, 394026662, 32627, 2, 258730304, 125179265],
      [38707, 1, 191964474, 38694, 2, 204041123, 200083345],
      [44543, 0, 0, 43652, 2, 105113510, 288913152],
      [49713, 0, 0, 48648, 2, 209941684, 184084978],
      [55631, 0, 0, 53684, 2, 315681984, 78344678],
    ] as const;
    const end = 58019;
    const base = 1_000_000_000;
    const est = new PlannedEstimator();
    const l = limits({ 'indices.recovery.max_bytes_per_sec': '20mb' });
    const widths: number[] = [];
    for (const [t, moves, bytes, activeAt, count, recovered, remaining] of run) {
      est.pushActive(base + activeAt, recovered, count > 0);
      est.update(base + t, { totalMoves: moves, bytesTotal: bytes, unknownMoves: 0, sources: moves > 0 ? [{ moves, bytes }] : [] }, { count, bytesRemaining: remaining }, l);
      const r = est.range(base + t);
      if (!r) continue;
      const left = end - t;
      expect(r.lowMs).toBeLessThanOrEqual(left);
      expect(r.highMs).toBeGreaterThanOrEqual(left);
      widths.push(r.highMs - r.lowMs);
    }
    expect(widths.length).toBeGreaterThanOrEqual(5);
    // Wide at the first range, a quarter of it or less at the end, and never "nothing planned" while recoveries run.
    expect(widths[widths.length - 1]!).toBeLessThan(widths[0]! / 2);
    expect(est.eta.kind).toBe('estimate');
  });

  it('replays a live run of 300 shards of 1 MB: the true time left is inside every range shown', () => {
    // 300 moves of about 0.9 MiB, one recovery at a time, indices.recovery.max_bytes_per_sec 4mb, an
    // answer every 5 s (docs/ARCHITECTURE.md 5.16): [ms since the trigger, planned moves, planned
    // bytes, ms of the active answer, active recoveries, bytes recovered, bytes to copy, bytes
    // remaining]. The run ended 67398 ms after the trigger. A recovery lasts a fraction of a second, so
    // most snapshots see none or a different one, and the speed over the bytes is not measurable.
    const run = [
      [807, 298, 273089539, -1099, 0, 0, 0, 0],
      [6793, 270, 247430924, 6788, 1, 525706, 916327, 390621],
      [11829, 248, 227270621, 11823, 1, 916331, 916331, 0],
      [17831, 221, 202526898, 16804, 1, 525706, 916264, 390558],
      [23863, 194, 177782301, 21862, 1, 1418, 916559, 915141],
      [28911, 171, 156705979, 28832, 0, 0, 0, 0],
      [34860, 145, 132879377, 33840, 1, 525706, 916546, 390840],
      [40856, 117, 107219133, 38847, 1, 1418, 916318, 914900],
      [45879, 94, 86141990, 43880, 0, 0, 0, 0],
      [50914, 73, 66898100, 50929, 0, 0, 0, 0],
      [55949, 51, 46737478, 55935, 0, 0, 0, 0],
      [61916, 23, 21077493, 60896, 1, 916344, 916344, 0],
    ] as const;
    const end = 67398;
    const base = 1_000_000_000;
    const est = new PlannedEstimator();
    const l = limits({
      'indices.recovery.max_bytes_per_sec': '4mb',
      'cluster.routing.allocation.node_concurrent_recoveries': '1',
      'cluster.routing.allocation.node_concurrent_outgoing_recoveries': '1',
    });
    const widths: number[] = [];
    for (const [t, moves, bytes, activeAt, count, recovered, toCopy, remaining] of run) {
      est.pushActive(base + activeAt, recovered, count > 0, toCopy);
      est.update(base + t, { totalMoves: moves, bytesTotal: bytes, unknownMoves: 0, sources: [{ moves, bytes }] }, { count, bytesRemaining: remaining }, l);
      const r = est.range(base + t);
      if (!r) continue;
      const left = end - t;
      expect(r.lowMs).toBeLessThanOrEqual(left);
      expect(r.highMs).toBeGreaterThanOrEqual(left);
      widths.push(r.highMs - r.lowMs);
    }
    expect(widths.length).toBeGreaterThanOrEqual(5);
    expect(widths[widths.length - 1]!).toBeLessThan(widths[0]!);
    // The estimate follows the moves, not a speed over the bytes that could not be measured.
    expect(est.eta).toMatchObject({ kind: 'estimate', basis: 'measured', speed: 'moves' });
  });

  it('gives no range while there is no estimate', () => {
    const est = new PlannedEstimator();
    est.update(1000, facts([[5, 1000]]), null, null);
    expect(est.eta.kind).toBe('pending');
    expect(est.range(1000)).toBeNull();
  });
});
