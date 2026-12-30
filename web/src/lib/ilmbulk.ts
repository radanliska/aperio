/**
 * Pure helpers of the bulk ILM policy change: the request bodies, the wording of the impact (data
 * lost or kept longer, from the tier rows of the switch model), the sortable tables of the
 * preview, and the guard texts. The components own the rest of the texts.
 */
import type { CapacityIlmTier } from '../api-types/CapacityIlmTier';
import type { IlmBulkChange } from '../api-types/IlmBulkChange';
import type { IlmBulkIndex } from '../api-types/IlmBulkIndex';
import type { IlmBulkPreview } from '../api-types/IlmBulkPreview';
import type { IlmBulkRequest } from '../api-types/IlmBulkRequest';
import type { IlmBulkTarget } from '../api-types/IlmBulkTarget';
import type { CapacitySwitchSource } from '../api-types/CapacitySwitchSource';
import { formatBytes, formatInt } from './format';

export type BulkMode = 'set' | 'remove';

export function bulkChange(mode: BulkMode, policy: string): IlmBulkChange {
  return mode === 'set' ? { mode: 'set', policy: policy.trim() } : { mode: 'remove' };
}

export function previewRequest(target: IlmBulkTarget, mode: BulkMode, policy: string): IlmBulkRequest {
  return { target, change: bulkChange(mode, policy), expected_count: null, confirm_wide: false };
}

/** The body of the write: what the preview showed, plus the wide-change confirmation. */
export function applyRequest(target: IlmBulkTarget, mode: BulkMode, policy: string, p: IlmBulkPreview, confirmedWide: boolean): IlmBulkRequest {
  return { target, change: bulkChange(mode, policy), expected_count: p.to_change, confirm_wide: p.wide && confirmedWide };
}

/** The phrase to type for a wide change: the number of indices. */
export function widePhrase(p: IlmBulkPreview): string {
  return String(p.to_change);
}

const TIER_ORDER = ['hot', 'warm', 'cold', 'frozen', 'delete'];

/** The tier rows that carry data now or after the change, in tier order. */
export function visibleTiers(tiers: readonly CapacityIlmTier[]): CapacityIlmTier[] {
  return tiers
    .filter((t) => t.indices_before > 0 || t.indices_after > 0)
    .sort((a, b) => TIER_ORDER.indexOf(a.tier) - TIER_ORDER.indexOf(b.tier));
}

export interface Impact {
  /** Bytes (and indices) the new policy deletes that the current ones would not, at today's age. */
  lostBytes: number;
  lostIndices: number;
  /** Bytes (and indices) the current policies would delete that the new one keeps. */
  keptBytes: number;
  keptIndices: number;
}

/** The delete row of the model: more data in `delete` after is lost sooner, less is kept longer. */
export function impactOf(tiers: readonly CapacityIlmTier[]): Impact {
  const gone = tiers.find((t) => t.tier === 'delete');
  const out: Impact = { lostBytes: 0, lostIndices: 0, keptBytes: 0, keptIndices: 0 };
  if (!gone) return out;
  const bytes = gone.bytes_after - gone.bytes_before;
  const indices = gone.indices_after - gone.indices_before;
  if (bytes > 0 || indices > 0) {
    out.lostBytes = Math.max(0, bytes);
    out.lostIndices = Math.max(0, indices);
  }
  if (bytes < 0 || indices < 0) {
    out.keptBytes = Math.max(0, -bytes);
    out.keptIndices = Math.max(0, -indices);
  }
  return out;
}

const noun = (n: number) => (n === 1 ? 'index' : 'indices');

