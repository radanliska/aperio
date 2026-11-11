/**
 * Pure logic of the Capacity planner screen (analysis only, nothing in the cluster is changed): the
 * form state of both estimates, its validation, the request bodies, and the display values of the
 * results (duration, signed deltas, percentages). The components own the sentences.
 */
import type { CapacitySwitchRequest } from '../api-types/CapacitySwitchRequest';
import type { CapacityIlmRequest } from '../api-types/CapacityIlmRequest';
import type { CapacityMoveRequest } from '../api-types/CapacityMoveRequest';
import type { CapacityName } from '../api-types/CapacityName';
import type { CapacityParams } from '../api-types/CapacityParams';
import type { CapacityPhaseEdit } from '../api-types/CapacityPhaseEdit';
import type { IlmPhaseSummary } from '../api-types/IlmPhaseSummary';
import { EM_DASH, formatBytes } from './format';

export type MatchKind = 'exact' | 'prefix' | 'glob' | 'regex';

export const MATCH_KINDS: ReadonlyArray<{ value: MatchKind; label: string }> = [
  { value: 'exact', label: 'Exact' },
  { value: 'prefix', label: 'Prefix' },
  { value: 'glob', label: 'Glob' },
  { value: 'regex', label: 'Regular expression' },
];

export const TIER_NAMES: readonly string[] = ['hot', 'warm', 'cold', 'frozen'];

export const TIER_LABELS: Record<string, string> = {
  hot: 'Hot',
  warm: 'Warm',
  cold: 'Cold',
  frozen: 'Frozen',
  delete: 'Delete',
  other: 'Other',
  mixed: 'Mixed',
};

export function tierLabel(tier: string): string {
  return TIER_LABELS[tier] ?? tier;
}

export const SIZE_UNITS: ReadonlyArray<{ value: string; label: string; bytes: number }> = [
  { value: 'mb', label: 'MB', bytes: 1024 ** 2 },
  { value: 'gb', label: 'GB', bytes: 1024 ** 3 },
  { value: 'tb', label: 'TB', bytes: 1024 ** 4 },
];

export interface NameForm {
  kind: MatchKind;
  value: string;
}

export interface MoveForm {
  toTier: string;
  /** Empty: any tier that is not the target. */
  fromTier: string;
  names: NameForm;
  dataStream: NameForm;
  ilmPolicy: NameForm;
  minAge: string;
  maxAge: string;
  minSize: string;
  minSizeUnit: string;
  hidden: boolean;
  recoveryMBps: string;
  concurrent: string;
  forcemerge: string;
}

export function emptyMoveForm(): MoveForm {
  return {
    toTier: '',
    fromTier: '',
    names: { kind: 'exact', value: '' },
    dataStream: { kind: 'exact', value: '' },
    ilmPolicy: { kind: 'exact', value: '' },
    minAge: '',
    maxAge: '',
    minSize: '',
    minSizeUnit: 'gb',
    hidden: false,
    recoveryMBps: '',
    concurrent: '',
    forcemerge: '',
  };
}

export interface PhaseForm {
  days: string;
  remove: boolean;
}

export interface IlmForm {
  policy: NameForm;
  warm: PhaseForm;
  cold: PhaseForm;
  frozen: PhaseForm;
  delete: PhaseForm;
  forcemerge: string;
}

export const ILM_EDIT_PHASES = ['warm', 'cold', 'frozen', 'delete'] as const;
export type IlmEditPhase = (typeof ILM_EDIT_PHASES)[number];

export function emptyIlmForm(): IlmForm {
  const phase = (): PhaseForm => ({ days: '', remove: false });
  return { policy: { kind: 'exact', value: '' }, warm: phase(), cold: phase(), frozen: phase(), delete: phase(), forcemerge: '' };
}

export interface SwitchForm {
  names: NameForm;
  dataStream: NameForm;
  currentPolicy: NameForm;
  hidden: boolean;
  mode: 'stored' | 'adhoc';
  /** Exact name of the stored policy the indices would get. */
  storedPolicy: string;
  /** Ad hoc: exact name of the policy to start from; empty: only the phases below. */
  base: string;
  warm: PhaseForm;
  cold: PhaseForm;
  frozen: PhaseForm;
  delete: PhaseForm;
  forcemerge: string;
}

export function emptySwitchForm(): SwitchForm {
  const phase = (): PhaseForm => ({ days: '', remove: false });
  return {
    names: { kind: 'exact', value: '' },
    dataStream: { kind: 'exact', value: '' },
    currentPolicy: { kind: 'exact', value: '' },
    hidden: false,
    mode: 'stored',
    storedPolicy: '',
    base: '',
    warm: phase(),
    cold: phase(),
    frozen: phase(),
    delete: phase(),
    forcemerge: '',
  };
}

