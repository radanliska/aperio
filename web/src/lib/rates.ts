/**
 * Pure logic of the "Rates" view: rate formatting with a unit, null handling, query building,
 * sparkline geometry over series with gaps, bar widths, and the notes shown while rates are not
 * known yet. No DOM and no stores, so it can be unit tested on its own.
 */
import type { IndexRatesQuery } from '../api-types/IndexRatesQuery';
import type { RatesPoint } from '../api-types/RatesPoint';
import type { RatesQuery } from '../api-types/RatesQuery';
import { EM_DASH } from './format';
import { defaultDirFor, type SortDir, type SortKind } from './sorting';
import { resolveSub } from './subtabs';

/** Sort keys of the busiest list (`backing` exists for data streams only). */
export type RateSortKey = 'name' | 'indexing' | 'search' | 'docs' | 'size' | 'backing';
export type NodeRateSortKey = 'name' | 'indexing' | 'search' | 'share' | 'deviation';
export type RateScope = 'indices' | 'datastreams';
/** The two sections of the Rates screen: `#/c/<id>/ops/rates/nodes` and `.../indices`. */
export type RatesSub = 'nodes' | 'indices';
export const RATES_SUBS: readonly RatesSub[] = ['nodes', 'indices'];

/** The kind of a sort key: text starts ascending, numbers descending. */
export const rateSortKind = (key: string): SortKind => (key === 'name' ? 'text' : 'number');

export const BUSIEST_LIMIT = 100;

