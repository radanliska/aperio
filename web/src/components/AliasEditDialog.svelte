<script lang="ts">
  // Add an alias to an index, or edit one that exists (its index and name stay fixed). Confirming
  // does not send anything: it hands the `add` action to the review step.
  import { untrack } from 'svelte';
  import type { AliasAction } from '../api-types/AliasAction';
  import {
    addAction,
    formIsValid,
    formProblems,
    type AliasForm,
    type NameProblem,
  } from '../lib/aliases';
  import { checkIndicesSoon, gateAny } from '../lib/indexCheck';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Hint from './Hint.svelte';
  import IndexCombobox from './IndexCombobox.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    titleAdd: 'Add an alias',
    titleEdit: 'Edit an alias',
    review: 'Review…',
    introAdd: 'An alias is another name for an index. Nothing is sent until you have reviewed the request.',
    introEdit:
      'Saving replaces the whole definition of this alias on this index (filter, routing, and flags), so what you leave empty is removed. Nothing is sent until you have reviewed the request.',
    index: 'Index',
    indexPlaceholder: 'Type to search the indices',
    alias: 'Alias name',
    aliasPlaceholder: 'for example logs-current',
    aliasHint:
      'Lowercase, up to 255 bytes, no spaces, commas, wildcards or any of \\ / ? " < > | # :, and it must not start with _, - or +.',
    filter: 'Filter (optional)',
    filterHint:
      'A query as JSON, for example {"term": {"tenant": "t1"}}. Searches through the alias only see documents that match it. It does not affect writes.',
    filterLabel: 'Alias filter as JSON',
    indexRouting: 'Index routing (optional)',
    searchRouting: 'Search routing (optional)',
    routingHint:
      'Routing sends documents (index routing) or searches (search routing) to particular shards. Search routing may be several values separated by commas. Leave both empty unless the index is built around routing.',
    write: 'Make this the write index of the alias',
    writeHint:
      'When an alias points to several indices, writes through it go to the write index only (at most one per alias). With a single index, the alias is writable without this flag.',
    hidden: 'Hidden alias',
    hiddenHint: 'A hidden alias is left out of wildcard expressions unless they ask for hidden indices (expand_wildcards=hidden).',
    problems: {
      empty: 'A name is required',
      too_long: 'At most 255 bytes',
      dot: 'Must not be . or ..',
      leading: 'Must not start with _, - or +',
      uppercase: 'Must be lowercase',
      chars: 'Contains a character that is not allowed',
      wildcard: 'A wildcard is not allowed here',
    } satisfies Record<NameProblem, string>,
    filterProblems: {
      invalid: 'The filter is not valid JSON (see the editor)',
      not_object: 'The filter must be a JSON object',
    },
  };

  interface Props {
    apiBase: string;
    mode: 'add' | 'edit';
    initial: AliasForm;
    onreview: (actions: AliasAction[]) => void;
    oncancel: () => void;
  }

  let { apiBase, mode, initial, onreview, oncancel }: Props = $props();

  let form = $state<AliasForm>(untrack(() => ({ ...initial })));
  let jsonValid = $state(true);
  const editing = $derived(mode === 'edit');
  const problems = $derived(formProblems(form, editing));
  const valid = $derived(formIsValid(problems) && jsonValid);
  // Confirming leads to the review that sends the change: a known refusal for the typed index stops it here.
  const gate = $derived(gateAny('aliases.write', form.index.trim() === '' ? [] : [form.index.trim()], 'dialog'));
  $effect(() => checkIndicesSoon(form.index.trim() === '' || problems.index ? [] : [form.index.trim()]));
  const uid = `ad-${Math.random().toString(36).slice(2, 8)}`;

  /** A problem is shown once the field has something in it (an empty form is not shouted at). */
  const indexMsg = $derived(form.index !== '' && problems.index ? TEXT.problems[problems.index] : '');
  const aliasMsg = $derived(!editing && form.alias !== '' && problems.alias ? TEXT.problems[problems.alias] : '');
