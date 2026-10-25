<script lang="ts">
  import { clusterAuth } from '../lib/clusterauth.svelte';
  import { navigate } from '../lib/router.svelte';

  /**
   * Shown when a cluster in mode `none` answered 401 `cluster_unauthenticated`: Elasticsearch needs
   * credentials, but the cluster is configured or was connected as "no authentication". There is no
   * credentials form here (the mode is fixed by the server config or by the connect token).
   */
  let {
    cluster,
    name,
    manual,
    onretry,
  }: { cluster: string; name: string; manual: boolean; onretry?: () => void } = $props();

  function connectWithAccount() {
    clusterAuth.requestAccountForm(cluster);
    navigate('#/connect');
  }
</script>

<main class="needs" data-testid="cluster-needs-credentials">
  <div class="box" role="alert">
    <h2>{name} requires credentials</h2>
    <p>
      Elasticsearch answered 401: this cluster requires credentials, but it is
      {manual ? 'connected' : 'configured'} as "no authentication".
    </p>
    {#if manual}
      <p>Connect again with the same URL and choose "Username and password" to sign in with an account of this cluster.</p>
      <div class="actions">
        <button type="button" class="primary" onclick={connectWithAccount}>Connect with an account</button>
        {#if onretry}<button type="button" onclick={onretry}>Retry</button>{/if}
      </div>
    {:else}
      <p>
        Ask the administrator to fix the <code>auth</code> setting of cluster <code>{cluster}</code> in the server
        configuration (use <code>"basic"</code> or <code>"login"</code> instead of <code>"none"</code>).
      </p>
      <div class="actions">
        {#if onretry}<button type="button" onclick={onretry}>Retry</button>{/if}
        <a href="#/connect">Choose another cluster</a>
      </div>
    {/if}
  </div>
</main>

<style>
  .needs {
    flex: 1;
    display: grid;
    place-items: center;
    padding: 24px 16px;
  }
  .box {
    max-width: 520px;
    padding: 24px 28px;
    background: var(--surface);
    border: 1px solid var(--error);
    border-radius: 10px;
  }
  h2 {
    margin: 0 0 8px;
    font-size: 18px;
    color: var(--error);
    overflow-wrap: anywhere;
  }
  p {
    margin: 0 0 10px;
  }
  code {
    font-family: var(--mono);
  }
  .actions {
    display: flex;
    gap: 12px;
    align-items: center;
    margin-top: 14px;
  }
</style>
