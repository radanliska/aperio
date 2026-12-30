<script lang="ts">
  // One snapshot lifecycle policy: read-only (view), edited, or created (empty or a clone). Fields for the schedule
  // (with the cron read in words), the snapshot name pattern, the repository, what to snapshot, and the retention.
  // Saving goes to the review step, which shows the exact request.
  import { untrack } from 'svelte';
  import { access } from '../lib/access.svelte';
  import {
    SCHEDULE_PRESETS,
    buildBody,
    describeCron,
    formProblems,
    type Flag,
    type FormProblem,
    type SlmForm,
  } from '../lib/slm';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    titles: { view: (n: string) => `Policy ${n}`, edit: (n: string) => `Edit policy ${n}`, create: 'New snapshot policy' },
    review: 'Review changes',
    close: 'Close',
    name: 'Policy id',
    namePlaceholder: 'for example nightly-snapshots',
    exists: 'A policy with this id exists: saving replaces it.',
    schedule: 'Schedule (cron)',
    schedulePlaceholder: '0 30 1 * * ?',
    scheduleHint:
      'A cron expression with six fields: seconds, minutes, hours, day of month, month, day of week (and an optional year). Use ? for "any" in the day of month or the day of week. 0 30 1 * * ? means every day at 01:30. The times are UTC. Elasticsearch refuses a schedule that runs more often than its minimum interval.',
    scheduleHintLabel: 'About the schedule',
    presets: 'Start from',
    reading: (text: string) => `Reads as: ${text}.`,
    readingNone: 'Elasticsearch decides what this means; the expression is sent as it is.',
    snapshotName: 'Snapshot name pattern',
    snapshotNameHint:
      'The name of every snapshot the policy takes. Date math makes it unique: <nightly-{now/d}> gives nightly-2026.12.08, and Elasticsearch appends a random suffix. Without date math the name must be lowercase.',
    snapshotNameHintLabel: 'About the snapshot name',
    repository: 'Repository',
    repositoryHint: 'Where the snapshots are stored. The repository must exist when the policy runs.',
    repositoryHintLabel: 'About the repository',
    indices: 'Indices',
    indicesPlaceholder: 'all indices',
    indicesHint: 'Comma-separated names or patterns, for example logs-*, -logs-debug-*. Empty snapshots every index, data stream, and the cluster state as Elasticsearch decides.',
    indicesHintLabel: 'About the indices',
    includeGlobalState: 'Include the cluster state',
    partial: 'Allow partial snapshots',
    flagDefault: 'Elasticsearch default',
    flagYes: 'Yes',
    flagNo: 'No',
    retentionTitle: 'Retention',
    retentionHint:
      'The nightly retention run deletes the snapshots of this policy that are older than "Expire after", but keeps at least "Minimum count" and deletes the oldest beyond "Maximum count". Leave all three empty for a policy that never deletes its snapshots.',
    retentionHintLabel: 'About the retention',
    expireAfter: 'Expire after',
    expirePlaceholder: 'for example 30d',
    minCount: 'Minimum count',
    maxCount: 'Maximum count',
    edit: 'Edit',
    clone: 'Clone',
    version: (v: number | null) => (v === null ? '' : `Version ${v}.`),
    problems: {
      name_empty: 'Enter an id.',
      name_too_long: 'The id is longer than 255 bytes.',
      name_leading: 'The id must not start with _, - or +.',
      name_chars: 'The id must not contain spaces or any of * / \\ , ? " < > | # : %.',
      schedule_fields: 'A cron expression has 6 or 7 fields separated by spaces.',
      snapshot_name_empty: 'Enter a name pattern.',
      snapshot_name_chars: 'The name must not contain spaces or any of * / \\ , ? " < > | # : %, or start with _, - or +.',
      snapshot_name_case: 'A name without date math must be lowercase.',
      repository_empty: 'Choose or type a repository.',
      expire_after: 'Use a number and a unit: d, h, m, s (for example 30d).',
      min_count: 'Use a whole number of at least 1.',
      max_count: 'Use a whole number of at least 1.',
      count_order: 'The maximum count must not be below the minimum count.',
    } satisfies Record<FormProblem, string>,
  };

  interface Props {
    mode: 'view' | 'edit' | 'create';
    form: SlmForm;
    /** The stored policy, so that fields the form does not show survive an edit. */
    original?: Record<string, unknown> | undefined;
    version?: number | null;
    /** Names of the repositories of the cluster, offered while typing. */
    repositories?: readonly string[];
    /** The ids of the policies that exist (a new id that is taken replaces one). */
    existing?: ReadonlySet<string>;
    onreview?: (name: string, body: unknown) => void;
    onedit?: () => void;
    onclone?: () => void;
    oncancel: () => void;
  }

  let { mode, form, original, version = null, repositories = [], existing = new Set<string>(), onreview, onedit, onclone, oncancel }: Props = $props();

  let f = $state<SlmForm>(untrack(() => ({ ...form })));
  const readOnly = $derived(mode === 'view');
  const problems = $derived(formProblems(f, mode === 'create' ? 'create' : 'edit'));
  const blocked = $derived(Object.keys(problems).length > 0);
  const reading = $derived(describeCron(f.schedule));
  const replaces = $derived(mode === 'create' && f.name.trim() !== '' && existing.has(f.name.trim()));
  const title = $derived(mode === 'create' ? TEXT.titles.create : mode === 'edit' ? TEXT.titles.edit(f.name) : TEXT.titles.view(f.name));
  // Review leads to a write, and so do Edit and Clone in the read-only view: a known refusal turns them off.
  const gate = $derived(access.gate('slm.policy.write', undefined, 'dialog'));

  function review() {
    if (blocked || !onreview) return;
    onreview(f.name.trim(), buildBody(f, original));
  }

  const flags: { value: Flag; label: string }[] = [
    { value: '', label: TEXT.flagDefault },
    { value: 'true', label: TEXT.flagYes },
    { value: 'false', label: TEXT.flagNo },
  ];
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
  {#snippet reason()}<AccessReason action="slm.policy.write" suffix="dialog" align="end" />{/snippet}
  <div class="policy" data-testid="slm-policy-dialog" data-mode={mode}>
    {#if mode === 'create'}
      <label class="field">
        <span>{TEXT.name}</span>
        <input type="text" bind:value={f.name} placeholder={TEXT.namePlaceholder} autocomplete="off" spellcheck="false" aria-invalid={problems.name !== undefined && f.name !== ''} data-testid="slm-policy-name" />
      </label>
      {#if problems.name !== undefined && f.name !== ''}
        <p class="problem" role="alert" data-testid="slm-policy-name-problem">{TEXT.problems[problems.name]}</p>
      {:else if replaces}
        <p class="note" data-testid="slm-policy-exists">{TEXT.exists}</p>
      {/if}
    {:else if version !== null}
      <p class="meta">{TEXT.version(version)}</p>
    {/if}

    <div class="field">
      <label for="slm-schedule">{TEXT.schedule}<Hint text={TEXT.scheduleHint} label={TEXT.scheduleHintLabel} /></label>
      <input id="slm-schedule" class="mono" type="text" bind:value={f.schedule} placeholder={TEXT.schedulePlaceholder} readonly={readOnly} autocomplete="off" spellcheck="false" aria-invalid={problems.schedule !== undefined} data-testid="slm-policy-schedule" />
      {#if problems.schedule !== undefined}
        <p class="problem" role="alert" data-testid="slm-policy-schedule-problem">{TEXT.problems[problems.schedule]}</p>
      {:else}
        <p class="meta" data-testid="slm-policy-reading">{reading === null ? TEXT.readingNone : TEXT.reading(reading)}</p>
      {/if}
      {#if !readOnly}
        <div class="presets" role="group" aria-label={TEXT.presets}>
          <span class="lbl">{TEXT.presets}</span>
          {#each SCHEDULE_PRESETS as p (p.id)}
            <button type="button" class="mini" onclick={() => (f.schedule = p.cron)} data-testid="slm-preset-{p.id}">{p.label}</button>
          {/each}
        </div>
      {/if}
    </div>

    <div class="field">
      <label for="slm-snapshot-name">{TEXT.snapshotName}<Hint text={TEXT.snapshotNameHint} label={TEXT.snapshotNameHintLabel} /></label>
      <input id="slm-snapshot-name" class="mono" type="text" bind:value={f.snapshotName} readonly={readOnly} autocomplete="off" spellcheck="false" aria-invalid={problems.snapshotName !== undefined} data-testid="slm-policy-snapshot-name" />
      {#if problems.snapshotName !== undefined}<p class="problem" role="alert">{TEXT.problems[problems.snapshotName]}</p>{/if}
    </div>

    <div class="field">
      <label for="slm-repository">{TEXT.repository}<Hint text={TEXT.repositoryHint} label={TEXT.repositoryHintLabel} /></label>
      <input id="slm-repository" class="mono" type="text" list="slm-repositories" bind:value={f.repository} readonly={readOnly} autocomplete="off" spellcheck="false" aria-invalid={problems.repository !== undefined} data-testid="slm-policy-repository" />
      <datalist id="slm-repositories">
        {#each repositories as r (r)}<option value={r}></option>{/each}
      </datalist>
      {#if problems.repository !== undefined && f.repository !== ''}<p class="problem" role="alert">{TEXT.problems[problems.repository]}</p>{/if}
    </div>

    <div class="field">
      <label for="slm-indices">{TEXT.indices}<Hint text={TEXT.indicesHint} label={TEXT.indicesHintLabel} /></label>
      <input id="slm-indices" class="mono" type="text" bind:value={f.indices} placeholder={TEXT.indicesPlaceholder} readonly={readOnly} autocomplete="off" spellcheck="false" data-testid="slm-policy-indices" />
    </div>

    <div class="row">
      <label class="field small">
        <span>{TEXT.includeGlobalState}</span>
        <select bind:value={f.includeGlobalState} disabled={readOnly} data-testid="slm-policy-global-state">
          {#each flags as o (o.value)}<option value={o.value}>{o.label}</option>{/each}
        </select>
      </label>
      <label class="field small">
        <span>{TEXT.partial}</span>
        <select bind:value={f.partial} disabled={readOnly} data-testid="slm-policy-partial">
          {#each flags as o (o.value)}<option value={o.value}>{o.label}</option>{/each}
        </select>
      </label>
    </div>

    <fieldset class="retention">
      <legend>{TEXT.retentionTitle}<Hint text={TEXT.retentionHint} label={TEXT.retentionHintLabel} /></legend>
      <div class="row">
        <label class="field small">
          <span>{TEXT.expireAfter}</span>
          <input type="text" bind:value={f.expireAfter} placeholder={TEXT.expirePlaceholder} readonly={readOnly} autocomplete="off" spellcheck="false" aria-invalid={problems.expireAfter !== undefined} data-testid="slm-policy-expire-after" />
        </label>
        <label class="field small">
          <span>{TEXT.minCount}</span>
          <input type="text" inputmode="numeric" bind:value={f.minCount} readonly={readOnly} autocomplete="off" aria-invalid={problems.minCount !== undefined} data-testid="slm-policy-min-count" />
        </label>
        <label class="field small">
          <span>{TEXT.maxCount}</span>
          <input type="text" inputmode="numeric" bind:value={f.maxCount} readonly={readOnly} autocomplete="off" aria-invalid={problems.maxCount !== undefined} data-testid="slm-policy-max-count" />
        </label>
      </div>
      {#each [problems.expireAfter, problems.minCount, problems.maxCount] as p, i (i)}
        {#if p !== undefined}<p class="problem" role="alert" data-testid="slm-policy-retention-problem">{TEXT.problems[p]}</p>{/if}
      {/each}
    </fieldset>

    {#if mode === 'view'}
      <div class="row">
        <button type="button" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason} onclick={onedit} data-testid="slm-policy-edit">{TEXT.edit}</button>
        <button type="button" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason} onclick={onclone} data-testid="slm-policy-clone">{TEXT.clone}</button>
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
  .field.small {
    flex: 1 1 140px;
    min-width: 0;
  }
  .mono {
    font-family: var(--mono);
  }
  .row {
    display: flex;
    gap: 12px;
    flex-wrap: wrap;
  }
  .presets {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .lbl {
    color: var(--text-muted);
    font-size: 13px;
  }
  .mini {
    padding: 0 10px;
    line-height: 22px;
    font-size: 13px;
  }
  .retention {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 8px 12px 10px;
    margin: 0;
  }
  .retention legend {
    padding: 0 6px;
    font-weight: 600;
  }
  .meta {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .problem {
    margin: 0;
    color: var(--error);
    font-size: 13px;
  }
  .note {
    margin: 0;
    color: var(--warn-text);
    font-size: 13px;
  }
</style>
