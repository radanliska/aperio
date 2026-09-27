<script lang="ts">
  import { onDestroy } from 'svelte';
  import { resetZoneSelection, toggleZone, type ZoneSelection } from '../lib/nodeZones';
  import Hint from './Hint.svelte';

  /**
   * Toggle buttons for the zone values present in the cluster (the `zone` node attribute). More
   * than one selected zone keeps the nodes in any of them (OR). `selection` is the view's own
   * state, edited in place; like the role buttons it is cleared when this component goes away,
   * so the Nodes tab starts without a zone filter whenever it is entered.
   */
  let {
    selection,
    zones,
    hint,
  }: {
    selection: ZoneSelection;
    /** The values to offer, sorted. */
    zones: readonly string[];
    hint: string;
  } = $props();

  onDestroy(() => resetZoneSelection(selection));
</script>

<div class="zones" data-testid="zone-filter">
  <span class="muted">Zone</span>
  <div class="chips" role="group" aria-label="Zone filter">
    {#each zones as z (z)}
      <button
        type="button"
        class="chip"
        aria-pressed={(selection.zone ?? []).includes(z)}
        data-zone={z}
        onclick={() => (selection.zone = toggleZone(selection.zone ?? [], z, zones))}>{z}</button
      >
    {/each}
  </div>
  <Hint text={hint} label="About the zone filter" />
</div>

<style>
  .zones {
    display: inline-flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12px;
  }
  .chips {
    display: inline-flex;
    gap: 4px;
    flex-wrap: wrap;
  }
  .chip {
    padding: 2px 10px;
    border-radius: 12px;
  }
  .chip[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent);
  }
</style>
