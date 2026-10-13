<script lang="ts">
  import { untrack } from 'svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { subTabOf } from '../lib/relocating';
  import { relocatingViewFor } from '../lib/relocating.svelte';
  import { clusterHash } from '../lib/route';
  import RelocationActive from './RelocationActive.svelte';
  import RelocationPlanned from './RelocationPlanned.svelte';
  import RelocationSettingsStrip from './RelocationSettingsStrip.svelte';

  let { ctx, arg }: { ctx: ClusterContext; arg?: string } = $props();

  const sub = $derived(subTabOf(arg));
  const view = untrack(() => relocatingViewFor(ctx));
</script>

<!-- `g-tokens` carries the shard colors (blue incoming, orange outgoing) shared with the Overview. -->
<div class="view g-tokens">
  <nav class="sub" aria-label="Relocating sections">
    <a
      href={clusterHash(ctx.id, 'relocating')}
      class:active={sub === 'active'}
      aria-current={sub === 'active' ? 'page' : undefined}
      data-testid="sub-active">Active</a
    >
    <a
      href={clusterHash(ctx.id, 'relocating', 'planned')}
      class:active={sub === 'planned'}
      class:off={view.plannedAvailable === false}
      aria-current={sub === 'planned' ? 'page' : undefined}
      title={view.plannedAvailable === false
        ? 'Not available on this Elasticsearch (the internal desired-balance API did not answer); open it for the reason.'
        : 'What the master plans to move next (internal API)'}
      data-testid="sub-planned"
      >Planned{#if view.plannedAvailable === false}<span class="na">&nbsp;(unavailable)</span>{/if}</a
    >
  </nav>

  <RelocationSettingsStrip {ctx} />

  {#if sub === 'planned'}
    <RelocationPlanned {ctx} />
  {:else}
    <RelocationActive {ctx} />
  {/if}
</div>

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .sub {
    display: flex;
    gap: 4px;
    padding: 6px 16px 0;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .sub a {
    padding: 5px 14px;
    border: 1px solid transparent;
    border-bottom: none;
    border-radius: 6px 6px 0 0;
    color: var(--text-muted);
    text-decoration: none;
    margin-bottom: -1px;
  }
  .sub a:hover {
    color: var(--text);
  }
  .sub a.active {
    color: var(--text);
    font-weight: 600;
    background: var(--bg);
    border-color: var(--border);
    border-bottom: 1px solid var(--bg);
  }
  .sub a.off {
    color: var(--text-muted);
    font-style: italic;
  }
  .sub a:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .na {
    font-size: 12px;
  }
</style>
