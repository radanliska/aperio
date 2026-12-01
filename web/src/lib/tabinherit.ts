/**
 * Inheritance handshake between browser tabs (ARCHITECTURE 4.2). A tab opened from another tab (link
 * in a new tab, duplicated tab) asks the other tabs over a `BroadcastChannel` which of them it came
 * from, then calls `POST /c/{c}/session/inherit`; the server decides. No credential and no cookie
 * crosses the channel, only tab ids, cluster ids, and the time of the last user interaction.
 *
 *   -> {t:'hello', nonce, tab, cluster}          newborn tab: its id, the cluster of the URL it opened
 *   <- {t:'here', nonce, tab, cluster, last}     every tab: its own id, the cluster it is signed in to
 *                                                (mode basic) or null, `Date.now()` of its last interaction
 *
 * Without `BroadcastChannel` nothing is inherited.
 */
import { getTabId } from './tabid';

export const CHANNEL_NAME = 'aperio-tabs';
/** How long a newborn tab waits for answers. */
export const HANDSHAKE_WAIT_MS = 400;
/** The origin tab must have been used this recently (a tab that is merely open does not count). */
export const INTERACTION_WINDOW_MS = 10_000;

export interface Hello {
  t: 'hello';
  nonce: string;
  tab: string;
  cluster: string | null;
}

export interface Here {
  t: 'here';
  nonce: string;
  tab: string;
  cluster: string | null;
  last: number;
}

export interface ChannelLike {
  postMessage(message: unknown): void;
  addEventListener(type: 'message', listener: (e: { data: unknown }) => void): void;
  close?(): void;
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null;
}

export function parseHere(v: unknown): Here | null {
  if (!isRecord(v) || v['t'] !== 'here') return null;
  const { nonce, tab, cluster, last } = v;
  if (typeof nonce !== 'string' || typeof tab !== 'string' || typeof last !== 'number') return null;
  if (cluster !== null && typeof cluster !== 'string') return null;
  return { t: 'here', nonce, tab, cluster: cluster as string | null, last };
}

export function parseHello(v: unknown): Hello | null {
  if (!isRecord(v) || v['t'] !== 'hello') return null;
  const { nonce, tab, cluster } = v;
  if (typeof nonce !== 'string' || typeof tab !== 'string') return null;
  if (cluster !== null && typeof cluster !== 'string') return null;
  return { t: 'hello', nonce, tab, cluster: cluster as string | null };
}

/** Some tab other than this one already uses this tab's id: this tab is a duplicate. */
export function isDuplicate(replies: readonly Here[], myId: string): boolean {
  return replies.some((r) => r.tab === myId);
}

export interface Origin {
  /** The tab id to inherit from. */
  tab: string;
  /** The answering tab has the same id as this one: the caller must give this tab a NEW id first. */
  duplicate: boolean;
}

/**
 * Which tab did this one come from? Answers for another cluster than the URL's are ignored. A tab
 * with the same id is a duplicate and is the origin (no time limit). Otherwise the tab with the most
 * recent interaction wins, provided it was within the last 10 seconds; a tie goes to the newest reply
 * (the later one in the list). Null: sign in normally.
 */
export function pickOrigin(
  replies: readonly Here[],
  myId: string,
  urlCluster: string | null,
  now: number,
  /** The recent-interaction guess is allowed (the page was opened from a link of this origin). A duplicate never needs it. */
  heuristic = true,
): Origin | null {
  if (urlCluster === null) return null;
  const same = replies.filter((r) => r.cluster === urlCluster);
  const dup = same.find((r) => r.tab === myId);
  if (dup) return { tab: dup.tab, duplicate: true };
  if (!heuristic) return null;
  let best: Here | null = null;
  for (const r of same) {
    if (now - r.last > INTERACTION_WINDOW_MS) continue;
    if (best === null || r.last >= best.last) best = r;
  }
  return best ? { tab: best.tab, duplicate: false } : null;
}

