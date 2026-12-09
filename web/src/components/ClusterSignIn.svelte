<script lang="ts">
  import { offerCredentialSave } from '../lib/credentialstore';
  import type { Diagnosis } from '../api-types/Diagnosis';
  import { ApiError } from '../lib/api';
  import { clusterAuth, describeSignInError, type SignInFailure } from '../lib/clusterauth.svelte';
  import ConnectionTest from './ConnectionTest.svelte';
  import DiagnosisBlock from './DiagnosisBlock.svelte';

  /**
   * Sign-in form of one cluster in mode `basic`: an Elasticsearch account of THAT cluster, not the
   * application login. On success the server sets an HttpOnly cookie scoped to the cluster and
   * `clusterAuth` clears the cluster's "needs sign-in" mark; the shell then reloads its data.
   */
  let { cluster, name, onsignedin }: { cluster: string; name: string; onsignedin?: () => void } = $props();

  let username = $state('');
  let password = $state('');
  let busy = $state(false);
  let failure = $state<SignInFailure | null>(null);
  /** What the connection doctor made of the failed sign-in, when the server had a diagnosis. */
  let failureDiagnosis = $state.raw<Diagnosis | null>(null);
  let probing = $state(false);
  /** Epoch ms until which a throttled form stays disabled (0 = not throttled). */
  let waitUntil = $state(0);
  let now = $state(Date.now());

  // This tab holds one cluster sign-in: signing in here replaces the one for another cluster.
  const note = $derived(clusterAuth.noteFor(cluster));
  const waiting = $derived(waitUntil > now);

  $effect(() => {
    if (waitUntil === 0) return;
    const timer = setInterval(() => {
      now = Date.now();
      if (now >= waitUntil) {
        waitUntil = 0;
        if (failure?.kind === 'throttled') failure = null;
      }
    }, 250);
    return () => clearInterval(timer);
  });

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy || waiting) return;
    busy = true;
    failure = null;
    failureDiagnosis = null;
    try {
      const typed = username;
      const secret = password;
      await clusterAuth.signIn(cluster, username.trim(), secret);
      password = '';
      void offerCredentialSave(typed, secret, name);
      onsignedin?.();
    } catch (err) {
      const f = describeSignInError(err);
      failure = f;
      failureDiagnosis = err instanceof ApiError && (f.kind === 'invalid' || f.kind === 'other') ? (err.diagnosis ?? null) : null;
      password = ''; // keep the username, never keep a rejected password
      if (f.kind === 'throttled') {
        now = Date.now();
        waitUntil = now + (f.retryAfterMs ?? 0);
      }
    } finally {
      busy = false;
    }
  }
</script>

<main class="signin">
  <form onsubmit={submit} aria-labelledby="signin-title" data-testid="cluster-signin" data-cluster={cluster}>
    <h1 id="signin-title">Sign in to {name}</h1>
    <p class="sub">
      Enter an Elasticsearch account of this cluster. It is separate from the application login and is used only for
      this cluster.
    </p>
    {#if note}
      <p class="note" role="note" data-testid="cluster-signin-note">{note}</p>
    {/if}
    <div class="field">
      <label for="cluster-username">Cluster username</label>
      <!-- svelte-ignore a11y_autofocus -->
      <input id="cluster-username" bind:value={username} name="cluster-username" autocomplete="username" required autofocus />
    </div>
    <div class="field">
      <label for="cluster-password">Cluster password</label>
      <input id="cluster-password" bind:value={password} name="cluster-password" type="password" autocomplete="current-password" required />
    </div>
    {#if failure}
      <p class="err" role="alert" data-testid="cluster-signin-error" data-kind={failure.kind}>{failure.text}</p>
      {#if failureDiagnosis}<DiagnosisBlock diagnosis={failureDiagnosis} />{/if}
    {/if}
    <button type="submit" class="primary" disabled={busy || waiting || !username.trim() || !password}>
      {busy ? 'Signing in…' : 'Sign in to cluster'}
    </button>
    <button type="button" class="linkish" aria-expanded={probing} data-testid="signin-probe-open" onclick={() => (probing = !probing)}>
      Test connection
    </button>
  </form>
  {#if probing}
    <div class="probe">
      <ConnectionTest {cluster} account={() => ({ username, password })} />
    </div>
  {/if}
</main>

<style>
  .signin {
    flex: 1;
    display: grid;
    /* One column as wide as the window: with an auto column the 400 px form would widen it past a 320 px window. */
    grid-template-columns: minmax(0, 1fr);
    place-items: center;
    align-content: center;
    padding: 24px 16px;
  }
  form {
    width: 400px;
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
    font-size: 18px;
    overflow-wrap: anywhere;
  }
  .sub {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .note {
    margin: 0;
    font-size: 13px;
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
    color: var(--text-muted);
  }
  .linkish {
    align-self: flex-start;
    border: none;
    background: none;
    padding: 0;
    color: var(--accent);
    font-size: 13px;
    cursor: pointer;
    text-decoration: underline;
  }
  .probe {
    width: 400px;
    max-width: 100%;
  }
  .err {
    margin: 0;
    color: var(--error);
    overflow-wrap: anywhere;
  }
</style>
