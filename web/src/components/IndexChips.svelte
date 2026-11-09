<script lang="ts">
  import {
    HEALTHS,
    SHARD_STATES,
    STATUSES,
    clickHealth,
    clickShardState,
    closedSelected,
    shardChipPressed,
    toggleStatus,
    type IndexQuery,
  } from '../lib/windows';
  import HealthDot from './HealthDot.svelte';
  import Hint from './Hint.svelte';

  /**
   * The three exclusive chip groups of the index filter (health, status, shard state), shared by the
   * filter bar of the Overview and the Indices tab. Each group is a single choice: a click selects
   * the chip, a click on the active chip clears it. Plain buttons with `aria-pressed` (not a
   * radiogroup) so that a chip can be cleared and Tab/Enter/Space work as everywhere else.
   * Status `close` disables the health and shard-state groups (closed indices have neither).
   */
  let { view }: { view: IndexQuery } = $props();

  const closed = $derived(closedSelected(view));

  const SHARD_TITLES: Record<string, string> = {
    unassigned: 'Indices with at least one unassigned shard (shown with all their shards)',
    relocating: 'Indices with at least one relocating shard (shown with all their shards)',
    initializing: 'Indices with at least one initializing shard (shown with all their shards)',
    started: 'Indices with at least one started shard (shown with all their shards)',
  };

  const LOCK = 'Not available for closed indices: they have no health and no shards.';
  const HEALTH_HINT =
    'Green: all shards assigned. Yellow: at least one replica shard is unassigned. Red: at least one primary shard is unassigned. ' +
    'A red index has an unassigned primary and often also unassigned replicas, so "yellow" and "unassigned" overlap by design. ' +
    'One value at a time; click the active one to clear it.';
  const STATUS_HINT =
    'Open indices serve reads and writes. Closed indices are blocked and have no shards allocated, so choosing "close" disables the health and shard-state groups. One value at a time.';
  const SHARD_HINT =
    'Shows indices that have at least one shard in the chosen state, with all their shards. ' +
    'Unassigned: not placed on any node. Relocating: moving between nodes. Initializing: being created or recovered. Started: active and serving. ' +
    'One value at a time; combines with the other groups (AND). "Affected only" (Overview) is the three problem states at once.';
</script>

<div class="chips" class:locked={closed} role="group" aria-label="Health filter" data-testid="chips-health" aria-disabled={closed}>
  {#each HEALTHS as h (h)}
    <button
      type="button"
      class="chip"
      aria-pressed={view.health.includes(h)}
      aria-label={h}
      disabled={closed}
      title={closed ? LOCK : h}
      data-testid="health-chip-{h}"
      onclick={() => clickHealth(view, h)}
    >
      <HealthDot status={h} />
    </button>
  {/each}
  <Hint text={closed ? `${LOCK} ${HEALTH_HINT}` : HEALTH_HINT} label="About the health filter" />
</div>
<div class="chips" role="group" aria-label="Status filter" data-testid="chips-status">
  {#each STATUSES as s (s)}
    <button
      type="button"
      class="chip"
      aria-pressed={view.status.includes(s)}
      data-testid="status-chip-{s}"
      onclick={() => toggleStatus(view, s)}
    >
      {s}
    </button>
  {/each}
  <Hint text={STATUS_HINT} label="About the status filter" />
</div>
<div class="chips" class:locked={closed} role="group" aria-label="Shard state filter" data-testid="chips-shard" aria-disabled={closed}>
  {#each SHARD_STATES as s (s)}
    <button
      type="button"
      class="chip"
      aria-pressed={shardChipPressed(view, s)}
      disabled={closed}
      title={closed ? LOCK : SHARD_TITLES[s]}
      data-testid="shard-chip-{s}"
      onclick={() => clickShardState(view, s)}
    >
      {s}
    </button>
  {/each}
  <Hint text={closed ? `${LOCK} ${SHARD_HINT}` : SHARD_HINT} label="About the shard state filter" />
</div>

<style>
  .chips {
    display: inline-flex;
    flex-wrap: wrap;
    max-width: 100%;
    align-items: center;
    gap: 4px;
  }
  .chip {
    padding: 2px 10px;
    border-radius: 12px;
  }
  .chip[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent);
  }
  .chip:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }
  .locked :global(.hint) {
    opacity: 1;
  }
</style>