/** Both forms of a cluster, kept in memory while the page is open (not persisted). */
export interface CapacityState {
  sub: 'move' | 'ilm' | 'switch';
  move: MoveForm;
  ilm: IlmForm;
  switch: SwitchForm;
}

const remembered = new Map<string, CapacityState>();

export function recallState(cluster: string): CapacityState {
  const s = remembered.get(cluster);
  if (s) return s;
  const fresh: CapacityState = { sub: 'move', move: emptyMoveForm(), ilm: emptyIlmForm(), switch: emptySwitchForm() };
  remembered.set(cluster, fresh);
  return fresh;
}

export type Built<T> = { ok: true; request: T } | { ok: false; problem: string };

const fail = <T>(problem: string): Built<T> => ({ ok: false, problem });

/** A number field: empty is `null`, anything that is not a finite number >= 0 is `NaN`. */
export function parseNonNegative(text: string): number | null {
  const t = text.trim();
  if (t === '') return null;
  const n = Number(t);
  return Number.isFinite(n) && n >= 0 ? n : Number.NaN;
}

function nameProblem(label: string, f: NameForm): string | null {
  if ((f.kind === 'glob' || f.kind === 'regex') && f.value.trim() === '') {
    return `${label}: enter a ${f.kind === 'glob' ? 'glob pattern' : 'regular expression'}, or choose another match kind.`;
  }
  return null;
}

/** An empty exact or prefix matcher is no filter at all. */
function toName(f: NameForm): CapacityName | null {
  const value = f.value.trim();
  return value === '' ? null : { kind: f.kind, value };
}

export const FORCEMERGE_MIN = 0.1;

/** `null`: no force merge (empty or 1); `NaN`: invalid. */
export function parseForcemerge(text: string): number | null {
  const t = text.trim();
  if (t === '') return null;
  const n = Number(t);
  if (!Number.isFinite(n) || n < FORCEMERGE_MIN || n > 1) return Number.NaN;
  return n === 1 ? null : n;
}

const FORCEMERGE_PROBLEM = 'Force merge factor: enter a number from 0.1 to 1 (1 or empty means no force merge).';

export function buildMoveRequest(f: MoveForm): Built<CapacityMoveRequest> {
  if (!TIER_NAMES.includes(f.toTier)) return fail('Choose the target tier.');
  if (f.fromTier !== '' && f.fromTier === f.toTier) return fail('The source tier must differ from the target tier.');
  for (const [label, n] of [
    ['Index names', f.names],
    ['Data stream', f.dataStream],
    ['ILM policy', f.ilmPolicy],
  ] as const) {
    const p = nameProblem(label, n);
    if (p) return fail(p);
  }
  const minAge = parseNonNegative(f.minAge);
  const maxAge = parseNonNegative(f.maxAge);
  if (Number.isNaN(minAge)) return fail('Minimum age: enter a number of days, 0 or more.');
  if (Number.isNaN(maxAge)) return fail('Maximum age: enter a number of days, 0 or more.');
  if (minAge !== null && maxAge !== null && minAge > maxAge) return fail('Minimum age must not be greater than maximum age.');
  const minSize = parseNonNegative(f.minSize);
  if (Number.isNaN(minSize)) return fail('Minimum size: enter a number, 0 or more.');
  const speed = parseNonNegative(f.recoveryMBps);
  if (Number.isNaN(speed) || speed === 0) return fail('Recovery speed: enter a number of MB/s greater than 0, or leave it empty.');
  const conc = parseNonNegative(f.concurrent);
  if (Number.isNaN(conc) || (conc !== null && (!Number.isInteger(conc) || conc < 1))) {
    return fail('Concurrent recoveries: enter a whole number, 1 or more, or leave it empty.');
  }
  const merge = parseForcemerge(f.forcemerge);
  if (Number.isNaN(merge)) return fail(FORCEMERGE_PROBLEM);

  const req: CapacityMoveRequest = {
    names: toName(f.names),
    data_stream: toName(f.dataStream),
    ilm_policy: toName(f.ilmPolicy),
    from_tier: f.fromTier || null,
    to_tier: f.toTier,
    min_age_days: minAge,
    max_age_days: maxAge,
    min_size_bytes: null,
    include_hidden: f.hidden ? true : null,
    params: null,
  };
  if (minSize !== null && minSize > 0) req.min_size_bytes = Math.round(minSize * sizeUnitBytes(f.minSizeUnit));
  const params: CapacityParams = {
    recovery_bytes_per_sec: speed === null ? null : Math.max(1, Math.round(speed * 1024 ** 2)),
    concurrent_per_node: conc,
    forcemerge_factor: merge,
  };
  if (params.recovery_bytes_per_sec !== null || params.concurrent_per_node !== null || params.forcemerge_factor !== null) req.params = params;
  return { ok: true, request: req };
}

