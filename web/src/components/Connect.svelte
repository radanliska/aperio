<script lang="ts">
  import Loading from './Loading.svelte';
  import { onMount } from 'svelte';
  import BrandWordmark from './BrandWordmark.svelte';
  import type { AccountCheck } from '../api-types/AccountCheck';
  import type { ClusterAuthMode } from '../api-types/ClusterAuthMode';
  import type { ConnectRequest } from '../api-types/ConnectRequest';
  import type { ConnectResponse } from '../api-types/ConnectResponse';
  import { api } from '../lib/api';
  import { auth } from '../lib/auth.svelte';
  import { clusterAuth } from '../lib/clusterauth.svelte';
  import { accountCheckApplies, accountCheckForRequest, authBadge, effectiveAuthChoice } from '../lib/authmode';
  import { clusters } from '../lib/clusters.svelte';
  import { debug } from '../lib/debug.svelte';
  import { loadLastCluster, loadManualForm, saveLastCluster, saveManualForm } from '../lib/prefs';
  import { clusterHash, loginHash } from '../lib/route';
  import { navigate } from '../lib/router.svelte';
  import ConnectionTest from './ConnectionTest.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';

  const last = loadLastCluster();
  const saved = loadManualForm();
  // Coming back from the "requires credentials" notice: the URL is prefilled and mode `basic` selected.
  const prefill = clusterAuth.takePrefill();
  let url = $state(prefill?.url || saved.url);
  let insecure = $state(prefill ? prefill.insecure : saved.insecure);
  let caBundle = $state(prefill ? prefill.ca_bundle : saved.ca_bundle);
  /** What the user picked; null = the default, which depends on whether the server has an application login. */
  let authPick = $state<ClusterAuthMode | null>(prefill?.auth ?? null);
  let accountCheck = $state<AccountCheck>(saved.account_check);
  let busy = $state(false);
  let connectError = $state.raw<unknown>(null);
  /** The predefined cluster whose connection test is open, and whether the one of the typed address is. */
  let probeCluster = $state<string | null>(null);
  let probeUrl = $state(false);

  onMount(() => {
    void clusters.load();
  });

  const data = $derived(clusters.data);
  const allowCustom = $derived(data?.safeguards.allow_custom_urls ?? true);
  const allowInsecure = $derived(data?.safeguards.allow_insecure ?? true);
  // `login` (the application login's own credentials) is offered only when that login has a password
  // that is also an Elasticsearch password (LDAP), not for local accounts or a proxy login.
  const loginRequired = $derived((data?.login_required ?? false) && data?.login_forwards_credentials !== false);
  const authMode = $derived(effectiveAuthChoice(authPick, loginRequired));
  const bundles = $derived(data?.safeguards.ca_bundles ?? []);

  /** Not signed in to the application: only the clusters that do not use its login can be opened. */
  const signedOut = $derived(auth.state === 'anon');

  function open(id: string) {
    saveLastCluster(id);
    navigate(clusterHash(id));
  }

  async function connect(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    busy = true;
    connectError = null;
    const body: ConnectRequest = { url: url.trim(), insecure: allowInsecure && insecure, auth: authMode };
    if (caBundle) body.ca_bundle = caBundle;
    const check = accountCheckForRequest(authMode, accountCheck);
    if (check) body.auth_check = check;
    try {
      const res = await api.post<ConnectResponse>('api/connect', body);
      saveManualForm({ url: body.url, insecure: body.insecure, ca_bundle: caBundle, account_check: accountCheck });
      // Only the mode and the URL are remembered (in memory); never a credential.
      clusterAuth.rememberManual(res.cluster, res.auth, { url: body.url, insecure: body.insecure, ca_bundle: caBundle });
      open(res.cluster);
    } catch (err) {
      connectError = err;
    } finally {
      busy = false;
    }
  }
</script>

