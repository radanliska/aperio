<script lang="ts">
  import { ApiError } from '../lib/api';
  import BrandWordmark from './BrandWordmark.svelte';
  import Loading from './Loading.svelte';
  import { auth } from '../lib/auth.svelte';
  import { offerCredentialSave } from '../lib/credentialstore';
  import { oidcErrorText } from '../lib/oidcErrors';

  let { next, error: failure }: { next: string | undefined; error?: string | undefined } = $props();

  // The server says whether this is a password form or a single sign-on button.
  void auth.loadLoginInfo();
  const sso = $derived(auth.loginInfo?.kind === 'oidc');
  // A trusted proxy signs users in: no form. `auth.provider` is what `GET api/auth/me` reported.
  const proxy = $derived(auth.loginInfo?.kind === 'proxy' || auth.provider === 'proxy');
  const ssoName = $derived(auth.loginInfo?.display_name || 'single sign-on');
  const ssoFailure = $derived(failure ? oidcErrorText(failure) : null);

  let username = $state('');
  let password = $state('');
  let busy = $state(false);
  let error = $state<string | null>(null);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    busy = true;
    error = null;
    try {
      const typed = username;
      const secret = password;
      await auth.login(username.trim(), secret, next);
      password = '';
      void offerCredentialSave(typed, secret, 'Aperio');
    } catch (err) {
      password = '';
      if (err instanceof ApiError) {
        error =
          err.status === 401
            ? 'Invalid username or password.'
            : err.kind === 'network'
              ? 'Cannot reach the server. Check your connection and try again.'
              : err.message;
      } else {
        error = 'Unexpected error.';
      }
    } finally {
      busy = false;
    }
  }
</script>

<main class="login">
  {#if auth.loginInfo === null}
    <div class="card" aria-busy="true" data-testid="login-loading">
      <h1 id="login-title"><BrandWordmark width={220} /></h1>
      <Loading text="Loading the sign-in options…" />
    </div>
  {:else if proxy}
    <section class="card" data-testid="login-proxy" aria-labelledby="login-title">
      <h1 id="login-title"><BrandWordmark width={220} /></h1>
      <p class="sub">
        Sign-in is handled by the authentication proxy in front of Aperio. This request did not carry an identity from it, so you
        are not signed in.
      </p>
      <p class="sub">Open Aperio through the address of that proxy, or sign in there first, then try again.</p>
      {#if auth.browse}
        <p class="sub">
          Clusters that ask for their own account need no sign-in:
          <a href="#/connect" data-testid="login-back">back to the cluster list</a>.
        </p>
      {/if}
      <button type="button" class="primary" onclick={() => window.location.reload()}>Try again</button>
    </section>
  {:else if sso}
    <div class="card" aria-labelledby="login-title" data-testid="login-sso">
      <h1 id="login-title"><BrandWordmark width={220} /></h1>
      <p class="sub">Sign in with your organization’s account. Elasticsearch runs under the account you type for each cluster.</p>
      {#if auth.browse}
        <p class="sub">
          Clusters that ask for their own account need no application sign-in:
          <a href="#/connect" data-testid="login-back">back to the cluster list</a>.
        </p>
      {/if}
      {#if ssoFailure}
        <div class="err" role="alert" data-testid="login-sso-error" data-code={ssoFailure.code}>
          <strong>{ssoFailure.title}</strong>
          <span>{ssoFailure.hint}</span>
          <code>{ssoFailure.code}</code>
        </div>
      {:else if auth.notice === 'session_ended_inactive'}
        <p class="notice" role="status">Your session ended while the tab was inactive. Sign in again to continue where you left off.</p>
      {/if}
      <button type="button" class="primary" data-testid="login-sso-button" onclick={() => auth.signInWithSso(next)}>
        Sign in with {ssoName}
      </button>
    </div>
  {:else}
    <form class="card" onsubmit={submit} aria-labelledby="login-title">
      <h1 id="login-title"><BrandWordmark width={220} /></h1>
      <p class="sub">Sign in with your account. Elasticsearch runs under your own permissions.</p>
      {#if auth.browse}
        <p class="sub">
          Clusters that ask for their own account need no application sign-in:
          <a href="#/connect" data-testid="login-back">back to the cluster list</a>.
        </p>
      {/if}
      <div class="field">
        <label for="login-username">Username</label>
        <!-- svelte-ignore a11y_autofocus -->
        <input id="login-username" bind:value={username} name="username" autocomplete="username" required autofocus />
      </div>
      <div class="field">
        <label for="login-password">Password</label>
        <input id="login-password" bind:value={password} name="password" type="password" autocomplete="current-password" required />
      </div>
      {#if auth.notice === 'session_ended_inactive' && !error}
        <p class="notice" role="status">Your session ended while the tab was inactive. Sign in again to continue where you left off.</p>
      {/if}
      {#if error}
        <p class="err" role="alert">{error}</p>
      {/if}
      <button type="submit" class="primary" disabled={busy || !username.trim() || !password}>
        {busy ? 'Signing in…' : 'Sign in'}
      </button>
    </form>
  {/if}
</main>

<style>
  .login {
    flex: 1;
    display: grid;
    /* One column as wide as the window: with an auto column the 360 px form would widen it past a 320 px window. */
    grid-template-columns: minmax(0, 1fr);
    place-items: center;
    padding: 24px 16px;
  }
  .card {
    width: 360px;
    max-width: 100%;
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 28px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 10px;
  }
  h1 {
    margin: 0;
    font-size: 0;
  }
  .sub {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
    color: var(--text-muted);
  }
  .notice {
    margin: 0;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface-2, var(--surface));
    color: var(--text-muted);
    font-size: 13px;
  }
  .err {
    margin: 0;
    color: var(--error);
  }
  div.err {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
  }
  div.err span {
    color: var(--text-muted);
  }
  div.err code {
    font-size: 12px;
    color: var(--text-muted);
  }
</style>
