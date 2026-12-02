<script lang="ts">
  import { untrack } from 'svelte';
  import { ApiError } from '../lib/api';
  import { ClusterContext } from '../lib/cluster.svelte';
  import { clusterAuth } from '../lib/clusterauth.svelte';
  import { clusters } from '../lib/clusters.svelte';
  import { clearLastCluster, saveLastCluster } from '../lib/prefs';
  import { clusterHash } from '../lib/route';
  import { startPrefetch } from '../lib/prefetch';
  import { navigate } from '../lib/router.svelte';
  import { DEFAULT_TAB, findTab } from '../lib/tabs';
  import ClusterNeedsCredentials from './ClusterNeedsCredentials.svelte';
  import ClusterSignIn from './ClusterSignIn.svelte';
  import ComingSoon from './ComingSoon.svelte';
  import ErrorView from './ErrorView.svelte';
  import SummaryStrip from './SummaryStrip.svelte';
  import NavBar from './NavBar.svelte';
  import TopBar from './TopBar.svelte';

  /** Mounted under `{#key cluster}`, so the cluster id never changes during the lifetime. */
  let { cluster, tab, arg, sub }: { cluster: string; tab: string; arg?: string; sub?: string } = $props();

  const ctx = new ClusterContext(untrack(() => cluster));

  // Entering the cluster (ARCHITECTURE 4.2): the clusters list first, then, for a `basic` cluster or a
  // typed URL, `GET /c/{c}/session`. No data call and no event stream until that answered, so the
  // sign-in form of a cluster that needs one comes before any data. `none` and `login` clusters
  // are known from the list and load at once.
  let phase = $state<'checking' | 'ready' | 'failed'>('checking');
  let entryError = $state.raw<unknown>(null);
  let entryAbort: AbortController | undefined;

  async function enter(): Promise<void> {
    entryAbort?.abort();
    const abort = new AbortController();
    entryAbort = abort;
    phase = 'checking';
    entryError = null;
    try {
      await clusterAuth.enter(untrack(() => cluster), abort.signal);
      if (!abort.signal.aborted) phase = 'ready';
    } catch (e) {
      if (abort.signal.aborted) return;
      entryError = e;
      phase = 'failed';
    }
  }

  $effect(() => {
    void untrack(() => enter());
    return () => entryAbort?.abort();
  });

  $effect(() => {
    if (phase !== 'ready') return;
    return untrack(() => ctx.start());
  });

  // Background preloading of the other screens once the first one has rendered (see lib/prefetch.ts).
  $effect(() => {
    if (phase !== 'ready' || !ctx.summary || clusterAuth.needsSignIn(cluster)) return;
    return untrack(() => startPrefetch(cluster, clusters.info(cluster)?.prefetch));
  });

  // 401 `cluster_unauthenticated` (any data call, or the event stream) blocks the cluster: stop all
  // fetching and show the form. After a sign-in, reload everything and reopen the stream.
  let wasBlocked = false;
  $effect(() => {
    const blocked = clusterAuth.needsSignIn(cluster);
    if (phase !== 'ready') return;
    untrack(() => {
      if (blocked) ctx.suspend();
      else if (wasBlocked) void ctx.resume();
    });
    wasBlocked = blocked;
  });

  // Remember the cluster once it answered; forget it when it cannot work any more.
  $effect(() => {
    if (ctx.summary) saveLastCluster(ctx.id);
  });
  $effect(() => {
    const e = entryError ?? ctx.error;
    if (!ctx.summary && e instanceof ApiError && (e.status === 400 || e.status === 404)) clearLastCluster();
  });

  $effect(() => {
    if (!tab) navigate(clusterHash(cluster, DEFAULT_TAB), true);
  });

  const def = $derived(findTab(tab));
  const Active = $derived(def?.component);
  const needsSignIn = $derived(clusterAuth.needsSignIn(cluster));
  const mode = $derived(clusterAuth.modeOf(cluster));
  const manual = $derived(cluster.startsWith('m.'));
  const displayName = $derived(
    ctx.summary?.cluster_name ?? clusters.nameOf(cluster) ?? (manual ? 'this cluster' : cluster),
  );
  const clusterFailed = $derived(ctx.error !== null && ctx.summary === null);
</script>

<TopBar {ctx} />

{#if phase === 'checking'}
  <p class="gone" role="status" data-testid="cluster-checking">Checking the cluster&hellip;</p>
{:else if phase === 'failed'}
  {#if entryError instanceof ApiError && entryError.status === 404}
    <p class="gone">This cluster is not available. <a href="#/connect">Choose another cluster</a>.</p>
  {:else}
    <ErrorView error={entryError} onretry={() => void enter()} />
  {/if}
{:else if needsSignIn && mode === 'none'}
  <ClusterNeedsCredentials {cluster} name={displayName} {manual} onretry={() => clusterAuth.clear(cluster)} />
{:else if needsSignIn}
  <ClusterSignIn {cluster} name={displayName} />
{:else}
  <NavBar {cluster} {tab} unseen={ctx.live.unseen} />

  <SummaryStrip summary={ctx.summary} {ctx} />

  {#if ctx.error}
    <ErrorView error={ctx.error} onretry={() => void ctx.refreshNow()} compact />
  {/if}

  <main class="content">
    {#if (!arg || tab === 'ops') && tab !== 'settings' && def}<h1 class="sr-only">{def.label}</h1>{/if}
    {#if clusterFailed && ctx.error instanceof ApiError && (ctx.error.status === 400 || ctx.error.status === 404)}
      <p class="gone">This cluster is not available. <a href="#/connect">Choose another cluster</a>.</p>
    {:else if def && Active}
      {#key arg}<Active {ctx} {arg} {sub} />{/key}
    {:else if def}
      <ComingSoon title={def.label} stage={def.stage} />
    {:else if tab}
      <p class="gone">Unknown section "{tab}". <a href={clusterHash(cluster, DEFAULT_TAB)}>Go to the indices</a>.</p>
    {/if}
  </main>
{/if}

<style>
  .content {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .gone {
    text-align: center;
    padding: 48px 16px;
    color: var(--text-muted);
  }
</style>
