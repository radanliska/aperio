<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import { untrack } from 'svelte';
  import type { AliasRow } from '../api-types/AliasRow';
  import type { AliasWindow } from '../api-types/AliasWindow';
  import type { IndexAliases } from '../api-types/IndexAliases';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import {
    aliasErrorText,
    aliasParams,
    emptyForm,
    formFromInfo,
    removeAction,
    type AliasListQuery,
  } from '../lib/aliases';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { formatInt } from '../lib/format';
  import { checkIndexRow } from '../lib/indexCheck';
  import { clusterHash } from '../lib/route';
  import { WindowedList } from '../lib/windowed.svelte';
  import AliasDialogs, { type AliasDialog } from './AliasDialogs.svelte';
  import AccessReason from './AccessReason.svelte';
  import Hint from './Hint.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  const TEXT = {
    intro:
      'Aliases are other names for indices: an application searches or writes through an alias and you decide which indices stand behind it. Every change opens a review of the exact request first.',
    introLabel: 'About aliases',
    search: 'Filter aliases',
    add: 'Add alias',
    move: 'Move alias',
    actions: 'Edit actions',
    actionsTitle: 'Write a list of alias actions as JSON',
    refresh: 'Refresh',
    count: (matched: number, total: number) =>
      `${formatInt(matched)}${matched !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'alias' : 'aliases'}`,
    asOf: (time: string) => `as of ${time}`,
    asOfTitle: 'Elasticsearch is asked at most every 5 seconds',
    truncated:
      'Elasticsearch returned more aliases than the 200,000 the server keeps. Only the first 200,000 are shown; filtering and sorting apply to these.',
    empty: 'This cluster has no aliases yet.',
    emptySearch: 'No alias matches the filter.',
    table: 'Aliases',
    columns: {
      alias: 'Alias',
      index: 'Index',
      filter: 'Filter',
      index_routing: 'Index routing',
      search_routing: 'Search routing',
      is_write_index: 'Write index',
      is_hidden: 'Hidden',
      actions: 'Actions',
    },
    writeHint:
      'Writes through an alias that points to several indices go to its write index. "yes" is the write index, "no" is explicitly not, and a dash means unset (the alias is writable only when it has a single index).',
    filterHint: 'An alias filter limits what searches through the alias can see. View shows it.',
    routingHint: 'Routing values send documents (index) or searches (search) to particular shards.',
    yes: 'yes',
    no: 'no',
    none: '–',
    view: 'View',
    viewTitle: (alias: string, index: string) => `View the filter of ${alias} on ${index}`,
    edit: 'Edit',
    editTitle: (alias: string, index: string) => `Edit ${alias} on ${index}`,
    remove: 'Remove',
    removeTitle: (alias: string, index: string) => `Remove ${alias} from ${index}`,
    moveTitle: (alias: string, index: string) => `Move ${alias} away from ${index}`,
    moveShort: 'Move',
    editLoading: 'Reading the alias definition…',
    sent: 'Elasticsearch acknowledged the request.',
    dismiss: 'Dismiss',
    problem: (message: string) => `Could not read the alias: ${message}`,
  };

  let { ctx }: { ctx: ClusterContext } = $props();

  // The buttons that are not about one index only know a refusal learned without an index.
  const globalGate = $derived(access.gate('aliases.write'));

  const apiBase = untrack(() => ctx.apiBase);
  let query = $state<AliasListQuery>({ sort: '', dir: 'asc', q: '' });
  let takenAt = $state<number | null>(null);
  let truncated = $state(false);
  let dialog = $state<AliasDialog | null>(null);
  let notice = $state('');
  let problem = $state('');

  const list = new WindowedList<AliasRow, AliasListQuery>({
    query: untrack(() => ({ ...query })),
    fetchPage: async (q, offset, limit, signal) => {
      const w = await api.get<AliasWindow>(`${apiBase}/aliases`, aliasParams(q, offset, limit), signal);
      if (!signal.aborted) {
        takenAt = w.taken_at;
        truncated = w.truncated;
      }
      return w;
    },
  });

  let unregister: (() => void) | undefined;

  $effect(() => {
    // Mount and unmount only.
    untrack(() => {
      unregister = ctx.register(list, []);
      list.ensureRange(0, 0);
    });
    return () => {
      unregister?.();
      list.destroy();
    };
  });

  // While the event stream is live the context only polls as a slow safety net: refresh at the chosen interval here.
  $effect(() => {
    const ms = ctx.refreshMs;
    if (ms <= 0 || ctx.live.connection !== 'live') return;
    const id = setInterval(() => {
      if (!document.hidden && !untrack(() => dialog)) list.refresh();
    }, ms);
    return () => clearInterval(id);
  });

  $effect(() => {
    const q = { ...query };
    untrack(() => {
      list.setQuery(q, q.q !== list.query.q ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  const tableColumns: Column[] = [
    { key: 'alias', label: TEXT.columns.alias, sort: 'alias', width: 'minmax(160px, 1.2fr)' },
    { key: 'index', label: TEXT.columns.index, sort: 'index', width: 'minmax(220px, 2fr)' },
    { key: 'filter', label: TEXT.columns.filter, sort: 'filter', width: '84px' },
    { key: 'index_routing', label: TEXT.columns.index_routing, sort: 'index_routing', width: '120px' },
    { key: 'search_routing', label: TEXT.columns.search_routing, sort: 'search_routing', width: '120px' },
    { key: 'is_write_index', label: TEXT.columns.is_write_index, sort: 'is_write_index', width: '100px' },
    { key: 'is_hidden', label: TEXT.columns.is_hidden, sort: 'is_hidden', width: '84px' },
    { key: 'actions', label: TEXT.columns.actions, exempt: 'Buttons that act on one row, not data', width: '220px' },
  ];

  const onsort = (next: SortState) => Object.assign(query, next);

  const matched = $derived(list.matched);
  const countText = $derived(matched === null ? ' ' : TEXT.count(matched, list.total));
  const asOf = $derived(takenAt === null ? '' : new Date(takenAt).toLocaleTimeString([], { hour12: false }));
  const emptyText = $derived(query.q.trim() === '' ? TEXT.empty : TEXT.emptySearch);

  function writeText(row: AliasRow): string {
    return row.is_write_index === null ? TEXT.none : row.is_write_index ? TEXT.yes : TEXT.no;
  }

  async function edit(row: AliasRow) {
    problem = '';
    try {
      const r = await api.get<IndexAliases>(`${apiBase}/indices/${encodeURIComponent(row.index)}/aliases`, { alias: row.alias });
      const info = r.aliases.find((a) => a.alias === row.alias);
      if (!info) throw new Error(row.alias);
      dialog = { kind: 'edit', mode: 'edit', initial: formFromInfo(row.index, info) };
    } catch (e) {
      problem = TEXT.problem(aliasErrorText(e));
    }
  }

  function sent() {
    notice = TEXT.sent;
    list.refresh();
  }
</script>

<div class="view" data-testid="alias-view">
  <div class="toolbar" data-testid="alias-toolbar">
    <label class="search">
      <span class="sr">{TEXT.search}</span>
      <input
        type="search"
        placeholder={filterPlaceholder('aliases')}
        bind:value={query.q}
        autocomplete="off"
        spellcheck="false"
        data-testid="alias-search"
      />
    </label>
    <Hint text={filterHint('aliases')} label={FILTER_HINT_LABEL} />
    <button
      type="button"
      class="primary"
      disabled={globalGate.disabled}
      aria-describedby={globalGate.describedby}
      title={globalGate.reason}
      onclick={() => (dialog = { kind: 'edit', mode: 'add', initial: emptyForm() })}
      data-testid="alias-add"
    >
      {TEXT.add}
    </button>
    <button
      type="button"
      disabled={globalGate.disabled}
      aria-describedby={globalGate.describedby}
      title={globalGate.reason}
      onclick={() => (dialog = { kind: 'move' })}
      data-testid="alias-move">{TEXT.move}</button
    >
    <button
      type="button"
      disabled={globalGate.disabled}
      aria-describedby={globalGate.describedby}
      title={globalGate.reason ?? TEXT.actionsTitle}
      onclick={() => (dialog = { kind: 'actions' })}
      data-testid="alias-actions-open"
    >
      {TEXT.actions}
    </button>
    <AccessReason action="aliases.write" />
    <button type="button" onclick={() => void ctx.refreshNow()}>{TEXT.refresh}</button>
    <Hint text={TEXT.intro} label={TEXT.introLabel} />
    <span class="count" role="status" aria-live="polite" data-testid="alias-count">{countText}</span>
    {#if asOf}<span class="asof" title={TEXT.asOfTitle}>{TEXT.asOf(asOf)}</span>{/if}
  </div>

  {#if notice}
    <div class="notice" role="status" data-testid="alias-notice">
      <span>{notice}</span>
      <button type="button" class="link" onclick={() => (notice = '')}>{TEXT.dismiss}</button>
    </div>
  {/if}
  {#if problem}
    <div class="problem" role="alert" data-testid="alias-problem">{problem}</div>
  {/if}
  {#if truncated}
    <div class="trunc" role="status" data-testid="alias-truncated">{TEXT.truncated}</div>
  {/if}

  <VirtualTable tableId="aliases" {list} columns={tableColumns} sort={query.sort} dir={query.dir} {onsort} label={TEXT.table} minWidth={1040} {emptyText}>
    {#snippet cell(row: AliasRow, col: Column)}
      {#if col.key === 'alias'}
        <span class="mono strong" title={row.alias}>{row.alias}</span>
      {:else if col.key === 'index'}
        <a class="mono" href={entityHref(ctx.id, 'index', row.index)} title={row.index}>{row.index}</a>
      {:else if col.key === 'filter'}
        {#if row.filter}
          <button type="button" class="mini" title={TEXT.viewTitle(row.alias, row.index)} onclick={() => (dialog = { kind: 'filter', alias: row.alias, index: row.index })} data-testid="alias-view-filter">
            {TEXT.view}
          </button>
        {:else}
          <span class="muted">{TEXT.none}</span>
        {/if}
      {:else if col.key === 'index_routing'}
        <span class="mono" title={row.index_routing}>{row.index_routing || TEXT.none}</span>
      {:else if col.key === 'search_routing'}
        <span class="mono" title={row.search_routing}>{row.search_routing || TEXT.none}</span>
      {:else if col.key === 'is_write_index'}
        <span class:muted={row.is_write_index === null}>{writeText(row)}</span>
      {:else if col.key === 'is_hidden'}
        <span class:muted={!row.is_hidden}>{row.is_hidden ? TEXT.yes : TEXT.none}</span>
      {:else}
        {@const g = access.gate('aliases.write', row.index, row.alias)}
        <span class="acts" use:checkIndexRow={row.index}>
          <button type="button" class="mini" disabled={g.disabled} aria-describedby={g.describedby} title={g.reason ?? TEXT.editTitle(row.alias, row.index)} onclick={() => void edit(row)} data-testid="alias-edit">{TEXT.edit}</button>
          <button type="button" class="mini" disabled={g.disabled} aria-describedby={g.describedby} title={g.reason ?? TEXT.moveTitle(row.alias, row.index)} onclick={() => (dialog = { kind: 'move', alias: row.alias, from: row.index })} data-testid="alias-move-row">{TEXT.moveShort}</button>
          <button type="button" class="mini danger" disabled={g.disabled} aria-describedby={g.describedby} title={g.reason ?? TEXT.removeTitle(row.alias, row.index)} onclick={() => (dialog = { kind: 'review', actions: [removeAction(row.index, row.alias)] })} data-testid="alias-remove">{TEXT.remove}</button>
          {#if g.disabled}<AccessReason action="aliases.write" scope={row.index} suffix={row.alias} align="end" />{/if}
        </span>
      {/if}
    {/snippet}
  </VirtualTable>
</div>

<AliasDialogs {apiBase} bind:dialog onsent={sent} />

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .search input {
    width: 340px;
    max-width: 100%;
  }
  .primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .asof {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .notice,
  .problem,
  .trunc {
    padding: 6px 16px;
    display: flex;
    gap: 12px;
    align-items: center;
  }
  .notice {
    background: color-mix(in srgb, var(--ok, #2e7d32) 14%, var(--surface));
    border-top: 1px solid var(--ok, #2e7d32);
    border-bottom: 1px solid var(--ok, #2e7d32);
  }
  .problem {
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
    border-top: 1px solid var(--error);
    border-bottom: 1px solid var(--error);
    overflow-wrap: anywhere;
  }
  .trunc {
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-top: 1px solid var(--warn);
    border-bottom: 1px solid var(--warn);
  }
  .link {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  .link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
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
    display: inline-flex;
    align-items: center;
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
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
