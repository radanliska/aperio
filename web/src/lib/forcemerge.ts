/**
 * Pure logic of the Force merge advisor: the wording of verdicts and reason codes, number
 * formatting, the query of the index list, the selection rules, and the ILM snippets. No DOM and
 * no stores, so it can be unit tested on its own.
 */
import type { ForceMergeIlmFinding } from '../api-types/ForceMergeIlmFinding';
import type { ForceMergeNote } from '../api-types/ForceMergeNote';
import type { ForceMergeRow } from '../api-types/ForceMergeRow';
import type { ForceMergeThresholds } from '../api-types/ForceMergeThresholds';
import type { ForceMergeVerdict } from '../api-types/ForceMergeVerdict';
import { EM_DASH, formatBytes, formatInt } from './format';

/** Rows per page of the index list. */
export const PAGE_SIZE = 50;
/** Largest page the server serves. */
export const MAX_PAGE_SIZE = 200;

export type VerdictFilter = 'all' | ForceMergeVerdict;

/** Verdicts in display order (the order of the filter chips). */
export const VERDICTS: readonly ForceMergeVerdict[] = ['recommended', 'optional', 'not_useful', 'do_not_write_index', 'skipped'];
export const FILTERS: readonly VerdictFilter[] = ['all', ...VERDICTS];

const VERDICT_LABELS: Record<ForceMergeVerdict, string> = {
  recommended: 'Recommended',
  optional: 'Optional',
  not_useful: 'Not useful',
  do_not_write_index: 'Do not (write index)',
  skipped: 'Skipped',
};

/** The text of a verdict; the chip always shows it, so the color is never the only signal. */
export function verdictLabel(verdict: ForceMergeVerdict): string {
  return VERDICT_LABELS[verdict];
}

export function filterLabel(filter: VerdictFilter): string {
  return filter === 'all' ? 'All' : VERDICT_LABELS[filter];
}

/** A symbol in front of the label, for those who cannot tell the colors apart. */
export function verdictSymbol(verdict: ForceMergeVerdict): string {
  switch (verdict) {
    case 'recommended':
      return '✔';
    case 'optional':
      return '○';
    case 'not_useful':
      return '–';
    case 'do_not_write_index':
      return '✖';
    default:
      return '…';
  }
}

/** A verdict a merge can be started from: the segments were read and a merge makes some sense. */
export function isSelectable(row: Pick<ForceMergeRow, 'verdict'>): boolean {
  return row.verdict === 'recommended' || row.verdict === 'optional';
}

/** Names of the rows of a page that carry the verdict `recommended`. */
export function recommendedNames(rows: readonly ForceMergeRow[]): string[] {
  return rows.filter((r) => r.verdict === 'recommended').map((r) => r.index);
}

// ---------------------------------------------------------------------------------------
// Query
// ---------------------------------------------------------------------------------------

export interface AdviceView {
  verdict: VerdictFilter;
  q: string;
  offset: number;
  limit?: number;
}

/** The query string of `GET forcemerge/advice`; defaults and empty values are left out. */
export function buildQuery(view: AdviceView): Record<string, string | number> {
  const out: Record<string, string | number> = {};
  const limit = Math.min(Math.max(1, Math.floor(view.limit ?? PAGE_SIZE)), MAX_PAGE_SIZE);
  out['limit'] = limit;
  if (view.offset > 0) out['offset'] = Math.floor(view.offset);
  if (view.verdict !== 'all') out['verdict'] = view.verdict;
  const q = view.q.trim();
  if (q !== '') out['q'] = q;
  return out;
}

/** `51-100 of 1,234`, or `0` for an empty list. */
export function rangeText(offset: number, shown: number, matched: number): string {
  if (shown === 0 || matched === 0) return '0';
  return `${formatInt(offset + 1)}–${formatInt(offset + shown)} of ${formatInt(matched)}`;
}

/** The offset of the previous and next page, or null at the ends. */
export function pageOffsets(offset: number, shown: number, matched: number, limit: number): { prev: number | null; next: number | null } {
  return {
    prev: offset > 0 ? Math.max(0, offset - limit) : null,
    next: offset + shown < matched ? offset + limit : null,
  };
}

// ---------------------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------------------

function trimNumber(n: number): string {
  return Number.isInteger(n) ? String(n) : n.toFixed(1);
}

/** `12.4 → 1 (max 30)` of the segments per shard before and after a merge. */
export function segmentsText(row: Pick<ForceMergeRow, 'segments_avg' | 'segments_max' | 'segments_target'>): string {
  if (row.segments_avg === null || row.segments_avg === undefined) return EM_DASH;
  const max = row.segments_max !== null && row.segments_max !== undefined && row.segments_max > row.segments_avg ? ` (max ${formatInt(row.segments_max)})` : '';
  return `${trimNumber(row.segments_avg)} → ${row.segments_target}${max}`;
}

/** `12.5 % (1,200 docs)`. */
export function deletedText(row: Pick<ForceMergeRow, 'deleted_percent' | 'deleted_docs'>): string {
  if (row.deleted_percent === null || row.deleted_percent === undefined) return EM_DASH;
  return `${trimNumber(row.deleted_percent)} % (${formatInt(row.deleted_docs)} docs)`;
}

