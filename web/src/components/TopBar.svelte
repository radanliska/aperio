<script lang="ts">
  import { auth } from '../lib/auth.svelte';
  import SignOutIcon from './SignOutIcon.svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { clusterAuth } from '../lib/clusterauth.svelte';
  import { clusters } from '../lib/clusters.svelte';
  import { debug } from '../lib/debug.svelte';
  import { DIAGNOSTICS_HASH, clusterHash, loginHash } from '../lib/route';
  import { router } from '../lib/router.svelte';
  import { REFRESH_OPTIONS } from '../lib/prefs';
  import BrandWordmark from './BrandWordmark.svelte';
  import ClusterSwitcher from './ClusterSwitcher.svelte';
  import HealthDot from './HealthDot.svelte';
  import LimitsIndicator from './LimitsIndicator.svelte';
  import NotifyToggle from './NotifyToggle.svelte';
  import StreamIndicator from './StreamIndicator.svelte';
  import { staleNotice } from '../lib/staleness';
  import ThemeSwitch from './ThemeSwitch.svelte';

  let { ctx }: { ctx?: ClusterContext } = $props();

  const summary = $derived(ctx?.summary ?? null);
  const clusterName = $derived(
    ctx ? (summary?.cluster_name ?? clusters.nameOf(ctx.id) ?? (ctx.id.startsWith('m.') ? 'Manual URL' : ctx.id)) : '',
  );
  /** Mode `basic`, signed in: the cluster account can be left (the application login is separate). */
  const canClusterSignOut = $derived(!!ctx && clusterAuth.modeOf(ctx.id) === 'basic' && clusterAuth.isSignedIn(ctx.id) && !clusterAuth.needsSignIn(ctx.id));
  let signingOut = $state(false);
  let signOutError = $state<string | null>(null);

  async function clusterSignOut() {
    if (!ctx || signingOut) return;
    signingOut = true;
    signOutError = null;
    try {
      await clusterAuth.signOut(ctx.id);
    } catch (e) {
      signOutError = e instanceof Error ? e.message : 'Could not sign out of the cluster.';
    } finally {
      signingOut = false;
    }
  }

  /** Extended debug mode is on: the badge opens the Diagnostics screen (the tab inside a cluster, the route outside). */
  const debugLevel = $derived(debug.status?.enabled ? debug.status.level : null);
  const diagnosticsHref = $derived(ctx ? clusterHash(ctx.id, 'diagnostics') : DIAGNOSTICS_HASH);

  const notice = $derived(ctx ? staleNotice(ctx.freshness) : null);
  const updated = $derived(ctx?.lastRefresh ? new Date(ctx.lastRefresh).toLocaleTimeString() : 'not yet');
</script>

