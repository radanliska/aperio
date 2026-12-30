<script lang="ts">
  // One policy: read-only (view), edited, or created (empty, from a starter, or a clone). The body is a
  // JSON editor that validates while typing; next to it a structured, read-only view of the phases with
  // min_age and the actions as chips follows what is typed. Saving goes to the review step.
  import { untrack } from 'svelte';
  import {
    DEFAULT_DELETE_DAYS,
    STARTERS,
    checkPolicyText,
    phaseTimeline,
    policyNameProblem,
    starterText,
    type PolicyNameProblem,
    type PolicyProblem,
    type StarterId,
  } from '../lib/ilm';
  import { access } from '../lib/access.svelte';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';
  import { fixedBodyComplete } from '../lib/consolecomplete';

  // Body completion from the Elasticsearch specification (PUT _ilm/policy).
  const ilmComplete = fixedBodyComplete('PUT', '/_ilm/policy/policy');

  const TEXT = {
    titles: { view: (n: string) => `Policy ${n}`, edit: (n: string) => `Edit policy ${n}`, create: 'New policy' },
    review: 'Review changes',
    close: 'Close',
    name: 'Policy name',
    namePlaceholder: 'for example logs-30-days',
    nameProblems: {
      empty: 'Enter a name.',
      too_long: 'The name is longer than 255 bytes.',
      leading: 'The name must not start with _, - or +.',
      chars: 'The name must not contain spaces or any of * / \\ , ? " < > | # : %.',
    } satisfies Record<PolicyNameProblem, string>,
    exists: 'A policy with this name exists: saving replaces it.',
    editor: 'Policy body',
    problems: {
      syntax: '',
      not_object: 'The body must be a JSON object.',
      extra_field: 'Only a "policy" field is allowed at the top.',
      no_policy: 'The body needs a "policy" object.',
      no_phases: 'The policy needs a "phases" object.',
    } satisfies Record<PolicyProblem, string>,
    extraField: (f: string) => `The field "${f}" is not allowed at the top: the body is {"policy": {"phases": {...}}}.`,
    starters: 'Start from',
    starterLabels: {
      'hot-warm-delete': 'Hot, warm, delete',
      'rollover-only': 'Rollover only',
      'delete-after': 'Delete after',
    } satisfies Record<StarterId, string>,
    days: 'days',
    daysLabel: 'Days before the index is deleted',
    startersHint: 'A starter replaces the text of the editor. Hot, warm, delete rolls over weekly, then deletes after 30 days. Rollover only keeps the index writable and rolls it over. Delete after removes the index after the number of days you give.',
    startersHintLabel: 'About the starters',
    phases: 'Phases',
    phasesHint: 'The phases run in order as the index gets older: hot, warm, cold, frozen, delete. min_age is the age at which the phase starts, counted from the rollover (or the creation of the index when it never rolls over). The actions of a phase run in a fixed order.',
    phasesHintLabel: 'About phases',
    noPhases: 'There are no phases yet.',
    noActions: 'no actions',
    startsAt: (age: string) => `starts at ${age}`,
    inUse: (indices: number, streams: number, templates: number) =>
      `In use by ${indices} ${indices === 1 ? 'index' : 'indices'}, ${streams} ${streams === 1 ? 'data stream' : 'data streams'}, ${templates} ${templates === 1 ? 'template' : 'templates'}.`,
    edit: 'Edit',
    clone: 'Clone',
    version: (v: number | null) => (v === null ? '' : `Version ${v}.`),
  };

  interface Props {
    mode: 'view' | 'edit' | 'create';
    name?: string;
    text: string;
    version?: number | null;
    /** The names of the policies that exist (a new name that is taken replaces one). */
    existing?: ReadonlySet<string>;
    inUse?: { indices: number; dataStreams: number; templates: number };
    /** Called with the final name and the body object of the request. */
    onreview?: (name: string, body: unknown) => void;
    onedit?: () => void;
    onclone?: () => void;
    oncancel: () => void;
  }

  let { mode, name = '', text, version = null, existing = new Set<string>(), inUse, onreview, onedit, onclone, oncancel }: Props = $props();

  let value = $state(untrack(() => text));
  let typedName = $state(untrack(() => name));
  let valid = $state(true);
  let days = $state(DEFAULT_DELETE_DAYS);

  const check = $derived(checkPolicyText(value));
  const view = $derived(phaseTimeline(check.policy ? { phases: check.policy['phases'] } : null));
  const nameProblem = $derived(mode === 'create' ? policyNameProblem(typedName.trim()) : null);
  const shapeProblem = $derived(
    check.problem === null || check.problem === 'syntax'
      ? ''
      : check.problem === 'extra_field'
        ? TEXT.extraField(check.field ?? '')
        : TEXT.problems[check.problem],
  );
  const replaces = $derived(mode === 'create' && typedName.trim() !== '' && existing.has(typedName.trim()));
  const blocked = $derived(!valid || check.problem !== null || nameProblem !== null);
  const title = $derived(mode === 'create' ? TEXT.titles.create : mode === 'edit' ? TEXT.titles.edit(name) : TEXT.titles.view(name));

  // Review leads to a write, and so do Edit and Clone in the read-only view: a known refusal turns them off.
  const gate = $derived(access.gate('ilm.policy.write', undefined, 'dialog'));

  function starter(id: StarterId) {
    value = starterText(id, days);
  }

  function review() {
    if (blocked || !onreview) return;
    onreview(mode === 'create' ? typedName.trim() : name, JSON.parse(value));
  }
</script>

