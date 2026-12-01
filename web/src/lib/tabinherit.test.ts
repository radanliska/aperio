import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { resetTabIdForTests } from './tabid';
import {
  HANDSHAKE_WAIT_MS,
  type ChannelLike,
  type Here,
  collectReplies,
  isDuplicate,
  parseHello,
  parseHere,
  openedFromOwnLink,
  pickOrigin,
  resetTabLinkForTests,
  setSignedCluster,
  startTabLink,
  touch,
} from './tabinherit';

const NOW = 1_000_000;
const here = (tab: string, cluster: string | null, last: number): Here => ({ t: 'here', nonce: 'n', tab, cluster, last });

describe('pickOrigin', () => {
  it('returns null without answers', () => {
    expect(pickOrigin([], 'me', 'a', NOW)).toBeNull();
  });
  it('ignores answers for another cluster', () => {
    expect(pickOrigin([here('t1', 'b', NOW), here('t2', null, NOW)], 'me', 'a', NOW)).toBeNull();
  });
  it('ignores a tab that was not used within 10 seconds, takes one at exactly 10 seconds', () => {
    expect(pickOrigin([here('t1', 'a', NOW - 10_001)], 'me', 'a', NOW)).toBeNull();
    expect(pickOrigin([here('t1', 'a', NOW - 10_000)], 'me', 'a', NOW)).toEqual({ tab: 't1', duplicate: false });
  });
  it('the most recent interaction wins', () => {
    const r = [here('t1', 'a', NOW - 5000), here('t2', 'a', NOW - 1000), here('t3', 'a', NOW - 3000)];
    expect(pickOrigin(r, 'me', 'a', NOW)).toEqual({ tab: 't2', duplicate: false });
  });
  it('a tie goes to the newest reply', () => {
    const r = [here('t1', 'a', NOW - 1000), here('t2', 'a', NOW - 1000)];
    expect(pickOrigin(r, 'me', 'a', NOW)).toEqual({ tab: 't2', duplicate: false });
  });
  it('the same id is a duplicate and is chosen even when it has been idle for long', () => {
    const r = [here('t1', 'a', NOW - 10), here('me', 'a', NOW - 600_000)];
    expect(pickOrigin(r, 'me', 'a', NOW)).toEqual({ tab: 'me', duplicate: true });
  });
  it('a duplicate answering for another cluster is not an origin (but is still detected)', () => {
    const r = [here('me', 'b', NOW)];
    expect(pickOrigin(r, 'me', 'a', NOW)).toBeNull();
    expect(isDuplicate(r, 'me')).toBe(true);
    expect(isDuplicate([here('t1', 'a', NOW)], 'me')).toBe(false);
  });
  it('nothing is inherited for a URL that is not a cluster', () => {
    expect(pickOrigin([here('t1', null, NOW)], 'me', null, NOW)).toBeNull();
  });
});

describe('message parsing', () => {
  it('accepts the two message shapes and nothing else', () => {
    expect(parseHello({ t: 'hello', nonce: 'n', tab: 'x', cluster: null })).toEqual({ t: 'hello', nonce: 'n', tab: 'x', cluster: null });
    expect(parseHello({ t: 'hello', nonce: 'n', tab: 'x', cluster: 3 })).toBeNull();
    expect(parseHere({ t: 'here', nonce: 'n', tab: 'x', cluster: 'a', last: 5 })).toMatchObject({ cluster: 'a', last: 5 });
    expect(parseHere({ t: 'here', nonce: 'n', tab: 'x', cluster: 'a' })).toBeNull();
    expect(parseHere('here')).toBeNull();
    expect(parseHello(null)).toBeNull();
  });
});

/** A bus of fake channels: a message goes to every other channel on it. */
function bus() {
  const chans: FakeChannel[] = [];
  class FakeChannel implements ChannelLike {
    listeners: ((e: { data: unknown }) => void)[] = [];
    constructor() {
      chans.push(this);
    }
    postMessage(m: unknown): void {
      for (const c of chans) if (c !== this) for (const l of c.listeners) l({ data: m });
    }
    addEventListener(_t: 'message', l: (e: { data: unknown }) => void): void {
      this.listeners.push(l);
    }
  }
  return { make: () => new FakeChannel(), other: () => new FakeChannel() };
}

describe('handshake over a channel', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    resetTabIdForTests();
    resetTabLinkForTests();
  });
  afterEach(() => vi.useRealTimers());

  it('without a channel nothing is collected', async () => {
    await expect(collectReplies('a')).resolves.toEqual([]);
  });

  it('sends hello, collects the replies for its nonce within the wait, answers hellos with its own state', async () => {
    const b = bus();
    const mine = b.make();
    startTabLink(() => mine);
    const peer = b.other();
    const seen: unknown[] = [];
    peer.addEventListener('message', (e) => {
      const d = e.data as Record<string, unknown>;
      seen.push(d);
      if (d['t'] === 'hello') {
        peer.postMessage({ t: 'here', nonce: d['nonce'], tab: 'peer-tab', cluster: 'a', last: 42 });
        peer.postMessage({ t: 'here', nonce: 'other-nonce', tab: 'x', cluster: 'a', last: 1 });
      }
    });
    const p = collectReplies('a');
    await vi.advanceTimersByTimeAsync(HANDSHAKE_WAIT_MS);
    const replies = await p;
    expect(replies).toHaveLength(1);
    expect(replies[0]).toMatchObject({ tab: 'peer-tab', cluster: 'a', last: 42 });
    expect(seen[0]).toMatchObject({ t: 'hello', cluster: 'a' });

    // the responder side
    setSignedCluster('prod');
    touch(777);
    const answers: unknown[] = [];
    const asker = b.other();
    asker.addEventListener('message', (e) => answers.push(e.data));
    asker.postMessage({ t: 'hello', nonce: 'q', tab: 'newborn', cluster: 'prod' });
    expect(answers).toContainEqual(expect.objectContaining({ t: 'here', nonce: 'q', cluster: 'prod', last: 777 }));
  });
});

describe('openedFromOwnLink', () => {
  const origin = 'http://127.0.0.1:9610';
  it('is false for an empty referrer (typed address, bookmark)', () => expect(openedFromOwnLink('', origin)).toBe(false));
  it('is true for a referrer of this origin', () => expect(openedFromOwnLink(`${origin}/`, origin)).toBe(true));
  it('is false for another origin', () => expect(openedFromOwnLink('https://example.com/', origin)).toBe(false));
  it('is false for a malformed referrer', () => expect(openedFromOwnLink('not a url', origin)).toBe(false));
});

describe('pickOrigin without the heuristic', () => {
  it('ignores a recent tab of the same cluster', () => {
    expect(pickOrigin([here('t1', 'a', NOW)], 'me', 'a', NOW, false)).toBeNull();
  });
  it('still finds a duplicate', () => {
    expect(pickOrigin([here('me', 'a', NOW - 99_999)], 'me', 'a', NOW, false)).toEqual({ tab: 'me', duplicate: true });
  });
});
