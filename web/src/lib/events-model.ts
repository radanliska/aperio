/**
 * Pure model of the Events tab: turns `change` messages into display entries (kind, group,
 * severity, a sentence), filters them, and keeps them in a capped log with pause/resume.
 * No Svelte and no DOM in here, so it is unit tested directly.
 */
import type { ClusterEvent } from '../api-types/ClusterEvent';
import type { SseChange } from '../api-types/SseChange';

export type EventGroup = 'index' | 'node' | 'cluster' | 'shard';
/** `system` entries (history markers) are not filterable. */
export type EntryGroup = EventGroup | 'system';
export type Severity = 'good' | 'info' | 'warning' | 'error';

export const EVENT_GROUPS: ReadonlyArray<{ id: EventGroup; label: string }> = [
  { id: 'index', label: 'Indices' },
  { id: 'node', label: 'Nodes' },
  { id: 'cluster', label: 'Cluster' },
  { id: 'shard', label: 'Shards' },
];

export const ALL_GROUPS: readonly EventGroup[] = EVENT_GROUPS.map((g) => g.id);

/** Every kind the server emits (the filter chips), in the order of the groups. */
export const EVENT_KINDS: ReadonlyArray<{ id: string; label: string; group: EventGroup }> = [
  { id: 'index_added', label: 'Added', group: 'index' },
  { id: 'index_deleted', label: 'Deleted', group: 'index' },
  { id: 'index_health_changed', label: 'Index health', group: 'index' },
  { id: 'index_status_changed', label: 'Status', group: 'index' },
  { id: 'index_shards_changed', label: 'Index shards', group: 'index' },
  { id: 'node_joined', label: 'Joined', group: 'node' },
  { id: 'node_left', label: 'Left', group: 'node' },
  { id: 'master_changed', label: 'Master', group: 'node' },
  { id: 'cluster_health_changed', label: 'Cluster health', group: 'cluster' },
  { id: 'shard_counts_changed', label: 'Counts', group: 'cluster' },
  { id: 'shard_relocating', label: 'Relocating', group: 'shard' },
  { id: 'shard_moved', label: 'Moved', group: 'shard' },
];

export const ALL_KINDS: readonly string[] = EVENT_KINDS.map((k) => k.id);

/** Newest entries kept in the log; older ones are dropped. */
export const EVENT_CAP = 2000;

export type SegmentLink = 'index' | 'node';
/** A piece of a sentence; pieces with `link` name an index or a node and can be clickable. */
export interface Segment {
  t: string;
  link?: SegmentLink;
}

export interface EventEntry {
  /** Monotonic sequence number (unique within one log); the keyed-each key. */
  seq: number;
  /** Snapshot version of the message. 0 for entries made by the client. */
  version: number;
  /** Time the snapshot was taken (epoch ms). */
  takenAt: number;
  /** The server's event kind, `omitted`, or `marker`. */
  kind: string;
  group: EntryGroup;
  /** The kind an `omitted` summary stands for (the kind filter and counts use it); the entry's own kind otherwise. */
  of?: string;
  severity: Severity;
  /** Short badge text. */
  label: string;
  segments: Segment[];
  /** The sentence as plain text (filtering, titles, accessibility). */
  text: string;
}

const KIND_GROUP: Record<string, EventGroup> = {
  index_added: 'index',
  index_deleted: 'index',
  index_health_changed: 'index',
  index_status_changed: 'index',
  index_shards_changed: 'index',
  node_joined: 'node',
  node_left: 'node',
  master_changed: 'node',
  cluster_health_changed: 'cluster',
  shard_counts_changed: 'cluster',
  shard_relocating: 'shard',
  shard_moved: 'shard',
};

const KIND_LABEL: Record<string, string> = {
  index_added: 'Added',
  index_deleted: 'Deleted',
  index_health_changed: 'Health',
  index_status_changed: 'Status',
  index_shards_changed: 'Shards',
  node_joined: 'Joined',
  node_left: 'Left',
  master_changed: 'Master',
  cluster_health_changed: 'Cluster',
  shard_counts_changed: 'Counts',
  shard_relocating: 'Relocating',
  shard_moved: 'Moved',
  omitted: 'More',
  marker: 'Notice',
};

