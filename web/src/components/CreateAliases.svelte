<script lang="ts">
  // The aliases a new index starts with: name, optional filter (a JSON editor with live validation),
  // routing, write index, and hidden. The name rules are the same as for the Aliases screen.
  import { tick } from 'svelte';
  import { newAlias, type AliasProblems, type CreateForm, type NameProblem } from '../lib/createindex';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    legend: 'Aliases (optional)',
    hint: 'An alias is another name for the index. Aliases given here exist as soon as the index does. The Aliases screen manages them later.',
    empty: 'No alias: the index is reachable by its own name only.',
    add: 'Add an alias',
    entry: (n: number) => `Alias ${n}`,
    remove: (name: string) => (name === '' ? 'Remove this alias' : `Remove the alias ${name}`),
    name: 'Alias name',
    namePlaceholder: 'for example logs-current',
    filter: 'Filter (optional)',
    filterHint: 'A query as JSON, for example {"term": {"tenant": "t1"}}. Searches through the alias only see documents that match it. It does not affect writes.',
    filterLabel: (n: number) => `Filter of alias ${n} as JSON`,
    indexRouting: 'Index routing',
    searchRouting: 'Search routing',
    routingHint: 'Routing sends documents (index routing) or searches (search routing) to particular shards. Leave both empty unless the index is built around routing.',
    write: 'Write index',
    writeHint: 'When an alias points to several indices, writes through it go to its write index only. With a single index the alias is writable without this flag.',
    hidden: 'Hidden alias',
    hiddenHint: 'A hidden alias is left out of wildcard expressions unless they ask for hidden indices.',
    nameProblems: {
      empty: 'A name is required',
      too_long: 'At most 255 bytes',
      dot: 'Must not be . or ..',
      leading: 'Must not start with _, - or +',
      uppercase: 'Must be lowercase',
      wildcard: 'A wildcard is not allowed',
      chars: 'Contains a character that is not allowed',
    } satisfies Record<NameProblem, string>,
    duplicate: 'This alias is listed twice',
    filterNotObject: 'The filter must be a JSON object',
  };

  let { form = $bindable(), problems }: { form: CreateForm; problems: Map<number, AliasProblems> } = $props();

  async function add() {
    const entry = newAlias();
    form.aliases.push(entry);
    await tick();
    document.getElementById(`ca-name-${entry.id}`)?.focus();
  }
</script>

<fieldset class="aliases" data-testid="create-aliases">
  <legend>{TEXT.legend}<Hint text={TEXT.hint} label="About aliases" /></legend>
  {#if form.aliases.length === 0}
    <p class="empty" data-testid="create-aliases-empty">{TEXT.empty}</p>
  {/if}
  {#each form.aliases as a, i (a.id)}
    {@const p = problems.get(a.id)}
    <div class="entry" role="group" aria-label={TEXT.entry(i + 1)} data-testid="create-alias-entry">
      <div class="top">
        <input
          id="ca-name-{a.id}"
          type="text"
          class="mono"
          bind:value={a.name}
          placeholder={TEXT.namePlaceholder}
          aria-label={TEXT.name}
          aria-invalid={(p?.name.length ?? 0) > 0 || p?.duplicate || undefined}
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          data-testid="create-alias-name"
        />
        <button type="button" class="x" aria-label={TEXT.remove(a.name.trim())} onclick={() => (form.aliases = form.aliases.filter((x) => x.id !== a.id))} data-testid="create-alias-remove">×</button>
      </div>
      {#if p && (p.name.length > 0 || p.duplicate)}
        <ul class="errs" role="alert" data-testid="create-alias-errors">
          {#each p.name as code (code)}<li>{TEXT.nameProblems[code]}</li>{/each}
          {#if p.duplicate}<li>{TEXT.duplicate}</li>{/if}
        </ul>
      {/if}
      <div class="field">
        <span class="lbl">{TEXT.filter}<Hint text={TEXT.filterHint} label="About alias filters" /></span>
        <JsonEditor bind:value={a.filter} ariaLabel={TEXT.filterLabel(i + 1)} height="6rem" testid="create-alias-filter-{i}" placeholder={'{"term": {"tenant": "t1"}}'} />
        {#if p?.filter === 'not_object'}<span class="err" role="alert">{TEXT.filterNotObject}</span>{/if}
      </div>
      <div class="two">
        <label class="field">
          <span class="lbl">{TEXT.indexRouting}<Hint text={TEXT.routingHint} label="About routing" /></span>
          <input type="text" class="mono" bind:value={a.indexRouting} autocomplete="off" spellcheck="false" data-testid="create-alias-index-routing" />
        </label>
        <label class="field">
          <span class="lbl">{TEXT.searchRouting}</span>
          <input type="text" class="mono" bind:value={a.searchRouting} autocomplete="off" spellcheck="false" data-testid="create-alias-search-routing" />
        </label>
      </div>
      <div class="checks">
        <label class="check"><input type="checkbox" bind:checked={a.writeIndex} data-testid="create-alias-write" />{TEXT.write}<Hint text={TEXT.writeHint} label="About the write index" /></label>
        <label class="check"><input type="checkbox" bind:checked={a.hidden} data-testid="create-alias-hidden" />{TEXT.hidden}<Hint text={TEXT.hiddenHint} label="About hidden aliases" /></label>
      </div>
    </div>
  {/each}
  <button type="button" onclick={add} data-testid="create-alias-add">{TEXT.add}</button>
</fieldset>

<style>
  fieldset {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 8px 12px 12px;
    margin: 0;
    min-width: 0;
  }
  legend {
    padding: 0 6px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .empty {
    margin: 0 0 6px;
    color: var(--text-muted);
    font-size: 13px;
  }
  .entry {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 8px 0 12px;
    border-bottom: 1px solid var(--row-border);
    margin-bottom: 8px;
  }
  .top {
    display: flex;
    gap: 6px;
  }
  .top input {
    flex: 1;
    min-width: 0;
  }
  .x {
    padding: 0 8px;
    font-size: 16px;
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
  .mono {
    font-family: var(--mono);
    font-size: 13px;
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
    flex-wrap: wrap;
    gap: 4px 16px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
  }
  .errs {
    margin: 0;
    padding-left: 18px;
    color: var(--error);
    font-size: 12.5px;
  }
  .err {
    color: var(--error);
    font-size: 12.5px;
  }
</style>
