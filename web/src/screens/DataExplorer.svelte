<script lang="ts">
  // The Data explorer (ARCHITECTURE 5.38): browse, search, sort, and (unless forbidden) insert, edit,
  // and delete the documents of one index, alias, data stream, or pattern. Lazy: without a route
  // argument the screen only offers the index picker; nothing is read until the user asks for a target.
  import { onDestroy, untrack } from 'svelte';
  import type { DocColumns } from '../api-types/DocColumns';
  import type { DocRow } from '../api-types/DocRow';
  import type { DocSearchMode } from '../api-types/DocSearchMode';
  import DocColumnChooser from '../components/DocColumnChooser.svelte';
  import DocPanel from '../components/DocPanel.svelte';
  import ErrorView from '../components/ErrorView.svelte';
  import Hint from '../components/Hint.svelte';
  import IndexCombobox from '../components/IndexCombobox.svelte';
  import Loading from '../components/Loading.svelte';
  import VirtualTable, { type Column } from '../components/VirtualTable.svelte';
  import AccessReason from '../components/AccessReason.svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import {
    DOC_ACTIONS,
    DOC_HELD_ROWS,
    DOC_PAGE_SIZE,
    DOC_REACHABLE,
    SEARCH_MODES,
    beyondReach,
    cellText,
    colsParam,
    countLabel,
    defaultVisible,
    emptyDocQuery,
    fetchDocColumns,
    fetchDocPage,
    isCut,
    tableColumns,
    type DocListQuery,
    type DocWindowMeta,
  } from '../lib/docs';
  import { docActionKnown, docGate } from '../lib/docsAccess.svelte';
  import { formatInt } from '../lib/format';
  import { clusterHash } from '../lib/route';
  import { navigate } from '../lib/router.svelte';
  import type { SortState } from '../lib/sorting';
  import { WindowedList } from '../lib/windowed.svelte';

  const TEXT = {
    pickTitle: 'Explore documents',
    pickIntro: 'Choose an index, an alias, a data stream, or a pattern such as logs-*. Nothing is read until you ask.',
    pickLabel: 'Index, alias, or data stream',
    pickGo: 'Explore documents',
    loadingColumns: 'Reading the mapping…',
    search: 'Search the documents',
    searchMode: 'Search mode',
    refresh: 'Refresh',
    insert: 'Insert document',
    changeTarget: 'Choose another index',
    timedOut: 'The search ran out of time (10 seconds), so these rows are only part of the result. Narrow the search.',
    shardsFailed: (n: number) => `${n} ${n === 1 ? 'shard' : 'shards'} did not answer: their documents are missing from the rows and the count.`,
    beyond: (shown: number) =>
      `More than ${formatInt(shown)} documents match, and Elasticsearch pages no deeper than the first ${formatInt(shown)}. Narrow the search or change the sort to reach the rest.`,
    truncatedColumns: (shown: number, total: number) => `The mapping has ${formatInt(total)} top-level fields; the column list shows the first ${formatInt(shown)}.`,
    multi: (n: number, total: number) => `Reading ${formatInt(total)} indices${n < total ? ` (the first ${n} are listed)` : ''}.`,
    openDoc: (id: string) => `Open document ${id}`,
    empty: 'No documents match.',
    emptyAll: 'There are no documents.',
  };

  let { ctx, arg }: { ctx: ClusterContext; arg?: string } = $props();

  // ---- the picker (no target yet) ----
  let picked = $state('');
  function go(e: Event) {
    e.preventDefault();
    const name = picked.trim();
    if (name) navigate(clusterHash(ctx.id, 'explorer', name));
  }

  // ---- the explorer ----
  const target = untrack(() => arg ?? '');
  let info = $state.raw<DocColumns | null>(null);
  let infoError = $state.raw<unknown>(null);
  let visible = $state<string[]>([]);
  let list = $state.raw<WindowedList<DocRow, DocListQuery> | null>(null);
  let meta = $state.raw<DocWindowMeta | null>(null);
  let sort = $state('');
  let dir = $state<'asc' | 'desc'>('asc');
  let text = $state('');
  let mode = $state<DocSearchMode>('simple');
  let nonce = $state(0);
  let opened = $state.raw<Pick<DocRow, 'id' | 'index' | 'routing'> | null>(null);
  let inserting = $state(false);
  let loadAbort: AbortController | undefined;

  async function loadColumns(): Promise<void> {
    if (!target) return;
    loadAbort?.abort();
    const mine = new AbortController();
    loadAbort = mine;
    infoError = null;
    try {
      const c = await fetchDocColumns(ctx.apiBase, target, mine.signal);
      if (mine.signal.aborted) return;
      info = c;
      visible = defaultVisible(c.columns);
      list?.destroy();
      list = new WindowedList<DocRow, DocListQuery>({
        query: { ...emptyDocQuery(colsParam(visible)) },
        fetchPage: fetchDocPage(ctx.apiBase, target, (m) => (meta = m)),
        pageSize: DOC_PAGE_SIZE,
        maxRows: DOC_HELD_ROWS,
      });
      untrack(() => list?.ensureRange(0, 0));
    } catch (e) {
      if (!mine.signal.aborted) infoError = e;
    }
  }
  $effect(() => {
    untrack(() => void loadColumns());
    return () => loadAbort?.abort();
  });
  onDestroy(() => list?.destroy());

  // The query follows the controls; typing is debounced.
  $effect(() => {
    const q: DocListQuery = { sort, dir, q: text, mode, cols: colsParam(visible), nonce };
    const l = list;
    if (l) untrack(() => l.setQuery(q, q.q !== l.query.q ? 250 : 0));
  });

  const columns = $derived<Column[]>(info ? tableColumns(info.columns, visible) : []);
  const minWidth = $derived(columns.length * 160 + 120);
  const write = $derived(info?.write ?? { allowed: false });
  const insertGate = $derived(docGate('insert', write.insert_target));
  const onsort = (next: SortState) => {
    sort = next.sort;
    dir = next.dir;
  };
  const count = $derived(countLabel(meta, formatInt));
  const beyond = $derived(beyondReach(meta));
  const activeMode = $derived(SEARCH_MODES.find((m) => m.id === mode));
  const placeholders: Record<DocSearchMode, string> = {
    simple: 'Search all fields: words, "a phrase", prefix*',
    query_string: 'field:value AND other:value',
    id: 'Document ids, separated by spaces or commas',
  };

  function refresh() {
    nonce += 1;
  }