export function groupOfKind(kind: string): EntryGroup {
  return KIND_GROUP[kind] ?? 'system';
}

/** `index_added` -> `index added`. */
export function kindPhrase(kind: string): string {
  return kind.replace(/_/g, ' ');
}

const HEALTH_RANK: Record<string, number> = { green: 0, yellow: 1, red: 2 };

function healthSeverity(to: string | null): Severity {
  if (to === 'red') return 'error';
  if (to === 'yellow') return 'warning';
  if (to === 'green') return 'good';
  return 'info';
}

/** Compares two health values; 1 = `to` is worse, -1 = better, 0 = equal or not comparable. */
export function healthTrend(from: string | null, to: string | null): -1 | 0 | 1 {
  const a = from === null ? undefined : HEALTH_RANK[from];
  const b = to === null ? undefined : HEALTH_RANK[to];
  if (a === undefined || b === undefined || a === b) return 0;
  return b > a ? 1 : -1;
}

/** Severity of a bare kind (used for the "N more" summaries, which carry no detail). */
export function severityOfKind(kind: string): Severity {
  switch (kind) {
    case 'index_deleted':
      return 'warning';
    case 'node_left':
      return 'error';
    case 'master_changed':
      return 'warning';
    case 'node_joined':
      return 'good';
    default:
      return 'info';
  }
}

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
const show = (v: string | null) => (v === null || v === '' ? 'none' : v);
const t = (s: string): Segment => ({ t: s });
const idx = (name: string): Segment => ({ t: name, link: 'index' });
const node = (name: string): Segment => ({ t: name, link: 'node' });

interface Described {
  severity: Severity;
  segments: Segment[];
}

function countPhrase(name: string, c: { from: number; to: number }): string | null {
  return c.from === c.to ? null : `${name} ${c.from} to ${c.to}`;
}

/** Severity and sentence of one server event. Unknown future kinds still produce a sentence. */
export function describeEvent(ev: ClusterEvent): Described {
  switch (ev.kind) {
    case 'index_added': {
      const state = ev.status === 'close' ? 'closed' : ev.health ?? 'open';
      return {
        severity: 'info',
        segments: [
          t('Index '),
          idx(ev.name),
          t(` was added (${state}, ${plural(ev.pri, 'primary', 'primaries')}, ${plural(ev.rep, 'replica')})`),
        ],
      };
    }
    case 'index_deleted':
      return { severity: 'warning', segments: [t('Index '), idx(ev.name), t(' was deleted')] };
    case 'index_health_changed': {
      const trend = healthTrend(ev.from, ev.to);
      const severity = trend < 0 ? (ev.to === 'green' ? 'good' : 'info') : healthSeverity(ev.to);
      return {
        severity,
        segments: [t('Index '), idx(ev.name), t(` health changed from ${show(ev.from)} to ${show(ev.to)}`)],
      };
    }
    case 'index_status_changed': {
      if (ev.to === 'close') return { severity: 'warning', segments: [t('Index '), idx(ev.name), t(' was closed')] };
      if (ev.to === 'open') return { severity: 'good', segments: [t('Index '), idx(ev.name), t(' was opened')] };
      return {
        severity: 'info',
        segments: [t('Index '), idx(ev.name), t(` status changed from ${ev.from} to ${ev.to}`)],
      };
    }
    case 'index_shards_changed': {
      const parts: string[] = [];
      if (ev.pri_from !== ev.pri_to) parts.push(`primaries from ${ev.pri_from} to ${ev.pri_to}`);
      if (ev.rep_from !== ev.rep_to) parts.push(`replicas from ${ev.rep_from} to ${ev.rep_to}`);
      return {
        severity: 'info',
        segments: [t('Index '), idx(ev.name), t(` shard layout changed: ${parts.join(', ') || 'no change'}`)],
      };
    }
    case 'node_joined':
      return {
        severity: 'good',
        segments: [t('Node '), node(ev.name), t(ev.ip ? ` joined the cluster (${ev.ip})` : ' joined the cluster')],
      };
    case 'node_left':
      return { severity: 'error', segments: [t('Node '), node(ev.name), t(' left the cluster')] };
    case 'master_changed': {
      const segs: Segment[] = [t('Master changed from ')];
      segs.push(ev.from === null ? t('none') : node(ev.from), t(' to '), ev.to === null ? t('none') : node(ev.to));
      return { severity: ev.to === null ? 'error' : 'warning', segments: segs };
    }
    case 'cluster_health_changed':
      return {
        severity: healthSeverity(ev.to),
        segments: [t(`Cluster health changed from ${ev.from} to ${ev.to}`)],
      };
    case 'shard_counts_changed': {
      const parts = [
        countPhrase('unassigned', ev.unassigned),
        countPhrase('initializing', ev.initializing),
        countPhrase('relocating', ev.relocating),
      ].filter((p): p is string => p !== null);
      const severity: Severity =
        ev.unassigned.to > ev.unassigned.from ? 'warning' : ev.unassigned.to < ev.unassigned.from ? 'good' : 'info';
      return { severity, segments: [t(`Shard totals changed: ${parts.join(', ') || 'no change'}`)] };
    }
    case 'shard_relocating':
      return {
        severity: 'info',
        segments: [
          t(`${ev.primary ? 'Primary' : 'Replica'} shard ${ev.shard} of `),
          idx(ev.index),
          t(' is relocating from '),
          node(ev.from_node),
          ...(ev.to_node === null ? [t(' to another node')] : [t(' to '), node(ev.to_node)]),
        ],
      };
    case 'shard_moved':
      return {
        severity: 'info',
        segments: [
          t(`${ev.primary ? 'Primary' : 'Replica'} shard ${ev.shard} of `),
          idx(ev.index),
          t(' moved from '),
          node(ev.from_node),
          t(' to '),
          node(ev.to_node),
        ],
      };
    default: {
      const kind = (ev as { kind?: unknown }).kind;
      return { severity: 'info', segments: [t(`Event: ${typeof kind === 'string' ? kindPhrase(kind) : 'unknown'}`)] };
    }
  }
}