<main class="connect">
  <div class="brandline"><BrandWordmark width={220} /></div>
  <h1>Connect to a cluster</h1>

  {#if clusters.error}
    <ErrorView error={clusters.error} onretry={() => clusters.load()} />
  {:else if !data}
    <div class="muted"><Loading text="Loading clusters…" /></div>
  {:else}
    {#if last}
      <p class="resume">
        Last used: <a href={clusterHash(last)}>{clusters.nameOf(last) ?? (last.startsWith('m.') ? 'manual URL' : last)}</a>
      </p>
    {/if}

    <section aria-labelledby="predefined">
      <h2 id="predefined">Predefined clusters</h2>
      {#if data.clusters.length === 0}
        <p class="muted">No clusters are configured.</p>
      {:else}
        <ul class="clusters">
          {#each data.clusters as c (c.id)}
            <li>
              <button type="button" class="card" class:last={c.id === last} onclick={() => open(c.id)}>
                <span class="name">{c.name}</span>
                <span class="id">{c.id}</span>
                <span
                  class="authbadge"
                  data-testid="cluster-auth-badge-{c.id}"
                  title={authBadge(c.auth).title}>{authBadge(c.auth).text}</span
                >
                {#if c.insecure}
                  <span class="badge" title="TLS certificate verification is disabled for this cluster">INSECURE</span>
                {/if}
              </button>
              <button
                type="button"
                class="linkish"
                aria-expanded={probeCluster === c.id}
                data-testid="probe-open-{c.id}"
                onclick={() => (probeCluster = probeCluster === c.id ? null : c.id)}>Test connection</button
              >
            </li>
          {/each}
        </ul>
        {#if probeCluster}
          {#key probeCluster}
            <ConnectionTest cluster={probeCluster} title="Test connection to {clusters.nameOf(probeCluster) ?? probeCluster}" />
          {/key}
        {/if}
      {/if}
    </section>

    <section aria-labelledby="manual">
      <h2 id="manual">Connect to a URL</h2>
      {#if !allowCustom}
        <p class="muted">Custom URLs are disabled by the administrator. Pick one of the predefined clusters.</p>
      {:else if signedOut}
        <p class="muted" data-testid="connect-signin-note">
          Sign in to the application to connect to an address. <a href={loginHash('#/connect')}>Sign in</a>
        </p>
      {:else}
        <form onsubmit={connect}>
          <label>
            Elasticsearch URL
            <input
              type="url"
              bind:value={url}
              required
              placeholder="https://es.example.com:9200"
              autocomplete="off"
              spellcheck="false"
            />
          </label>

          {#if allowInsecure}
            <label class="check">
              <input type="checkbox" bind:checked={insecure} />
              Do not verify the TLS certificate
            </label>
            {#if insecure}
              <p class="warn" role="alert">
                <strong>Insecure connection.</strong> The server certificate will not be checked, so anyone on the network path
                could impersonate this cluster and read your credentials. Use only for trusted development clusters.
              </p>
            {/if}
          {:else}
            <p class="muted small">Disabling certificate verification is not allowed by the administrator.</p>
          {/if}

          <fieldset class="auth" data-testid="connect-auth-mode">
            <legend>Authentication</legend>
            {#if loginRequired}
              <label class="check">
                <input type="radio" name="auth-mode" value="login" checked={authMode === 'login'} onchange={() => (authPick = 'login')} />
                Same as the application login
              </label>
            {/if}
            <label class="check">
              <input type="radio" name="auth-mode" value="basic" checked={authMode === 'basic'} onchange={() => (authPick = 'basic')} />
              Username and password (an account of that cluster)
            </label>
            <label class="check">
              <input type="radio" name="auth-mode" value="none" checked={authMode === 'none'} onchange={() => (authPick = 'none')} />
              No authentication (Elasticsearch without security)
            </label>
            {#if accountCheckApplies(authMode)}
              <div class="check-select">
                <span class="lbl">
                  Account check
                  <Hint
                    text="How the account you type at sign-in is verified. Elasticsearch's security API suits most clusters. Choose GET / when the cluster sits behind ReadonlyREST or a proxy that answers 405 on _security/_authenticate; a cluster with no access control at all then accepts any password."
                    label="About the account check"
                  />
                </span>
                <select bind:value={accountCheck} aria-label="Account check" data-testid="connect-auth-check">
                  <option value="authenticate">Elasticsearch security API (default)</option>
                  <option value="root">GET / (clusters behind ReadonlyREST or a proxy)</option>
                </select>
              </div>
            {/if}
          </fieldset>

          {#if bundles.length > 0}
            <label>
              Custom CA bundle
              <select bind:value={caBundle}>
                <option value="">None (system roots)</option>
                {#each bundles as b (b)}
                  <option value={b}>{b}</option>
                {/each}
              </select>
            </label>
          {/if}

          {#if connectError}
            <ErrorView error={connectError} compact />
          {/if}
          <div class="actions">
            <button type="submit" class="primary" disabled={busy || !url.trim()}>
              {busy ? 'Connecting…' : 'Connect'}
            </button>
            <button type="button" aria-expanded={probeUrl} data-testid="probe-open-url" disabled={!url.trim()} onclick={() => (probeUrl = !probeUrl)}>
              Test connection
            </button>
          </div>
        </form>
        {#if probeUrl}
          <ConnectionTest {url} insecure={allowInsecure && insecure} {caBundle} />
        {/if}
      {/if}
    </section>
  {/if}

  <p class="muted small footer">
    Something not working? Extended debug mode records what the server and this browser do, for a bug report.
    {#if debug.enabled}<a href="#/diagnostics" data-testid="connect-diagnostics-link">Open Diagnostics</a>.{:else if debug.status?.allow_runtime_toggle}Switch it on with Ctrl+K.{/if}
  </p>
</main>

<style>
  .brandline {
    display: flex;
    justify-content: center;
    padding: 4px 0;
  }
  .connect {
    max-width: 720px;
    width: 100%;
    margin: 0 auto;
    padding: 28px 16px 48px;
    display: flex;
    flex-direction: column;
    gap: 20px;
  }
  h1 {
    font-size: 1.5em;
  }
  h2 {
    margin: 0 0 8px;
    font-size: 14px;
    color: var(--text-muted);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  .muted {
    color: var(--text-muted);
    margin: 0;
  }
  .small {
    font-size: 12px;
  }
  .resume {
    margin: 0;
  }
  ul.clusters li {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
  }
  .linkish {
    border: none;
    background: none;
    padding: 0 4px;
    color: var(--accent);
    font-size: 12px;
    cursor: pointer;
    text-decoration: underline;
  }
  .actions {
    display: flex;
    gap: 8px;
    align-items: center;
    flex-wrap: wrap;
  }
  ul.clusters {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
    gap: 8px;
  }
  .card {
    width: 100%;
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 8px;
    padding: 10px 12px;
    text-align: left;
    border-radius: 8px;
  }
  .card.last {
    border-color: var(--accent);
  }
  .name {
    font-weight: 600;
  }
  .id {
    color: var(--text-muted);
    font-family: var(--mono);
    font-size: 12px;
  }
  .authbadge {
    margin-left: auto;
    padding: 0 7px;
    border: 1px solid var(--border);
    border-radius: 4px;
    color: var(--text-muted);
    font-size: 11px;
    line-height: 17px;
    white-space: nowrap;
  }
  .authbadge ~ .badge {
    margin-left: 0;
  }
  fieldset.auth {
    margin: 0;
    padding: 0;
    border: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  fieldset.auth legend {
    padding: 0;
    margin-bottom: 4px;
    font-size: 13px;
    color: var(--text-muted);
  }
  input[type='radio'] {
    accent-color: var(--accent);
    margin: 0;
  }
  form {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 16px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
    color: var(--text-muted);
  }
  label.check {
    flex-direction: row;
    align-items: center;
    gap: 8px;
    color: var(--text);
  }
  .check-select {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-top: 6px;
    font-size: 13px;
    color: var(--text-muted);
  }
  .lbl {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .warn {
    margin: 0;
    padding: 10px 12px;
    border: 2px solid var(--error);
    border-radius: 6px;
    background: color-mix(in srgb, var(--error) 14%, var(--surface));
  }
  .warn strong {
    color: var(--error);
  }
</style>
