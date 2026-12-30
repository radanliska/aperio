<script lang="ts">
  import Loading from './Loading.svelte';
  // The guided "move an alias" flow: pick the alias, the index it leaves, and the index it goes to.
  // It builds the atomic remove-then-add pair and hands it to the review step; nothing is sent here.
  import { untrack } from 'svelte';
  import type { AliasAction } from '../api-types/AliasAction';
  import type { AliasInfo } from '../api-types/AliasInfo';
  import type { AliasRow } from '../api-types/AliasRow';
  import type { AliasWindow } from '../api-types/AliasWindow';
  import type { IndexAliases } from '../api-types/IndexAliases';
  import { api } from '../lib/api';
  import { aliasErrorText, moveActions, moveProblem, type MoveProblem } from '../lib/aliases';
  import { checkIndicesSoon, gateAny } from '../lib/indexCheck';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import Hint from './Hint.svelte';
  import IndexCombobox from './IndexCombobox.svelte';

  const TEXT = {
    title: 'Move an alias',
    review: 'Review…',
    intro:
      'Takes an alias off one index and puts it on another in a single request, so the alias never points to nothing and never to both by accident. Nothing is sent until you have reviewed the request.',
    alias: 'Alias',
    aliasPlaceholder: 'Type to search the aliases',
    from: 'Move it away from',
    fromNone: 'Choose an alias first',
    fromEmpty: 'No index has an alias with exactly this name',
    fromLoading: 'Looking up the alias…',
    to: 'Move it to',
    toPlaceholder: 'Type to search the indices',
    makeWrite: 'Make the new index the write index',
    makeWriteHint:
      'When the alias points to several indices, writes through it go to its write index only. Tick this when the new index should take over the writes. The flag of the old index goes away with it.',
    copy: 'Carry over the filter and routing',
    copyHint:
      'Adds the alias to the new index with the same filter, routing, and hidden flag it has on the old one. Untick to add it plain.',
    copyLoading: 'Reading the alias definition…',
    lookupFailed: (message: string) => `Could not read the alias: ${message}`,
    problems: {
      no_alias: 'Choose the alias to move',
      no_from: 'Choose the index it moves away from',
      to_index: 'Give the index it moves to (a concrete index name)',
      same: 'The new index is the one it is on already',
    } satisfies Record<MoveProblem, string>,
  };

  interface Props {
    apiBase: string;
    /** Prefilled from a row of the list. */
    alias?: string;
    from?: string;
    onreview: (actions: AliasAction[]) => void;
    oncancel: () => void;
  }

  let { apiBase, alias: initialAlias = '', from: initialFrom = '', onreview, oncancel }: Props = $props();

  let alias = $state(untrack(() => initialAlias));
  let from = $state(untrack(() => initialFrom));
  let to = $state('');
  let makeWrite = $state(false);
  let copy = $state(true);

  let holders = $state.raw<AliasRow[]>([]);
  let holdersFor = $state('');
  let holdersLoading = $state(false);
  let detail = $state.raw<AliasInfo | null>(null);
  let detailLoading = $state(false);
  let lookupError = $state('');

  // The indices the alias is on, once its name is complete (exact match among the search hits).
  $effect(() => {
    const name = alias.trim();
    if (name === '') {
      holders = [];
      holdersFor = '';
      holdersLoading = false;
      return;
    }
    const c = new AbortController();
    holdersLoading = true;
    const timer = setTimeout(async () => {
      try {
        const w = await api.get<AliasWindow>(`${apiBase}/aliases`, { q: name, limit: 500, sort: 'index' }, c.signal);
        if (c.signal.aborted) return;
        holders = w.rows.filter((r) => r.alias === name);
        holdersFor = name;
        lookupError = '';
        untrack(() => {
          if (!holders.some((r) => r.index === from)) from = holders.length === 1 ? holders[0]!.index : '';
        });
      } catch (e) {
        if (!c.signal.aborted) lookupError = TEXT.lookupFailed(aliasErrorText(e));
      } finally {
        if (!c.signal.aborted) holdersLoading = false;
      }
    }, 250);
    return () => {
      clearTimeout(timer);
      c.abort();
    };
  });

  // The definition of the alias on the old index, for "carry over" and the write flag default.
  $effect(() => {
    const index = from;
    const name = holdersFor;
    detail = null;
    detailLoading = false;
    if (index === '' || name === '') return;
    const c = new AbortController();
    detailLoading = true;
    void api
      .get<IndexAliases>(`${apiBase}/indices/${encodeURIComponent(index)}/aliases`, { alias: name }, c.signal)
      .then((r) => {
        if (c.signal.aborted) return;
        detail = r.aliases.find((a) => a.alias === name) ?? null;
        makeWrite = detail?.is_write_index === true;
        lookupError = '';
      })
      .catch((e: unknown) => {
        if (!c.signal.aborted) lookupError = TEXT.lookupFailed(aliasErrorText(e));
      })
      .finally(() => {
        if (!c.signal.aborted) detailLoading = false;
      });
    return () => c.abort();
  });

  const problem = $derived(moveProblem({ alias: alias.trim(), from, to }));
  const ready = $derived(problem === null && !detailLoading && (!copy || detail !== null));
  const shownProblem = $derived(problem !== null && (to !== '' || problem !== 'to_index') ? TEXT.problems[problem] : '');
  // Both indices are touched by the one request: a known refusal for either stops it before the review.
  const touched = $derived([from, to.trim()].filter((n) => n !== ''));
  const gate = $derived(gateAny('aliases.write', touched, 'dialog'));
  $effect(() => checkIndicesSoon(touched));
  const uid = `am-${Math.random().toString(36).slice(2, 8)}`;

  function review() {
    onreview(moveActions({ alias: alias.trim(), from, to: to.trim(), makeWrite, copy: copy ? detail : null }));
  }
