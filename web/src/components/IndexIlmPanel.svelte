<script lang="ts">
  // The lifecycle summary of one index on its detail screen: policy, phase, action, step, age, and a
  // failure with its reason, with a link to the ILM screen where it can be acted on.
  import type { IlmIndexDetail } from '../api-types/IlmIndexDetail';
  import { EM_DASH, formatDateTime } from '../lib/format';
  import { ilmHash } from '../lib/ilm';
  import Hint from './Hint.svelte';

  const TEXT = {
    unmanaged: 'This index has no lifecycle policy. Nothing moves it through phases or deletes it.',
    assign: 'Assign a policy on the ILM screen',
    manage: 'Open on the ILM screen',
    policies: 'All policies',
    facts: { policy: 'Policy', phase: 'Phase', action: 'Action', step: 'Step', age: 'Age', since: 'In this phase since' },
    stepHint: 'The step inside the action. ERROR means the step failed and ILM stopped on this index until it is fixed and retried (on the ILM screen).',
    stepHintLabel: 'About the step',
    phaseHint: 'The phase of the policy the index is in now: new (not started), hot, warm, cold, frozen, delete, or completed.',
    phaseHintLabel: 'About the phase',
    failed: 'The step failed',
    failedStep: 'Failed step',
    reason: 'Reason',
  };

  interface Props {
    clusterId: string;
    name: string;
    data: IlmIndexDetail;
  }

  let { clusterId, name, data }: Props = $props();
  const s = $derived(data.summary);
</script>

<div class="panel" data-testid="index-ilm">
  {#if !s.managed}
    <p class="muted" data-testid="index-ilm-unmanaged">{TEXT.unmanaged}</p>
    <p><a href={ilmHash(clusterId, 'indices', name)} data-testid="index-ilm-link">{TEXT.assign}</a></p>
  {:else}
    <dl class="facts" data-testid="index-ilm-facts">
      <div><dt>{TEXT.facts.policy}</dt><dd class="mono" data-testid="index-ilm-policy">{s.policy ?? EM_DASH}</dd></div>
      <div><dt>{TEXT.facts.phase}<Hint text={TEXT.phaseHint} label={TEXT.phaseHintLabel} /></dt><dd data-testid="index-ilm-phase">{s.phase ?? EM_DASH}</dd></div>
      <div><dt>{TEXT.facts.action}</dt><dd class="mono">{s.action ?? EM_DASH}</dd></div>
      <div><dt>{TEXT.facts.step}<Hint text={TEXT.stepHint} label={TEXT.stepHintLabel} /></dt><dd class="mono" class:bad={s.failed}>{s.step ?? EM_DASH}</dd></div>
      <div><dt>{TEXT.facts.age}</dt><dd>{s.age ?? EM_DASH}</dd></div>
      <div><dt>{TEXT.facts.since}</dt><dd>{s.phase_time_ms === null ? EM_DASH : formatDateTime(s.phase_time_ms)}</dd></div>
    </dl>
    {#if s.failed}
      <section class="fail" role="alert" data-testid="index-ilm-failed">
        <strong>{TEXT.failed}</strong>
        <p class="mono">{TEXT.failedStep}: {s.failed_step ?? EM_DASH}</p>
        <p>{TEXT.reason}: {s.reason ?? EM_DASH}</p>
      </section>
    {/if}
    <p>
      <a href={ilmHash(clusterId, 'indices', name)} data-testid="index-ilm-link">{TEXT.manage}</a>
    </p>
  {/if}
</div>

<style>
  .panel {
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-width: 760px;
  }
  .facts {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
    gap: 8px 16px;
    margin: 0;
  }
  dt {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  dd {
    margin: 0;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
  .bad {
    color: var(--error);
    font-weight: 700;
  }
  .muted {
    color: var(--text-muted);
    margin: 0;
  }
  p {
    margin: 0;
  }
  .fail {
    padding: 8px 10px;
    border: 1px solid var(--error);
    border-radius: 4px;
    background: color-mix(in srgb, var(--error) 10%, var(--surface));
  }
  .fail p {
    margin: 2px 0;
    overflow-wrap: anywhere;
  }
</style>
