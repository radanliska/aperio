<script lang="ts">
  import {
    hasIndexFilter,
    hasNodeFilter,
    resetIndexFilter,
    resetNodeFilter,
    type IndexQuery,
    type NodeQuery,
  } from '../lib/windows';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import Hint from './Hint.svelte';
  import IndexChips from './IndexChips.svelte';

  /**
   * The shared filter state of the index list and the grid (`ctx.indexView`). Edits apply to both
   * views. With `nodes` (`ctx.nodeView`, shared with the Nodes tab) a "Filter nodes by name" box is
   * shown, which narrows the node rows of the shard matrix only. With `flow` the controls join the
   * parent toolbar's flex row (and wrap there one by one) instead of forming a block of their own, so
   * "Order by" shares a row with the rest of the toolbar.
   */
  let { view, nodes, flow = false }: { view: IndexQuery; nodes?: NodeQuery; flow?: boolean } = $props();

  const SORTS: ReadonlyArray<[string, string]> = [
    ['name', 'Name'],
    ['health', 'Health'],
    ['status', 'Status'],
    ['pri', 'Primaries'],
    ['rep', 'Replicas'],
    ['docs', 'Docs'],
    ['store', 'Store size'],
    ['created', 'Created'],
  ];

  const hasFilter = $derived(hasIndexFilter(view) || (nodes !== undefined && hasNodeFilter(nodes)));
</script>

<div class="bar" class:flow>
  <label class="search">
    <span class="sr">Filter indices by name</span>
    <input
      type="search"
      placeholder={filterPlaceholder('grid')}
      bind:value={view.q}
      autocomplete="off"
      spellcheck="false"
      data-testid="grid-filter"
    />
  </label>
  <Hint text={filterHint('grid')} label={FILTER_HINT_LABEL} />
  <IndexChips {view} />
  {#if nodes}
    <label class="search nodes">
      <span class="sr">Filter nodes by name</span>
      <input
        type="search"
        placeholder="Filter nodes by name, or any column"
        title="Narrows the node rows only. Searches every node column (name, IP, zone, roles, master, heap, RAM, CPU, load, disk, shards, version, uptime). Text, or a pattern with *."
        bind:value={nodes.q}
        autocomplete="off"
        spellcheck="false"
        data-testid="node-filter"
      />
    </label>
  {/if}
  {#if hasFilter}
    <button
      type="button"
      class="link"
      data-testid="reset-filters"
      onclick={() => {
        resetIndexFilter(view);
        if (nodes) resetNodeFilter(nodes);
      }}>Reset filters</button
    >
  {/if}
  <label class="sort">
    <span class="muted">Order by</span>
    <select bind:value={view.sort} aria-label="Order rows by">
      {#each SORTS as [id, label] (id)}<option value={id}>{label}</option>{/each}
    </select>
  </label>
  <button
    type="button"
    class="dir"
    aria-label={view.dir === 'asc' ? 'Ascending, switch to descending' : 'Descending, switch to ascending'}
    onclick={() => (view.dir = view.dir === 'asc' ? 'desc' : 'asc')}
  >
    <span aria-hidden="true">{view.dir === 'asc' ? '↑' : '↓'}</span>
  </button>
</div>

<style>
  .bar {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .bar.flow {
    display: contents;
  }
  .search input {
    width: 280px;
    max-width: 100%;
  }
  .search.nodes input {
    width: 190px;
  }
  .sort {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12px;
  }
  .dir {
    padding: 2px 8px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