/** Plain sentences about the data that is deleted sooner or kept longer. */
export function impactSentences(tiers: readonly CapacityIlmTier[]): string[] {
  const i = impactOf(tiers);
  const out: string[] = [];
  if (i.lostIndices > 0 || i.lostBytes > 0) {
    out.push(`At their age today, ${formatInt(i.lostIndices)} ${noun(i.lostIndices)} (${formatBytes(i.lostBytes)}) would be deleted that the current policies keep.`);
  }
  if (i.keptIndices > 0 || i.keptBytes > 0) {
    out.push(`At their age today, ${formatInt(i.keptIndices)} ${noun(i.keptIndices)} (${formatBytes(i.keptBytes)}) would be kept that the current policies delete.`);
  }
  if (out.length === 0) out.push('At their age today, no index would be deleted sooner or kept longer than now.');
  return out;
}

/** Signed bytes, "+1.2 GB" / "-300 MB" / "0 B". */
export function signedBytes(n: number): string {
  if (n === 0) return formatBytes(0);
  return `${n > 0 ? '+' : '-'}${formatBytes(Math.abs(n))}`;
}

// ---- the sortable tables of the preview (small, sorted in the browser) ----

export type SampleKey = 'index' | 'policy' | 'phase' | 'size' | 'stream';
export type SourceKey = 'policy' | 'indices' | 'bytes';
export type TierKey = 'tier' | 'before' | 'after' | 'delta';

function cmp(a: string | number | null, b: string | number | null): number {
  if (a === null && b === null) return 0;
  if (a === null) return 1;
  if (b === null) return -1;
  return typeof a === 'number' && typeof b === 'number' ? a - b : String(a).localeCompare(String(b));
}

function sorted<T>(rows: readonly T[], key: (r: T) => string | number | null, dir: 'asc' | 'desc'): T[] {
  const out = [...rows].sort((a, b) => cmp(key(a), key(b)));
  return dir === 'desc' ? out.reverse() : out;
}

export function sortSample(rows: readonly IlmBulkIndex[], sort: SampleKey | '', dir: 'asc' | 'desc'): IlmBulkIndex[] {
  if (sort === '') return [...rows];
  const key = {
    index: (r: IlmBulkIndex) => r.index,
    policy: (r: IlmBulkIndex) => r.policy,
    phase: (r: IlmBulkIndex) => r.phase,
    size: (r: IlmBulkIndex) => r.size_bytes,
    stream: (r: IlmBulkIndex) => r.data_stream,
  }[sort];
  return sorted(rows, key, dir);
}

export function sortSources(rows: readonly CapacitySwitchSource[], sort: SourceKey | '', dir: 'asc' | 'desc'): CapacitySwitchSource[] {
  if (sort === '') return [...rows];
  const key = { policy: (r: CapacitySwitchSource) => r.policy, indices: (r: CapacitySwitchSource) => r.indices, bytes: (r: CapacitySwitchSource) => r.bytes }[sort];
  return sorted(rows, key, dir);
}

export function sortTiers(rows: readonly CapacityIlmTier[], sort: TierKey | '', dir: 'asc' | 'desc'): CapacityIlmTier[] {
  if (sort === '') return [...rows];
  const key = {
    tier: (r: CapacityIlmTier) => TIER_ORDER.indexOf(r.tier),
    before: (r: CapacityIlmTier) => r.bytes_before,
    after: (r: CapacityIlmTier) => r.bytes_after,
    delta: (r: CapacityIlmTier) => r.delta,
  }[sort];
  return sorted(rows, key, dir);
}

/** One sentence for the headline of the preview. */
export function previewHeadline(p: IlmBulkPreview): string {
  const what = p.mode === 'remove' ? 'lose their policy' : `switch to ${p.new_policy ?? 'the new policy'}`;
  return `${formatInt(p.to_change)} ${noun(p.to_change)} (${formatBytes(p.to_change_bytes)}) would ${what}.`;
}

/** Human text of a target for titles and sentences. */
export function targetLabel(target: IlmBulkTarget, count?: number): string {
  if ('names' in target) return `${formatInt(target.names.length)} selected ${noun(target.names.length)}`;
  if ('data_stream' in target) return `all backing indices of ${target.data_stream}`;
  if ('policy' in target) return `all indices of the policy ${target.policy}`;
  return count === undefined ? 'the matching indices' : `the ${formatInt(count)} matching ${noun(count)}`;
}
