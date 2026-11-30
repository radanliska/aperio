import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from './api';
import { PrefetchScheduler, prefetchEnabled, prefetchTasks, type PrefetchTask } from './prefetch';

const tasks = (n: number): PrefetchTask[] => Array.from({ length: n }, (_, i) => ({ id: `t${i}`, path: `p${i}` }));

/** A run function whose calls stay open until the test settles them. */
function manualRun() {
  const calls: { task: PrefetchTask; signal: AbortSignal; resolve: () => void; reject: (e: unknown) => void }[] = [];
  const run = vi.fn((task: PrefetchTask, signal: AbortSignal) => new Promise<void>((resolve, reject) => calls.push({ task, signal, resolve, reject })));
  return { run, calls };
}

const tick = () => vi.advanceTimersByTimeAsync(0);

describe('prefetchTasks', () => {
  it('lists the cheap screens in priority order under the api base', () => {
    const list = prefetchTasks('api/c/prod');
    expect(list.map((t) => t.id)).toEqual(['nodes', 'indices', 'ilm', 'data-streams', 'templates', 'aliases', 'snapshots']);
    expect(list[0]).toEqual({ id: 'nodes', path: 'api/c/prod/nodes', query: { offset: 0, limit: 100, sort: 'name', dir: 'asc' } });
    expect(list.every((t) => t.path.startsWith('api/c/prod/'))).toBe(true);
  });

  it('never lists a heavy screen and fetches only the first window', () => {
    const list = prefetchTasks('x');
    expect(list.map((t) => t.path).join()).not.toMatch(/stats|shards|segments|mapping/);
    for (const t of list) if (t.query) expect(t.query).toMatchObject({ offset: 0, limit: 100 });
  });
});

