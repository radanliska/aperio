<script lang="ts">
  import Loading from './Loading.svelte';
  // The Performance screen (tasks and thread pools) is loaded when its tab is first opened, so its code stays out of the main bundle.
  import type { ClusterContext } from '../lib/cluster.svelte';

  const TEXT = {
    loading: 'Loading the tasks and thread pools screen…',
    failed: 'The tasks and thread pools screen could not be loaded. Check the connection and reload the page.',
  };

  let { ctx, arg, sub }: { ctx: ClusterContext; arg?: string; sub?: string } = $props();
  const view = import('./OpsView.svelte');
</script>

{#await view}
  <div class="state"><Loading text={TEXT.loading} /></div>
{:then module}
  {@const View = module.default}
  <View {ctx} {arg} {sub} />
{:catch}
  <p class="state" role="alert">{TEXT.failed}</p>
{/await}

<style>
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
</style>
