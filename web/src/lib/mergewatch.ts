/**
 * Pure logic of the running force merge monitor: the wording of phases, segments, merges in
 * flight, and the output of the final merge, the refresh pace, and the query. No DOM and no
 * stores, so it can be unit tested on its own.
 *
 * There is no overall percent and no time estimate: Elasticsearch gives none, and the numbers it
 * does give (the merges in flight read their INPUT, the store size moves in steps) cannot be
 * turned into an honest one. The only percent is the output of the final merge, and it says so.
 */
import type { MergeStatsProblem } from '../api-types/MergeStatsProblem';
import type { RunningMergeRow } from '../api-types/RunningMergeRow';
import { EM_DASH, formatBytes, formatInt } from './format';

/** Refresh pace while at least one force merge is running, and while none is (to notice a start). */
export const BUSY_REFRESH_MS = 5_000;
export const IDLE_REFRESH_MS = 20_000;

/** The milliseconds until the next refresh. */
export function nextRefreshMs(rows: readonly RunningMergeRow[] | undefined): number {
  return rows?.some((r) => r.phase !== 'ended') ? BUSY_REFRESH_MS : IDLE_REFRESH_MS;
}

/** Query of `GET forcemerge/running` (a window of the table, sorted on the server). */
export function buildRunningQuery(v: { sort: string; dir: 'asc' | 'desc'; offset?: number; limit?: number }): Record<string, string | number> {
  const q: Record<string, string | number> = {};
  if (v.sort) {
    q['sort'] = v.sort;
    q['dir'] = v.dir;
  }
  if (v.offset) q['offset'] = v.offset;
  if (v.limit) q['limit'] = v.limit;
  return q;
}

export const MONITOR_HINT =
  'Shows the force merges that are running now, one row per index. Elasticsearch does not report an overall progress, so none is shown. Instead: the segments of the primary shards (they fall while merges combine them), the merges in flight, and, for the final large merge, how much of its output has been written. Each refresh reads the running tasks and the statistics of the merging indices.';

export const SEGMENTS_HINT =
  'Segments in the primary shards, counted by Elasticsearch at its last refresh. While many segments exist, merges combine them in rounds and the count falls from the number first seen to the target. With the refresh interval of the index set to -1 the count was seen to change only when the merge ended.';

export const INPUT_HINT =
  'Merges in flight, with the documents and bytes they are READING (the input). The numbers do not grow while a merge runs; they change when a merge starts or ends.';

export const OUTPUT_HINT =
  'Only the final merge (the one whose input is nearly every document of the index) shows an output: the growth of the index store size since that merge began, as a share of its input. The share is held below 100 % until the task ends and is not linear in time: in a verified run it reached about 88 % at 77 % of the elapsed time and then stayed flat while Elasticsearch finished. Elasticsearch refreshes the store size only about every 10 seconds, so it moves in steps and lags behind (a merge shorter than half a minute shows one or two steps, or none), and just before the end it can grow past the input, which is why the share is capped at 99 %. Writes into the same index during the merge skew it. If watching started after the final merge began, the store size at its start is unknown and no output is shown.';

export const PHASE_HINT =
  'Preparing: merges are combining segments but do not cover the whole index yet. Final: the merges in flight read nearly every document of the index (the large merge that leaves the final segments). Waiting: the task runs but no merge of this index is in flight (for example, queued behind other indices of the same request). Not running any more: the task is gone; the numbers are from the last look and the segment count is current.';

/** Words of a phase. */
export function phaseLabel(row: RunningMergeRow): string {
  switch (row.phase) {
    case 'preparing':
      return 'Preparing (merging segments)';
    case 'final':
      return 'Final merge';
    case 'waiting':
      return 'Waiting (no merge in flight)';
    case 'ended':
      return 'Not running any more';
    case 'unknown':
      return row.pattern ? 'Several indices (a pattern)' : 'Not read';
  }
}

/** `923 → 130 segments`, `130 segments`, or a dash. The target is added when the request names one. */
export function segmentsText(row: RunningMergeRow): string {
  if (row.segments === null) return EM_DASH;
  const now = formatInt(row.segments);
  const unit = row.segments === 1 ? 'segment' : 'segments';
  const moved = row.segments_first !== null && row.segments_first !== row.segments;
  const base = moved ? `${formatInt(row.segments_first)} → ${now} ${unit}` : `${now} ${unit}`;
  return row.target_segments !== null && row.phase !== 'ended' ? `${base} (target ${formatInt(row.target_segments)} per shard)` : base;
}

/** `2 merges, 210,103 docs, 413 MB`, or `none`. */
export function inFlightText(row: RunningMergeRow): string {
  if (row.phase === 'unknown') return EM_DASH;
  if (row.in_flight === 0) return 'none';
  const n = `${formatInt(row.in_flight)} ${row.in_flight === 1 ? 'merge' : 'merges'}`;
  return `${n}, ${formatInt(row.input_docs)} docs, ${formatBytes(row.input_bytes)} read`;
}

/** The output percent as text: whole percents rounded DOWN so it never shows 100. */
export function percentText(p: number): string {
  if (p < 1) return '<1 %';
  return `${Math.min(99, Math.floor(p))} %`;
}

/** What is known about the output of the final merge, in words. */
export function outputText(row: RunningMergeRow): string {
  switch (row.output) {
    case 'not_final':
      return EM_DASH;
    case 'pending':
      return 'No output reported yet';
    case 'unknown_baseline':
      return 'Watching started after the merge began';
    case 'known':
      return row.output_percent === null || row.output_bytes === null
        ? 'No output reported yet'
        : `${percentText(row.output_percent)} written (${formatBytes(row.output_bytes)} of ${formatBytes(row.input_bytes)} read)`;
  }
}

/** The sort key of the output column: the percent where there is one. */
export function outputSortValue(row: RunningMergeRow): number | null {
  return row.output_percent;
}

/** Words for a stats problem; the privilege lines come from the access catalog. */
export function statsProblemText(p: MergeStatsProblem): string {
  return p === 'forbidden'
    ? 'Elasticsearch refused the index statistics, so only the running time is shown.'
    : 'The index statistics could not be read, so only the running time is shown.';
}

/** `N more merging indices are not shown with numbers`. */
export const CAPPED_TEXT = 'More indices are merging than Aperio reads statistics for. The longest running ones are shown with numbers; the others show the running time only.';

/** `ended 12 s ago`. */
export function endedText(row: RunningMergeRow, format: (ms: number) => string): string {
  return row.ended_ago_ms === null ? '' : `ended ${format(row.ended_ago_ms)} ago`;
}

/** The summary line above the table, from the counts of the whole answer. */
export function summaryText(total: number, ended: number): string {
  const running = total - ended;
  if (total === 0) return 'No force merge is running.';
  const parts: string[] = [];
  if (running > 0) parts.push(`${formatInt(running)} ${running === 1 ? 'index is' : 'indices are'} being force merged`);
  if (ended > 0) parts.push(`${formatInt(ended)} ended while you watched`);
  return `${parts.join(', ')}.`;
}
