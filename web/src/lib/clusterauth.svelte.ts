/**
 * Per-cluster credentials, client side (ARCHITECTURE 4.2). Credentials belong to the cluster:
 * mode `login` forwards the application login, `basic` asks for an Elasticsearch account of that
 * cluster (an HttpOnly cookie held by the server), `none` sends nothing.
 *
 * This module keeps what the UI needs: the entry check of a cluster (`enter`: the list first, then
 * `GET /c/{c}/session` for `basic` clusters and typed URLs, before any data call), which clusters
 * need a sign-in (so their shell shows the form), the mode of typed URLs (`m.<token>`), the sign-in
 * and sign-out calls, and the in-memory prefill that takes the user back to the Connect form.
 * Nothing secret is stored anywhere, and nothing at all is persisted here: no password, no cookie
 * value, not even the modes (the server tells the mode of a typed URL again after a reload).
 */
import type { ClusterAuthMode } from '../api-types/ClusterAuthMode';
import type { ClusterInheritRequest } from '../api-types/ClusterInheritRequest';
import type { ClusterSessionInfo } from '../api-types/ClusterSessionInfo';
import type { ClusterSignInRequest } from '../api-types/ClusterSignInRequest';
import { ApiError, api, setClusterAuthHandler } from './api';
import { access } from './access.svelte';
import { auth } from './auth.svelte';
import { clusters } from './clusters.svelte';
import { loadManualForm } from './prefs';
import { loginHash } from './route';
import { navigate, router } from './router.svelte';
import {
  getTabCluster,
  getTabId,
  isNewborn,
  replaceTabId,
  setTabCluster,
  shouldTryInherit,
  signInNote,
} from './tabid';
import { HANDSHAKE_WAIT_MS, collectReplies, isDuplicate, pageOpenedFromOwnLink, pickOrigin, setSignedCluster, startTabLink } from './tabinherit';

/** What the Connect form starts with after "Connect with an account". */
export interface ConnectPrefill {
  url: string;
  insecure: boolean;
  ca_bundle: string;
  auth: ClusterAuthMode;
}

/** What a typed URL was connected with (kept in memory, for the "no authentication" notice). */
export interface ManualTarget {
  url: string;
  insecure: boolean;
  ca_bundle: string;
}

export function isClusterAuthMode(v: unknown): v is ClusterAuthMode {
  return v === 'login' || v === 'basic' || v === 'none';
}

/** The text and the wait of a failed cluster sign-in. */
export interface SignInFailure {
  kind: 'invalid' | 'throttled' | 'cookie' | 'other';
  text: string;
  /** Throttled: how long to wait, in milliseconds. */
  retryAfterMs?: number;
}

export function describeSignInError(err: unknown): SignInFailure {
  if (err instanceof CookieNotKeptError) return { kind: 'cookie', text: err.message };
  if (err instanceof ApiError) {
    if (err.kind === 'invalid_credentials') {
      return { kind: 'invalid', text: 'Wrong username or password for this cluster' };
    }
    if (err.status === 429) {
      const ms = err.retryAfterMs ?? 5000;
      const secs = Math.max(1, Math.ceil(ms / 1000));
      return {
        kind: 'throttled',
        text: `Too many sign-in attempts. Wait ${secs} ${secs === 1 ? 'second' : 'seconds'} and try again.`,
        retryAfterMs: ms,
      };
    }
    if (err.kind === 'network') {
      return { kind: 'other', text: 'Cannot reach the server. Check your connection and try again.' };
    }
    return { kind: 'other', text: err.message };
  }
  return { kind: 'other', text: 'Unexpected error.' };
}

/**
 * The sign-in was accepted, but the very next call (`GET /c/{c}/session`) came back as "not signed
 * in": the browser did not send the cluster cookie back. Typical cause: the cookie is `Secure` and
 * the page is plain http on a name other than localhost.
 */
export class CookieNotKeptError extends Error {
  constructor() {
    super(COOKIE_NOT_KEPT_TEXT);
    this.name = 'CookieNotKeptError';
  }
}

export const COOKIE_NOT_KEPT_TEXT =
  'The browser did not keep the sign-in cookie. Open Aperio via http://localhost (SSH tunnel) or behind HTTPS. ' +
  'See docs/GETTING-STARTED.md, "First-run troubleshooting".';

/**
 * Page start, once: every tab listens for the handshake; a tab whose id came from a copied
 * `sessionStorage` (duplicated tab) finds out that another live tab has the same id and takes a new one,
 * so the two never share a cookie. Resolves to the tab it was copied from, for the cluster of the URL.
 */
let identity: Promise<{ cluster: string | null; origin: string } | null> | undefined;

export function resolveTabIdentity(urlCluster: string | null): Promise<{ cluster: string | null; origin: string } | null> {
  if (identity) return identity;
  startTabLink();
  if (isNewborn()) {
    identity = Promise.resolve(null);
    return identity;
  }
  identity = collectReplies(urlCluster, HANDSHAKE_WAIT_MS).then((replies) => {
    if (!isDuplicate(replies, getTabId())) return null;
    const origin = pickOrigin(replies, getTabId(), urlCluster, Date.now());
    replaceTabId(); // also forgets the cluster the origin was signed in to
    return origin ? { cluster: urlCluster, origin: origin.tab } : null;
  });
  return identity;
}

