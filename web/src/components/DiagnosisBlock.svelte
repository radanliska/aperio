<script lang="ts">
  // What the connection doctor made of a failure: the cause in plain words with how sure it is, the
  // most probable fix, and the other causes that fit. The raw message stays visible next to it (the
  // caller shows it); an unknown failure is labeled U5 "not in the catalog" and gets no advice.
  import type { Diagnosis } from '../api-types/Diagnosis';
  import { DIAGNOSIS_LEVEL_HELP, DIAGNOSIS_LEVEL_HINT, causeText, fixText, seenLiveNote } from '../lib/diagnosis';
  import Hint from './Hint.svelte';
  import UncertaintyBadge from './UncertaintyBadge.svelte';

  let { diagnosis }: { diagnosis: Diagnosis } = $props();

  const unknown = $derived(diagnosis.primary.code === 'unknown');
  const note = $derived(seenLiveNote(diagnosis.primary));
</script>

<div class="diagnosis" data-testid="diagnosis" data-code={diagnosis.primary.code}>
  <div class="head">
    <strong>{unknown ? 'Not in the catalog' : 'Probable cause'}</strong>
    <UncertaintyBadge level={diagnosis.primary.uncertainty} help={DIAGNOSIS_LEVEL_HELP} testid="diagnosis-certainty" />
    <Hint text={DIAGNOSIS_LEVEL_HINT} label="About the certainty levels" />
  </div>
  <p class="cause" data-testid="diagnosis-cause">{causeText(diagnosis.primary)}</p>
  {#if !unknown}
    <p class="fix" data-testid="diagnosis-fix"><span class="label">What to try:</span> {fixText(diagnosis.primary)}</p>
  {/if}
  {#if note}<p class="note">{note}</p>{/if}
  {#if diagnosis.also_possible.length > 0}
    <div class="also" data-testid="diagnosis-also">
      <span class="label">Also possible:</span>
      <ul>
        {#each diagnosis.also_possible as c (c.code)}
          <li>
            <UncertaintyBadge level={c.uncertainty} help={DIAGNOSIS_LEVEL_HELP} testid="diagnosis-also-certainty" />
            {causeText(c)}
            <span class="fix-inline">{fixText(c)}</span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
</div>

<style>
  .diagnosis {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-top: 6px;
    padding-top: 6px;
    border-top: 1px solid var(--border);
    text-align: left;
    color: var(--text);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .head strong {
    color: var(--text);
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .label {
    color: var(--text-muted);
    font-weight: 600;
  }
  .note {
    color: var(--text-muted);
    font-size: 12px;
  }
  .also ul {
    margin: 2px 0 0;
    padding-left: 18px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .fix-inline {
    color: var(--text-muted);
  }
</style>