</script>

<ConfirmDialog
  title={TEXT.title}
  confirmLabel={TEXT.review}
  confirmDisabled={!ready || gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  focus="none"
  onconfirm={review}
  {oncancel}
>
  {#snippet reason()}{#if gate.disabled}<AccessReason action="aliases.write" scope={gate.scope} suffix="dialog" align="end" />{/if}{/snippet}
  <p class="intro">{TEXT.intro}</p>
  <div class="form" data-testid="alias-move-form">
    <div class="field">
      <span class="lbl">{TEXT.alias}</span>
      <IndexCombobox bind:value={alias} {apiBase} kind="alias" label={TEXT.alias} placeholder={TEXT.aliasPlaceholder} testid="alias-move-alias" />
    </div>

    <label class="field">
      <span class="lbl">{TEXT.from}</span>
      <select bind:value={from} disabled={holders.length === 0} data-testid="alias-move-from" aria-describedby="{uid}-note">
        {#if holders.length !== 1}<option value="" disabled>{TEXT.from}</option>{/if}
        {#each holders as r (r.index)}
          <option value={r.index}>{r.index}{r.is_write_index ? ' (write index)' : ''}</option>
        {/each}
      </select>
      <span class="note" id="{uid}-note">
        {#if alias.trim() === ''}{TEXT.fromNone}{:else if holdersLoading}<Loading text={TEXT.fromLoading} />{:else if holders.length === 0 && holdersFor === alias.trim()}{TEXT.fromEmpty}{/if}
      </span>
    </label>

    <div class="field">
      <span class="lbl">{TEXT.to}</span>
      <IndexCombobox bind:value={to} {apiBase} label={TEXT.to} placeholder={TEXT.toPlaceholder} testid="alias-move-to" />
    </div>

    <div class="checks">
      <label class="check">
        <input type="checkbox" bind:checked={makeWrite} data-testid="alias-move-write" />
        {TEXT.makeWrite}<Hint text={TEXT.makeWriteHint} label="About the write index" />
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={copy} data-testid="alias-move-copy" />
        {TEXT.copy}<Hint text={TEXT.copyHint} label="About carrying settings over" />
      </label>
    </div>
    <p class="err" role="alert" data-testid="alias-move-problem">{lookupError || shownProblem}</p>
    {#if detailLoading}<p class="note"><Loading text={TEXT.copyLoading} /></p>{/if}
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
  select {
    width: 100%;
    padding: 3px 6px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 4px;
    font-family: var(--mono);
    font-size: 13px;
  }
  .note {
    color: var(--text-muted);
    font-size: 12.5px;
    margin: 0;
    min-height: 1.1em;
  }
  .note:empty {
    min-height: 0;
  }
  .err {
    margin: 0;
    color: var(--error);
    font-size: 12.5px;
  }
  .err:empty {
    display: none;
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