function build(
  seq: number,
  version: number,
  takenAt: number,
  kind: string,
  group: EntryGroup,
  d: Described,
  of?: string,
): EventEntry {
  return {
    seq,
    version,
    takenAt,
    kind,
    group,
    ...(of !== undefined ? { of } : {}),
    severity: d.severity,
    label: KIND_LABEL[kind] ?? kindPhrase(kind),
    segments: d.segments,
    text: d.segments.map((s) => s.t).join(''),
  };
}

/**
 * Entries for one `change` message, in append order. The log is shown newest first, so the
 * events of one message are appended in reverse: they then read top to bottom in the order
 * the server sent them (cluster, nodes, indices, shards), and the "N more" lines come last.
 */
export function entriesOfChange(msg: SseChange, nextSeq: () => number): EventEntry[] {
  const out: EventEntry[] = [];
  for (let i = msg.omitted.length - 1; i >= 0; i--) {
    const o = msg.omitted[i];
    if (!o || o.count <= 0) continue;
    const d: Described = {
      severity: severityOfKind(o.kind),
      segments: [t(`and ${o.count.toLocaleString('en-US')} more ${kindPhrase(o.kind)} ${o.count === 1 ? 'event' : 'events'} (not listed)`)],
    };
    out.push(build(nextSeq(), msg.version, msg.taken_at, 'omitted', groupOfKind(o.kind), d, o.kind));
  }
  for (let i = msg.events.length - 1; i >= 0; i--) {
    const ev = msg.events[i];
    if (!ev) continue;
    out.push(build(nextSeq(), msg.version, msg.taken_at, ev.kind, groupOfKind(ev.kind), describeEvent(ev)));
  }
  return out;
}

/** A client-made notice (for example "the server restarted"). */
export function markerEntry(seq: number, takenAt: number, text: string, severity: Severity = 'warning'): EventEntry {
  return build(seq, 0, takenAt, 'marker', 'system', { severity, segments: [t(text)] });
}

/**
 * Filters and orders entries for display: newest first, only enabled kinds (markers always
 * pass), and an optional case-insensitive substring over the sentence.
 */
export function filterEntries(
  entries: readonly EventEntry[],
  kinds: ReadonlySet<string>,
  text: string,
): EventEntry[] {
  const needle = text.trim().toLowerCase();
  const out: EventEntry[] = [];
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    if (!e) continue;
    if (e.group !== 'system' && !kinds.has(e.of ?? e.kind)) continue;
    if (needle && !e.text.toLowerCase().includes(needle)) continue;
    out.push(e);
  }
  return out;
}