/** A count with a `k` or `M` suffix: `950`, `1.2k`, `12k`, `3.4M`. */
export function compactCount(n: number): string {
  const abs = Math.abs(n);
  if (abs < 1000) return String(Math.round(n));
  if (abs < 10_000) return `${(n / 1000).toFixed(1)}k`;
  if (abs < 1_000_000) return `${Math.round(n / 1000)}k`;
  if (abs < 10_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  return `${Math.round(n / 1_000_000)}M`;
}

/**
 * A rate per second with its unit, for example `1.2k docs/s`. A dash while unknown (first
 * sample, counter reset, new index), `0 docs/s` for none, `<0.1 docs/s` for a trickle, and one
 * decimal below 10.
 */
export function formatRateUnit(perS: number | null | undefined, unit: string): string {
  if (perS === null || perS === undefined || !Number.isFinite(perS) || perS < 0) return EM_DASH;
  if (perS === 0) return `0 ${unit}/s`;
  if (perS < 0.1) return `<0.1 ${unit}/s`;
  if (perS < 10) return `${perS.toFixed(1)} ${unit}/s`;
  return `${compactCount(perS)} ${unit}/s`;
}

/** A rate per second without a unit (for a column that says `/s` in its header): `0`, `<0.1`, `3.4`, `1.2k`; a dash while unknown. */
export function formatBareRate(perS: number | null | undefined): string {
  if (perS === null || perS === undefined || !Number.isFinite(perS) || perS < 0) return EM_DASH;
  if (perS === 0) return '0';
  if (perS < 0.1) return '<0.1';
  if (perS < 10) return perS.toFixed(1);
  return compactCount(perS);
}

export const formatDocsRate = (perS: number | null | undefined) => formatRateUnit(perS, 'docs');
export const formatQueryRate = (perS: number | null | undefined) => formatRateUnit(perS, 'queries');
export const formatGetRate = (perS: number | null | undefined) => formatRateUnit(perS, 'gets');
export const formatDeleteRate = (perS: number | null | undefined) => formatRateUnit(perS, 'deletes');

/** A signed percent: `+25%`, `-10%`, `0%`; a dash while unknown. */
export function formatDeviation(pct: number | null | undefined): string {
  if (pct === null || pct === undefined || !Number.isFinite(pct)) return EM_DASH;
  const r = Math.round(pct);
  return r > 0 ? `+${r}%` : `${r}%`;
}

/** A share in percent: one decimal below 10, whole above; a dash while unknown. */
export function formatShare(pct: number | null | undefined): string {
  if (pct === null || pct === undefined || !Number.isFinite(pct)) return EM_DASH;
  return pct < 10 ? `${pct.toFixed(1)}%` : `${Math.round(pct)}%`;
}

/** Words for a deviation, so the sign is not the only carrier of the meaning. */
export function deviationWord(pct: number | null | undefined): string {
  if (pct === null || pct === undefined || !Number.isFinite(pct)) return 'unknown';
  if (pct >= 50) return 'well above the average';
  if (pct >= 10) return 'above the average';
  if (pct <= -50) return 'well below the average';
  if (pct <= -10) return 'below the average';
  return 'about the average';
}

/** Bar width in percent of `max`, clamped to 0..100; 0 for an unknown value or no maximum. */
export function rateBarWidth(rate: number | null | undefined, max: number): number {
  if (rate === null || rate === undefined || !Number.isFinite(rate) || !(max > 0)) return 0;
  return Math.max(0, Math.min(100, (rate / max) * 100));
}

/** The largest known value, 0 when there is none. */
export function maxRate(values: ReadonlyArray<number | null | undefined>): number {
  let m = 0;
  for (const v of values) if (v !== null && v !== undefined && Number.isFinite(v) && v > m) m = v;
  return m;
}

// ---------------------------------------------------------------- notes

/** Shown while the server has only one sample of the counters. */
export const WAIT_NOTE = 'Rates appear after the second refresh.';

/** The note under the toolbar: empty once rates exist. */
export function sampleNote(sampleCount: number): string {
  return sampleCount < 2 ? WAIT_NOTE : '';
}

/** `Averaged over 28 s of samples` or the waiting note. */
export function windowText(windowSeconds: number | null | undefined): string {
  if (windowSeconds === null || windowSeconds === undefined || windowSeconds <= 0) return WAIT_NOTE;
  return `Averaged over about ${Math.round(windowSeconds)} s.`;
}

// ---------------------------------------------------------------- query

export interface BusiestState {
  scope: RateScope;
  sort: RateSortKey;
  dir: SortDir;
  q: string;
}

export function initialBusiestState(): BusiestState {
  return { scope: 'indices', sort: 'indexing', dir: defaultDirFor('number'), q: '' };
}

/** The node rows: order and name filter (server side). */
export interface NodeRatesState {
  sort: NodeRateSortKey;
  dir: SortDir;
  q: string;
}

export function initialNodeRatesState(): NodeRatesState {
  return { sort: 'indexing', dir: defaultDirFor('number'), q: '' };
}

/** Query of `GET rates`: an empty node filter is left out. */
export function buildNodesQuery(s: NodeRatesState): Record<string, string> {
  const q: RatesQuery = { sort: s.sort, dir: s.dir, q: s.q.trim() || null };
  const out: Record<string, string> = { sort: q.sort ?? 'indexing', dir: q.dir ?? 'desc' };
  if (q.q) out['q'] = q.q;
  return out;
}

/** Route (below the cluster API base) of a scope. */
export function busiestPath(scope: RateScope): string {
  return scope === 'datastreams' ? 'rates/datastreams' : 'rates/indices';
}

/** Query of `GET rates/indices` and `rates/datastreams`: an empty name filter is left out. */
export function buildBusiestQuery(s: BusiestState): Record<string, string | number> {
  const q: IndexRatesQuery = { sort: s.sort, dir: s.dir, limit: BUSIEST_LIMIT, q: s.q.trim() || null };
  const out: Record<string, string | number> = { sort: q.sort ?? 'indexing', dir: q.dir ?? 'desc', limit: q.limit ?? BUSIEST_LIMIT };
  if (q.q) out['q'] = q.q;
  return out;
}

/** Route (below the cluster API base) of one index's rates. */
export function indexRatePath(name: string): string {
  return `rates/index/${encodeURIComponent(name)}`;
}

// ---------------------------------------------------------------- sparkline

export interface RateSpark {
  /** `points` attributes of SVG polylines, one per run of known values; a run of one is a dot. */
  lines: string[];
  dots: Array<{ x: number; y: number }>;
  max: number;
}

/** The history as one series per metric. */
export function seriesOf(history: readonly RatesPoint[], key: keyof Omit<RatesPoint, 't'>): Array<{ t: number; v: number | null }> {
  return history.map((p) => ({ t: p.t, v: p[key] }));
}

/** Polylines of a series scaled into `width` x `height` (y grows downwards); gaps split lines. */
export function rateSparkline(series: ReadonlyArray<{ t: number; v: number | null }>, width: number, height: number): RateSpark {
  const max = maxRate(series.map((p) => p.v));
  const known = series.filter((p) => p.v !== null);
  if (known.length === 0) return { lines: [], dots: [], max };
  const t0 = series[0]!.t;
  const span = Math.max(1, series[series.length - 1]!.t - t0);
  const pad = 2;
  const x = (t: number) => ((t - t0) / span) * (width - 2 * pad) + pad;
  const y = (v: number) => (max === 0 ? height - pad : height - pad - (v / max) * (height - 2 * pad));
  const lines: string[] = [];
  const dots: Array<{ x: number; y: number }> = [];
  let run: string[] = [];
  const flush = () => {
    if (run.length >= 2) lines.push(run.join(' '));
    run = [];
  };
  let runStart: { x: number; y: number } | null = null;
  for (const p of series) {
    if (p.v === null) {
      if (run.length === 1 && runStart) dots.push(runStart);
      flush();
      runStart = null;
      continue;
    }
    const px = x(p.t);
    const py = y(p.v);
    if (run.length === 0) runStart = { x: px, y: py };
    run.push(`${px.toFixed(1)},${py.toFixed(1)}`);
  }
  if (run.length === 1 && runStart) dots.push(runStart);
  flush();
  return { lines, dots, max };
}

/** Text alternative of a sparkline. */
export function rateSparkText(label: string, series: ReadonlyArray<{ t: number; v: number | null }>, unit: string): string {
  const known = series.filter((p) => p.v !== null);
  if (known.length < 2) return `${label} history: not enough samples yet`;
  const last = series[series.length - 1]!.v;
  return `${label} history: now ${formatRateUnit(last, unit)}, highest ${formatRateUnit(maxRate(series.map((p) => p.v)), unit)}`;
}

// ---------------------------------------------------------------- sub-tabs

export const RATES_SUB_KEY = 'ap.ratesSub';

/** The section to show: the one in the route, else the remembered one, else Nodes. */
export function resolveRatesSub(explicit: string | undefined, remembered: string | null): RatesSub {
  return resolveSub(RATES_SUBS, explicit, remembered, 'nodes');
}
