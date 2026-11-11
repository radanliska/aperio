<script lang="ts">
  // The phase start ages (Warm, Cold, Frozen, Delete, each removable) and the force merge factor,
  // shared by the ILM what-if and the policy switch.
  import { ILM_EDIT_PHASES, tierLabel, type PhaseForm } from '../lib/capacity';
  import Hint from './Hint.svelte';

  const TEXT = {
    phasesTitle: 'Phase start (days from the age counted by the policy)',
    days: 'days',
    remove: 'Remove this phase',
    stored: (days: string | null) => (days === null ? 'not in the policy' : `stored: ${days} d`),
    forcemerge: 'Force merge factor',
    forcemergePlaceholder: '1 = none',
    forcemergeHint:
      'Size of an index after a force merge in the warm phase, as a fraction of today (0.1 to 1). 0.8 means 20 % smaller. It applies to the edited policy only.',
  };

  let {
    form,
    stored,
    prefix,
  }: {
    form: { warm: PhaseForm; cold: PhaseForm; frozen: PhaseForm; delete: PhaseForm; forcemerge: string };
    /** Stored ages (days text) of the loaded policy; null: nothing loaded. */
    stored: Record<string, string | null> | null;
    prefix: string;
  } = $props();
</script>

<fieldset class="phases">
  <legend>{TEXT.phasesTitle}</legend>
  {#each ILM_EDIT_PHASES as p (p)}
    <div class="phase">
      <label class="field">
        <span>{tierLabel(p)}</span>
        <span class="inline">
          <input
            type="text"
            inputmode="decimal"
            bind:value={form[p].days}
            disabled={form[p].remove}
            aria-label={`${tierLabel(p)} ${TEXT.days}`}
            placeholder={stored ? TEXT.stored(stored[p] ?? null) : TEXT.days}
            data-testid={`${prefix}-days-${p}`}
            autocomplete="off"
          />
          <span class="muted">{TEXT.days}</span>
        </span>
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={form[p].remove} data-testid={`${prefix}-remove-${p}`} />
        {TEXT.remove}
      </label>
    </div>
  {/each}
  <label class="field fm">
    <span>{TEXT.forcemerge} <Hint text={TEXT.forcemergeHint} label={TEXT.forcemerge} /></span>
    <input type="text" inputmode="decimal" bind:value={form.forcemerge} placeholder={TEXT.forcemergePlaceholder} data-testid={`${prefix}-forcemerge`} autocomplete="off" />
  </label>
</fieldset>

<style>
  .phases {
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 8px 12px 12px;
    display: flex;
    flex-wrap: wrap;
    gap: 10px 24px;
  }
  .phases legend {
    font-size: 13px;
    color: var(--text-muted);
    padding: 0 6px;
  }
  .phase {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 13px;
  }
  .field > span:first-child {
    color: var(--text-muted);
  }
  .field.fm {
    align-self: flex-end;
  }
  .inline {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .inline input {
    width: 130px;
  }
  .check {
    display: flex;
    gap: 6px;
    align-items: center;
    font-size: 12px;
    color: var(--text-muted);
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
</style>
