/**
 * Pure helpers of the Data Streams screen: the list query and its request parameters, the sort
 * rules, and the display values of a row (retention, last write, size). No texts of sentences live
 * here beyond the short cell values; the components own the rest.
 */
import { EM_DASH } from './format';

export interface DataStreamListQuery {
  /** A server sort key (`DATA_STREAM_SORT_FIELDS`); empty keeps the default order (name). */
  sort: string;
  dir: 'asc' | 'desc';
  q: string;
  /** Include hidden and system streams. */
  hidden: boolean;
  /** Ask Elasticsearch for the time of the last write (statistics; can be slow on big clusters). */
  lastWrite: boolean;
}

export const DATA_STREAM_SORT_FIELDS: readonly string[] = [
  'name',
  'status',
  'generation',
  'indices',
  'size',
  'docs',
  'template',
  'policy',
  'retention',
  'last_write',
  'indexing',
  'search',
];

export function emptyQuery(): DataStreamListQuery {
  return { sort: '', dir: 'asc', q: '', hidden: false, lastWrite: false };
}

/** Query-string parameters of `GET data-streams`; defaults (sort, filter, switches off) are left out. */
export function dataStreamParams(
  query: DataStreamListQuery,
  offset: number,
  limit: number,
): Record<string, string | number | boolean | undefined> {
  return {
    offset,
    limit,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    q: query.q.trim() || undefined,
    hidden: query.hidden || undefined,
    last_write: query.lastWrite || undefined,
    // The indexing and search rate of each stream: one cheap shared counter read on the server, and the
    // answer says whether it could be read (the columns are hidden when not).
    rates: true,
  };
}

/** Sort state after a click on a header: the same column flips the direction, a new one starts ascending. */
export function nextDataStreamSort(
  current: { sort: string; dir: 'asc' | 'desc' },
  field: string,
): { sort: string; dir: 'asc' | 'desc' } {
  if (current.sort === field) return { sort: field, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  return { sort: field, dir: 'asc' };
}

export interface RetentionInfo {
  kind: 'ilm' | 'dsl' | 'none';
  /** The cell text: the policy name, `DSL 30d`, or a dash. */
  text: string;
  /** The badge shown next to the text (`ILM`), if any. */
  badge: string | null;
}

/** What the Retention cell shows: the ILM policy with an "ILM" badge, "DSL 30d" (or "DSL" without a
 * retention period), or a dash. A stream with the kind `ilm` but no policy name shows just the badge. */
export function retentionInfo(kind: string, retention: string | null | undefined, ilmPolicy: string | null | undefined): RetentionInfo {
  if (kind === 'ilm') return { kind: 'ilm', text: ilmPolicy ?? '', badge: 'ILM' };
  if (kind === 'dsl') return { kind: 'dsl', text: retention ? `DSL ${retention}` : 'DSL', badge: null };
  return { kind: 'none', text: '-', badge: null };
}

/** A plain-text form of the retention for titles and sentences. */
export function retentionLabel(kind: string, retention: string | null | undefined, ilmPolicy: string | null | undefined): string {
  const r = retentionInfo(kind, retention, ilmPolicy);
  if (r.kind === 'ilm') return r.text ? `ILM ${r.text}` : 'ILM';
  return r.text;
}

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** `just now`, `5 min ago`, `3 h ago`, `12 d ago`, or a dash for an unknown time. */
export function relativeTime(epochMs: number | null | undefined, now: number): string {
  if (epochMs === null || epochMs === undefined || !Number.isFinite(epochMs)) return EM_DASH;
  const age = Math.max(0, now - epochMs);
  if (age < MINUTE) return 'just now';
  if (age < HOUR) return `${Math.floor(age / MINUTE)} min ago`;
  if (age < DAY) return `${Math.floor(age / HOUR)} h ago`;
  return `${Math.floor(age / DAY)} d ago`;
}

/** The text of the Last write cell: a dash while the statistics were not asked for or have no value. */
export function lastWriteCell(loaded: boolean, epochMs: number | null | undefined, now: number): string {
  return loaded ? relativeTime(epochMs, now) : EM_DASH;
}

/** `#/c/<cluster>/datastreams/<name>`: the deep link of the detail panel (see `clusterHash`). */
export const DATA_STREAMS_TAB = 'datastreams';

let remembered: DataStreamListQuery = emptyQuery();

/** The list query of the last visit, so coming back from a detail view (a route change) keeps the filter and sort. */
export function recallQuery(): DataStreamListQuery {
  return { ...remembered };
}

export function rememberQuery(query: DataStreamListQuery): void {
  remembered = { ...query };
}

/** The columns of the backing-indices table that can be sorted. */
export type BackingSortKey = 'name' | 'generation' | 'tier' | 'policy' | 'health' | 'size' | 'docs';

export interface BackingRow {
  name: string;
  ilm_policy: string | null;
  tier: string | null;
  health: string | null;
  size_bytes: number | null;
  docs: number | null;
}

/** The generation of a backing index, the number at the end of `.ds-<stream>-<date>-<generation>`; null when absent. */
export function backingGeneration(name: string): number | null {
  const m = /-(\d+)$/.exec(name);
  return m ? Number(m[1]) : null;
}

const HEALTH_RANK: Record<string, number> = { green: 0, yellow: 1, red: 2 };

function sortValue(row: BackingRow, key: BackingSortKey): string | number | null {
  switch (key) {
    case 'name':
      return row.name;
    case 'generation':
      return backingGeneration(row.name);
    case 'tier':
      return row.tier;
    case 'policy':
      return row.ilm_policy;
    case 'health':
      return row.health === null ? null : (HEALTH_RANK[row.health] ?? 3);
    case 'size':
      return row.size_bytes;
    case 'docs':
      return row.docs;
  }
}

/**
 * A sorted copy of the backing indices (client side; the input is not changed). Rows without a
 * value come last in either direction, ties keep their order, and an empty key keeps the order
 * given (oldest first).
 */
export function sortBacking<T extends BackingRow>(rows: readonly T[], key: BackingSortKey | '', dir: 'asc' | 'desc'): T[] {
  const out = [...rows];
  if (key === '') return out;
  const sign = dir === 'asc' ? 1 : -1;
  return out
    .map((row, i) => ({ row, i, v: sortValue(row, key) }))
    .sort((a, b) => {
      if (a.v === null || b.v === null) return a.v === b.v ? a.i - b.i : a.v === null ? 1 : -1;
      const c = typeof a.v === 'number' && typeof b.v === 'number' ? a.v - b.v : String(a.v).localeCompare(String(b.v), 'en');
      return c !== 0 ? c * sign : a.i - b.i;
    })
    .map((x) => x.row);
}
