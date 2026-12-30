import { describe, expect, it } from 'vitest';
import type { ClusterEvent } from '../api-types/ClusterEvent';
import type { SseChange } from '../api-types/SseChange';
import {
  ALL_KINDS,
  countByKind,
  sanitizeKinds,
  EventLog,
  connectionText,
  describeEvent,
  entriesOfChange,
  filterEntries,
  groupOfKind,
  healthTrend,
  markerEntry,
  type EventEntry,
} from './events-model';

const text = (ev: ClusterEvent) => describeEvent(ev).segments.map((s) => s.t).join('');
const sev = (ev: ClusterEvent) => describeEvent(ev).severity;
const links = (ev: ClusterEvent) =>
  describeEvent(ev).segments.filter((s) => s.link).map((s) => `${s.link}:${s.t}`);

describe('describeEvent: one sentence and severity per kind', () => {
  it('index_added', () => {
    const ev: ClusterEvent = { kind: 'index_added', name: 'logs-1', health: 'yellow', status: 'open', pri: 1, rep: 2 };
    expect(text(ev)).toBe('Index logs-1 was added (yellow, 1 primary, 2 replicas)');
    expect(sev(ev)).toBe('info');
    expect(links(ev)).toEqual(['index:logs-1']);
    expect(text({ ...ev, status: 'close', health: null, pri: 3, rep: 1 })).toBe(
      'Index logs-1 was added (closed, 3 primaries, 1 replica)',
    );
  });
  it('index_deleted', () => {
    const ev: ClusterEvent = { kind: 'index_deleted', name: 'old' };
    expect(text(ev)).toBe('Index old was deleted');
    expect(sev(ev)).toBe('warning');
  });
  it('index_health_changed: worse is warning or error, better is good', () => {
    const mk = (from: string | null, to: string | null): ClusterEvent => ({ kind: 'index_health_changed', name: 'i', from, to });
    expect(text(mk('green', 'yellow'))).toBe('Index i health changed from green to yellow');
    expect(sev(mk('green', 'yellow'))).toBe('warning');
    expect(sev(mk('yellow', 'red'))).toBe('error');
    expect(sev(mk('red', 'yellow'))).toBe('info'); // better, but not healthy yet
    expect(sev(mk('yellow', 'green'))).toBe('good');
    expect(text(mk(null, 'green'))).toBe('Index i health changed from none to green');
    expect(sev(mk('green', null))).toBe('info');
  });
  it('index_status_changed', () => {
    const mk = (from: string, to: string): ClusterEvent => ({ kind: 'index_status_changed', name: 'i', from, to });
    expect(text(mk('open', 'close'))).toBe('Index i was closed');
    expect(sev(mk('open', 'close'))).toBe('warning');
    expect(text(mk('close', 'open'))).toBe('Index i was opened');
    expect(sev(mk('close', 'open'))).toBe('good');
    expect(text(mk('open', 'weird'))).toBe('Index i status changed from open to weird');
  });
  it('index_shards_changed mentions only what changed', () => {
    const ev: ClusterEvent = { kind: 'index_shards_changed', name: 'i', pri_from: 1, pri_to: 3, rep_from: 1, rep_to: 1 };
    expect(text(ev)).toBe('Index i shard layout changed: primaries from 1 to 3');
    expect(text({ ...ev, pri_to: 1, rep_to: 2 })).toBe('Index i shard layout changed: replicas from 1 to 2');
    expect(text({ ...ev, rep_to: 0 })).toBe('Index i shard layout changed: primaries from 1 to 3, replicas from 1 to 0');
    expect(sev(ev)).toBe('info');
  });
  it('node_joined and node_left', () => {
    expect(text({ kind: 'node_joined', name: 'n1', ip: '10.0.0.1' })).toBe('Node n1 joined the cluster (10.0.0.1)');
    expect(sev({ kind: 'node_joined', name: 'n1', ip: '' })).toBe('good');
    expect(text({ kind: 'node_joined', name: 'n1', ip: '' })).toBe('Node n1 joined the cluster');
    const left: ClusterEvent = { kind: 'node_left', name: 'n2' };
    expect(text(left)).toBe('Node n2 left the cluster');
    expect(sev(left)).toBe('error');
    expect(links(left)).toEqual(['node:n2']);
  });
  it('master_changed', () => {
    const ev: ClusterEvent = { kind: 'master_changed', from: 'm1', to: 'm2' };
    expect(text(ev)).toBe('Master changed from m1 to m2');
    expect(sev(ev)).toBe('warning');
    expect(links(ev)).toEqual(['node:m1', 'node:m2']);
    expect(text({ kind: 'master_changed', from: null, to: 'm2' })).toBe('Master changed from none to m2');
    expect(sev({ kind: 'master_changed', from: 'm1', to: null })).toBe('error');
  });
  it('cluster_health_changed', () => {
    const mk = (from: string, to: string): ClusterEvent => ({ kind: 'cluster_health_changed', from, to });
    expect(text(mk('green', 'red'))).toBe('Cluster health changed from green to red');
    expect(sev(mk('green', 'red'))).toBe('error');
    expect(sev(mk('green', 'yellow'))).toBe('warning');
    expect(sev(mk('red', 'green'))).toBe('good');
  });
  it('shard_counts_changed lists the changed counters', () => {
    const c = (from: number, to: number) => ({ from, to });
    const ev: ClusterEvent = { kind: 'shard_counts_changed', unassigned: c(0, 4), initializing: c(1, 1), relocating: c(2, 0) };
    expect(text(ev)).toBe('Shard totals changed: unassigned 0 to 4, relocating 2 to 0');
    expect(sev(ev)).toBe('warning');
    expect(sev({ ...ev, unassigned: c(4, 0) } as ClusterEvent)).toBe('good');
    expect(sev({ ...ev, unassigned: c(3, 3) } as ClusterEvent)).toBe('info');
  });
  it('shard_relocating with and without a target', () => {
    const ev: ClusterEvent = { kind: 'shard_relocating', index: 'i', shard: 2, primary: true, from_node: 'a', to_node: 'b' };
    expect(text(ev)).toBe('Primary shard 2 of i is relocating from a to b');
    expect(links(ev)).toEqual(['index:i', 'node:a', 'node:b']);
    expect(text({ ...ev, primary: false, to_node: null })).toBe('Replica shard 2 of i is relocating from a to another node');
    expect(sev(ev)).toBe('info');
  });
  it('shard_moved', () => {
    const ev: ClusterEvent = { kind: 'shard_moved', index: 'i', shard: 0, primary: false, from_node: 'a', to_node: 'b' };
    expect(text(ev)).toBe('Replica shard 0 of i moved from a to b');
    expect(sev(ev)).toBe('info');
  });
  it('an unknown future kind still gets a sentence', () => {
    const ev = { kind: 'something_new' } as unknown as ClusterEvent;
    expect(text(ev)).toBe('Event: something new');
  });
});

