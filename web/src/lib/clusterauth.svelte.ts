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
import type { ClusterSessionInfo } from '../api-types/ClusterSessionInfo';
import type { ClusterSignInRequest } from '../api-types/ClusterSignInRequest';
import { ApiError, api, setClusterAuthHandler } from './api';
import { access } from './access.svelte';
import { auth } from './auth.svelte';
import { clusters } from './clusters.svelte';
import { loadManualForm } from './prefs';
import { loginHash } from './route';
import { navigate, router } from './router.svelte';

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
  private readonly targets = new Map<string, ManualTarget>();
  /** One-shot: the Connect form reads and clears it. */
  prefill = $state.raw<ConnectPrefill | null>(null);

  constructor() {
    setClusterAuthHandler((id) => {
      if (id) this.mark(id);
    });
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

  private setSigned(id: string, on: boolean): void {
    if (this.signed.has(id) === on) return;
    const next = new Set(this.signed);
    if (on) next.add(id);
    else next.delete(id);
    this.signed = next;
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
    if (known === 'none' || known === 'login') return 'open';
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
