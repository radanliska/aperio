import { describe, expect, it } from 'vitest';
import { CATCH_UP_DELAYS_MS, CatchUp, formatAge, parseAgeSecs, parseDataState, staleNotice, type CatchUpTimers } from './staleness';

function fakeTimers() {
  const queue: { fn: () => void; ms: number; id: number; live: boolean }[] = [];
  let next = 1;
  const timers: CatchUpTimers = {
    set: (fn, ms) => {
      const t = { fn, ms, id: next++, live: true };
      queue.push(t);
      return t.id;
    },
    clear: (h) => {
      const t = queue.find((q) => q.id === h);
      if (t) t.live = false;
    },
  };
  const fire = () => {
    const t = queue.find((q) => q.live);
    if (!t) return false;
    t.live = false;
    t.fn();
    return true;
  };
  return { timers, queue, fire };
}

describe('header parsing', () => {
  it('accepts only the three states', () => {
    expect(parseDataState('fresh')).toBe('fresh');
    expect(parseDataState('refreshing')).toBe('refreshing');
    expect(parseDataState('unreachable')).toBe('unreachable');
    expect(parseDataState('stale')).toBeNull();
    expect(parseDataState(null)).toBeNull();
  });
  it('reads the age as whole seconds', () => {
    expect(parseAgeSecs('42')).toBe(42);
    expect(parseAgeSecs('4.9')).toBe(4);
    expect(parseAgeSecs('-1')).toBe(0);
    expect(parseAgeSecs('x')).toBe(0);
    expect(parseAgeSecs(null)).toBe(0);
  });
});

describe('notices', () => {
  it('formats the age in the largest unit', () => {
    expect(formatAge(5)).toBe('5 s');
    expect(formatAge(59)).toBe('59 s');
    expect(formatAge(60)).toBe('1 min');
    expect(formatAge(185)).toBe('3 min');
    expect(formatAge(7300)).toBe('2 h');
  });
  it('shows nothing for fresh data and a warning for an unreachable cluster', () => {
    expect(staleNotice({ state: 'fresh', ageSecs: 0 })).toBeNull();
    const r = staleNotice({ state: 'refreshing', ageSecs: 12 });
    expect(r?.level).toBe('info');
    expect(r?.label).toContain('12 s');
    const u = staleNotice({ state: 'unreachable', ageSecs: 190 });
    expect(u?.level).toBe('warn');
    expect(u?.label).toBe('Cluster unreachable, data is 3 min old');
  });
});

describe('CatchUp', () => {
  it('asks again after a refreshing answer, with growing waits, until fresh', () => {
    const { timers, queue, fire } = fakeTimers();
    let runs = 0;
    const c = new CatchUp(() => runs++, timers, [10, 20, 30]);
    c.note('refreshing');
    expect(c.pending).toBe(true);
    expect(queue[0]?.ms).toBe(10);
    c.note('refreshing'); // a second refreshing answer does not stack timers
    expect(queue.length).toBe(1);
    fire();
    expect(runs).toBe(1);
    expect(c.pending).toBe(false);
    c.note('refreshing');
    expect(queue[1]?.ms).toBe(20);
    fire();
    c.note('fresh'); // arrived: the waits start over
    expect(c.pending).toBe(false);
    c.note('refreshing');
    expect(queue[2]?.ms).toBe(10);
  });

  it('gives up when the waits run out and when the cluster is unreachable', () => {
    const { timers, queue, fire } = fakeTimers();
    let runs = 0;
    const c = new CatchUp(() => runs++, timers, [5, 5]);
    for (let i = 0; i < 4; i++) {
      c.note('refreshing');
      fire();
    }
    expect(runs).toBe(2);
    expect(queue.length).toBe(2);
    c.note('refreshing');
    expect(c.pending).toBe(false);

    const second = fakeTimers();
    const d = new CatchUp(() => undefined, second.timers, [5, 5]);
    d.note('refreshing');
    d.note('unreachable');
    expect(d.pending).toBe(false);
    expect(second.fire()).toBe(false);
  });

  it('cancel drops the pending request, and the default waits are growing', () => {
    const { timers, fire } = fakeTimers();
    let runs = 0;
    const c = new CatchUp(() => runs++, timers);
    c.note('refreshing');
    c.cancel();
    expect(fire()).toBe(false);
    expect(runs).toBe(0);
    const sorted = [...CATCH_UP_DELAYS_MS].sort((a, b) => a - b);
    expect(sorted).toEqual([...CATCH_UP_DELAYS_MS]);
  });
});
