<script lang="ts">
  // The phases of a policy as chips in run order: `hot`, `warm 7d`, `delete 30d`. The actions of a phase
  // are in the tooltip of its chip.
  import type { IlmPhaseSummary } from '../api-types/IlmPhaseSummary';
  import { phaseChipLabel } from '../lib/ilm';

  const TEXT = {
    none: 'no phases',
    title: (p: IlmPhaseSummary) => `${p.name}: starts at ${p.min_age}${p.actions.length ? `; actions: ${p.actions.join(', ')}` : '; no actions'}`,
  };

  let { phases }: { phases: IlmPhaseSummary[] } = $props();
</script>

<span class="chips" data-testid="ilm-phase-chips">
  {#each phases as p (p.name)}
    <span class="chip {p.name}" title={TEXT.title(p)} data-testid="ilm-phase-chip">{phaseChipLabel(p)}</span>
  {:else}
    <span class="none">{TEXT.none}</span>
  {/each}
</span>

<style>
  .chips {
    display: inline-flex;
    gap: 4px;
    flex-wrap: nowrap;
    overflow: hidden;
  }
  .chip {
    padding: 0 7px;
    border: 1px solid var(--border);
    border-radius: 10px;
    font-size: 12px;
    line-height: 18px;
    white-space: nowrap;
    background: var(--surface);
  }
  .chip.hot {
    border-color: var(--g-vermillion, #c8400a);
  }
  .chip.warm {
    border-color: var(--g-amber, #f2b632);
  }
  .chip.cold {
    border-color: var(--g-started, #1f6fb5);
  }
  .chip.frozen {
    border-color: var(--g-initializing, #8e4f9a);
  }
  .chip.delete {
    border-style: dashed;
    border-color: var(--error);
  }
  .none {
    color: var(--text-muted);
  }
</style>
