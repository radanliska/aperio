<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import { untrack } from 'svelte';
  import type { IndexRow } from '../api-types/IndexRow';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import { saveIndexRates } from '../lib/prefs';
  import { formatBareRate } from '../lib/rates';
  import { clusterHash } from '../lib/route';
  import { MAX_SELECTED_NAMES } from '../lib/selection.svelte';
  import { WindowedList } from '../lib/windowed.svelte';
  import {
    copyIndexQuery,
    fetchIndexWindow,
    hasIndexFilter,
    INDEX_RATE_SORTS,
    resetIndexFilter,
    type IndexQuery,
  } from '../lib/windows';
  import { navigate } from '../lib/router.svelte';
  import { TEXT as LIMIT_TEXT, refusalOf } from '../lib/restricted';
  import HealthDot from './HealthDot.svelte';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import Hint from './Hint.svelte';
  import IndexChips from './IndexChips.svelte';
  import OpsBar from './OpsBar.svelte';
  import RestrictedNote from './RestrictedNote.svelte';
  import VirtualTable, { type Column, type TableSelection } from './VirtualTable.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  const view = untrack(() => ctx.indexView);
  const sel = untrack(() => ctx.indexSelection);
  const list = new WindowedList<IndexRow, IndexQuery>({
    query: copyIndexQuery(view),
    fetchPage: async (query, offset, limit, signal) => {
      const w = await fetchIndexWindow(untrack(() => ctx.apiBase))(query, offset, limit, signal);
      rateState = { loaded: w.rates !== undefined, ready: w.rates?.ready ?? false, windowS: w.rates?.window_s ?? null };
      return w;
    },
  });

  $effect(() => {
    // Mount/unmount only: nothing in here may be tracked, or the list would be destroyed on state changes.
    const unregister = ctx.register(list, ['indices']); // event-driven refresh only for this section
    untrack(() => list.ensureRange(0, 0));
    return () => {
      unregister();
      list.destroy();
    };
  });

  // View state (sort, filters, text) drives the list; text input is debounced.
  $effect(() => {
    const q = copyIndexQuery(view);
    untrack(() => list.setQuery(q, q.q !== list.query.q ? 250 : 0));
  });

  // The rate columns exist while the switch is on (or "writing now" is, which needs them). Without
  // them no counter is read on the server, which matters on clusters with tens of thousands of indices.
  const ratesOn = $derived(view.rates === true || view.writing === true);
  // The latest answer says whether the counters could be read and whether two samples exist yet.
  let rateState = $state<{ loaded: boolean; ready: boolean; windowS: number | null }>({ loaded: false, ready: false, windowS: null });
  $effect(() => {
    // A rate sort without the columns would sort by name on the server: put the sort back.
    if (!ratesOn && INDEX_RATE_SORTS.includes(view.sort)) untrack(() => Object.assign(view, { sort: 'name', dir: 'asc' }));
  });
  function setRates(on: boolean) {
    view.rates = on;
    if (!on) view.writing = false;
    saveIndexRates(on);
  }
  const RATES_HINT =
    'Indexing/s is documents indexed per second into the primary shards of the index (replica copies are not counted, so it is the number of documents written). Search/s is search queries per second over all shard copies (a query goes to one copy of each shard, so every copy counts). ' +
    'Both are averaged over the last samples of the counters, which are taken while this tab is open (a dash until the second refresh). The counters belong to the shard copies and start from zero when a shard is relocated or restarted: a drop is treated as a reset and the index shows a dash for that step, and the first rate after a move can be too low. ' +
    'Turning the rates on reads the counters of every index once per refresh; it needs the cluster privilege "monitor" and the index privilege "monitor".';
  const WRITING_HINT =
    'Keeps only the indices that indexed documents between the last two samples (indexing rate above zero). Until two samples exist the list is empty.';

  const baseColumns: Column[] = [
    { key: 'name', label: 'Name', sort: 'name', width: 'minmax(260px, 1fr)' },
    { key: 'health', label: 'Health', sort: 'health', width: '90px' },
    { key: 'status', label: 'Status', sort: 'status', width: '80px' },
    { key: 'pri', label: 'Pri', sort: 'pri', width: '60px', align: 'right' },
    { key: 'rep', label: 'Rep', sort: 'rep', width: '60px', align: 'right' },
    { key: 'docs', label: 'Docs', sort: 'docs', width: '120px', align: 'right' },
    { key: 'store', label: 'Store size', sort: 'store', width: '110px', align: 'right' },
    { key: 'created', label: 'Created', sort: 'created', kind: 'number', width: '150px' },
    { key: 'actions', label: 'Actions', exempt: 'Buttons that act on one row, not data', width: '150px' },
  ];

  const columns = $derived<Column[]>(
    ratesOn
      ? [
          ...baseColumns.slice(0, 7),
          { key: 'indexing', label: 'Indexing/s', sort: 'indexing', kind: 'number', width: '100px', align: 'right' },
          { key: 'search', label: 'Search/s', sort: 'search', kind: 'number', width: '90px', align: 'right' },
          ...baseColumns.slice(7),
        ]
      : baseColumns,
  );

  const onsort = (next: SortState) => Object.assign(view, next);

  /** The filter as the bulk-operations API wants it. */
  const filter = $derived({
    q: view.q.trim() || null,
    health: view.health.join(',') || null,
    status: view.status.join(',') || null,
    shard_state: view.shardState.join(',') || undefined,
  });
  const filterKey = $derived(JSON.stringify(filter));
  const hasFilter = $derived(hasIndexFilter(view));

  // A "select all matching" selection belongs to the filter it was made for.
  $effect(() => {
    const key = filterKey;
    untrack(() => {
      if (sel.value.mode === 'filter' && JSON.stringify(sel.value.filter) !== key) sel.clear();
    });
  });

  let notice = $state('');
  let anchor: { index: number; on: boolean } | null = null;

  async function onToggle(row: IndexRow, index: number, shift: boolean) {
    notice = '';
    if (shift && anchor && anchor.index !== index) {
      const from = Math.min(anchor.index, index);
      const to = Math.max(anchor.index, index);
      if (to - from + 1 > MAX_SELECTED_NAMES) {
        notice = `A range is limited to ${MAX_SELECTED_NAMES} rows. Use "Select all matching" for more.`;
        return;
      }
      const on = anchor.on;
      try {
        const rows = await list.loadRange(from, to);
        if (!sel.setMany(rows.map((r) => r.name), on)) notice = capNotice();
      } catch {
        notice = 'Could not load the rows of that range. Try again.';
      }
      anchor = { index, on };
      return;
    }
    if (!sel.toggle(row.name)) {
      notice = capNotice();
      return;
    }
    anchor = { index, on: sel.isSelected(row.name) };
  }

  const capNotice = () =>
    `At most ${MAX_SELECTED_NAMES} indices can be selected by name. Use "Select all matching" for more.`;

  function onToggleAll(first: number, last: number) {
    notice = '';
    if (sel.size > 0) {
      sel.clear();
      return;
    }
    const names: string[] = [];
    for (let i = first; i <= last; i++) {
      const r = list.getRow(i);
      if (r) names.push(r.name);
    }
    sel.setMany(names, true);
    anchor = null;
  }

  const selection: TableSelection<IndexRow> = {
    isSelected: (row) => sel.isSelected(row.name),
    get disabled() {
      return sel.value.mode === 'filter';
    },
    get headerState() {
      return sel.value.mode === 'filter' ? 'all' : sel.size === 0 ? 'none' : 'some';
    },
    onToggle: (row, index, shift) => void onToggle(row, index, shift),
    onToggleAll,
  };

  const TEXT = {
    onlyVisible: 'Only the indices your account can see are listed.',
    openByName: 'Open an index by its name',
    openPlaceholder: 'Index name',
    open: 'Open',
  } as const;
  const limits = $derived(ctx.summary?.limits);
  const listRefusal = $derived(refusalOf(limits, 'indices'));
  let openName = $state('');
  function openIndex(e: SubmitEvent) {
    e.preventDefault();
    const name = openName.trim();
    if (name) navigate(entityHref(ctx.id, 'index', name));
  }

  /** Tooltip of a rate cell: what it counts, and why it may be a dash. */
  function rateTitle(kind: 'indexing' | 'search'): string {
    const what = kind === 'indexing' ? 'Documents indexed per second into the primary shards' : 'Search queries per second over all shard copies';
    if (!rateState.loaded) return `${what}: the counters could not be read (needs the monitor privileges).`;
    if (!rateState.ready) return `${what}: not known yet. Rates appear after the second refresh.`;
    return `${what}, averaged over about ${Math.round(rateState.windowS ?? 0)} s. A dash means no rate: the index is new or closed, or a shard of it was relocated or restarted and its counter started over.`;
  }
  const rateNote = $derived(
    !ratesOn
      ? ''
      : !rateState.loaded
        ? 'The rates could not be read: reading the counters of the indices needs the cluster privilege "monitor" and the index privilege "monitor" (ReadonlyREST: cluster:monitor/state, indices:monitor/settings/get and indices:monitor/stats).'
        : !rateState.ready
          ? 'Rates appear after the second refresh.'
          : '',
  );

  const matched = $derived(list.matched);
  const countText = $derived(
    matched === null
      ? '\u00a0'
      : `${formatInt(matched)}${matched !== list.total ? ` of ${formatInt(list.total)}` : ''} indices`,
  );
  // The list lags the typed filter by the debounce: a count of the old query must not become a selection.
  const queryPending = $derived(JSON.stringify(copyIndexQuery(view)) !== JSON.stringify(list.query));
  const canSelectAll = $derived(
    sel.value.mode === 'names' && sel.size > 0 && matched !== null && matched > sel.size && !queryPending,
  );