/** How many entries each kind has among those the text filter lets through (the live counts on the chips). */
export function countByKind(entries: readonly EventEntry[], text: string): Record<string, number> {
  const needle = text.trim().toLowerCase();
  const out: Record<string, number> = {};
  for (const e of entries) {
    if (e.group === 'system') continue;
    if (needle && !e.text.toLowerCase().includes(needle)) continue;
    const k = e.of ?? e.kind;
    out[k] = (out[k] ?? 0) + 1;
  }
  return out;
}

/** The kinds kept from a stored list: unknown values are dropped, a missing list means all. */
export function sanitizeKinds(stored: unknown): string[] {
  if (!Array.isArray(stored)) return [...ALL_KINDS];
  return stored.filter((k): k is string => typeof k === 'string' && ALL_KINDS.includes(k));
}

/**
 * The capped event log. While paused, new entries go to a side buffer (also capped) and
 * `pending` counts them; `resume` appends them. Arrays are replaced, never mutated, so the
 * reactive wrapper can hand `entries` to the UI directly.
 */
export class EventLog {
  entries: readonly EventEntry[] = [];
  paused = false;
  /** Entries dropped from the pause buffer because it overflowed. */
  droppedWhilePaused = 0;
  private buffer: readonly EventEntry[] = [];

  constructor(readonly cap = EVENT_CAP) {}

  get pending(): number {
    return this.buffer.length;
  }

  /** Adds entries in append order. Returns how many were added to the visible log. */
  add(list: readonly EventEntry[]): number {
    if (list.length === 0) return 0;
    if (this.paused) {
      this.buffer = this.trim(this.buffer.concat(list), true);
      return 0;
    }
    this.entries = this.trim(this.entries.concat(list), false);
    return list.length;
  }

  pause(): void {
    this.paused = true;
  }

  /** Appends what was buffered while paused; returns the number of entries released. */
  resume(): number {
    this.paused = false;
    const n = this.buffer.length;
    if (n > 0) {
      this.entries = this.trim(this.entries.concat(this.buffer), false);
      this.buffer = [];
    }
    this.droppedWhilePaused = 0;
    return n;
  }

  /** Empties the log and the pause buffer; the paused state stays. */
  clear(): void {
    this.entries = [];
    this.buffer = [];
    this.droppedWhilePaused = 0;
  }

  private trim(list: readonly EventEntry[], countDropped: boolean): readonly EventEntry[] {
    if (list.length <= this.cap) return list;
    if (countDropped) this.droppedWhilePaused += list.length - this.cap;
    return list.slice(list.length - this.cap);
  }
}

export type ConnectionName = 'connecting' | 'live' | 'reconnecting' | 'off';

/** Label and tooltip of the connection indicator. */
export function connectionText(state: ConnectionName, reason: string | null): { label: string; tooltip: string } {
  switch (state) {
    case 'live':
      return { label: 'Live', tooltip: 'Live: changes arrive over the event stream' };
    case 'connecting':
      return { label: 'Connecting', tooltip: 'Connecting to the event stream. Polling meanwhile.' };
    case 'reconnecting': {
      const why =
        reason === 'too_many_streams'
          ? 'Too many event streams are open for this cluster; retrying later.'
          : 'The event stream was lost; retrying.';
      return { label: 'Reconnecting', tooltip: `${why} Polling meanwhile.` };
    }
    case 'off':
      switch (reason) {
        case 'hidden':
          return { label: 'Paused', tooltip: 'Live updates are paused while the tab is in the background.' };
        case 'unauthorized':
          return {
            label: 'Off',
            tooltip: 'No live updates: Elasticsearch rejected your credentials. Use refresh to try again.',
          };
        case 'cluster_unauthenticated':
          return { label: 'Off', tooltip: 'No live updates: the cluster needs credentials. Sign in to the cluster first.' };
        case 'forbidden':
          return { label: 'Off', tooltip: 'No live updates: Elasticsearch denied access. Use refresh to try again.' };
        case 'session_expired':
          return { label: 'Off', tooltip: 'No live updates: the session has expired.' };
        default:
          return { label: 'Off', tooltip: 'Live updates are off (the refresh interval is Off).' };
      }
  }
}
