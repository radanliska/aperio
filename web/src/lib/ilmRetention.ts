/**
 * Pure display helpers of the retention columns of the ILM policy table. The server works out how long
 * a policy keeps an index in each tier (`IlmRetention`: the start of the next phase minus the start of
 * this one, clamped at 0, the delete phase as the total age); this file only turns those numbers into
 * the text, the proportional bar, and the tooltips.
 */
import type { IlmPhaseSummary } from '../api-types/IlmPhaseSummary';
import type { IlmRetention } from '../api-types/IlmRetention';
import { EM_DASH } from './format';

export const FOREVER = 'forever';
export const ARROW = '→';

/** The tiers a policy can keep data in, in run order (delete is not a tier). */
export const TIERS: readonly string[] = ['hot', 'warm', 'cold', 'frozen'];

/** Ages count from the rollover when the policy rolls over, so the same sentence is on every tooltip. */
export const AGE_NOTE = 'Ages count from the rollover when the policy rolls over, otherwise from the creation of the index.';

const UNITS: ReadonlyArray<{ ms: number; unit: string }> = [
  { ms: 86_400_000, unit: 'd' },
  { ms: 3_600_000, unit: 'h' },
  { ms: 60_000, unit: 'm' },
  { ms: 1_000, unit: 's' },
];

/** One decimal at most, no trailing `.0`. */
function trim(n: number): string {
  const r = Math.round(n * 10) / 10;
  return Number.isInteger(r) ? String(r) : r.toFixed(1);
}

/**
 * A duration in the largest unit that fits (days, hours, minutes, seconds, then milliseconds): `1.5d`
 * for 36 hours, `45m`, `250ms`. Negative and non-finite values are 0.
 */
export function formatSpan(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '0';
  for (const { ms: size, unit } of UNITS) {
    if (ms >= size) return `${trim(ms / size)}${unit}`;
  }
  return `${Math.round(ms)}ms`;
}

/** The span of one tier, or `undefined` when the policy has no such phase. `null` is a tier with no end. */
export function tierSpan(r: IlmRetention, tier: string): number | null | undefined {
  const t = r.tiers.find((x) => x.name === tier);
  return t === undefined ? undefined : t.duration_ms;
}

/** Cell text of one tier: the duration, `forever` for the last tier of a policy that never deletes, a dash for a missing phase. */
export function tierText(r: IlmRetention, tier: string): string {
  const span = tierSpan(r, tier);
  if (span === undefined) return EM_DASH;
  return span === null ? FOREVER : formatSpan(span);
}

/** Cell text of the delete column: the total age at deletion, `forever` without a delete phase, a dash for a policy with no phases at all. */
export function deleteText(r: IlmRetention): string {
  if (r.delete_after_ms !== null) return formatSpan(r.delete_after_ms);
  return r.tiers.length === 0 ? EM_DASH : FOREVER;
}

/** `7d → 23d → 30d → 365d`: the durations of the tiers, then the total age at deletion (or `forever`). */
export function retentionText(r: IlmRetention): string {
  const parts = r.tiers.map((t) => (t.duration_ms === null ? FOREVER : formatSpan(t.duration_ms)));
  if (r.delete_after_ms !== null) parts.push(formatSpan(r.delete_after_ms));
  return parts.length === 0 ? EM_DASH : parts.join(` ${ARROW} `);
}

export interface BarSegment {
  tier: string;
  /** Relative width (a flex-grow weight), 0 for a tier that lasts no time. */
  weight: number;
  /** True for the last tier of a policy that never deletes: drawn hatched at a fixed share. */
  open: boolean;
}

/** Share of the whole bar an open-ended tier gets. */
const OPEN_SHARE = 0.12;

/** The segments of the proportional bar: one per tier the policy has, wide in proportion to its duration. */
export function barSegments(r: IlmRetention): BarSegment[] {
  const finite = r.tiers.reduce((sum, t) => sum + (t.duration_ms ?? 0), 0);
  const open = r.tiers.some((t) => t.duration_ms === null);
  // The open tier takes OPEN_SHARE of the bar; with nothing else to compare to it is the whole bar.
  const openWeight = finite > 0 ? (finite * OPEN_SHARE) / (1 - OPEN_SHARE) : 1;
  return r.tiers.map((t) => ({
    tier: t.name,
    weight: t.duration_ms === null ? openWeight : t.duration_ms,
    open: t.duration_ms === null && open,
  }));
}

/** The line of one phase for a tooltip: `warm: starts at 36h, lasts 1.5d`. */
function phaseLine(r: IlmRetention, p: IlmPhaseSummary): string {
  if (p.name === 'delete') return `delete: starts at ${p.min_age} (total age when the index is deleted: ${r.delete_after_ms === null ? EM_DASH : formatSpan(r.delete_after_ms)})`;
  const span = tierSpan(r, p.name);
  const lasts = span === undefined ? 'not counted' : span === null ? `lasts ${FOREVER}` : `lasts ${formatSpan(span)}`;
  return `${p.name}: starts at ${p.min_age}, ${lasts}`;
}

/** The tooltip of the bar: the original `min_age` of every phase next to the computed duration, and the note on ages. */
export function retentionTitle(r: IlmRetention, phases: readonly IlmPhaseSummary[]): string {
  const lines = phases.map((p) => phaseLine(r, p));
  if (r.delete_after_ms === null && phases.length > 0) lines.push(`No delete phase: the data is kept ${FOREVER}.`);
  if (lines.length === 0) return 'The policy has no phases.';
  lines.push(AGE_NOTE);
  return lines.join('\n');
}

/** The tooltip of one tier or delete cell: the original `min_age` (the cell may show it converted). */
export function cellTitle(r: IlmRetention, phases: readonly IlmPhaseSummary[], phase: string): string {
  const p = phases.find((x) => x.name === phase);
  if (p === undefined) return phase === 'delete' ? (r.tiers.length === 0 ? 'The policy has no phases.' : `No delete phase: the data is kept ${FOREVER}.`) : `The policy has no ${phase} phase.`;
  return `${phaseLine(r, p)}\n${AGE_NOTE}`;
}