/** The estimated reclaim, `~2.1 GB`; a dash when nothing is known and `0 B` when nothing would be freed. */
export function reclaimText(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) return EM_DASH;
  return bytes === 0 ? '0 B' : `~${formatBytes(bytes)}`;
}

/** The transient free space a merge needs on one node, and what that node has: `up to 40 GB (node has 120 GB)`. */
export function transientText(row: Pick<ForceMergeRow, 'transient_bytes' | 'node_free_bytes' | 'node'>): string {
  if (row.transient_bytes === null || row.transient_bytes === undefined) return EM_DASH;
  const free = row.node_free_bytes === null || row.node_free_bytes === undefined ? '' : ` (${row.node ?? 'node'} has ${formatBytes(row.node_free_bytes)} free)`;
  return `up to ${formatBytes(row.transient_bytes)}${free}`;
}

/** `5.2 days`, `3 h` for less than a day; a dash when unknown. */
export function daysText(days: number | null | undefined): string {
  if (days === null || days === undefined || !Number.isFinite(days)) return EM_DASH;
  if (days < 0) return 'overdue';
  if (days < 1) return `${Math.max(1, Math.round(days * 24))} h`;
  return `${trimNumber(Math.round(days * 10) / 10)} days`;
}

// ---------------------------------------------------------------------------------------
// Reasons and notes
// ---------------------------------------------------------------------------------------

/** One sentence per reason code of a row. Unknown codes are shown as they are. */
export function reasonText(code: string, row: ForceMergeRow, t: ForceMergeThresholds): string {
  switch (code) {
    case 'many_segments':
      return `${trimNumber(row.segments_avg ?? 0)} segments per shard on average (from ${t.min_segments_per_shard} a merge pays off)`;
    case 'uneven_segments':
      return `some shards have up to ${row.segments_max ?? 0} segments, the average is lower`;
    case 'high_deleted':
      return `${trimNumber(row.deleted_percent ?? 0)} % of the documents are deleted; a merge frees about ${formatBytes(row.reclaim_bytes)}`;
    case 'some_deleted':
      return `${trimNumber(row.deleted_percent ?? 0)} % deleted documents, below the ${t.min_deleted_percent} % threshold`;
    case 'few_segments':
      return `only ${trimNumber(row.segments_avg ?? 0)} segments per shard and few deleted documents; there is little to gain`;
    case 'never_searched':
      return 'nobody has searched this index since its shards started, so faster searches gain nothing';
    case 'disk_low':
      return 'the merge could push a node past the low disk watermark; free some space first';
    case 'huge_shard':
      return `a shard of ${formatBytes(row.shard_bytes)} needs that much free disk while merging and takes long`;
    case 'codec_hint':
      return 'warm or cold data: an ILM forcemerge with index_codec best_compression also saves disk';
    case 'write_index':
      return 'it is the write index of a data stream or alias; a merge would build one huge segment that is never merged again';
    case 'recent_indexing':
      return 'documents were indexed into it a moment ago; merge only indices that no longer receive writes';
    case 'closed':
      return 'the index is closed';
    case 'system':
      return 'a system index';
    case 'frozen':
      return 'frozen data lives in the snapshot repository and is not merged';
    case 'searchable_snapshot':
      return 'a searchable snapshot cannot be merged';
    case 'unhealthy':
      return 'the index is red; repair it first';
    case 'empty':
      return 'the index has no documents';
    case 'small_shards':
      return `shards are smaller than ${t.min_shard_gb} GB; merging gains little (use fewer shards instead)`;
    case 'too_young':
      return `younger than ${t.min_age_days} days since rollover or creation; ILM merges it later if the policy says so`;
    case 'short_lifetime':
      return `it is deleted in ${daysText(row.remaining_days)} (less than ${t.min_remaining_lifetime_days} days); the I/O would be wasted`;
    case 'not_analyzed':
      return `not analyzed: more than ${t.max_candidates} candidates on this page; use a smaller page or a filter`;
    case 'no_segments':
      return 'no segment data came back (the index may have changed meanwhile)';
    default:
      return code;
  }
}

/** All reasons of a row, in order. */
export function reasonTexts(row: ForceMergeRow, t: ForceMergeThresholds): string[] {
  return row.reasons.map((c) => reasonText(c, row, t));
}

/** A cluster note as a sentence. */
export function noteText(n: ForceMergeNote): string {
  switch (n.code) {
    case 'busy_merging':
      return `The cluster is merging a lot right now (${formatInt(n.value)} merges running). Wait before starting another merge.`;
    case 'rates_unknown':
      return 'Indexing activity is not known yet (it needs two samples); reload in a few seconds to see which indices are still written to.';
    case 'ilm_unknown':
      return 'ILM information could not be read, so age and remaining lifetime come from the creation date only.';
    case 'capped':
      return `Only the largest ${formatInt(n.value)} candidates were analyzed for this filter.`;
    default:
      return n.code;
  }
}