</script>

<div class="view">
  {#if listRefusal}
    <RestrictedNote panel testid="indices-unavailable" text={LIMIT_TEXT.indicesNone} refusal={listRefusal} />
    <form class="openbyname" onsubmit={openIndex} data-testid="open-index-form">
      <label>
        <span>{TEXT.openByName}</span>
        <input type="text" bind:value={openName} placeholder={TEXT.openPlaceholder} autocomplete="off" spellcheck="false" data-testid="open-index-name" />
      </label>
      <button type="submit" disabled={openName.trim() === ''}>{TEXT.open}</button>
    </form>
  {:else}
  {#if limits?.scope}
    <RestrictedNote testid="indices-scope-note" text={TEXT.onlyVisible} />
  {/if}
  <div class="toolbar">
    <label class="search">
      <span class="sr">Filter indices by name</span>
      <input
        type="search"
        placeholder={filterPlaceholder('indices')}
        bind:value={view.q}
        autocomplete="off"
        spellcheck="false"
      />
    </label>
    <Hint text={filterHint('indices')} label={FILTER_HINT_LABEL} />
    <IndexChips {view} />
    <span class="ratesw" role="group" aria-label="Rates">
      <label class="switch" title="Show the indexing and search rate of every index">
        <input type="checkbox" checked={ratesOn} disabled={view.writing === true} onchange={(e) => setRates(e.currentTarget.checked)} data-testid="index-rates-toggle" />
        Rates
      </label>
      {#if ratesOn}
        <button
          type="button"
          class="chip"
          aria-pressed={view.writing === true}
          data-testid="index-writing-chip"
          onclick={() => (view.writing = !(view.writing === true))}>writing now</button
        >
        <Hint text={WRITING_HINT} label="About the writing now filter" />
      {/if}
      <Hint text={RATES_HINT} label="About the index rates" />
    </span>
    {#if hasFilter}
      <button type="button" class="link" data-testid="reset-filters" onclick={() => resetIndexFilter(view)}>Reset filters</button>
    {/if}
    <span class="count" role="status" aria-live="polite">
      {countText}
    </span>
  </div>

  {#if rateNote}
    <p class="ratenote" role="status" data-testid="index-rates-note">{rateNote}</p>
  {/if}

  <div class="selbar" aria-live="polite" data-testid="selection-bar">
    {#if sel.value.mode === 'filter'}
      <span>All <strong>{formatInt(sel.value.count)}</strong> matching indices are selected.</span>
      <button type="button" class="link" onclick={() => sel.clear()}>Clear selection</button>
    {:else if sel.size > 0}
      <span><strong>{formatInt(sel.size)}</strong> selected</span>
      {#if canSelectAll && matched !== null}
        <button type="button" class="link" onclick={() => sel.selectAllMatching(filter, matched)}>
          Select all {formatInt(matched)} matching
        </button>
      {/if}
      <button type="button" class="link" onclick={() => sel.clear()}>Clear selection</button>
    {:else}
      <span class="muted">No indices selected</span>
    {/if}
    {#if notice}<span class="notice">{notice}</span>{/if}
    <span class="spacer"></span>
    <OpsBar {ctx} {sel} />
  </div>

  <VirtualTable
    {list}
    tableId="indices"
    {columns}
    sort={view.sort}
    dir={view.dir}
    {onsort}
    label="Indices"
    minWidth={ratesOn ? 1170 : 980}
    {selection}
    emptyText={hasFilter ? 'No indices match the filter.' : 'This cluster has no indices.'}
  >
    {#snippet cell(row: IndexRow, col: Column)}
      {#if col.key === 'name'}
        <a class="mono namelink" class:dim={row.status === 'close'} title={row.name} href={entityHref(ctx.id, 'index', row.name)}>{row.name}</a>
      {:else if col.key === 'health'}
        <HealthDot status={row.health} />
      {:else if col.key === 'status'}
        {row.status}
      {:else if col.key === 'pri'}
        {formatInt(row.pri)}
      {:else if col.key === 'rep'}
        {formatInt(row.rep)}
      {:else if col.key === 'docs'}
        {row.docs === null ? EM_DASH : formatInt(row.docs)}
      {:else if col.key === 'store'}
        {formatBytes(row.store_bytes)}
      {:else if col.key === 'indexing'}
        <span class="mono" data-testid="index-indexing" title={rateTitle('indexing')}>{formatBareRate(row.indexing_per_s ?? null)}</span>
      {:else if col.key === 'search'}
        <span class="mono" data-testid="index-search" title={rateTitle('search')}>{formatBareRate(row.search_per_s ?? null)}</span>
      {:else if col.key === 'created'}
        {formatDateTime(row.created)}
      {:else if col.key === 'actions'}
        <a class="editlink" href={entityHref(ctx.id, 'index', row.name, 'settings')} title="Edit the settings of {row.name}, including its ILM policy" aria-label="Edit settings of {row.name}" data-testid="index-edit">Edit</a>
        <a class="editlink" href={clusterHash(ctx.id, 'explorer', row.name)} title="Browse, search, and edit the documents of {row.name}" aria-label="Explore documents of {row.name}" data-testid="index-explore">Explore</a>
      {/if}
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
  .toolbar,
  .selbar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .selbar {
    padding-top: 0;
    min-height: 32px;
    font-size: 13px;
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
  .muted {
    color: var(--text-muted);
  }
  .ratesw {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .switch {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    cursor: pointer;
  }
  .chip {
    padding: 2px 10px;
    border-radius: 12px;
  }
  .chip[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent);
  }
  .ratenote {
    margin: 0;
    padding: 0 16px 6px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .openbyname {
    align-self: center;
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 8px;
    margin: 0 16px;
  }
  .openbyname label {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 13px;
  }
  .openbyname input {
    width: min(320px, calc(100vw - 32px));
  }
  .notice {
    color: var(--warn-text);
  }
  .spacer {
    flex: 1;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .dim {
    color: var(--text-muted);
  }
  .editlink {
    padding: 1px 10px;
    border: 1px solid var(--border);
    border-radius: 4px;
    font-size: 12.5px;
    text-decoration: none;
    color: var(--text);
    background: var(--surface);
  }
  .editlink:hover {
    border-color: var(--accent);
  }
  .namelink {
    color: inherit;
    text-decoration: none;
  }
  .namelink:hover {
    color: var(--accent);
    text-decoration: underline;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
