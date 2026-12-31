<script lang="ts">
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { CatApis } from '../api-types/CatApis';
  import type { CatColumn } from '../api-types/CatColumn';
  import { api } from '../lib/api';
  import {
    catColumnDefs,
    catEmptyText,
    catMinWidth,
    CAT_ACTIVE_ONLY_DEFAULT,
    clearLegacyCatActiveOnly,
    loadLastCatApi,
    pickCatApi,
    saveLastCatApi,
    type CatQuery,
    catCellText,
    catCellTitle,
  } from '../lib/cat';
  import { CatSource, catViewFor } from '../lib/cat.svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { formatInt } from '../lib/format';
  import ErrorView from './ErrorView.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  const view = untrack(() => {
    clearLegacyCatActiveOnly();
    const v = catViewFor(ctx, () => ({ api: '', sort: '', dir: 'asc', q: '', activeOnly: CAT_ACTIVE_ONLY_DEFAULT, initialized: false }));
    // Opening the tab counts as opening `recovery` again: the box is checked every time.
    v.activeOnly = CAT_ACTIVE_ONLY_DEFAULT;
    return v;
  });
  const source = new CatSource(
    untrack(() => ctx.apiBase),
    { api: view.api, sort: view.sort, dir: view.dir, q: view.q, activeOnly: view.activeOnly },
  );
  const list = source.list;

  let apis = $state<string[]>([]);
  let apisError = $state<unknown>(null);
  let apisLoading = $state(true);

  async function loadApis() {
    apisLoading = true;
    apisError = null;
    try {
      const res = await api.get<CatApis>(`${untrack(() => ctx.apiBase)}/cat`);
      apis = res.apis;
      if (!view.initialized || !res.apis.includes(view.api)) {
        view.api = pickCatApi(res.apis, view.api || loadLastCatApi()) ?? '';
        view.sort = '';
        view.initialized = true;
      }
    } catch (e) {
      apisError = e;
    } finally {
      apisLoading = false;
    }
  }

  // Registered with the refresh loop only once an API is chosen (an empty query must never be fetched).
  // While the event stream is live the context only polls as a slow safety net, so the table runs its own
  // timer at the selected interval (when the stream is not live the context's timer does it).
  let unregister: (() => void) | undefined;

  $effect(() => {
    // Mount/unmount only; nothing in here may be tracked.
    untrack(() => void loadApis());
    return () => {
      unregister?.();
      source.destroy();
    };
  });

  $effect(() => {
    const ms = ctx.refreshMs;
    if (ms <= 0 || ctx.live.connection !== 'live') return;
    const id = setInterval(() => {
      if (!document.hidden && untrack(() => view.api) !== '') list.refresh();
    }, ms);
    return () => clearInterval(id);
  });

  // The view state (API, sort, filter text) drives the list; text input is debounced.
  $effect(() => {
    const q: CatQuery = { api: view.api, sort: view.sort, dir: view.dir, q: view.q, activeOnly: view.activeOnly };
    if (q.api === '') return;
    untrack(() => {
      // No event sections: refreshed by manual refreshes and timer ticks only, never by change events.
      unregister ??= ctx.register(list, []);
      source.setQuery(q, q.q !== list.query.q ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  function pickApi(next: string) {
    view.api = next;
    view.sort = '';
    view.dir = 'asc';
    view.activeOnly = CAT_ACTIVE_ONLY_DEFAULT;
    saveLastCatApi(next);
  }

  const columnByName = $derived(new Map<string, CatColumn>(source.columns.map((c) => [c.name, c])));
  const defs = $derived(catColumnDefs(source.columns, source.widths));
  const tableColumns = $derived<Column[]>(defs.map((d) => ({ ...d })));
  // Cat column keys are positions, and the columns change with the Elasticsearch version: the id carries a hash of the names.
  const catTableId = $derived(`cat.${view.api}.${columnsHash(source.columns.map((c) => c.name))}`);
  function columnsHash(names: string[]): string {
    let h = 0x811c9dc5;
    for (const ch of names.join('|')) {
      h = Math.imul(h ^ ch.charCodeAt(0), 0x01000193) >>> 0;
    }
    return h.toString(36);
  }
  const minWidth = $derived(Math.max(catMinWidth(source.widths), 300));

  const onsort = (next: SortState) => Object.assign(view, next);

  const matched = $derived(list.matched);
  const countText = $derived(
    matched === null ? ' ' : `${formatInt(matched)}${matched !== list.total ? ` of ${formatInt(list.total)}` : ''} rows`,
  );
  const asOf = $derived(
    source.takenAt === null ? '' : new Date(source.takenAt).toLocaleTimeString([], { hour12: false }),
  );
</script>

<div class="view">
  <div class="toolbar">
    <label class="pick">
      <span class="lbl">_cat API</span>
      <select
        value={view.api}
        onchange={(e) => pickApi(e.currentTarget.value)}
        disabled={apis.length === 0}
        aria-label="Cat API"
        data-testid="cat-api"
      >
        {#each apis as a (a)}
          <option value={a}>{a}</option>
        {/each}
      </select>
    </label>
    <label class="search">
      <span class="sr">Filter rows</span>
      <input
        type="search"
        placeholder="Filter rows (substring in any cell)"
        bind:value={view.q}
        autocomplete="off"
        spellcheck="false"
      />
    </label>
    {#if view.api === 'recovery'}
      <label class="check" title="Hide recoveries that have finished (_cat/recovery?active_only=true)">
        <input
          type="checkbox"
          checked={view.activeOnly}
          onchange={(e) => (view.activeOnly = e.currentTarget.checked)}
          data-testid="cat-active-only"
        />
        Active only
      </label>
    {/if}
    <button type="button" onclick={() => void ctx.refreshNow()} disabled={view.api === ''}>Refresh</button>
    <span class="count" role="status" aria-live="polite" data-testid="cat-count">{countText}</span>
    {#if asOf}<span class="asof" title="Elasticsearch is asked at most every 5 seconds">as of {asOf}</span>{/if}
  </div>

  {#if source.truncated}
    <div class="trunc" role="status" data-testid="cat-truncated">
      Elasticsearch returned more rows than the 1,000,000 the server keeps. Only the first 1,000,000 are shown; filtering and
      sorting apply to these.
    </div>
  {/if}

  {#if apisError}
    <ErrorView error={apisError} onretry={() => void loadApis()} />
  {:else if apisLoading}
    <div class="state"><Loading text="Loading the API list…" /></div>
  {:else if view.api !== ''}
    <VirtualTable
      {list}
      tableId={catTableId}
      columns={tableColumns}
      sort={view.sort}
      dir={view.dir}
      {onsort}
      label="_cat/{view.api}"
      {minWidth}
      emptyText={catEmptyText(view)}
    >
      {#snippet cell(row: string[], col: Column)}
        {@const v = row[Number(col.key)] ?? ''}
        {@const name = source.columns[Number(col.key)]?.name ?? ''}
        <span class="mono" title={catCellTitle(view.api, name, v)}>{catCellText(view.api, name, v)}</span>
      {/snippet}
    </VirtualTable>
  {/if}
</div>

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
    gap: 12px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .pick {
    display: inline-flex;
    gap: 6px;
    align-items: center;
  }
  .lbl {
    color: var(--text-muted);
    font-family: var(--mono);
    font-size: 12.5px;
  }
  select {
    min-width: 170px;
    padding: 3px 6px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 4px;
  }
  .check {
    display: inline-flex;
    gap: 6px;
    align-items: center;
    cursor: pointer;
  }
  .search input {
    width: 320px;
    max-width: 100%;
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
  .trunc {
    padding: 6px 16px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-top: 1px solid var(--warn);
    border-bottom: 1px solid var(--warn);
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
