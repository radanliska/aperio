<script lang="ts">
  import Loading from './Loading.svelte';
  // The "ILM policy" field of the index settings editor: a picker over the policy list that stages
  // `index.lifecycle.name` (and a button that stages its removal), instead of typing the key. The
  // change goes through the same review and confirmation as every other staged setting.
  import { tick, untrack } from 'svelte';
  import type { IlmPolicyWindow } from '../api-types/IlmPolicyWindow';
  import { api } from '../lib/api';
  import { policyNameProblem } from '../lib/ilm';
  import type { SettingsEdits } from '../lib/settingsedit.svelte';
  import Hint from './Hint.svelte';
  import IndexCombobox from './IndexCombobox.svelte';

  const POLICY_KEY = 'index.lifecycle.name';

  const TEXT = {
    label: 'ILM policy',
    current: 'Current policy',
    none: 'none',
    pick: 'Policy',
    placeholder: 'Search the policies',
    stage: 'Stage policy',
    clear: 'Remove policy',
    assign: 'Assign policy…',
    undo: 'Undo',
    staged: 'staged',
    removeStaged: 'removal staged',
    hint: 'Writes index.lifecycle.name. Review and apply it below like any other setting. An index that already has a policy keeps its current phase and step, and the new policy takes over from there; to start it again from the beginning, use the ILM screen.',
    hintLabel: 'About the ILM policy field',
    unknown: 'This name is not in the policy list. Elasticsearch accepts it, and the index fails at its next step until the policy exists.',
    invalid: 'This is not a valid policy name.',
    loadFailed: 'The policy list could not be loaded; you can still type a name.',
    loading: 'Loading the policies…',
  };

  interface Props {
    apiBase: string;
    /** The settings set explicitly on the index. */
    explicit: Record<string, unknown>;
    edits: SettingsEdits;
    disabled?: boolean;
    reason?: string | undefined;
  }

  let { apiBase, explicit, edits, disabled = false, reason }: Props = $props();

  const current = $derived(typeof explicit[POLICY_KEY] === 'string' ? (explicit[POLICY_KEY] as string) : null);
  const edit = $derived(edits.edits[POLICY_KEY]);
  let typed = $state(untrack(() => (typeof explicit[POLICY_KEY] === 'string' ? (explicit[POLICY_KEY] as string) : '')));
  let names = $state.raw<string[] | null>(null);
  let failed = $state(false);
  let opened = $state(false);
  /** An index without a policy and without a staged change shows one line until a policy is assigned. */
  const collapsed = $derived(current === null && edit === undefined && !opened);

  async function open() {
    opened = true;
    await tick();
    document.querySelector<HTMLInputElement>('[data-testid="ilm-field-policy-input"]')?.focus();
  }

  $effect(() => {
    const controller = new AbortController();
    api
      .get<IlmPolicyWindow>(`${apiBase}/ilm/policies`, { limit: 500, sort: 'name' }, controller.signal)
      .then((w) => (names = w.rows.map((r) => r.name)))
      .catch(() => {
        if (!controller.signal.aborted) {
          failed = true;
          names = [];
        }
      });
    return () => controller.abort();
  });

  const name = $derived(typed.trim());
  const invalid = $derived(name !== '' && policyNameProblem(name) !== null);
  const unknown = $derived(names !== null && name !== '' && !invalid && !names.includes(name));
  const shown = $derived(edit?.kind === 'set' ? edit.text.trim() : edit?.kind === 'reset' ? null : current);

  function stage() {
    if (name === '' || invalid) return;
    // Choosing the policy the index already has is no change: drop a staged edit instead.
    if (name === current) edits.discard(POLICY_KEY);
    else edits.setText(POLICY_KEY, name);
  }
</script>

<div class="field" class:one-line={collapsed} data-testid="ilm-field">
  <div class="head">
    <strong>{TEXT.label}</strong>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if !collapsed}<span class="muted">{TEXT.current}:</span>{/if}
    <code class:del={edit !== undefined} data-testid="ilm-field-current">{current ?? TEXT.none}</code>
    {#if edit?.kind === 'set'}
      <span class="muted">&rarr;</span> <code class="ins" data-testid="ilm-field-staged">{shown}</code>
      <span class="tag">{TEXT.staged}</span>
    {:else if edit?.kind === 'reset'}
      <span class="tag" data-testid="ilm-field-staged">{TEXT.removeStaged}</span>
    {:else if collapsed}
      <button type="button" disabled={disabled} title={reason} onclick={open} data-testid="ilm-field-assign">{TEXT.assign}</button>
    {/if}
  </div>
  {#if !collapsed}
  <div class="row">
    {#if names === null}
      <div class="muted"><Loading text={TEXT.loading} /></div>
    {:else}
      <div class="picker">
        <IndexCombobox
          bind:value={typed}
          {apiBase}
          fixed={names}
          label={TEXT.pick}
          placeholder={TEXT.placeholder}
          testid="ilm-field-policy"
          {invalid}
        />
      </div>
      <button type="button" disabled={disabled || name === '' || invalid} title={reason} onclick={stage} data-testid="ilm-field-stage">{TEXT.stage}</button>
      {#if current !== null || edit !== undefined}
      <button
        type="button"
        disabled={disabled || edit?.kind === 'reset'}
        title={reason}
        onclick={() => (current === null ? edits.discard(POLICY_KEY) : edits.reset(POLICY_KEY))}
        data-testid="ilm-field-clear">{TEXT.clear}</button
      >
      {/if}
      {#if edit}<button type="button" onclick={() => ((typed = current ?? ''), edits.discard(POLICY_KEY))} data-testid="ilm-field-undo">{TEXT.undo}</button>{/if}
    {/if}
  </div>
  {/if}
  {#if failed}<p class="muted" role="status">{TEXT.loadFailed}</p>{/if}
  {#if invalid}<p class="problem" role="alert" data-testid="ilm-field-invalid">{TEXT.invalid}</p>{/if}
  {#if unknown}<p class="warn" data-testid="ilm-field-unknown">{TEXT.unknown}</p>{/if}
</div>

<style>
  .field {
    margin: 0 16px 8px;
    padding: 8px 12px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .field.one-line {
    padding-top: 4px;
    padding-bottom: 4px;
  }
  .head,
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .picker {
    width: min(360px, 100%);
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .del {
    text-decoration: line-through;
    opacity: 0.7;
  }
  .ins {
    color: var(--ok-text);
  }
  .tag {
    font-size: 11.5px;
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 0 6px;
    color: var(--text-muted);
  }
  p {
    margin: 0;
    font-size: 13px;
  }
  .problem {
    color: var(--error);
  }
  .warn {
    color: var(--warn-text);
  }
</style>