/** The cluster id of the URL the page was opened with (`#/c/<cluster>/...`), or null. */
function startupCluster(): string | null {
  const m = /^#\/c\/([^/?#]+)/.exec(typeof location === 'undefined' ? '' : location.hash);
  if (!m?.[1]) return null;
  try {
    return decodeURIComponent(m[1]);
  } catch {
    return m[1];
  }
}

/** How entering a cluster ended (`ClusterAuth.enter`). */
export type EntryOutcome =
  /** Load the cluster as usual (signed in, or a mode without credentials of its own). */
  | 'open'
  /** The cluster needs its sign-in form first. */
  | 'signin';

class ClusterAuth {
  /** Clusters that need a sign-in right now. Replaced, never mutated, so reads are reactive. */
  private needs = $state.raw<ReadonlySet<string>>(new Set());
  /** Clusters whose cookie the entry check (or a sign-in) proved valid in this page. */
  private signed = $state.raw<ReadonlySet<string>>(new Set());
  /** Modes of typed URLs (`m.<token>`): from `POST connect` or learned from the entry check. */
  private modes = $state.raw<Readonly<Record<string, ClusterAuthMode>>>({});
  /** The first cluster route of this page load has been entered (inheritance is for that one only). */
  private entered = false;
  private readonly targets = new Map<string, ManualTarget>();
  /** One-shot: the Connect form reads and clears it. */
  prefill = $state.raw<ConnectPrefill | null>(null);

  constructor() {
    setClusterAuthHandler((id) => {
      if (id) this.mark(id);
    });
    // Page start: the handshake responder, and the duplicate check against the URL the page opened with.
    if (typeof window !== 'undefined') void resolveTabIdentity(startupCluster());
  }

  /** True when the cluster answered 401 `cluster_unauthenticated` (or is known not to be signed in). */
  needsSignIn(id: string): boolean {
    return this.needs.has(id);
  }

  /** True when the entry check or a sign-in proved that the browser holds a valid cookie of this cluster. */
  isSignedIn(id: string): boolean {
    return this.signed.has(id);
  }

  mark(id: string): void {
    // Mode `login` never gets a cluster form: its 401s are the application login or an ES error.
    if (this.modeOf(id) === 'login') return;
    this.setSigned(id, false);
    if (this.needs.has(id)) return;
    this.needs = new Set(this.needs).add(id);
  }

  /**
   * A tab holds ONE cluster sign-in (the cookie is bound to one cluster), so this set never has more
   * than one member: signing in to another cluster replaces the first.
   */
  private setSigned(id: string, on: boolean): void {
    if (on) {
      if (!(this.signed.size === 1 && this.signed.has(id))) this.signed = new Set([id]);
      setTabCluster(id);
      setSignedCluster(id);
      return;
    }
    if (this.signed.has(id)) this.signed = new Set([...this.signed].filter((x) => x !== id));
    // a 401 or a sign-out: this tab's cookie is no longer good for the cluster
    if (getTabCluster() === id) {
      setTabCluster(null);
      setSignedCluster(null);
    }
  }

  private setMode(id: string, mode: ClusterAuthMode): void {
    if (this.modes[id] !== mode) this.modes = { ...this.modes, [id]: mode };
  }

  /**
   * Entering a cluster, before ANY data call or event stream: make sure the clusters list is
   * loaded (so the mode of a predefined cluster is known), then ask `GET /c/{c}/session` for a
   * `basic` cluster or a typed URL (its mode is unknown after a reload). Predefined `none` and
   * `login` clusters need no probe.
   *  - 200: signed in. 401 `cluster_unauthenticated`: the sign-in form. 400: the cluster has no
   *    credentials of its own (typed URL: remembered as `none`). 401 `unauthorized`: the
   *    application login (the global handler already went there; the error is rethrown).
   * Throws the ApiError of anything else (network, 5xx, the list could not be loaded).
   */
  async enter(id: string, signal?: AbortSignal): Promise<EntryOutcome> {
    await clusters.ensureLoaded();
    if (signal?.aborted) return 'open';
    const known = clusters.authOf(id);
    // A `login` cluster needs the application login: somebody who browsed the picker without one
    // is sent to the login screen and comes back here afterwards.
    if (known === 'login' && auth.state === 'anon') {
      navigate(loginHash(router.hash), true);
      return 'open';
    }
    if (known === 'none' || known === 'login') {
      this.entered = true;
      return 'open';
    }
    // A duplicated tab gets its own id before anything is asked of the server.
    const origin = await resolveTabIdentity(startupCluster());
    if (signal?.aborted) return 'open';
    const first = !this.entered;
    this.entered = true;
    let outcome = await this.probe(id, known, signal);
    if (outcome === 'signin' && shouldTryInherit({ newborn: isNewborn(), tried: !first, mode: 'basic' })) {
      if (await this.inherit(id, origin, signal)) outcome = await this.probe(id, known, signal);
    }
    return outcome;
  }

