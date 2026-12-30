import type { ClustersResponse } from '../api-types/ClustersResponse';
import type { LoginInfo } from '../api-types/LoginInfo';
import type { LoginRequest } from '../api-types/LoginRequest';
import type { LogoutRedirect } from '../api-types/LogoutRedirect';
import type { Me } from '../api-types/Me';
import type { UiSettings } from '../api-types/UiSettings';
import { ApiError, api, apiUrl, request, setUnauthorizedHandler } from './api';
import { access } from './access.svelte';
import { clusters } from './clusters.svelte';
import { loadLastCluster } from './prefs';
import { clusterHash, loginHash, safeNext } from './route';
import { navigate, router } from './router.svelte';

/** Where a user lands after signing in: the page asked for, else the last cluster, else the picker. */
export function landingHash(next?: string): string {
  const last = loadLastCluster();
  return safeNext(next) ?? (last ? clusterHash(last) : '#/connect');
}

export type AuthState = 'unknown' | 'anon' | 'authed' | 'error';

class Auth {
  state = $state<AuthState>('unknown');
  user = $state<string | null>(null);
  /**
   * False when the server has no application login (`auth.provider = "none"`): everybody is an
   * anonymous, signed-in user, there is no login screen, user menu, or application logout.
   * Assumed true until `init` has heard from the server.
   */
  loginRequired = $state(true);
  /**
   * True while the user is not signed in to the application but the server shows the cluster list
   * anyway (`[ui] public_cluster_list`, the default): the cluster picker is the first screen and
   * only a `login` cluster asks for the application login. Meaningful in the state `anon`.
   */
  browse = $state(false);
  /**
   * How the login screen signs in (`GET api/ui`, public): a username and password form, a button
   * that leaves for the identity provider (single sign-on), or no form at all (a proxy signs in).
   * Null until the server has answered; a failure to ask counts as the password form.
   */
  loginInfo = $state.raw<LoginInfo | null>(null);
  /**
   * The login provider when it has no login form: `'proxy'` (a trusted reverse proxy signs users
   * in and the server reads the identity from its headers). Null for the form logins and without a
   * login. Learned from `GET api/auth/me`.
   */
  provider = $state<string | null>(null);
  /** Where "Sign out" leads for a proxy login (`[auth.proxy] logout_url`); null when none is set. */
  logoutUrl = $state<string | null>(null);
  /** Set when `init` could not reach the server. */
  error = $state.raw<unknown>(null);

  /**
   * A non-blocking message for the login screen: why the user is looking at it. Null for the
   * plain login (first visit, own logout, a 401 while using the app).
   */
  notice = $state<'session_ended_inactive' | null>(null);
  private checking: Promise<boolean> | null = null;

  constructor() {
    setUnauthorizedHandler(() => this.handleUnauthorized());
  }

  /** Asks the server who we are. A 401 sends us to the login screen via the global handler. */
  async init(): Promise<void> {
    this.state = 'unknown';
    this.error = null;
    try {
      // Not `api.get`: the global 401 handler would go to the login screen before the cluster list
      // has been asked for (a public list keeps the visitor on the picker).
      const me = await request<Me>('api/auth/me', { noAuthRedirect: true });
      if (isProxyWithoutIdentity(me)) {
        // The proxy login answers 200 with no user when the request carried no trusted identity.
        this.applyProxyMe(me);
        this.browse = await this.probeBrowse();
        this.state = 'anon';
        if (!this.browse) this.handleUnauthorized();
        return;
      }
      this.applyMe(me);
    } catch (e) {
      if (e instanceof ApiError && e.isUnauthorized) {
        // Not signed in: the cluster list decides where to start (picker or login screen).
        // `state` stays `unknown` until the answer is in: an `anon` state with `browse` still
        // false would send the app to the login screen at once.
        this.user = null;
        this.browse = await this.probeBrowse();
        this.state = 'anon';
        if (!this.browse) this.handleUnauthorized();
      } else {
        this.error = e;
        this.state = 'error';
      }
    }
  }