describe('PrefetchScheduler', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('runs tasks in queue order', async () => {
    const order: string[] = [];
    const s = new PrefetchScheduler(tasks(4), async (t) => void order.push(t.id), { isHidden: () => false });
    s.start();
    await tick();
    expect(order).toEqual(['t0', 't1', 't2', 't3']);
    expect(s.pending).toBe(0);
  });

  it('never runs more than two at once and starts the next when one finishes', async () => {
    const { run, calls } = manualRun();
    const s = new PrefetchScheduler(tasks(5), run, { isHidden: () => false });
    s.start();
    expect(run).toHaveBeenCalledTimes(2);
    expect(s.pending).toBe(3);
    calls[0]!.resolve();
    await tick();
    expect(run).toHaveBeenCalledTimes(3);
    expect(calls.map((c) => c.task.id)).toEqual(['t0', 't1', 't2']);
    calls[1]!.resolve();
    calls[2]!.resolve();
    await tick();
    expect(run).toHaveBeenCalledTimes(5);
  });

  it('honors a custom concurrency', () => {
    const { run } = manualRun();
    new PrefetchScheduler(tasks(5), run, { concurrency: 1, isHidden: () => false }).start();
    expect(run).toHaveBeenCalledTimes(1);
  });

  it('pauses for the Retry-After of a 429 and then continues', async () => {
    const { run, calls } = manualRun();
    const s = new PrefetchScheduler(tasks(2), run, { concurrency: 1, isHidden: () => false });
    s.start();
    calls[0]!.reject(new ApiError('http', 429, 'slow down', undefined, { retryAfterMs: 5000 }));
    await tick();
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(4900);
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(200);
    expect(run).toHaveBeenCalledTimes(2);
  });

  it('uses its own back-off when the 429 has no Retry-After, and doubles it', async () => {
    const { run, calls } = manualRun();
    const s = new PrefetchScheduler(tasks(3), run, { concurrency: 1, backoffMs: 1000, isHidden: () => false });
    s.start();
    calls[0]!.reject(new ApiError('http', 429, 'busy'));
    await tick();
    await vi.advanceTimersByTimeAsync(999);
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(2);
    expect(run).toHaveBeenCalledTimes(2);
    calls[1]!.reject(new ApiError('http', 503, 'down'));
    await tick();
    await vi.advanceTimersByTimeAsync(1500);
    expect(run).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(600);
    expect(run).toHaveBeenCalledTimes(3);
  });

  it('drops a task that fails with 403 without pausing', async () => {
    const { run, calls } = manualRun();
    const s = new PrefetchScheduler(tasks(2), run, { concurrency: 1, isHidden: () => false });
    s.start();
    calls[0]!.reject(new ApiError('forbidden', 403, 'no'));
    await tick();
    expect(run).toHaveBeenCalledTimes(2);
    expect(s.active).toBe(true);
  });

  it('cancels everything on a 401', async () => {
    const { run, calls } = manualRun();
    const s = new PrefetchScheduler(tasks(3), run, { concurrency: 1, isHidden: () => false });
    s.start();
    calls[0]!.reject(new ApiError('unauthorized', 401, 'login'));
    await tick();
    expect(s.active).toBe(false);
    expect(s.pending).toBe(0);
    expect(run).toHaveBeenCalledTimes(1);
  });

  it('cancels all: clears the queue, aborts what is in flight, and starts nothing more', async () => {
    const { run, calls } = manualRun();
    const s = new PrefetchScheduler(tasks(5), run, { isHidden: () => false });
    s.start();
    s.cancel();
    expect(s.active).toBe(false);
    expect(s.pending).toBe(0);
    expect(calls.every((c) => c.signal.aborted)).toBe(true);
    calls[0]!.reject(new DOMException('aborted', 'AbortError'));
    calls[1]!.resolve();
    await vi.advanceTimersByTimeAsync(5000);
    expect(run).toHaveBeenCalledTimes(2);
  });

  it('keeps the queue while the tab is hidden and runs it once visible', async () => {
    let hidden = true;
    const { run } = manualRun();
    const s = new PrefetchScheduler(tasks(3), run, { isHidden: () => hidden });
    s.start();
    expect(run).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(5000);
    expect(run).not.toHaveBeenCalled();
    expect(s.pending).toBe(3);
    hidden = false;
    await vi.advanceTimersByTimeAsync(1000);
    expect(run).toHaveBeenCalledTimes(2);
  });

  it('stops after the idle time without user activity, and touch() postpones it', async () => {
    const { run, calls } = manualRun();
    const s = new PrefetchScheduler(tasks(4), run, { concurrency: 1, idleMs: 10_000, slowMs: 1e9, isHidden: () => false });
    s.start();
    await vi.advanceTimersByTimeAsync(8000);
    s.touch();
    await vi.advanceTimersByTimeAsync(8000);
    calls[0]!.resolve();
    await tick();
    expect(s.active).toBe(true);
    expect(run).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(11_000);
    calls[1]!.resolve();
    await tick();
    expect(s.active).toBe(false);
    expect(run).toHaveBeenCalledTimes(2);
  });

  it('slows down after an answer slower than slowMs', async () => {
    const { run, calls } = manualRun();
    const s = new PrefetchScheduler(tasks(2), run, { concurrency: 1, slowMs: 100, backoffMs: 1000, isHidden: () => false });
    s.start();
    await vi.advanceTimersByTimeAsync(500);
    calls[0]!.resolve();
    await tick();
    expect(run).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1100);
    expect(run).toHaveBeenCalledTimes(2);
  });
});

describe('prefetchEnabled', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  const storage = (value: string | null) => ({ getItem: (k: string) => (k === 'ap.prefetch' ? value : null) });

  it('follows the server value, on by default', () => {
    vi.stubGlobal('localStorage', storage(null));
    expect(prefetchEnabled(undefined)).toBe(true);
    expect(prefetchEnabled(true)).toBe(true);
    expect(prefetchEnabled(false)).toBe(false);
  });

  it('lets a local "off" override the server', () => {
    vi.stubGlobal('localStorage', storage('off'));
    expect(prefetchEnabled(true)).toBe(false);
    expect(prefetchEnabled(undefined)).toBe(false);
  });

  it('ignores unavailable storage', () => {
    vi.stubGlobal('localStorage', {
      getItem: () => {
        throw new Error('blocked');
      },
    });
    expect(prefetchEnabled(true)).toBe(true);
    expect(prefetchEnabled(false)).toBe(false);
  });
});