export function sizeUnitBytes(unit: string): number {
  return SIZE_UNITS.find((u) => u.value === unit)?.bytes ?? SIZE_UNITS[1]!.bytes;
}

export function buildIlmRequest(f: IlmForm): Built<CapacityIlmRequest> {
  if (f.policy.value.trim() === '') return fail('Enter the policy name.');
  const p = nameProblem('Policy', f.policy);
  if (p) return fail(p);
  const edits: Partial<Record<IlmEditPhase, CapacityPhaseEdit>> = {};
  for (const phase of ILM_EDIT_PHASES) {
    const pf = f[phase];
    const days = parseNonNegative(pf.days);
    if (Number.isNaN(days)) return fail(`${tierLabel(phase)}: enter the age in days, 0 or more.`);
    if (pf.remove) edits[phase] = { min_age_days: null, remove: true };
    else if (days !== null) edits[phase] = { min_age_days: days, remove: null };
  }
  const merge = parseForcemerge(f.forcemerge);
  if (Number.isNaN(merge)) return fail(FORCEMERGE_PROBLEM);
  const req: CapacityIlmRequest = {
    policy: { kind: f.policy.kind, value: f.policy.value.trim() },
    warm: edits.warm ?? null,
    cold: edits.cold ?? null,
    frozen: edits.frozen ?? null,
    delete: edits.delete ?? null,
    forcemerge_factor: merge,
  };
  return { ok: true, request: req };
}

export function buildSwitchRequest(f: SwitchForm): Built<CapacitySwitchRequest> {
  const rows = [
    ['Index names', f.names],
    ['Data stream', f.dataStream],
    ['Current ILM policy', f.currentPolicy],
  ] as const;
  for (const [label, n] of rows) {
    const p = nameProblem(label, n);
    if (p) return fail(p);
  }
  const [names, dataStream, currentPolicy] = [toName(f.names), toName(f.dataStream), toName(f.currentPolicy)];
  if (!names && !dataStream && !currentPolicy) return fail('Select indices: fill in at least one of index names, data stream, or current ILM policy.');
  const merge = parseForcemerge(f.forcemerge);
  const req: CapacitySwitchRequest = {
    names,
    data_stream: dataStream,
    current_policy: currentPolicy,
    include_hidden: f.hidden ? true : null,
    policy: null,
    adhoc: null,
    forcemerge_factor: null,
  };
  if (f.mode === 'stored') {
    const name = f.storedPolicy.trim();
    if (name === '') return fail('Enter the name of the new policy.');
    req.policy = { kind: 'exact', value: name };
  } else {
    const edits: Partial<Record<IlmEditPhase, CapacityPhaseEdit>> = {};
    let last: { phase: IlmEditPhase; days: number } | null = null;
    for (const phase of ILM_EDIT_PHASES) {
      const pf = f[phase];
      const days = parseNonNegative(pf.days);
      if (Number.isNaN(days)) return fail(`${tierLabel(phase)}: enter the age in days, 0 or more.`);
      if (pf.remove) {
        edits[phase] = { min_age_days: null, remove: true };
      } else if (days !== null) {
        if (last && days < last.days) return fail(`${tierLabel(phase)} must not start before ${tierLabel(last.phase)}.`);
        last = { phase, days };
        edits[phase] = { min_age_days: days, remove: null };
      }
    }
    const base = f.base.trim();
    if (base === '' && Object.keys(edits).length === 0) return fail('Give at least one phase age, or a policy to start from.');
    req.adhoc = {
      base: base === '' ? null : base,
      warm: edits.warm ?? null,
      cold: edits.cold ?? null,
      frozen: edits.frozen ?? null,
      delete: edits.delete ?? null,
    };
  }
  if (Number.isNaN(merge)) return fail(FORCEMERGE_PROBLEM);
  req.forcemerge_factor = merge;
  return { ok: true, request: req };
}

const UNIT_DAYS: Record<string, number> = {
  d: 1,
  h: 1 / 24,
  m: 1 / 1440,
  s: 1 / 86400,
  ms: 1 / 86_400_000,
  micros: 1 / 86_400_000_000,
  nanos: 1 / 86_400_000_000_000,
};