  /** `GET /c/{c}/session` and what it means for the entry (see `enter`). */
  private async probe(id: string, known: ClusterAuthMode | undefined, signal?: AbortSignal): Promise<EntryOutcome> {
    try {
      await api.get<ClusterSessionInfo>(`api/c/${encodeURIComponent(id)}/session`, undefined, signal);
    } catch (e) {
      if (e instanceof ApiError) {
        if (e.kind === 'cluster_unauthenticated') {
          if (known === undefined) this.setMode(id, 'basic');
          this.mark(id); // the global handler did too; marking twice is harmless
          return 'signin';
        }
        if (e.status === 400) {
          // "This cluster has no credentials of its own": nothing to sign in to.
          if (known === undefined) this.setMode(id, 'none');
          this.clear(id);
          return 'open';
        }
      }
      throw e;
    }
    if (known === undefined) this.setMode(id, 'basic');
    this.clear(id);
    this.setSigned(id, true);
    return 'open';
  }

  /**
   * A newborn tab, first cluster route: find the tab it was opened from and ask the server to hand
   * its sign-in for this very cluster over (`POST /c/{c}/session/inherit`). Any failure is "no":
   * the sign-in form shows.
   */
  private async inherit(id: string, startup: { cluster: string | null; origin: string } | null, signal?: AbortSignal): Promise<boolean> {
    let from: string | null = null;
    if (startup && startup.cluster === id) {
      from = startup.origin; // duplicated tab: the tab with the same id
    } else {
      const replies = await collectReplies(id, HANDSHAKE_WAIT_MS);
      from = pickOrigin(replies, getTabId(), id, Date.now(), pageOpenedFromOwnLink())?.tab ?? null;
    }
    if (from === null || signal?.aborted) return false;
    const body: ClusterInheritRequest = { from_tab: from };
    try {
      await api.post<unknown>(`api/c/${encodeURIComponent(id)}/session/inherit`, body, signal, true);
      return true;
    } catch {
      return false;
    }
  }

  /** Test hook: the next `enter` counts as the first cluster route of a page load again. */
  resetEntryForTests(): void {
    this.entered = false;
    this.signed = new Set();
  }

  clear(id: string): void {
    if (!this.needs.has(id)) return;
    const next = new Set(this.needs);
    next.delete(id);
    this.needs = next;
  }

  /** The mode of a predefined cluster (from the list) or of a typed URL (remembered). */
  modeOf(id: string): ClusterAuthMode | undefined {
    return clusters.authOf(id) ?? this.modes[id];
  }

  /** Remembers the mode and the target of a typed URL after `POST /connect` (memory only). */
  rememberManual(token: string, mode: ClusterAuthMode, target: ManualTarget): void {
    this.targets.set(token, target);
    this.setMode(token, mode);
  }

  /** The URL a typed-URL cluster was connected with, falling back to the last typed form. */
  targetOf(token: string): ManualTarget | undefined {
    const t = this.targets.get(token);
    if (t) return t;
    const f = loadManualForm();
    return f.url ? { url: f.url, insecure: f.insecure, ca_bundle: f.ca_bundle } : undefined;
  }

  /** `POST /c/{c}/session`. Throws the ApiError (`invalid_credentials`, 429, other). */
  async signIn(id: string, username: string, password: string): Promise<ClusterSessionInfo> {
    const body: ClusterSignInRequest = { username, password };
    const path = `api/c/${encodeURIComponent(id)}/session`;
    const info = await api.post<ClusterSessionInfo>(path, body);
    // Check the next call once: a browser that dropped the cookie answers 401 `cluster_unauthenticated`
    // right away. Any other failure of the probe is not our business here (the data calls report it).
    try {
      await api.get<ClusterSessionInfo>(path);
    } catch (e) {
      if (e instanceof ApiError && e.kind === 'cluster_unauthenticated') {
        this.mark(id);
        throw new CookieNotKeptError();
      }
    }
    this.clear(id);
    this.setSigned(id, true);
    // A new account, new rights: forget what the previous one was refused.
    access.resetAll();
    return info;
  }

  /** `DELETE /c/{c}/session`, then the cluster shows its sign-in form again. */
  async signOut(id: string): Promise<void> {
    await api.delete<void>(`api/c/${encodeURIComponent(id)}/session`);
    this.mark(id);
  }

  /** The note for the sign-in form of `id` (this tab is signed in to another cluster), or null. */
  noteFor(id: string): string | null {
    return signInNote(id, getTabCluster(), (c) => clusters.nameOf(c));
  }

  /** The Connect form is opened with this URL and mode `basic` selected. */
  requestAccountForm(id: string): void {
    const t = this.targetOf(id);
    this.prefill = { url: t?.url ?? '', insecure: t?.insecure ?? false, ca_bundle: t?.ca_bundle ?? '', auth: 'basic' };
  }

  /** Reads and clears the prefill. */
  takePrefill(): ConnectPrefill | null {
    const p = this.prefill;
    this.prefill = null;
    return p;
  }
}

export const clusterAuth = new ClusterAuth();
