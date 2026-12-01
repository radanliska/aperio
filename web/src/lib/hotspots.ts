/**
 * Pure logic of the "Hot spots" view: tier and source wording, factors and ratios, bar and marker
 * positions, query building, input checks, and the notes shown while rates are not known yet.
 * No DOM and no stores, so it can be unit tested on its own.
 */
import type { CandidateSource } from '../api-types/CandidateSource';
import type { HotShardsQuery } from '../api-types/HotShardsQuery';
import { EM_DASH, formatInt } from './format';

export type PrimaryChoice = 'any' | 'true' | 'false';

export const SHARD_LIMITS: readonly number[] = [25, 50, 100];
export const DEFAULT_SHARD_LIMIT = 25;
/** Nodes listed before "show all". */
export const NODES_SHOWN = 20;

// ---------------------------------------------------------------- wording

/** `data_hot` to `hot`, and so on; a node without a tier role is `data`. */
export function tierLabel(tier: string): string {
  switch (tier) {
    case 'data_hot':
      return 'hot';
    case 'data_warm':
      return 'warm';
    case 'data_cold':
      return 'cold';
    case 'data_frozen':
      return 'frozen';
    case 'data_content':
      return 'content';
    default:
      return 'data';
  }
}

/** A heading for a tier group: `Hot tier`, `Data nodes without a tier role`. */
export function tierHeading(tier: string): string {
  return tier === 'data' ? 'Data nodes without a tier role' : `${tierLabel(tier).replace(/^./, (c) => c.toUpperCase())} tier`;
}

/** `3.1x`: one decimal below 10, whole above; a dash while unknown. */
export function formatRatio(r: number | null | undefined): string {
  if (r === null || r === undefined || !Number.isFinite(r)) return EM_DASH;
  return r < 10 ? `${r.toFixed(1)}x` : `${Math.round(r)}x`;
}

/** How many times `value` is the `reference`; null when the reference is missing or zero. */
export function factorOf(value: number | null | undefined, reference: number | null | undefined): number | null {
  if (value === null || value === undefined || reference === null || reference === undefined) return null;
  if (!Number.isFinite(value) || !Number.isFinite(reference) || reference <= 0) return null;
  return value / reference;
}

/** Words for a node compared to its tier average, so the number is not the only carrier. */
export function tierDeviationWord(pct: number | null | undefined): string {
  if (pct === null || pct === undefined || !Number.isFinite(pct)) return 'no comparison yet';
  if (pct >= 100) return 'at least double the tier average';
  if (pct >= 25) return 'above the tier average';
  if (pct <= -50) return 'well below the tier average';
  if (pct <= -25) return 'below the tier average';
  return 'about the tier average';
}

export function sourceLabel(source: string): string {
  switch (source) {
    case 'counter_change':
      return 'indices that indexed since the previous sample';
    case 'data_stream_write':
      return 'newest backing index of each data stream';
    case 'alias_write':
      return 'write index of each alias';
    default:
      return source.replace(/_/g, ' ');
  }
}

/** One line per source: what it offered and what was sampled, or why it is missing. */
export function sourceText(s: CandidateSource): string {
  const name = sourceLabel(s.source);
  if (!s.available) return s.source === 'counter_change' ? `${name}: needs a second sample` : `${name}: could not be read`;
  return `${name}: ${formatInt(s.used)} sampled of ${formatInt(s.found)}`;
}

/** The sentence that states the coverage of per-shard rates. Always shown. */
export function coverageText(candidates: number, capped: boolean, max: number): string {
  const base = `Per-shard rates exist only for the ${formatInt(candidates)} sampled candidate ${candidates === 1 ? 'index' : 'indices'}, not for every shard of the cluster.`;
  return capped ? `${base} More candidates were found than the limit of ${formatInt(max)}; the busiest were kept.` : base;
}

export function placementNote(note: string): string {
  switch (note) {
    case 'data_streams_unavailable':
      return 'The data stream list could not be read, so write indices were not checked for idle nodes.';
    case 'activity_unknown':
      return 'No indexing rates yet, so the newest backing index of every data stream was checked, active or not.';
    default:
      return note.replace(/_/g, ' ');
  }
}

/** `shard 3 (primary)`. */
export function shardKind(primary: boolean): string {
  return primary ? 'Primary' : 'Replica';
}

// ---------------------------------------------------------------- bars

/** Position in percent of a marker at `value` on a bar that ends at `max`, clamped to 0..100. */
export function markerPosition(value: number | null | undefined, max: number): number {
  if (value === null || value === undefined || !Number.isFinite(value) || !(max > 0)) return 0;
  return Math.max(0, Math.min(100, (value / max) * 100));
}

/** Bar width in percent of `max`, clamped to 0..100; 0 for an unknown value or no maximum. */
export function barPercent(value: number | null | undefined, max: number): number {
  return markerPosition(value, max);
}

/** The largest known number, 0 when there is none. */
export function maxOf(values: ReadonlyArray<number | null | undefined>): number {
  let m = 0;
  for (const v of values) if (v !== null && v !== undefined && Number.isFinite(v) && v > m) m = v;
  return m;
}

// ---------------------------------------------------------------- query and input

/** Query of `GET hotspots/shards`: the default `any` is left out. */
export function buildShardsQuery(primary: PrimaryChoice, limit: number): Record<string, string | number> {
  const q: HotShardsQuery = { limit: SHARD_LIMITS.includes(limit) ? limit : DEFAULT_SHARD_LIMIT, primary: primary === 'any' ? null : primary };
  const out: Record<string, string | number> = { limit: q.limit ?? DEFAULT_SHARD_LIMIT };
  if (q.primary) out['primary'] = q.primary;
  return out;
}

/** Query of `GET hotspots/skew`. */
export function buildSkewQuery(index: string): Record<string, string> {
  return { index: index.trim() };
}

/**
 * Why `text` cannot be sent as an exact index name, or null when it can: the server accepts one
 * exact name, no wildcard, list, or space.
 */
export function skewInputProblem(text: string): string | null {
  const t = text.trim();
  if (t === '') return 'Type an index name.';
  if (t.length > 255) return 'An index name has at most 255 characters.';
  if (/[\s*,?"<>|/\\#:]/.test(t)) return 'Use one exact index name: no wildcard, list, or space.';
  if (/^[-_+]/.test(t) || t === '.' || t === '..') return 'An index name does not start with -, _ or +.';
  return null;
}

// ---------------------------------------------------------------- notes

/** The note for a view that has only one sample. */
export function waitingText(kind: 'nodes' | 'shards'): string {
  return kind === 'nodes' ? 'Node rates appear after the second refresh.' : 'Shard rates appear after the second refresh of this page.';
}

/** `Averaged over about 28 s.` or the empty string while unknown. */
export function windowNote(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !(seconds > 0)) return '';
  return `Averaged over about ${Math.round(seconds)} s.`;
}

/** The text alternative of a skew bar. */
export function skewBarText(kind: 'docs' | 'size', shard: number, shown: string, ratioToAvg: number | null): string {
  const what = kind === 'docs' ? 'documents' : 'size';
  return `Shard ${shard} ${what}: ${shown}${ratioToAvg === null ? '' : `, ${formatRatio(ratioToAvg)} the average`}`;
}