<header class="topbar">
  <a class="brand" href="#/connect" aria-label="Aperio, all clusters" title="Aperio, all clusters"><BrandWordmark width={100} /></a>

  {#if ctx}
    <div class="cluster">
      {#if ctx.id.startsWith('m.')}
        <a class="cname" href="#/connect" title="Switch cluster">{clusterName}</a>
      {:else}
        <ClusterSwitcher currentId={ctx.id} currentTab={router.route.name === 'cluster' ? router.route.tab : undefined} label={clusterName} />
      {/if}
      {#if summary}
        <span class="ver">ES {summary.es_version}</span>
        {#if summary.insecure}
          <span class="badge" role="status" title="TLS certificate verification is disabled for this cluster">INSECURE</span>
        {/if}
        <HealthDot status={summary.health.status} />
      {/if}
    </div>
  {/if}

  <span class="spacer"></span>

  {#if debugLevel}
    <a
      class="badge debug"
      data-testid="debug-badge"
      aria-label="Extended debug mode is on ({debugLevel}). Open Diagnostics"
      href={diagnosticsHref}
      title="Extended debug mode is on; click to open Diagnostics">{debugLevel === 'trace' ? 'TRACE' : 'DEBUG'}</a
    >
  {/if}
  {#if !ctx && debugLevel}
    <a class="diaglink" data-testid="diagnostics-link" href={DIAGNOSTICS_HASH}>Diagnostics</a>
  {/if}

  {#if signOutError}
    <span class="signout-error" role="alert">{signOutError}</span>
  {/if}
  {#if canClusterSignOut}
    <button
      type="button"
      data-testid="cluster-signout"
      aria-label="Sign out of cluster {clusterName}"
      title="Forget your account for this cluster (the application login stays)"
      disabled={signingOut}
      onclick={() => void clusterSignOut()}
      ><SignOutIcon />Sign out of cluster</button
    >
  {/if}

  {#if auth.loginRequired && auth.user}
    <span class="user" title="Signed in as {auth.user}">{auth.user}</span>
    {#if auth.provider !== 'proxy' || auth.logoutUrl}
      <button type="button" onclick={() => auth.logout()}><SignOutIcon />Sign out</button>
    {/if}
  {:else if auth.loginRequired && auth.state === 'anon' && auth.browse}
    <a class="signin" data-testid="app-signin" href={loginHash(router.hash)} title="Sign in to the application (needed for clusters that use the application login)">Sign in</a>
  {/if}

  {#if ctx}
    <LimitsIndicator {ctx} />
  {/if}

  {#if ctx && notice}
    <span class="stale {notice.level}" role="status" data-testid="data-age" data-state={ctx.freshness.state} title={notice.detail}>{notice.label}</span>
  {/if}

  {#if ctx}
    <div class="refresh">
      <StreamIndicator {ctx} />
      <label>
        <span class="sr">Refresh interval</span>
        <select
          aria-label="Refresh interval"
          value={ctx.refreshMs}
          onchange={(e) => ctx.setRefreshMs(Number(e.currentTarget.value))}
        >
          {#each REFRESH_OPTIONS as o (o.ms)}
            <option value={o.ms}>{o.ms === 0 ? 'Refresh: Off' : `Every ${o.label}`}</option>
          {/each}
        </select>
      </label>
      <button
        type="button"
        class="refresh-btn"
        class:spin={ctx.refreshing}
        aria-label="Refresh now"
        title="Refresh now (last update {updated})"
        onclick={() => void ctx.refreshNow()}
      >
        <span aria-hidden="true">&#8635;</span>
      </button>
    </div>
  {/if}

  {#if ctx}<NotifyToggle />{/if}
  <ThemeSwitch />
</header>

<style>
  .topbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 14px;
    padding: 6px 16px;
    min-height: 44px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .brand {
    display: inline-flex;
    align-items: center;
    flex: none;
    text-decoration: none;
  }
  .cluster {
    display: flex;
    flex-wrap: wrap;
    min-width: 0;
    align-items: center;
    gap: 10px;
    padding-left: 14px;
    border-left: 1px solid var(--border);
  }
  .cname {
    font-weight: 600;
    color: var(--text);
    text-decoration: none;
    overflow-wrap: anywhere;
  }
  .cname:hover {
    text-decoration: underline;
  }
  .ver {
    color: var(--text-muted);
    font-size: 12px;
  }
  .spacer {
    flex: 1;
  }
  .stale {
    font-size: 12px;
    color: var(--text-muted);
    white-space: nowrap;
  }
  .stale.warn {
    color: var(--warn-text);
    font-weight: 600;
  }
  @media (max-width: 600px) {
    .topbar {
      padding: 6px 8px;
    }
    .cluster,
    .refresh {
      padding-left: 0;
      border-left: none;
    }
  }
  .badge.debug {
    background: var(--accent);
    text-decoration: none;
  }
  .badge.debug:hover,
  .badge.debug:focus-visible {
    filter: brightness(1.15);
    outline-offset: 2px;
  }
  .diaglink {
    color: var(--text-muted);
    font-size: 12px;
  }
  .user {
    color: var(--text-muted);
    max-width: 180px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .signout-error {
    color: var(--error);
    font-size: 12px;
  }
  .refresh {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
    padding-left: 14px;
    border-left: 1px solid var(--border);
  }
  .refresh-btn {
    padding: 2px 9px;
    font-size: 16px;
    line-height: 1.2;
  }
  .spin span {
    display: inline-block;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .spin span {
      animation: none;
    }
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