<ConfirmDialog
  {title}
  tone="warn"
  wide
  confirmLabel={TEXT.review}
  cancelLabel={mode === 'view' ? TEXT.close : 'Cancel'}
  hideConfirm={mode === 'view'}
  confirmDisabled={blocked || gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  focus="none"
  onconfirm={review}
  {oncancel}
>
  {#snippet reason()}<AccessReason action="ilm.policy.write" suffix="dialog" align="end" />{/snippet}
  <div class="policy" data-testid="ilm-policy-dialog" data-mode={mode}>
    {#if mode === 'create'}
      <label class="field">
        <span>{TEXT.name}</span>
        <input
          type="text"
          bind:value={typedName}
          placeholder={TEXT.namePlaceholder}
          autocomplete="off"
          spellcheck="false"
          aria-invalid={nameProblem !== null && typedName !== ''}
          data-testid="ilm-policy-name"
        />
      </label>
      {#if nameProblem !== null && typedName !== ''}
        <p class="problem" role="alert" data-testid="ilm-policy-name-problem">{TEXT.nameProblems[nameProblem]}</p>
      {:else if replaces}
        <p class="note" data-testid="ilm-policy-exists">{TEXT.exists}</p>
      {/if}
      <div class="starters" role="group" aria-label={TEXT.starters}>
        <span class="lbl">{TEXT.starters}</span>
        {#each STARTERS as s (s.id)}
          <button type="button" class="mini" onclick={() => starter(s.id)} data-testid="ilm-starter-{s.id}">{TEXT.starterLabels[s.id]}</button>
          {#if s.days}
            <input type="number" min="1" max="36500" bind:value={days} aria-label={TEXT.daysLabel} class="days" data-testid="ilm-starter-days" />
            <span class="lbl">{TEXT.days}</span>
          {/if}
        {/each}
        <Hint text={TEXT.startersHint} label={TEXT.startersHintLabel} />
      </div>
    {:else if version !== null || inUse}
      <p class="meta">
        {TEXT.version(version)}
        {#if inUse}{TEXT.inUse(inUse.indices, inUse.dataStreams, inUse.templates)}{/if}
      </p>
    {/if}

    <div class="split">
      <div class="editor">
        <JsonEditor
          bind:value
          bind:valid
          readOnly={mode === 'view'}
          required
          ariaLabel={TEXT.editor}
          height="18rem"
          testid="ilm-policy-json"
          complete={ilmComplete}
        />
        {#if shapeProblem}<p class="problem" role="alert" data-testid="ilm-policy-shape">{shapeProblem}</p>{/if}
      </div>
      <section class="timeline" aria-label={TEXT.phases} data-testid="ilm-phase-view">
        <h3>{TEXT.phases}<Hint text={TEXT.phasesHint} label={TEXT.phasesHintLabel} /></h3>
        {#each view as p (p.name)}
          <div class="phase {p.name}" data-testid="ilm-phase-{p.name}">
            <div class="head"><strong>{p.name}</strong><span class="age">{TEXT.startsAt(p.minAge)}</span></div>
            <div class="acts">
              {#each p.actions as a (a.name)}
                <span class="act" title={a.detail || a.name}>{a.name}{#if a.detail}<span class="det"> {a.detail}</span>{/if}</span>
              {:else}
                <span class="none">{TEXT.noActions}</span>
              {/each}
            </div>
          </div>
        {:else}
          <p class="none" data-testid="ilm-phase-empty">{TEXT.noPhases}</p>
        {/each}
      </section>
    </div>

    {#if mode === 'view'}
      <div class="row">
        <button type="button" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason} onclick={onedit} data-testid="ilm-policy-edit">{TEXT.edit}</button>
        <button type="button" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason} onclick={onclone} data-testid="ilm-policy-clone">{TEXT.clone}</button>
      </div>
    {/if}
  </div>
</ConfirmDialog>

<style>
  .policy {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field input {
    font-family: var(--mono);
  }
  .starters {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .lbl {
    color: var(--text-muted);
    font-size: 13px;
  }
  .days {
    width: 5em;
  }
  .mini {
    padding: 0 10px;
    line-height: 22px;
    font-size: 13px;
  }
  .split {
    display: grid;
    grid-template-columns: minmax(0, 3fr) minmax(0, 2fr);
    gap: 14px;
  }
  @media (max-width: 720px) {
    .split {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .timeline h3 {
    font-size: 14px;
    margin: 0 0 6px;
  }
  .phase {
    padding: 6px 8px;
    margin-bottom: 6px;
    border: 1px solid var(--border);
    border-left-width: 4px;
    border-radius: 4px;
    background: var(--surface);
  }
  .phase.hot {
    border-left-color: var(--g-vermillion, #c8400a);
  }
  .phase.warm {
    border-left-color: var(--g-amber, #f2b632);
  }
  .phase.cold {
    border-left-color: var(--g-started, #1f6fb5);
  }
  .phase.frozen {
    border-left-color: var(--g-initializing, #8e4f9a);
  }
  .phase.delete {
    border-left-color: var(--error);
  }
  .head {
    display: flex;
    gap: 10px;
    align-items: baseline;
  }
  .age {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .acts {
    display: flex;
    gap: 4px;
    flex-wrap: wrap;
    margin-top: 4px;
  }
  .act {
    padding: 0 7px;
    border: 1px solid var(--border);
    border-radius: 10px;
    font-size: 12px;
    line-height: 18px;
    background: var(--bg);
    font-family: var(--mono);
    overflow-wrap: anywhere;
  }
  .det {
    color: var(--text-muted);
  }
  .none,
  .meta {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .problem {
    margin: 4px 0 0;
    color: var(--error);
    font-size: 13px;
  }
  .note {
    margin: 0;
    color: var(--warn-text);
    font-size: 13px;
  }
  .row {
    display: flex;
    gap: 8px;
  }
</style>
