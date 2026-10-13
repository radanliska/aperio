<script lang="ts">
  import type { PlannedTargetNode } from '../api-types/PlannedTargetNode';
  import { formatBytes, formatInt } from '../lib/format';
  import { TARGET_COLLAPSED, targetBars, targetSummaryTitle } from '../lib/relocating';
  import Hint from './Hint.svelte';

  // How much each node would receive if the planned moves ran: moves and estimated bytes per
  // target node, biggest first, all bars on one scale. Long lists show the first few with "Show all".
  let { nodes, more }: { nodes: readonly PlannedTargetNode[]; more: number } = $props();

  let all = $state(false);
  let open = $state(true);

  const bars = $derived(targetBars(nodes));
  const shown = $derived(all ? bars : bars.slice(0, TARGET_COLLAPSED));
  const help =
    'Estimated data due to arrive on each node if the planned moves ran: the store sizes of the copies that will be moved onto it (from the last snapshot; a replica may reuse data already there). The bars share one scale; the nodes with the most data come first, and the figures cover all planned moves, not only the 5,000 listed.';
</script>

{#if nodes.length > 0}
  <section class="targets" data-testid="planned-targets" aria-label="Planned moves per target node">
    <div class="head">
      <button type="button" class="toggle" aria-expanded={open} onclick={() => (open = !open)} data-testid="planned-targets-toggle">
        <span aria-hidden="true">{open ? '▾' : '▸'}</span>
        {targetSummaryTitle(nodes.length, more)}
      </button>
      <Hint text={help} label="About the per-node summary" />
    </div>
    {#if open}
      <ul class="list">
        {#each shown as n (n.name)}
          <li class="node" data-testid="planned-target">
            <span class="name mono" title={n.name}>{n.name}</span>
            <span class="bar" aria-hidden="true"><span class="fill" style="width: {n.pct}%"></span></span>
            <span class="size" data-testid="planned-target-size">{formatBytes(n.bytes)}</span>
            <span class="moves muted">{formatInt(n.moves)} {n.moves === 1 ? 'move' : 'moves'}</span>
          </li>
        {/each}
      </ul>
      {#if bars.length > TARGET_COLLAPSED}
        <button type="button" class="more" onclick={() => (all = !all)} data-testid="planned-targets-more">
          {all ? 'Show fewer nodes' : `Show all ${formatInt(bars.length)} listed nodes`}
        </button>
      {/if}
      {#if more > 0}
        <p class="muted rest">and {formatInt(more)} more {more === 1 ? 'node' : 'nodes'} with less data (not listed).</p>
      {/if}
    {/if}
  </section>
{/if}

<style>
  .targets {
    padding: 4px 16px 8px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .toggle {
    border: none;
    background: none;
    padding: 2px 0;
    font-weight: 600;
    font-size: 13px;
    color: var(--text);
    cursor: pointer;
  }
  .list {
    list-style: none;
    margin: 4px 0 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(380px, 1fr));
    gap: 2px 28px;
  }
  .node {
    display: grid;
    grid-template-columns: minmax(90px, 160px) minmax(60px, 1fr) 70px 78px;
    align-items: center;
    gap: 10px;
    font-size: 12.5px;
    min-height: 22px;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .bar {
    height: 8px;
    border-radius: 4px;
    background: var(--surface-2);
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--g-started);
    border-radius: 4px;
  }
  .size {
    text-align: right;
    font-variant-numeric: tabular-nums;
    font-weight: 600;
  }
  .moves {
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .muted {
    color: var(--text-muted);
  }
  .more {
    margin-top: 6px;
    padding: 2px 10px;
    font-size: 12.5px;
  }
  .rest {
    margin: 4px 0 0;
    font-size: 12.5px;
  }
</style>
