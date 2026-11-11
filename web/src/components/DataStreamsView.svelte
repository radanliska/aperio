<script lang="ts">
  // The Data Streams screen: the list of data streams, or (with a route argument) one data stream and
  // its backing indices. The route `#/c/<cluster>/datastreams/<name>` is the deep link of the detail,
  // used by the list and by the index detail screen.
  import type { ClusterContext } from '../lib/cluster.svelte';
  import DataStreamDetailView from './DataStreamDetailView.svelte';
  import DataStreamTable from './DataStreamTable.svelte';

  let { ctx, arg }: { ctx: ClusterContext; arg?: string } = $props();
</script>

<div class="view" data-testid="ds-view-root">
  {#if arg}
    <DataStreamDetailView {ctx} name={arg} />
  {:else}
    <DataStreamTable {ctx} />
  {/if}
</div>

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
</style>
