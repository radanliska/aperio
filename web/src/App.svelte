<script lang="ts">
  import Loading from './components/Loading.svelte';
  import { untrack } from 'svelte';
  import Connect from './components/Connect.svelte';
  import DiagnosticsPanel from './components/DiagnosticsPanel.svelte';
  import ClusterShell from './components/ClusterShell.svelte';
  import ErrorView from './components/ErrorView.svelte';
  import Login from './components/Login.svelte';
  import QuickSwitcher from './components/QuickSwitcher.svelte';
  import TopBar from './components/TopBar.svelte';
  import { auth, landingHash } from './lib/auth.svelte';
  import { debug } from './lib/debug.svelte';
  import { clusters } from './lib/clusters.svelte';
  import { loginHash } from './lib/route';
  import { windowTitle } from './lib/title';
  import { navigate, router } from './lib/router.svelte';

  $effect(() => {
    void auth.init();
  });

  // A page restored from the back/forward cache would show the cluster the tab has since left: reload,
  // so entering the cluster asks the server again who this tab is signed in to.
  $effect(() => {
    const onPageShow = (e: PageTransitionEvent) => {
      if (e.persisted) location.reload();
    };
    window.addEventListener('pageshow', onPageShow);
    return () => window.removeEventListener('pageshow', onPageShow);
  });

  const route = $derived(router.route);

  // Window title: the cluster name on cluster routes (never before sign-in unless the cluster list is public).
  $effect(() => {
    const title = windowTitle({
      route: auth.state === 'unknown' ? 'login' : route.name,
      clusterName: route.name === 'cluster' ? clusters.nameOf(route.cluster) : undefined,
      namesVisible: auth.state === 'authed' || (auth.state === 'anon' && auth.browse),
    });
    if (document.title !== title) document.title = title;
  });
  /** The command palette (Ctrl+K) outside a cluster view: it offers the debug-mode commands only. */
  let paletteOpen = $state(false);

  // Extended debug mode (a property of the server): learn its state once the session exists; forget it
  // (and switch the browser recorder off) when the session ends. A failed load keeps everything off.
  $effect(() => {
    if (auth.state === 'authed') untrack(() => void debug.load());
    else if (auth.state === 'anon') untrack(() => debug.reset());
  });

  // Anyone who is not signed in only sees the login screen and comes back afterwards, except that
  // a server with a public cluster list (`auth.browse`) shows the cluster picker and the clusters
  // that do not use the application login (a `login` cluster sends the visitor to the login
  // screen itself). Without an application login (`auth.loginRequired` false) the state is never
  // `anon`: there is no login screen.
  const browsing = $derived(auth.state === 'anon' && auth.browse);
  $effect(() => {
    if (auth.state !== 'anon' || route.name === 'login') return;
    if (!auth.browse || route.name === 'diagnostics') navigate(loginHash(router.hash), true);
  });
  // A signed-in user (or anybody, without an application login) on the login route is sent on.
  $effect(() => {
    if (auth.state === 'authed' && route.name === 'login') navigate(landingHash(route.next), true);
  });
</script>

{#if auth.state === 'unknown'}
  <div class="splash"><Loading text="Loading…" variant="mark-lg" /></div>
{:else if auth.state === 'error'}
  <ErrorView error={auth.error} onretry={() => void auth.init()} />
{:else if route.name === 'login' && auth.state !== 'authed'}
  <Login next={route.next} error={route.error} />
{:else if auth.state === 'authed' || browsing}
  {#if route.name === 'login'}
    <div class="splash"><Loading text="Loading…" variant="mark-lg" /></div>
  {:else if route.name === 'cluster'}
    {#key route.cluster}
      <ClusterShell cluster={route.cluster} tab={route.tab} arg={route.arg} sub={route.sub} />
    {/key}
  {:else if route.name === 'connect'}
    <TopBar />
    <Connect />
    <QuickSwitcher bind:open={paletteOpen} />
  {:else if route.name === 'diagnostics' && auth.state === 'authed'}
    <TopBar />
    <DiagnosticsPanel />
    <QuickSwitcher bind:open={paletteOpen} />
  {:else if route.name === 'notfound'}
    <TopBar />
    <p class="splash">Page not found. <a href="#/connect">Go to cluster selection</a>.</p>
  {/if}
{/if}

<style>
  .splash {
    text-align: center;
    padding: 64px 16px;
    color: var(--text-muted);
  }
</style>