/** An ES time value (`30d`, `12h`, `0ms`) in days, or null when it cannot be read. */
export function minAgeDays(text: string): number | null {
  const m = /^\s*(\d+(?:\.\d+)?)\s*(d|h|m|s|ms|micros|nanos)\s*$/.exec(text);
  if (!m) return null;
  const unit = UNIT_DAYS[m[2]!];
  return unit === undefined ? null : Number(m[1]) * unit;
}

/** Days as an input value: at most 4 decimals, no trailing zeros. */
export function daysText(days: number): string {
  return String(Math.round(days * 10_000) / 10_000);
}

/**
 * The stored phases of a policy as form values: the `min_age` of the warm, cold, frozen, and delete
 * phases in days (a phase the policy lacks stays empty).
 */
export function phasesToForm(phases: readonly IlmPhaseSummary[]): Record<IlmEditPhase, PhaseForm> {
  const out: Record<IlmEditPhase, PhaseForm> = {
    warm: { days: '', remove: false },
    cold: { days: '', remove: false },
    frozen: { days: '', remove: false },
    delete: { days: '', remove: false },
  };
  for (const p of phases) {
    if ((ILM_EDIT_PHASES as readonly string[]).includes(p.name)) {
      const d = minAgeDays(p.min_age);
      out[p.name as IlmEditPhase] = { days: d === null ? '' : daysText(d), remove: false };
    }
  }
  return out;
}

/** `~3 h 20 min`, `~2 d 4 h`, `< 1 min`; a dash when unknown. Rounded to the minute. */
export function formatEta(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0) return EM_DASH;
  if (seconds < 60) return '< 1 min';
  const totalMin = Math.round(seconds / 60);
  if (totalMin < 60) return `~${totalMin} min`;
  const h = Math.floor(totalMin / 60);
  const min = totalMin % 60;
  if (h < 24) return min === 0 ? `~${h} h` : `~${h} h ${min} min`;
  const d = Math.floor(h / 24);
  const hh = h % 24;
  return hh === 0 ? `~${d} d` : `~${d} d ${hh} h`;
}

/** `~1 h 5 min to ~4 h 10 min`, or a dash when there is no range. */
export function formatRange(low: number | null | undefined, high: number | null | undefined): string {
  if (low === null || low === undefined || high === null || high === undefined) return EM_DASH;
  return `${formatEta(low)} to ${formatEta(high)}`;
}

export type DeltaClass = 'frees' | 'needs' | 'zero';

/** Negative frees space (green), positive needs more (amber). */
export function deltaClass(delta: number): DeltaClass {
  return delta < 0 ? 'frees' : delta > 0 ? 'needs' : 'zero';
}

const MINUS = '−';

/** `+1.2 GB`, `−3.4 GB`, `0 B`. */
export function formatDelta(delta: number | null | undefined): string {
  if (delta === null || delta === undefined || !Number.isFinite(delta)) return EM_DASH;
  if (delta === 0) return '0 B';
  return `${delta < 0 ? MINUS : '+'}${formatBytes(Math.abs(delta))}`;
}

/** `42.3%`; one decimal below 10 %, a whole number above. */
export function formatPct(p: number | null | undefined): string {
  if (p === null || p === undefined || !Number.isFinite(p)) return EM_DASH;
  return `${p < 10 ? p.toFixed(1) : Math.round(p)}%`;
}

/** `42% → 51%`. */
export function formatPctChange(before: number, after: number): string {
  return `${formatPct(before)} → ${formatPct(after)}`;
}

/** A width 0-100 for a bar of `value` out of `total`. */
export function barWidth(value: number, total: number): number {
  if (!Number.isFinite(value) || !Number.isFinite(total) || total <= 0) return 0;
  return Math.min(100, Math.max(0, (value / total) * 100));
}

/** `3.5 days`, `1 day`, or a dash for the open-ended last phase. */
export function formatDays(days: number | null | undefined): string {
  if (days === null || days === undefined || !Number.isFinite(days)) return EM_DASH;
  const r = Math.round(days * 10) / 10;
  return `${Number.isInteger(r) ? r : r.toFixed(1)} ${r === 1 ? 'day' : 'days'}`;
}

export type DurationBasis = 'observed' | 'settings' | 'manual' | 'unknown';

/** The basis is a weaker estimate when it is the configured limit, or when nothing is known. */
export function isWeakBasis(basis: string): boolean {
  return basis === 'settings' || basis === 'unknown';
}

/** Keeps the state object (a reactive proxy in the view) so a later visit finds the same forms. */
export function rememberState(cluster: string, state: CapacityState): void {
  remembered.set(cluster, state);
}