  /**
   * Whether the server shows the cluster list to somebody who is not signed in. The answer is
   * kept in `clusters`, so the picker needs no second request. Any failure counts as "no".
   */
  private async probeBrowse(): Promise<boolean> {
    try {
      clusters.data = await request<ClustersResponse>('api/clusters', { noAuthRedirect: true });
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Called when the tab becomes visible again, before any data is refetched: asks the server
   * whether our session still exists (`GET api/auth/me`). Resolves true when the caller may go on
   * refetching. When the session is gone (our own 401, never an upstream Elasticsearch 401) the
   * login screen is shown with a notice and the current route is kept for the return after login;
   * resolves false. Other failures (network, 5xx) resolve true: the data requests report them.
   * Concurrent calls share one request.
   */
  checkSession(): Promise<boolean> {
    if (!this.loginRequired) return Promise.resolve(true);
    if (this.state === 'anon') return Promise.resolve(false);
    if (this.state !== 'authed') return Promise.resolve(true);
    this.checking ??= this.runSessionCheck().finally(() => {
      this.checking = null;
    });
    return this.checking;
  }

  private async runSessionCheck(): Promise<boolean> {
    try {
      const me = await request<Me>('api/auth/me', { noAuthRedirect: true });
      if (isProxyWithoutIdentity(me)) {
        // The proxy no longer sends an identity: the same as an expired session.
        this.applyProxyMe(me);
        this.notice = 'session_ended_inactive';
        this.handleUnauthorized();
        return false;
      }
      this.applyMe(me);
      return true;
    } catch (e) {
      if (e instanceof ApiError && e.isUnauthorized && e.es === undefined) {
        this.notice = 'session_ended_inactive';
        this.handleUnauthorized();
        return false;
      }
      return true;
    }
  }

  private applyMe(me: Me): void {
    this.loginRequired = me.login_required !== false;
    this.user = this.loginRequired ? me.username : null;
    this.provider = me.provider ?? null;
    this.logoutUrl = me.logout_url ?? null;
    this.state = 'authed';
  }

  /** Learns how to sign in. Never throws. */
  async loadLoginInfo(): Promise<void> {
    if (this.loginInfo) return;
    try {
      const ui = await request<UiSettings>('api/ui', { noAuthRedirect: true });
      this.loginInfo = ui.login ?? { kind: 'password', display_name: null };
    } catch {
      this.loginInfo = { kind: 'password', display_name: null };
    }
  }

  /**
   * Single sign-on: leaves for the identity provider through the server (`GET api/auth/oidc/login`),
   * which comes back to `#/login` (or `next`) once the user has signed in there.
   */
  signInWithSso(next?: string): void {
    const target = safeNext(next);
    location.assign(apiUrl('api/auth/oidc/login', target ? { next: target } : undefined));
  }

  private applyProxyMe(me: Me): void {
    this.loginRequired = true;
    this.user = null;
    this.provider = me.provider ?? 'proxy';
    this.logoutUrl = me.logout_url ?? null;
  }

  /** Throws the ApiError (401 wrong credentials, 429 throttled, 503 directory down). */
  async login(username: string, password: string, next?: string): Promise<void> {
    const body: LoginRequest = { username, password };
    const me = await api.post<Me>('api/auth/login', body, undefined, true);
    this.applyMe({ username: me.username, login_required: true });
    this.browse = false;
    this.notice = null;
    access.resetAll();
    clusters.data = null; // what an anonymous caller saw (no CA bundle names) is not the signed-in list
    navigate(landingHash(next), true);
  }

  async logout(): Promise<void> {
    if (!this.loginRequired) return; // there is no application session to end
    if (this.provider === 'proxy') {
      // Aperio keeps no session of its own: signing out is the proxy's business.
      if (this.logoutUrl) location.assign(this.logoutUrl);
      return;
    }
    let leaveFor: string | undefined;
    try {
      // 204, or 200 with the provider's end-session address when single sign-on ends there too.
      const answer = await api.post<LogoutRedirect | undefined>('api/auth/logout', undefined, undefined, true);
      if (answer?.redirect_url && /^https?:\/\//i.test(answer.redirect_url)) leaveFor = answer.redirect_url;
    } catch {
      // The cookie may be gone already; the UI signs out regardless.
    }
    this.user = null;
    this.notice = null;
    access.resetAll();
    clusters.data = null;
    this.browse = await this.probeBrowse();
    this.state = 'anon';
    if (leaveFor) {
      location.assign(leaveFor);
      return;
    }
    navigate(this.browse ? '#/connect' : loginHash(), true);
  }

  /** Any 401: remember where we were, show the login screen. */
  handleUnauthorized(): void {
    // Without an application login a 401 cannot mean "sign in to the application".
    if (!this.loginRequired) return;
    this.user = null;
    this.state = 'anon';
    if (router.route.name !== 'login') navigate(loginHash(router.hash), true);
  }
}

/** A proxy login that answered 200 without a user: the request carried no trusted identity. */
function isProxyWithoutIdentity(me: Me): boolean {
  return me.provider === 'proxy' && me.username === null && me.login_required !== false;
}

export const auth = new Auth();