/** The thresholds in effect, one short line each, for the page. */
export function thresholdLines(t: ForceMergeThresholds): string[] {
  const off = (v: number, label: string, text: string) => (v === 0 ? `${label} check is off` : text);
  return [
    `At least ${t.min_segments_per_shard} segments per shard on average`,
    `At least ${t.min_deleted_percent} % deleted documents`,
    off(t.min_age_days, 'Age', `Older than ${t.min_age_days} days since rollover or creation`),
    off(t.min_remaining_lifetime_days, 'Remaining lifetime', `Deleted in more than ${t.min_remaining_lifetime_days} days`),
    off(t.min_shard_gb, 'Shard size', `Primary shards of at least ${t.min_shard_gb} GB`),
    `Segments are read for at most ${t.max_candidates} indices per request`,
  ];
}

// ---------------------------------------------------------------------------------------
// ILM
// ---------------------------------------------------------------------------------------

/** Suggested `min_age` of a warm phase the policy does not have yet. */
export function warmMinAge(f: Pick<ForceMergeIlmFinding, 'warm_min_age'>, minAgeDays: number): string {
  return f.warm_min_age ?? `${Math.max(1, minAgeDays)}d`;
}

/**
 * The warm phase with a forcemerge action, to be merged into the policy by hand (read-only
 * suggestion). The codec is optional and only meaningful for warm and cold data.
 */
export function warmPhaseSnippet(minAge: string, bestCompression: boolean): string {
  const action = ['        "max_num_segments": 1', ...(bestCompression ? ['        "index_codec": "best_compression"'] : [])];
  return ['"warm": {', `  "min_age": ${JSON.stringify(minAge)},`, '  "actions": {', '    "forcemerge": {', action.join(',\n'), '    }', '  }', '}'].join('\n');
}

/** The sentence of an ILM finding. */
export function ilmFindingText(f: ForceMergeIlmFinding, minRemainingDays: number): string {
  if (f.code === 'segments_pile_up') {
    const n = f.indices_counted ?? 0;
    const sample = f.sampled ? ' This is based on the sampled candidates (the largest ones), not on every index of the policy.' : '';
    return `Policy ${f.policy} has no forcemerge action, but ${n} ${n === 1 ? 'index' : 'indices'} in the ${f.phase} phase pile up segments (${f.segments_avg ?? 0} segments per shard on average). Add a forcemerge action to the warm phase.${sample}`;
  }
  if (f.code === 'forcemerge_in_hot') {
    return `Policy ${f.policy} merges in the hot phase, while the index is still written to. A merge there builds one huge segment that is never merged again. Move it to the warm phase.`;
  }
  return `Policy ${f.policy} merges in the ${f.phase} phase (from ${f.phase_min_age}), but deletes the index only ${daysText(f.days_to_delete)} later (less than ${minRemainingDays} days). The merge is wasted I/O; remove it.`;
}

/**
 * Text to paste into the REST console for a finding: the warm phase to add for the hot-phase
 * finding, and the request that shows the policy to edit for the wasted merge.
 */
export function ilmSnippet(f: ForceMergeIlmFinding, minAgeDays: number, bestCompression: boolean): string {
  if (f.code === 'forcemerge_in_hot' || f.code === 'segments_pile_up') return warmPhaseSnippet(warmMinAge(f, minAgeDays), bestCompression);
  return `GET _ilm/policy/${f.policy}`;
}

/** How to apply the snippet of a finding. */
export function ilmSnippetHelp(f: ForceMergeIlmFinding): string {
  if (f.code === 'segments_pile_up') {
    return f.has_warm_phase
      ? 'Add the forcemerge action to the existing warm phase of the policy (PUT _ilm/policy/<name> with all its phases). Never merge in the hot phase.'
      : 'Add this warm phase to the policy (PUT _ilm/policy/<name> with all its phases). Never merge in the hot phase.';
  }
  if (f.code === 'forcemerge_in_hot') {
    return f.has_warm_phase
      ? 'Add the forcemerge action to the existing warm phase and remove the forcemerge action from the hot phase.'
      : 'Add this warm phase to the policy (PUT _ilm/policy/<name> with all its phases) and remove the forcemerge action from the hot phase.';
  }
  return 'Read the policy, delete the forcemerge action from the phase, and send the whole policy back with PUT.';
}

export function severityLabel(severity: string): string {
  return severity === 'warning' ? 'Warning' : 'Info';
}

/** Fixed texts of the screen. */
export const HEURISTICS_HINT =
  'These are heuristics, not a promise of faster queries. Lucene already merges small segments in the background (tiered merge). ' +
  'Segment memory is mostly off-heap in Elasticsearch 8 and 9, so the real arguments are fewer segments to visit per search on every shard, ' +
  'fewer open file handles, the space of deleted documents, and better compression for cold data. ' +
  'A merge of an index that is still written to builds one huge segment that the background merges will not touch again, ' +
  'so only merge indices that no longer receive writes. A snapshot taken after a merge is large, because the new segments are new files. ' +
  'Replicas merge independently of the primaries. Run one index at a time, off-peak: a merge needs free disk up to the size of the largest shard.';

export const RUN_HINT = 'Run one index at a time and off-peak. The merge goes through the same confirmation as on the Indices screen.';