</script>

<div class="view" data-testid="explorer-view">
  {#if !arg}
    <section class="pick" aria-labelledby="pick-title">
      <h2 id="pick-title">{TEXT.pickTitle}</h2>
      <p class="muted">{TEXT.pickIntro}</p>
      <form onsubmit={go}>
        <IndexCombobox bind:value={picked} apiBase={ctx.apiBase} label={TEXT.pickLabel} testid="explorer-pick" placeholder="logs-2026.01.01, an-alias, logs-*" />
        <button type="submit" class="primary" disabled={picked.trim() === ''} data-testid="explorer-go">{TEXT.pickGo}</button>
      </form>
    </section>
  {:else}
    <div class="head">
      <h1 class="name" title={target}>Documents: <span class="mono">{target}</span></h1>
      <a href={clusterHash(ctx.id, 'explorer')} class="other">{TEXT.changeTarget}</a>
    </div>

    {#if infoError}
      <ErrorView error={infoError} onretry={() => void loadColumns()} />
    {:else if !info || !list}
      <div class="state"><Loading text={TEXT.loadingColumns} /></div>
    {:else}
      {#if !info.write.allowed}
        <p class="banner" role="note" data-testid="explorer-readonly">
          <strong>Read-only:</strong>
          {info.write.reason ?? 'Writing is turned off for the Data explorer.'}
        </p>
      {/if}
      {#if info.indices_total > 1}<p class="muted pad" data-testid="explorer-multi">{TEXT.multi(info.indices.length, info.indices_total)}</p>{/if}
      {#if info.truncated}<p class="muted pad">{TEXT.truncatedColumns(info.columns.length, info.fields_total)}</p>{/if}

      <div class="toolbar">
        <label class="search">
          <span class="sr">{TEXT.search}</span>
          <input type="search" bind:value={text} placeholder={placeholders[mode]} maxlength="1024" autocomplete="off" spellcheck="false" data-testid="explorer-search" />
        </label>
        <label class="modesel">
          <span class="sr">{TEXT.searchMode}</span>
          <select bind:value={mode} data-testid="explorer-mode">
            {#each SEARCH_MODES as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
          </select>
        </label>
        {#if activeMode}<Hint text={activeMode.hint} label="About the search mode" />{/if}
        <DocColumnChooser columns={info.columns} {visible} defaults={defaultVisible(info.columns)} onchange={(v) => (visible = v)} />
        <button type="button" onclick={refresh} data-testid="explorer-refresh">{TEXT.refresh}</button>
        {#if info.write.allowed}
          <button
            type="button"
            onclick={() => (inserting = true)}
            disabled={insertGate.disabled}
            aria-describedby={insertGate.describedby}
            data-testid="explorer-insert"
          >
            {TEXT.insert}
          </button>
          {#if docActionKnown('insert')}<AccessReason action={DOC_ACTIONS.insert} scope={info.write.insert_target} suffix="docs" />{/if}
        {/if}
        <span class="count" role="status" aria-live="polite" data-testid="docs-count">{count || ' '}</span>
      </div>

      {#if meta?.timedOut}
        <p class="flag" role="status" data-testid="explorer-timed-out">{TEXT.timedOut}</p>
      {/if}
      {#if meta && meta.shardsFailed > 0}
        <p class="flag" role="status" data-testid="explorer-shards-failed">{TEXT.shardsFailed(meta.shardsFailed)}</p>
      {/if}
      {#if beyond}
        <p class="flag" role="status" data-testid="explorer-beyond">{TEXT.beyond(DOC_REACHABLE)}</p>
      {/if}

      <VirtualTable tableId="explorer" {list} {columns} {sort} {dir} {onsort} label="Documents" {minWidth} emptyText={text.trim() ? TEXT.empty : TEXT.emptyAll}>
        {#snippet cell(row: DocRow, col: Column)}
          {#if col.key === '_id'}
            <button type="button" class="idlink mono" title={row.id} aria-label={TEXT.openDoc(row.id)} onclick={() => (opened = { id: row.id, index: row.index, routing: row.routing })} data-testid="doc-open">{row.id}</button>
          {:else}
            {@const t = cellText(row, col.key)}
            <span class="mono" class:cut={isCut(row, col.key)} title={t.length > 60 ? t : undefined}>{t}</span>
          {/if}
        {/snippet}
      </VirtualTable>
    {/if}
  {/if}
</div>

{#if opened && info}
  <DocPanel apiBase={ctx.apiBase} {target} mode="view" write={info.write} row={opened} onclose={() => (opened = null)} onchanged={refresh} />
{/if}
{#if inserting && info}
  <DocPanel apiBase={ctx.apiBase} {target} mode="insert" write={info.write} indices={info.indices} onclose={() => (inserting = false)} onchanged={refresh} />
{/if}

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .pick {
    max-width: 640px;
    padding: 24px 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .pick form {
    display: flex;
    align-items: flex-end;
    gap: 10px;
    flex-wrap: wrap;
  }
  .head {
    display: flex;
    align-items: baseline;
    gap: 16px;
    flex-wrap: wrap;
    padding: 10px 16px 0;
  }
  .name {
    font-size: 18px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .toolbar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
    padding: 8px 16px;
  }
  .search input {
    width: 360px;
    max-width: 100%;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .muted {
    margin: 0;
    color: var(--text-muted);
  }
  .pad {
    padding: 4px 16px 0;
    font-size: 12.5px;
  }
  .banner,
  .flag {
    margin: 4px 16px;
    padding: 8px 12px;
    border: 1px solid var(--warn);
    border-radius: 6px;
    background: color-mix(in srgb, var(--warn) 10%, var(--surface));
    overflow-wrap: anywhere;
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
  .idlink {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .idlink:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    border-radius: 2px;
  }
  .cut {
    color: var(--text-muted);
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    margin: -1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
</style>