</script>

<ConfirmDialog
  title={editing ? TEXT.titleEdit : TEXT.titleAdd}
  confirmLabel={TEXT.review}
  confirmDisabled={!valid || gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  focus="none"
  onconfirm={() => onreview([addAction(form)])}
  {oncancel}
>
  {#snippet reason()}{#if gate.disabled}<AccessReason action="aliases.write" scope={gate.scope} suffix="dialog" align="end" />{/if}{/snippet}
  <p class="intro">{editing ? TEXT.introEdit : TEXT.introAdd}</p>
  <div class="form" data-testid="alias-form">
    <div class="field">
      <span class="lbl" id="{uid}-index-l">{TEXT.index}</span>
      {#if editing}
        <input type="text" value={form.index} readonly aria-labelledby="{uid}-index-l" class="mono" data-testid="alias-form-index" />
      {:else}
        <IndexCombobox
          bind:value={form.index}
          {apiBase}
          label={TEXT.index}
          placeholder={TEXT.indexPlaceholder}
          testid="alias-form-index"
          invalid={indexMsg !== ''}
          describedby="{uid}-index-e"
        />
      {/if}
      <span class="err" id="{uid}-index-e" role="alert">{indexMsg}</span>
    </div>

    <label class="field">
      <span class="lbl">{TEXT.alias}<Hint text={TEXT.aliasHint} label="About alias names" /></span>
      <input
        type="text"
        bind:value={form.alias}
        readonly={editing}
        placeholder={TEXT.aliasPlaceholder}
        autocomplete="off"
        spellcheck="false"
        class="mono"
        aria-invalid={aliasMsg !== '' || undefined}
        aria-describedby="{uid}-alias-e"
        data-testid="alias-form-alias"
      />
      <span class="err" id="{uid}-alias-e" role="alert">{aliasMsg}</span>
    </label>

    <div class="field">
      <span class="lbl">{TEXT.filter}<Hint text={TEXT.filterHint} label="About alias filters" /></span>
      <JsonEditor
        bind:value={form.filter}
        bind:valid={jsonValid}
        ariaLabel={TEXT.filterLabel}
        height="8rem"
        testid="alias-filter"
        placeholder={'{"term": {"tenant": "t1"}}'}
      />
      {#if problems.filter === 'not_object'}
        <span class="err" role="alert">{TEXT.filterProblems.not_object}</span>
      {/if}
    </div>

    <div class="two">
      <label class="field">
        <span class="lbl">{TEXT.indexRouting}<Hint text={TEXT.routingHint} label="About routing" /></span>
        <input type="text" bind:value={form.indexRouting} autocomplete="off" spellcheck="false" class="mono" data-testid="alias-form-index-routing" />
      </label>
      <label class="field">
        <span class="lbl">{TEXT.searchRouting}</span>
        <input type="text" bind:value={form.searchRouting} autocomplete="off" spellcheck="false" class="mono" data-testid="alias-form-search-routing" />
      </label>
    </div>

    <div class="checks">
      <label class="check">
        <input type="checkbox" bind:checked={form.writeIndex} data-testid="alias-form-write" />
        {TEXT.write}<Hint text={TEXT.writeHint} label="About the write index" />
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={form.hidden} data-testid="alias-form-hidden" />
        {TEXT.hidden}<Hint text={TEXT.hiddenHint} label="About hidden aliases" />
      </label>
    </div>
  </div>
</ConfirmDialog>

<style>
  .intro {
    margin: 0;
    color: var(--text-muted);
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }
  .lbl {
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .field > input[type='text'] {
    width: 100%;
  }
  .mono {
    font-family: var(--mono);
    font-size: 13px;
  }
  .err {
    min-height: 1.1em;
    color: var(--error);
    font-size: 12.5px;
  }
  .err:empty {
    min-height: 0;
  }
  .two {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
  }
  @media (max-width: 520px) {
    .two {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .checks {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
  }
</style>
