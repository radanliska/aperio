<script lang="ts">
  // The aliases of one index, on its detail screen, with shortcuts to add one here and to edit,
  // move, or remove each. Every write goes through the same review step as the Aliases screen.
  import type { AliasInfo } from '../api-types/AliasInfo';
  import type { IndexAliases } from '../api-types/IndexAliases';
  import { emptyForm, formFromInfo, removeAction } from '../lib/aliases';
  import { access } from '../lib/access.svelte';
  import { clusterHash } from '../lib/route';
  import { TableSort } from '../lib/tablesort.svelte';
  import AccessReason from './AccessReason.svelte';
  import AliasDialogs, { type AliasDialog } from './AliasDialogs.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    intro: (index: string) => `Aliases that point to ${index}.`,
    add: 'Add alias',
    addTitle: (index: string) => `Add an alias to ${index}`,
    all: 'All aliases',
    empty: 'This index has no aliases.',
    table: 'Aliases of this index',
    columns: {
      alias: 'Alias',
      filter: 'Filter',
      index_routing: 'Index routing',
      search_routing: 'Search routing',
      write: 'Write index',
      hidden: 'Hidden',
      actions: 'Actions',
    },
    writeHint:
      'Writes through an alias that points to several indices go to its write index. "yes" is the write index, "no" is explicitly not, and a dash means unset.',
    yes: 'yes',
    no: 'no',
    none: '–',
    viewFilter: 'View',
    edit: 'Edit',
    move: 'Move',
    remove: 'Remove',
    editTitle: (alias: string) => `Edit ${alias}`,
    moveTitle: (alias: string) => `Move ${alias} to another index`,
    removeTitle: (alias: string, index: string) => `Remove ${alias} from ${index}`,
    viewTitle: (alias: string) => `View the filter of ${alias}`,
    sent: 'Elasticsearch acknowledged the request.',
  };

  interface Props {
    apiBase: string;
    clusterId: string;
    name: string;
    data: IndexAliases;
    /** Reload the section after a write. */
    onchanged: () => void;
  }

  let { apiBase, clusterId, name, data, onchanged }: Props = $props();

  // Every control here is about this one index: one sentence, pointed at by all of them.
  const gate = $derived(access.gate('aliases.write', name));
  $effect(() => {
    void access.checkIndices([name]);
  });

  let dialog = $state<AliasDialog | null>(null);
  let notice = $state('');

  function write(a: AliasInfo): string {
    return a.is_write_index === null ? TEXT.none : a.is_write_index ? TEXT.yes : TEXT.no;
  }
  const ts = new TableSort({ sort: 'alias', dir: 'asc' });
  const rowValue = (a: AliasInfo, k: string): string =>
    k === 'alias' ? a.alias : k === 'filter' ? (a.filter !== null ? '1' : '0') : k === 'index_routing' ? a.index_routing : k === 'search_routing' ? a.search_routing : k === 'write' ? write(a) : a.is_hidden ? '1' : '0';
</script>

<div class="panel" data-testid="index-aliases">
  <div class="bar">
    <span class="intro">{TEXT.intro(name)}</span>
    <button
      type="button"
      class="primary"
      disabled={gate.disabled}
      aria-describedby={gate.describedby}
      title={gate.reason ?? TEXT.addTitle(name)}
      onclick={() => (dialog = { kind: 'edit', mode: 'add', initial: { ...emptyForm(), index: name } })}
      data-testid="index-alias-add"
    >
      {TEXT.add}
    </button>
    <AccessReason action="aliases.write" scope={name} />
    <a href={clusterHash(clusterId, 'aliases')}>{TEXT.all}</a>
  </div>
  {#if notice}
    <p class="notice" role="status" data-testid="index-alias-notice">{notice}</p>
  {/if}

  {#if data.aliases.length === 0}
    <p class="empty" data-testid="index-alias-empty">{TEXT.empty}</p>
  {:else}
    <div class="scroll">
      <table data-resize-exempt="dialog, drawer, popup or nested table" aria-label={TEXT.table}>
        <thead>
          <tr>
            <SortTh label={TEXT.columns.alias} {...ts.col('alias')} />
            <SortTh label={TEXT.columns.filter} {...ts.col('filter')} />
            <SortTh label={TEXT.columns.index_routing} {...ts.col('index_routing')} />
            <SortTh label={TEXT.columns.search_routing} {...ts.col('search_routing')} />
            <SortTh label={TEXT.columns.write} {...ts.col('write')}><Hint text={TEXT.writeHint} label="About the write index" align="end" /></SortTh>
            <SortTh label={TEXT.columns.hidden} {...ts.col('hidden')} />
            <SortTh label={TEXT.columns.actions} exempt="Buttons that act on one alias, not data" />
          </tr>
        </thead>
        <tbody>
          {#each ts.apply(data.aliases, rowValue, (a) => a.alias) as a (a.alias)}
            <tr data-testid="index-alias-row">
              <td class="mono strong">{a.alias}</td>
              <td>
                {#if a.filter !== null}
                  <button type="button" class="mini" title={TEXT.viewTitle(a.alias)} onclick={() => (dialog = { kind: 'filter', alias: a.alias, index: name })} data-testid="index-alias-view-filter">{TEXT.viewFilter}</button>
                {:else}<span class="muted">{TEXT.none}</span>{/if}
              </td>
              <td class="mono">{a.index_routing || TEXT.none}</td>
              <td class="mono">{a.search_routing || TEXT.none}</td>
              <td>{write(a)}</td>
              <td>{a.is_hidden ? TEXT.yes : TEXT.none}</td>
              <td class="acts">
                <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.editTitle(a.alias)} onclick={() => (dialog = { kind: 'edit', mode: 'edit', initial: formFromInfo(name, a) })} data-testid="index-alias-edit">{TEXT.edit}</button>
                <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.moveTitle(a.alias)} onclick={() => (dialog = { kind: 'move', alias: a.alias, from: name })} data-testid="index-alias-move">{TEXT.move}</button>
                <button type="button" class="mini danger" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.removeTitle(a.alias, name)} onclick={() => (dialog = { kind: 'review', actions: [removeAction(name, a.alias)] })} data-testid="index-alias-remove">{TEXT.remove}</button>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<AliasDialogs
  {apiBase}
  bind:dialog
  onsent={() => {
    notice = TEXT.sent;
    onchanged();
  }}
/>

<style>
  .panel {
    padding: 12px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
    overflow: auto;
  }
  .bar {
    display: flex;
    gap: 12px;
    align-items: center;
    flex-wrap: wrap;
  }
  .intro {
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
  .notice {
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--ok, #2e7d32);
    border-radius: 4px;
    background: color-mix(in srgb, var(--ok, #2e7d32) 14%, var(--surface));
  }
  .empty {
    color: var(--text-muted);
    margin: 0;
  }
  .scroll {
    overflow-x: auto;
  }
  table {
    border-collapse: collapse;
    min-width: 640px;
    width: 100%;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 5px 10px;
    border-bottom: 1px solid var(--row-border);
    white-space: nowrap;
  }
  table :global(th) {
    font-size: 12px;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
    background: var(--surface-2);
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .strong {
    font-weight: 600;
  }
  .muted {
    color: var(--text-muted);
  }
  .acts {
    display: flex;
    gap: 6px;
  }
  .mini {
    padding: 0 8px;
    font-size: 12px;
    line-height: 20px;
  }
  .mini.danger {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
</style>
