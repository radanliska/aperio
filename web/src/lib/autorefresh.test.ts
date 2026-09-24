import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { followRefresh } from './autorefresh';

describe('followRefresh', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  function setup(refreshMs: number, minGapMs?: number) {
    let hook: (() => void) | undefined;
    const unsubscribed = vi.fn();
    const fn = vi.fn();
    const stop = followRefresh(
      refreshMs,
      (h) => {
        hook = h;
        return unsubscribed;
      },
      fn,
      minGapMs,
    );
    return { fn, stop, unsubscribed, fire: () => hook?.() };
  }

  it('runs on the interval and stops cleanly', () => {
    vi.setSystemTime(10_000);
    const { fn, stop, unsubscribed } = setup(5_000);
    vi.advanceTimersByTime(5_000);
    expect(fn).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(10_000);
    expect(fn).toHaveBeenCalledTimes(3);
    stop();
    vi.advanceTimersByTime(20_000);
    expect(fn).toHaveBeenCalledTimes(3);
    expect(unsubscribed).toHaveBeenCalledTimes(1);
  });

  it('does not poll when the interval is off but still reacts to invalidations', () => {
    vi.setSystemTime(10_000);
    const { fn, fire } = setup(0);
    vi.advanceTimersByTime(60_000);
    expect(fn).not.toHaveBeenCalled();
    fire();
    expect(fn).toHaveBeenCalledTimes(1);
  });

  it('drops calls closer together than the minimum gap', () => {
    vi.setSystemTime(10_000);
    const { fn, fire } = setup(0, 2_000);
    fire();
    fire();
    vi.advanceTimersByTime(1_000);
    fire();
    expect(fn).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(1_500);
    fire();
    expect(fn).toHaveBeenCalledTimes(2);
  });
});