describe('groups and trends', () => {
  it('maps every server kind to a filter group', () => {
    expect(groupOfKind('index_added')).toBe('index');
    expect(groupOfKind('node_left')).toBe('node');
    expect(groupOfKind('master_changed')).toBe('node');
    expect(groupOfKind('cluster_health_changed')).toBe('cluster');
    expect(groupOfKind('shard_counts_changed')).toBe('cluster');
    expect(groupOfKind('shard_moved')).toBe('shard');
    expect(groupOfKind('whatever')).toBe('system');
  });
  it('healthTrend', () => {
    expect(healthTrend('green', 'red')).toBe(1);
    expect(healthTrend('red', 'green')).toBe(-1);
    expect(healthTrend('green', 'green')).toBe(0);
    expect(healthTrend(null, 'green')).toBe(0);
  });
});

function change(version: number, events: ClusterEvent[], omitted: SseChange['omitted'] = []): SseChange {
  return { version, taken_at: 1_000_000 + version, events, omitted };
}

describe('entriesOfChange', () => {
  it('appends in reverse so the newest-first view reads in server order, with "N more" last', () => {
    let n = 0;
    const entries = entriesOfChange(
      change(
        7,
        [
          { kind: 'cluster_health_changed', from: 'green', to: 'yellow' },
          { kind: 'node_left', name: 'n1' },
          { kind: 'index_deleted', name: 'x' },
        ],
        [{ kind: 'index_added', count: 250 }],
      ),
      () => ++n,
    );
    const view = filterEntries(entries, new Set(ALL_KINDS), '').map((e) => e.text);
    expect(view).toEqual([
      'Cluster health changed from green to yellow',
      'Node n1 left the cluster',
      'Index x was deleted',
      'and 250 more index added events (not listed)',
    ]);
    expect(entries.every((e) => e.version === 7 && e.takenAt === 1_000_007)).toBe(true);
    expect(new Set(entries.map((e) => e.seq)).size).toBe(4);
    const more = entries.find((e) => e.kind === 'omitted');
    expect(more?.group).toBe('index');
    expect(more?.label).toBe('More');
  });
  it('omitted summaries take the severity of their kind and singular wording', () => {
    const [e] = entriesOfChange(change(1, [], [{ kind: 'node_left', count: 1 }]), () => 1);
    expect(e?.severity).toBe('error');
    expect(e?.text).toBe('and 1 more node left event (not listed)');
    expect(entriesOfChange(change(1, [], [{ kind: 'node_left', count: 0 }]), () => 1)).toEqual([]);
  });
});

function entry(seq: number, text: string, kind = 'index_added', group: EventEntry['group'] = 'index'): EventEntry {
  return { seq, version: seq, takenAt: seq, kind, group, severity: 'info', label: 'X', segments: [{ t: text }], text };
}