/**
 * Was this page opened from a link of this very origin? The referrer is empty for a typed or pasted
 * address and for a bookmark (such a tab must sign in), and it is this origin for a link opened in a new
 * tab or by `window.open` (the policy is `same-origin`). Malformed or foreign: no.
 */
export function openedFromOwnLink(referrer: string, origin: string): boolean {
  if (!referrer) return false;
  try {
    return new URL(referrer).origin === origin;
  } catch {
    return false;
  }
}

let referrerOverride: string | null = null;

/** True when this page load was opened from a link of this origin (the referrer of the document). */
export function pageOpenedFromOwnLink(): boolean {
  if (typeof location === 'undefined') return false;
  const referrer = referrerOverride ?? (typeof document === 'undefined' ? '' : document.referrer);
  return openedFromOwnLink(referrer, location.origin);
}

/** Test hook: pretend the document has this referrer (null: the real one). */
export function setReferrerForTests(referrer: string | null): void {
  referrerOverride = referrer;
}

// Responder state (every tab).
let signedCluster: string | null = null;
let lastInteraction = 0;
let channel: ChannelLike | null = null;
const waiters = new Map<string, Here[]>();

/** The cluster (mode basic) this tab is signed in to, as announced to other tabs; null when none. */
export function setSignedCluster(id: string | null): void {
  signedCluster = id;
}

export function touch(now: number = Date.now()): void {
  lastInteraction = now;
}

function randomNonce(): string {
  return Math.random().toString(36).slice(2) + Date.now().toString(36);
}

function onMessage(e: { data: unknown }): void {
  const hello = parseHello(e.data);
  if (hello) {
    const here: Here = { t: 'here', nonce: hello.nonce, tab: getTabId(), cluster: signedCluster, last: lastInteraction };
    try {
      channel?.postMessage(here);
    } catch {
      // the channel may be closed: nothing to answer then
    }
    return;
  }
  const here = parseHere(e.data);
  if (here) waiters.get(here.nonce)?.push(here);
}

/** Starts the responder and the interaction tracking once per page; a no-op without BroadcastChannel. */
export function startTabLink(make?: () => ChannelLike | null): void {
  if (channel) return;
  try {
    const ch = make ? make() : typeof BroadcastChannel === 'undefined' ? null : new BroadcastChannel(CHANNEL_NAME);
    if (!ch) return;
    ch.addEventListener('message', onMessage);
    (ch as { unref?: () => void }).unref?.(); // Node (tests): do not keep the process alive
    channel = ch;
  } catch {
    return;
  }
  if (typeof document === 'undefined' || typeof window === 'undefined') return;
  const mark = () => touch();
  for (const type of ['pointerdown', 'auxclick', 'keydown'] as const) document.addEventListener(type, mark, true);
  window.addEventListener('focus', mark);
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') touch();
  });
  touch(); // opening the page is an interaction too (a duplicate or a tab opened by script is born "used")
}

/** Sends hello and collects the answers for `waitMs`. Resolves to [] without a channel. */
export function collectReplies(cluster: string | null, waitMs: number = HANDSHAKE_WAIT_MS): Promise<Here[]> {
  const ch = channel;
  if (!ch) return Promise.resolve([]);
  const nonce = randomNonce();
  const replies: Here[] = [];
  waiters.set(nonce, replies);
  const hello: Hello = { t: 'hello', nonce, tab: getTabId(), cluster };
  try {
    ch.postMessage(hello);
  } catch {
    waiters.delete(nonce);
    return Promise.resolve([]);
  }
  return new Promise((resolve) => {
    setTimeout(() => {
      waiters.delete(nonce);
      resolve(replies);
    }, waitMs);
  });
}

/** Test hook. */
export function resetTabLinkForTests(): void {
  channel = null;
  signedCluster = null;
  lastInteraction = 0;
  waiters.clear();
}
