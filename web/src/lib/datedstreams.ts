/**
 * Pure logic of the list of all dated data stream groups on the Health check screen: the query of
 * the paged endpoint, the sort rule, the groups this browser ignores (kept in `localStorage`), the
 * texts of the filters, and what "Copy names" and the link to Data Streams carry. No DOM.
 */
import type { DatedStreamGroup } from '../api-types/DatedStreamGroup';
import { clusterHash } from './route';

/** Id of the health check whose detail is this list. */
export const DATED_CHECK_ID = 'datastream_dated_names';

/** Rows per window of the list. */
export const DATED_PAGE_SIZE = 25;

export interface DatedQuery {
  /** A key of `DATED_SORT_KEYS`; empty keeps the server order (still growing first). */
  sort: string;
  dir: 'asc' | 'desc';
  onlyActive: boolean;
  hideResolved: boolean;
}

export const DATED_SORT_KEYS: readonly string[] = ['group', 'members', 'new', 'shards', 'size', 'forecast', 'first', 'last'];

export function emptyDatedQuery(): DatedQuery {
  return { sort: '', dir: 'asc', onlyActive: false, hideResolved: false };
}

/** The next sort after a click on a column: the same column flips the direction, another starts ascending. */
export function nextDatedSort(current: Pick<DatedQuery, 'sort' | 'dir'>, key: string): Pick<DatedQuery, 'sort' | 'dir'> {
  if (current.sort === key) return { sort: key, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  return { sort: key, dir: 'asc' };
}

export function datedAriaSort(current: Pick<DatedQuery, 'sort' | 'dir'>, key: string): 'ascending' | 'descending' | 'none' {
  if (current.sort !== key) return 'none';
  return current.dir === 'asc' ? 'ascending' : 'descending';
}

/** Query-string parameters of `GET healthcheck/dated-streams`; defaults are left out. */
export function datedParams(
  query: DatedQuery,
  offset: number,
  ignore: readonly string[],
  names = false,
): Record<string, string | number | boolean | undefined> {
  return {
    offset: offset || undefined,
    limit: DATED_PAGE_SIZE,
    sort: query.sort || undefined,
    dir: query.sort ? query.dir : undefined,
    only_active: query.onlyActive || undefined,
    hide_resolved: query.hideResolved || undefined,
    ignore: ignore.length > 0 ? ignore.join(',') : undefined,
    names: names || undefined,
  };
}

// ---- groups this browser ignores ----

/** `localStorage` key of the name prefixes (`logs-legacy-`) this browser ignores. */
export const IGNORE_KEY = 'ap.healthcheck.datedIgnore';

type ReadStorage = Pick<Storage, 'getItem'>;
type WriteStorage = Pick<Storage, 'setItem'>;

function defaultStorage(): Storage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** The ignored prefixes; a failing storage, or a stored value of the wrong shape, gives an empty list. */
export function loadIgnored(storage: ReadStorage | null = defaultStorage()): string[] {
  try {
    const raw = storage?.getItem(IGNORE_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return [...new Set(parsed.filter((x): x is string => typeof x === 'string' && x.trim() !== ''))];
  } catch {
    return [];
  }
}

/** Keeps the ignored prefixes; false when the storage refused (the choice then lasts until the page closes). */
export function saveIgnored(prefixes: readonly string[], storage: WriteStorage | null = defaultStorage()): boolean {
  try {
    if (!storage) return false;
    storage.setItem(IGNORE_KEY, JSON.stringify(prefixes));
    return true;
  } catch {
    return false;
  }
}

/** The prefixes with `base` added (once). An empty base changes nothing. */
export function addIgnored(prefixes: readonly string[], base: string): string[] {
  const b = base.trim();
  return b === '' || prefixes.includes(b) ? [...prefixes] : [...prefixes, b];
}

/** The prefixes without `base`. */
export function removeIgnored(prefixes: readonly string[], base: string): string[] {
  return prefixes.filter((p) => p !== base);
}

// ---- texts and links ----

export const DATED_TEXT = {
  title: 'All groups',
  onlyActive: 'Only still growing',
  onlyActiveTitle: 'Groups with a new stream in the last 7 days',
  hideResolved: 'Hide resolved',
  hideResolvedTitle: 'Hide groups without a new stream for 30 days',
  copyNames: 'Copy names',
  copied: 'Copied.',
  copyFailed: 'The browser did not allow copying.',
  open: 'Open in Data Streams',
  ignore: 'Ignore',
  ignoreTitle: 'Hide this group in this browser',
  ignoredLine: (n: number) => `${n} ${n === 1 ? 'group' : 'groups'} ignored in this browser:`,
  ignoredConfig: (n: number) => `${n} more ${n === 1 ? 'group is' : 'groups are'} ignored by the server configuration (dated_ds_ignore).`,
  unignore: 'Stop ignoring',
  empty: 'No group matches the filters.',
  resolvedBadge: 'resolved',
  resolvedTitle: 'No new stream for 30 days',
  idleBadge: 'not growing',
  idleTitle: 'No new stream for 7 days',
  prev: 'Previous',
  next: 'Next',
  loading: 'Loading the groups…',
};

/** `Groups 26 to 50 of 61` (the window of the list). */
export function rangeText(offset: number, shown: number, matched: number): string {
  if (matched === 0 || shown === 0) return 'No groups';
  return `Groups ${offset + 1} to ${offset + shown} of ${matched}`;
}

/** `61 groups: 12 still growing, 49 not` (the counts after the ignore rules). */
export function countsText(active: number, inactive: number): string {
  const total = active + inactive;
  return `${total} ${total === 1 ? 'group' : 'groups'}: ${active} still growing, ${inactive} not`;
}

/** What "Copy names" puts on the clipboard: one `base*` pattern per line. */
export function namesText(names: readonly string[]): string {
  return names.join('\n');
}

/** The route of Data Streams filtered to the streams of a group (`logs-app-*`). */
export function openInDataStreamsHref(clusterId: string, group: Pick<DatedStreamGroup, 'base'>): string {
  return clusterHash(clusterId, 'datastreams', undefined, undefined, `${group.base}*`);
}

/** Whether `prev` / `next` are possible for a window. */
export function pageBounds(offset: number, shown: number, matched: number): { prev: boolean; next: boolean } {
  return { prev: offset > 0, next: offset + shown < matched };
}

/** The offset of the previous window (never below 0). */
export function prevOffset(offset: number): number {
  return Math.max(0, offset - DATED_PAGE_SIZE);
}

function fmtRate(v: number): string {
  return v >= 10 ? v.toFixed(0) : v.toFixed(2);
}

function fmtDays(v: number): string {
  return Math.abs(v - Math.round(v)) < 0.05 ? `${Math.round(v)} d` : `${v.toFixed(1)} d`;
}

/** `6 (1.09/day over 5.5 d)`: streams created in the last 7 days and their rate. */
export function newCell(g: Pick<DatedStreamGroup, 'new7' | 'per_day7' | 'window7'>): string {
  return `${g.new7} (${fmtRate(g.per_day7)}/day over ${fmtDays(g.window7)})`;
}

/** The group's state for its badge: `active` has none. */
export function groupState(g: Pick<DatedStreamGroup, 'active' | 'resolved'>): 'active' | 'idle' | 'resolved' {
  if (g.active) return 'active';
  return g.resolved ? 'resolved' : 'idle';
}
