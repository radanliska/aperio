<script lang="ts">
  import { untrack } from 'svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { clusterHash } from '../lib/route';
  import ForceMergeIlm from './ForceMergeIlm.svelte';
  import ForceMergeIndices from './ForceMergeIndices.svelte';

  const TEXT = {
    nav: 'Force merge advisor sections',
    indices: 'Indices',
    ilm: 'ILM policies',
  };

  let { ctx, arg }: { ctx: ClusterContext; arg?: string; sub?: string } = $props();

  const section = $derived<'indices' | 'ilm'>(arg === 'ilm' ? 'ilm' : 'indices');
  const apiBase = untrack(() => ctx.apiBase);

  const links: ReadonlyArray<{ id: 'indices' | 'ilm'; arg?: string; label: string }> = [
    { id: 'indices', label: TEXT.indices },
    { id: 'ilm', arg: 'ilm', label: TEXT.ilm },
  ];
</script>

<div class="view" data-testid="forcemerge-view">
  <nav class="sub" aria-label={TEXT.nav}>
    {#each links as l (l.id)}
      <a
        href={clusterHash(ctx.id, 'forcemerge', l.arg)}
        class:active={section === l.id}
        aria-current={section === l.id ? 'page' : undefined}
        data-testid="fm-sub-{l.id}">{l.label}</a
      >
    {/each}
  </nav>
  <div class="content">
    {#if section === 'ilm'}
      <ForceMergeIlm {ctx} {apiBase} />
    {:else}
      <ForceMergeIndices {ctx} {apiBase} />
    {/if}
  </div>
</div>

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .content {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    flex-direction: column;
  }
  .sub {
    display: flex;
    gap: 4px;
    padding: 6px 16px 0;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    flex-wrap: wrap;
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
  .sub a:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
</style>