describe('filterEntries', () => {
  const list = [
    entry(1, 'Index alpha added'),
    entry(2, 'Node beta left', 'node_left', 'node'),
    entry(3, 'Index Gamma deleted', 'index_deleted'),
    markerEntry(4, 4, 'History reset'),
  ];
  it('is newest first and filters by kind (markers always pass)', () => {
    expect(filterEntries(list, new Set(ALL_KINDS), '').map((e) => e.seq)).toEqual([4, 3, 2, 1]);
    expect(filterEntries(list, new Set(['node_left']), '').map((e) => e.seq)).toEqual([4, 2]);
    expect(filterEntries(list, new Set(['index_added', 'index_deleted']), '').map((e) => e.seq)).toEqual([4, 3, 1]);
    expect(filterEntries(list, new Set(), '').map((e) => e.seq)).toEqual([4]);
  });
  it('combines the kinds with the text filter', () => {
    expect(filterEntries(list, new Set(['index_added', 'index_deleted']), 'gamma').map((e) => e.seq)).toEqual([3]);
  });
  it('counts per kind among the entries the text lets through', () => {
    expect(countByKind(list, '')).toEqual({ index_added: 1, node_left: 1, index_deleted: 1 });
    expect(countByKind(list, 'index')).toEqual({ index_added: 1, index_deleted: 1 });
  });
  it('keeps only known kinds of a stored list and all when nothing is stored', () => {
    expect(sanitizeKinds(['shard_moved', 'bogus', 3])).toEqual(['shard_moved']);
    expect(sanitizeKinds(null)).toEqual([...ALL_KINDS]);
    expect(sanitizeKinds([])).toEqual([]);
  });
  it('matches text case-insensitively', () => {
    expect(filterEntries(list, new Set(ALL_KINDS), '  gamma ').map((e) => e.seq)).toEqual([3]);
    expect(filterEntries(list, new Set(ALL_KINDS), 'nothing')).toEqual([]);
  });
});

describe('EventLog', () => {
  const many = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => entry(from + i, `e${from + i}`));

  it('keeps only the newest `cap` entries', () => {
    const log = new EventLog(5);
    log.add(many(1, 3));
    log.add(many(4, 8));
    expect(log.entries.map((e) => e.seq)).toEqual([4, 5, 6, 7, 8]);
    log.add(many(9, 100));
    expect(log.entries.map((e) => e.seq)).toEqual([96, 97, 98, 99, 100]);
  });

  it('buffers while paused, counts pending, and resume appends in order', () => {
    const log = new EventLog(100);
    log.add(many(1, 2));
    log.pause();
    expect(log.add(many(3, 5))).toBe(0);
    expect(log.entries.map((e) => e.seq)).toEqual([1, 2]);
    expect(log.pending).toBe(3);
    expect(log.resume()).toBe(3);
    expect(log.paused).toBe(false);
    expect(log.pending).toBe(0);
    expect(log.entries.map((e) => e.seq)).toEqual([1, 2, 3, 4, 5]);
  });

  it('caps the pause buffer too and reports what overflowed', () => {
    const log = new EventLog(3);
    log.pause();
    log.add(many(1, 2));
    log.add(many(3, 6));
    expect(log.pending).toBe(3);
    expect(log.droppedWhilePaused).toBe(3);
    log.resume();
    expect(log.entries.map((e) => e.seq)).toEqual([4, 5, 6]);
    expect(log.droppedWhilePaused).toBe(0);
  });

  it('clear empties log and buffer but keeps the paused state', () => {
    const log = new EventLog(10);
    log.add(many(1, 3));
    log.pause();
    log.add(many(4, 5));
    log.clear();
    expect(log.entries).toEqual([]);
    expect(log.pending).toBe(0);
    expect(log.paused).toBe(true);
    log.add(many(6, 6));
    expect(log.pending).toBe(1);
  });

  it('replaces arrays instead of mutating them', () => {
    const log = new EventLog(10);
    log.add(many(1, 2));
    const before = log.entries;
    log.add(many(3, 3));
    expect(before).toHaveLength(2);
    expect(log.entries).toHaveLength(3);
  });
});

describe('connectionText', () => {
  it('has a label and tooltip for every state and reason', () => {
    expect(connectionText('live', null).label).toBe('Live');
    expect(connectionText('connecting', null).label).toBe('Connecting');
    expect(connectionText('reconnecting', 'too_many_streams').tooltip).toContain('Too many');
    expect(connectionText('reconnecting', 'unreachable').tooltip).toContain('Polling');
    expect(connectionText('off', 'hidden').label).toBe('Paused');
    expect(connectionText('off', 'unauthorized').tooltip).toContain('credentials');
    expect(connectionText('off', 'disabled').tooltip).toContain('Off');
  });
});
