<script lang="ts">
  // Move an index to a step. The current step comes from the explain and is read-only; the next step
  // is a phase (required) and, to be exact, an action and a step name. The request is checked here the
  // way the server checks it, then shown in the review step.
  import type { IlmStepKey } from '../api-types/IlmStepKey';
  import { INDEX_PHASES, moveBody, moveProblem, type MoveForm, type MoveProblem } from '../lib/ilm';
  import { access } from '../lib/access.svelte';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    title: (index: string) => `Move ${index} to a step`,
    review: 'Review move',
    current: 'Current step',
    currentHint: 'The index is on this step now. Elasticsearch refuses the move when the index has left it in the meantime.',
    currentHintLabel: 'About the current step',
    next: 'Next step',
    phase: 'Phase',
    phasePlaceholder: 'Choose a phase',
    action: 'Action',
    actionPlaceholder: 'optional, for example migrate',
    name: 'Step name',
    namePlaceholder: 'optional, for example check-migration',
    phaseLabel: 'Phase of the current step',
    actionLabel: 'Action of the current step',
    nameLabel: 'Step name of the current step',
    risk: 'A move skips everything between the current step and the next one, and the actions of the phase the index leaves are not finished: a rollover that did not run, a force merge that did not happen, a shrink that was skipped. Use it to get past a stuck or failed step, or to push an index to a later phase on purpose. Moving backwards runs actions again. Elasticsearch decides whether the step exists.',
    riskLabel: 'The risks of moving an index to a step',
    stepsHint: 'Give only a phase to move to the beginning of that phase. Add an action to start at that action, and a step name to land on exactly that step. A step name needs an action. The steps of an index are listed in its explain output.',
    stepsHintLabel: 'About the next step',
    problems: {
      phase: 'Choose the phase to move to.',
      name_needs_action: 'A step name needs an action.',
      chars: 'Actions and step names may only contain letters, digits, and the characters _ - .',
    } satisfies Record<MoveProblem, string>,
  };

  interface Props {
    index: string;
    current: IlmStepKey;
    onreview: (body: ReturnType<typeof moveBody>) => void;
    oncancel: () => void;
  }

  let { index, current, onreview, oncancel }: Props = $props();

  // Review leads to a write on this index: a known refusal turns it off.
  const gate = $derived(access.gate('ilm.index', index, 'dialog'));

  let form = $state<MoveForm>({ phase: '', action: '', name: '' });
  const problem = $derived(moveProblem(form));
  const shown = $derived(form.phase === '' ? null : problem);
</script>

<ConfirmDialog
  title={TEXT.title(index)}
  tone="warn"
  confirmLabel={TEXT.review}
  confirmDisabled={problem !== null || gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  focus="none"
  onconfirm={() => onreview(moveBody(current, form))}
  {oncancel}
>
  {#snippet reason()}<AccessReason action="ilm.index" scope={index} suffix="dialog" align="end" />{/snippet}
  <div class="form" data-testid="ilm-move-dialog">
    <p class="risk" data-testid="ilm-move-risk"><strong>Risks.</strong> {TEXT.risk}<Hint text={TEXT.risk} label={TEXT.riskLabel} /></p>
    <fieldset>
      <legend>{TEXT.current}<Hint text={TEXT.currentHint} label={TEXT.currentHintLabel} /></legend>
      <div class="three">
        <label><span>{TEXT.phase}</span><input value={current.phase} readonly aria-label={TEXT.phaseLabel} data-testid="ilm-move-current-phase" /></label>
        <label><span>{TEXT.action}</span><input value={current.action} readonly aria-label={TEXT.actionLabel} data-testid="ilm-move-current-action" /></label>
        <label><span>{TEXT.name}</span><input value={current.name} readonly aria-label={TEXT.nameLabel} data-testid="ilm-move-current-name" /></label>
      </div>
    </fieldset>
    <fieldset>
      <legend>{TEXT.next}<Hint text={TEXT.stepsHint} label={TEXT.stepsHintLabel} /></legend>
      <div class="three">
        <label>
          <span>{TEXT.phase}</span>
          <select bind:value={form.phase} data-testid="ilm-move-phase">
            <option value="">{TEXT.phasePlaceholder}</option>
            {#each INDEX_PHASES as p (p)}<option value={p}>{p}</option>{/each}
          </select>
        </label>
        <label>
          <span>{TEXT.action}</span>
          <input bind:value={form.action} placeholder={TEXT.actionPlaceholder} autocomplete="off" spellcheck="false" data-testid="ilm-move-action" />
        </label>
        <label>
          <span>{TEXT.name}</span>
          <input bind:value={form.name} placeholder={TEXT.namePlaceholder} autocomplete="off" spellcheck="false" data-testid="ilm-move-name" />
        </label>
      </div>
      {#if shown}<p class="problem" role="alert" data-testid="ilm-move-problem">{TEXT.problems[shown]}</p>{/if}
    </fieldset>
  </div>
</ConfirmDialog>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .risk {
    margin: 0;
    padding: 8px 10px;
    border: 1px solid var(--warn);
    border-radius: 4px;
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
    font-size: 13px;
  }
  fieldset {
    border: 1px solid var(--border);
    border-radius: 6px;
    margin: 0;
    padding: 8px 10px 10px;
  }
  legend {
    font-weight: 600;
    padding: 0 4px;
  }
  .three {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 8px;
  }
  @media (max-width: 560px) {
    .three {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 13px;
  }
  input,
  select {
    font-family: var(--mono);
    min-width: 0;
  }
  input[readonly] {
    background: var(--bg);
    color: var(--text-muted);
  }
  .problem {
    margin: 6px 0 0;
    color: var(--error);
    font-size: 13px;
  }
</style>
