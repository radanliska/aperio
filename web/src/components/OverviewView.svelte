<script lang="ts">
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { loadOverviewMode, saveOverviewMode, type OverviewMode } from '../lib/prefs';
  import { affectedOnly, closedSelected, toggleAffected } from '../lib/windows';
  import { TEXT as LIMIT_TEXT, isDerived, isLimited, refusalOf, refusedSources } from '../lib/restricted';
  import GridView from './GridView.svelte';
  import RateChips from './RateChips.svelte';
  import RestrictedNote from './RestrictedNote.svelte';
  import ShardMatrix from './ShardMatrix.svelte';

  /**
   * The Overview tab (route `grid`): two views of the same cluster. "Shards" is the Cerebro-style
   * paged matrix (nodes down the side, a page of indices across); "Density map" is the zoomable
   * heat map for thousands of indices. The choice is remembered in localStorage.
   */
  let { ctx }: { ctx: ClusterContext } = $props();

  let mode = $state<OverviewMode>(loadOverviewMode());

  function choose(next: OverviewMode) {
    mode = next;
    saveOverviewMode(next);
  }

  const TEXT = {
    capacity: 'Node names come from the shard list. Capacity details (heap, CPU, disk) are not available to your account.',
    onlyVisible: 'Only the indices your account can see are drawn.',
  } as const;
  const limits = $derived(ctx.summary?.limits);
  const refused = $derived(refusedSources(limits));
  /** The matrix needs the index list and the shard list. */
  const missing = $derived(refused.has('indices') ? 'indices' : refused.has('shards') ? 'shards' : null);

  const view = $derived(ctx.indexView);
  const affected = $derived(affectedOnly(view));
  const closed = $derived(closedSelected(view));

  const MODES: ReadonlyArray<{ id: OverviewMode; label: string; title: string }> = [
    {
      id: 'shards',
      label: 'Shards',
      title: 'Nodes down the side, a page of indices across, every shard drawn as a numbered square. Page with the arrows.',
    },
    {
      id: 'density',
      label: 'Density map',
      title:
        'A zoomable heat map of the whole cluster. Meant for thousands of indices: when zoomed out, each row stands for many indices and each tile shows how many shards are there.',
    },
  ];
</script>

<div class="overview" data-testid="overview" data-mode={mode}>
  <div class="modebar">
    <button
      type="button"
      class="affected"
      aria-pressed={affected}
      disabled={closed}
      title={closed
        ? 'Not available for closed indices: they have no shards.'
        : 'Show only the indices that have an unassigned, relocating, or initializing shard (with all their shards). Works in both views.'}
      data-testid="affected-only"
      onclick={() => toggleAffected(view)}>Show only affected indices</button
    >
    <RateChips {ctx} kind="cluster" />
    <div class="seg" role="group" aria-label="Overview view">
      {#each MODES as m (m.id)}
        <button
          type="button"
          class="segbtn"
          aria-pressed={mode === m.id}
          title={m.title}
          data-testid="view-{m.id}"
          onclick={() => choose(m.id)}>{m.label}</button
        >
      {/each}
    </div>
    <span class="note">
      {#if mode === 'shards'}
        One page of indices at a time, like Cerebro. For thousands of indices use the density map.
      {:else}
        Heat map of all indices at once, meant for thousands of indices. For single shards use the Shards view.
      {/if}
    </span>
  </div>
  {#if missing}
    <RestrictedNote
      panel
      testid="overview-unavailable"
      text={missing === 'indices' ? LIMIT_TEXT.indicesNone : LIMIT_TEXT.shardsNone}
      refusal={refusalOf(limits, missing)}
    />
  {:else}
    {#if isDerived(limits, 'nodes')}
      <RestrictedNote testid="overview-note" text={TEXT.capacity} />
    {:else if isLimited(limits) && limits?.scope}
      <RestrictedNote testid="overview-note" text={TEXT.onlyVisible} />
    {/if}
    {#if mode === 'shards'}
      <ShardMatrix {ctx} />
    {:else}
      <GridView {ctx} />
    {/if}
  {/if}
</div>

<style>
  .overview {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .modebar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 16px 0;
  }
  .affected {
    padding: 3px 12px;
  }
  .affected[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent);
    font-weight: 600;
  }
  .affected:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  .modebar {
    flex-wrap: wrap;
  }
  .seg {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
  }
  .segbtn {
    border: 0;
    border-radius: 0;
    padding: 3px 14px;
    background: var(--surface);
  }
  .segbtn + .segbtn {
    border-left: 1px solid var(--border);
  }
  .segbtn[aria-pressed='true'] {
    background: var(--accent-soft);
    color: var(--text);
    font-weight: 600;
    box-shadow: inset 0 -2px 0 var(--accent);
  }
  .note {
    font-size: 12px;
    color: var(--text-muted);
  }
</style>
