import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SnapshotProgress } from '../api-types/SnapshotProgress';

const get = vi.fn();
vi.mock('./api', () => ({ api: { get: (...args: unknown[]) => get(...args) } }));

import { LoadWatch, describePhase, loadingText } from './loadwatch.svelte';

const progress = (over: Partial<SnapshotProgress>): SnapshotProgress => ({ phase: 'fetching', elapsed_ms: 0, done: [], pending: ['indices', 'shards', 'nodes', 'health'], ...over });

describe('describePhase', () => {
  it('says nothing when no build is reported', () => {
    expect(describePhase(null)).toBe('');
    expect(describePhase(progress({ phase: null, pending: [] }))).toBe('');
  });

  it('lists what is awaited and what has arrived', () => {
    expect(describePhase(progress({}))).toBe('Waiting for Elasticsearch: indices, shards, nodes, cluster health.');
    expect(describePhase(progress({ done: ['indices', 'nodes', 'health'], pending: ['shards'] }))).toBe(
      'Waiting for Elasticsearch: shards. Received: indices, nodes, cluster health.',
    );
  });

  it('names the later stages', () => {
    expect(describePhase(progress({ phase: 'details', done: ['indices', 'shards', 'nodes', 'health'], pending: [] }))).toBe('Reading node attributes and processor counts.');
    expect(describePhase(progress({ phase: 'assembling', pending: [] }))).toBe('Building the cluster snapshot.');
    expect(describePhase(progress({ phase: 'something-new' }))).toBe('');
  });
});

describe('loadingText', () => {
  it('shows seconds only from the first full second and never a percentage', () => {
    expect(loadingText('Loading the shard matrix', 0, null)).toBe('Loading the shard matrix…');
    expect(loadingText('Loading the shard matrix', 12.7, null)).toBe('Loading the shard matrix… 12 s');
    const t = loadingText('Loading the shard matrix', 5, progress({ done: ['nodes'], pending: ['shards'] }));
    expect(t).toBe('Loading the shard matrix… 5 s Waiting for Elasticsearch: shards. Received: nodes.');
    expect(t).not.toMatch(/%/);
  });
});

describe('LoadWatch', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    get.mockReset();
  });
  afterEach(() => vi.useRealTimers());

  it('counts seconds, polls the progress route, and stops cleanly', async () => {
    get.mockResolvedValue(progress({ done: ['nodes'], pending: ['shards'] }));
    const w = new LoadWatch('api/c/x');
    w.start();
    expect(w.running).toBe(true);
    await vi.advanceTimersByTimeAsync(3100);
    expect(w.elapsedSec).toBe(3);
    expect(get.mock.calls[0]?.[0]).toBe('api/c/x/snapshot/progress');
    expect(get.mock.calls.length).toBeGreaterThanOrEqual(3);
    expect(w.progress?.pending).toEqual(['shards']);
    w.stop();
    const calls = get.mock.calls.length;
    await vi.advanceTimersByTimeAsync(5000);
    expect(get.mock.calls.length).toBe(calls);
    expect(w.running).toBe(false);
  });

  it('keeps counting when the progress route fails', async () => {
    get.mockRejectedValue(new Error('down'));
    const w = new LoadWatch('api/c/x');
    w.start();
    await vi.advanceTimersByTimeAsync(2100);
    expect(w.elapsedSec).toBe(2);
    expect(w.progress).toBeNull();
    w.stop();
  });

  it('starts from zero again after a stop', async () => {
    get.mockResolvedValue(progress({}));
    const w = new LoadWatch('api/c/x');
    w.start();
    await vi.advanceTimersByTimeAsync(2100);
    w.stop();
    w.start();
    expect(w.elapsedSec).toBe(0);
    w.stop();
  });
});
