<script lang="ts">
  import { ApiError } from '../lib/api';
  import BrandWordmark from './BrandWordmark.svelte';
  import { auth } from '../lib/auth.svelte';
  import { offerCredentialSave } from '../lib/credentialstore';

  let { next }: { next: string | undefined } = $props();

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
  {#if auth.provider === 'proxy'}
    <section class="proxy" data-testid="login-proxy" aria-labelledby="login-title">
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
  {:else}
  <form onsubmit={submit} aria-labelledby="login-title">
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
  form,
  .proxy {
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
</style>
