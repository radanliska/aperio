<script lang="ts">
  import Loading from './Loading.svelte';
  // The Allocation screen is loaded when its tab is first opened, so its code stays out of the main bundle.
  import type { ClusterContext } from '../lib/cluster.svelte';

  const TEXT = {
    loading: 'Loading the Allocation screen…',
    failed: 'The Allocation screen could not be loaded. Check the connection and reload the page.',
  };

  let { ctx }: { ctx: ClusterContext; arg?: string; sub?: string } = $props();
  const view = import('./AllocationView.svelte');
</script>

{#await view}
  <div class="state"><Loading text={TEXT.loading} /></div>
{:then module}
  {@const View = module.default}
  <View {ctx} />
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
