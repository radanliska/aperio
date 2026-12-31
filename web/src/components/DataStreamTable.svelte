<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  // The paged, searchable, sortable list of data streams.
  import { untrack } from 'svelte';
  import type { DataStreamRow } from '../api-types/DataStreamRow';
  import type { DataStreamWindow } from '../api-types/DataStreamWindow';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import {
    dataStreamParams,
    lastWriteCell,
    recallQuery,
    rememberQuery,
    retentionInfo,
    retentionLabel,
    type DataStreamListQuery,
  } from '../lib/datastreams';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import { formatBareRate, WAIT_NOTE } from '../lib/rates';
  import { clusterHash } from '../lib/route';
  import { router } from '../lib/router.svelte';
  import { WindowedList } from '../lib/windowed.svelte';
  import DataStreamAssignDialog from './DataStreamAssignDialog.svelte';
  import DataStreamDeleteDialog from './DataStreamDeleteDialog.svelte';
  import IlmBulkDialog from './IlmBulkDialog.svelte';
  import DataStreamRolloverDialog from './DataStreamRolloverDialog.svelte';
  import HealthDot from './HealthDot.svelte';
  import Hint from './Hint.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  const TEXT = {
    search: 'Filter data streams',
    hidden: 'Show hidden and system streams',
    lastWrite: 'Load last write',
    lastWriteHint:
      'Asks Elasticsearch for statistics of every data stream to find the time of the last write. It can be slow on big clusters.',
    lastWriteHintLabel: 'About the last write',
    intro:
      'A data stream is an append-only time series made of hidden backing indices; the newest one takes the writes. Open a stream to see its backing indices.',
    introLabel: 'About data streams',
    refresh: 'Refresh',
    count: (matched: number, total: number) =>
      `${formatInt(matched)}${matched !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'data stream' : 'data streams'}`,
    asOf: (time: string) => `as of ${time}`,
    asOfTitle: 'Elasticsearch is asked at most every 5 seconds',
    empty: 'This cluster has no data streams yet.',
    emptySearch: 'No data stream matches the filter.',
    table: 'Data streams',
    columns: {
      name: 'Name',
      status: 'Status',
      generation: 'Generation',
      indices: 'Backing indices',
      size: 'Size',
      docs: 'Docs',
      indexing: 'Indexing/s',
      search: 'Search/s',
      template: 'Template',
      retention: 'Retention',
      last_write: 'Last write',
      actions: 'Actions',
    },
    ratesHint:
      'Documents indexed and search queries per second, summed over the backing indices of the stream, from the same sampled counters as Rates (approximate; they appear after the second refresh, and indexing counts every copy of a document). A backing index that was renamed or restored under another name is not attributed to its stream, so such a stream may show less than it does, or a dash.',
    ratesHintLabel: 'About the rate columns',
    assign: 'Assign indices',
    ilmPolicy: 'ILM policy…',
    ilmPolicyTitle: (name: string) => `Change the ILM policy of all backing indices of ${name}, after a preview of the impact`,
    rollover: 'Roll over',
    rolloverTitle: (name: string) => `Roll over ${name}: create a new write index`,
    remove: 'Delete',
    removeTitle: (name: string) => `Delete ${name} and all its backing indices`,
    assignTitle: (name: string) => `Add existing indices to ${name}`,
    none: EM_DASH,
    hiddenBadge: 'hidden',
    hiddenTitle: 'A hidden or system data stream',
    open: (name: string) => `Open data stream ${name}`,
    exactBytes: (n: number) => `${formatInt(n)} bytes`,
  };

  let { ctx }: { ctx: ClusterContext } = $props();

  const apiBase = untrack(() => ctx.apiBase);
  // A `?q=` in the route (the link of the health check) is the filter; it wins over the remembered one.
  const routeQ = (): string => {
    const r = router.route;
    return r.name === 'cluster' && r.tab === 'datastreams' && !r.arg ? (r.q ?? '') : '';
  };
  let query = $state<DataStreamListQuery>(untrack(() => ({ ...recallQuery(), ...(routeQ() ? { q: routeQ() } : {}) })));
  let lastRouteQ = untrack(routeQ);
  $effect(() => {
    const q = routeQ();
    untrack(() => {
      if (q !== lastRouteQ) {
        lastRouteQ = q;
        if (q) query.q = q;
      }
    });
  });
  let takenAt = $state<number | null>(null);
  let lastWriteLoaded = $state(false);
  let ratesLoaded = $state(false);
  let now = $state(Date.now());

  const list = new WindowedList<DataStreamRow, DataStreamListQuery>({
    query: untrack(() => ({ ...query })),
    fetchPage: async (q, offset, limit, signal) => {
      const w = await api.get<DataStreamWindow>(`${apiBase}/data-streams`, dataStreamParams(q, offset, limit), signal);
      if (!signal.aborted) {
        takenAt = w.taken_at;
        lastWriteLoaded = w.last_write_loaded;
        ratesLoaded = w.rates_loaded;
        now = Date.now();
      }
      return w;
    },
  });

  let unregister: (() => void) | undefined;
  $effect(() => {
    untrack(() => {
      unregister = ctx.register(list, []);
      list.ensureRange(0, 0);
    });
    return () => {
      unregister?.();
      list.destroy();
    };
  });

  $effect(() => {
    const ms = ctx.refreshMs;
    if (ms <= 0 || ctx.live.connection !== 'live') return;
    const id = setInterval(() => {
      if (!document.hidden) list.refresh();
    }, ms);
    return () => clearInterval(id);
  });

  $effect(() => {
    const q = { ...query };
    rememberQuery(q);
    untrack(() => {
      list.setQuery(q, q.q !== list.query.q ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  const columns = $derived.by((): Column[] => {
    const cols: Column[] = [
      { key: 'name', label: TEXT.columns.name, sort: 'name', width: 'minmax(180px, 2fr)' },
      { key: 'status', label: TEXT.columns.status, sort: 'status', width: '88px' },
      { key: 'generation', label: TEXT.columns.generation, sort: 'generation', width: '104px', align: 'right' },
      { key: 'indices', label: TEXT.columns.indices, sort: 'indices', width: '124px', align: 'right' },
      { key: 'size', label: TEXT.columns.size, sort: 'size', width: '88px', align: 'right' },
      { key: 'docs', label: TEXT.columns.docs, sort: 'docs', width: '124px', align: 'right' },
      ...(ratesLoaded
        ? [
            { key: 'indexing', label: TEXT.columns.indexing, sort: 'indexing', width: '104px', align: 'right' as const },
            { key: 'search', label: TEXT.columns.search, sort: 'search', width: '96px', align: 'right' as const },
          ]
        : []),
      { key: 'template', label: TEXT.columns.template, sort: 'template', width: 'minmax(130px, 1.2fr)' },
      { key: 'retention', label: TEXT.columns.retention, sort: 'retention', width: 'minmax(210px, 1.2fr)', fit: true },
    ];
    if (query.lastWrite) cols.push({ key: 'last_write', label: TEXT.columns.last_write, sort: 'last_write', width: '120px' });
    cols.push({ key: 'actions', label: TEXT.columns.actions, exempt: 'Buttons that act on one row, not data', width: '400px' });
    return cols;
  });
  const minWidth = $derived((query.lastWrite ? 1640 : 1500) + (ratesLoaded ? 200 : 0));
  let assigning = $state.raw<DataStreamRow | null>(null);
  let rolling = $state.raw<DataStreamRow | null>(null);
  let policing = $state.raw<DataStreamRow | null>(null);
  let deleting = $state.raw<DataStreamRow | null>(null);

  const onsort = (next: SortState) => Object.assign(query, next);

  const matched = $derived(list.matched);
  const countText = $derived(matched === null ? ' ' : TEXT.count(matched, list.total));
  const asOf = $derived(takenAt === null ? '' : new Date(takenAt).toLocaleTimeString([], { hour12: false }));
  const emptyText = $derived(query.q.trim() === '' ? TEXT.empty : TEXT.emptySearch);
</script>

<div class="toolbar">
  <label class="search">
    <span class="sr">{TEXT.search}</span>
    <input
      type="search"
      placeholder={filterPlaceholder('dataStreams')}
      bind:value={query.q}
      autocomplete="off"
      spellcheck="false"
      data-testid="ds-search"
    />
  </label>
  <Hint text={filterHint('dataStreams')} label={FILTER_HINT_LABEL} />
  <label class="switch">
    <input type="checkbox" bind:checked={query.hidden} data-testid="ds-hidden" />
    <span>{TEXT.hidden}</span>
  </label>
  <label class="switch">
    <input type="checkbox" bind:checked={query.lastWrite} data-testid="ds-last-write" />
    <span>{TEXT.lastWrite}</span>
  </label>
  <Hint text={TEXT.lastWriteHint} label={TEXT.lastWriteHintLabel} />
  {#if ratesLoaded}<Hint text={TEXT.ratesHint} label={TEXT.ratesHintLabel} />{/if}
  <button type="button" onclick={() => { list.refresh(); void ctx.refreshNow(); }}>{TEXT.refresh}</button>
  <Hint text={TEXT.intro} label={TEXT.introLabel} />
  <span class="count" role="status" aria-live="polite" data-testid="ds-count">{countText}</span>
  {#if asOf}<span class="asof" title={TEXT.asOfTitle}>{TEXT.asOf(asOf)}</span>{/if}
</div>

<VirtualTable tableId="datastreams" {list} {columns} sort={query.sort} dir={query.dir} {onsort} label={TEXT.table} {minWidth} {emptyText}>
  {#snippet cell(row: DataStreamRow, col: Column)}
    {#if col.key === 'name'}
      <a class="mono strong name" href={entityHref(ctx.id, 'datastream', row.name)} title={TEXT.open(row.name)} data-testid="ds-open">{row.name}</a>
      {#if row.hidden}<span class="badge" title={TEXT.hiddenTitle}>{TEXT.hiddenBadge}</span>{/if}
    {:else if col.key === 'status'}
      <HealthDot status={row.status} />
    {:else if col.key === 'generation'}
      <span>{formatInt(row.generation)}</span>
    {:else if col.key === 'indices'}
      <span>{formatInt(row.indices)}</span>
    {:else if col.key === 'size'}
      <span class:muted={row.size_bytes === null} title={row.size_bytes === null ? undefined : TEXT.exactBytes(row.size_bytes)}>{formatBytes(row.size_bytes)}</span>
    {:else if col.key === 'docs'}
      <span class:muted={row.docs === null}>{row.docs === null ? TEXT.none : formatInt(row.docs)}</span>
    {:else if col.key === 'indexing'}
      <span class:muted={row.indexing_per_s === null} title={row.indexing_per_s === null ? WAIT_NOTE : undefined} data-testid="ds-indexing">{formatBareRate(row.indexing_per_s)}</span>
    {:else if col.key === 'search'}
      <span class:muted={row.search_per_s === null} title={row.search_per_s === null ? WAIT_NOTE : undefined} data-testid="ds-search-rate">{formatBareRate(row.search_per_s)}</span>
    {:else if col.key === 'template'}
      <span class="mono" class:muted={!row.template} title={row.template ?? undefined}>{#if row.template}<EntityLink cluster={ctx.id} kind="template" name={row.template} testid="ds-template-link" />{:else}{TEXT.none}{/if}</span>
    {:else if col.key === 'retention'}
      {@const r = retentionInfo(row.retention_kind, row.retention, row.ilm_policy)}
      <span class="ret" class:muted={r.kind === 'none'} title={retentionLabel(row.retention_kind, row.retention, row.ilm_policy)}>
        {#if r.badge}<span class="badge ilm">{r.badge}</span>{/if}
        <span class:mono={r.kind === 'ilm'}>{r.text}</span>
      </span>
    {:else if col.key === 'actions'}
      <button type="button" class="act" title={TEXT.assignTitle(row.name)} onclick={() => (assigning = row)} data-testid="ds-assign">{TEXT.assign}</button>
      <button type="button" class="act" title={TEXT.ilmPolicyTitle(row.name)} onclick={() => (policing = row)} data-testid="ds-ilm-policy">{TEXT.ilmPolicy}</button>
      <button type="button" class="act" title={TEXT.rolloverTitle(row.name)} onclick={() => (rolling = row)} data-testid="ds-rollover">{TEXT.rollover}</button>
      <button type="button" class="act danger" title={TEXT.removeTitle(row.name)} onclick={() => (deleting = row)} data-testid="ds-delete">{TEXT.remove}</button>
    {:else if col.key === 'last_write'}
      <span class:muted={!lastWriteLoaded || row.last_write === null} title={lastWriteLoaded && row.last_write !== null ? formatDateTime(row.last_write) : undefined}>
        {lastWriteCell(lastWriteLoaded, row.last_write, now)}
      </span>
    {/if}
  {/snippet}
</VirtualTable>

{#if policing}
  <IlmBulkDialog
    {ctx}
    target={{ data_stream: policing.name }}
    count={policing.indices}
    onclose={() => (policing = null)}
    ondone={() => {
      list.refresh();
    }}
  />
{/if}

{#if rolling}
  <DataStreamRolloverDialog
    apiBase={ctx.apiBase}
    stream={rolling.name}
    onclose={() => (rolling = null)}
    ondone={() => {
      list.refresh();
      void ctx.refreshNow();
    }}
  />
{/if}

{#if deleting}
  <DataStreamDeleteDialog
    apiBase={ctx.apiBase}
    stream={deleting.name}
    indices={deleting.indices}
    docs={deleting.docs}
    sizeBytes={deleting.size_bytes}
    onclose={() => (deleting = null)}
    ondone={() => {
      list.refresh();
      void ctx.refreshNow();
    }}
  />
{/if}

{#if assigning}
  <DataStreamAssignDialog
    apiBase={ctx.apiBase}
    stream={assigning.name}
    policy={assigning.ilm_policy}
    onclose={() => (assigning = null)}
    ondone={() => {
      list.refresh();
      void ctx.refreshNow();
    }}
  />
{/if}

<style>
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .search input {
    width: 400px;
    max-width: 100%;
  }
  .switch {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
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
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .strong {
    font-weight: 600;
  }
  .name {
    color: var(--accent);
    text-decoration: none;
  }
  .name:hover {
    text-decoration: underline;
  }
  .muted {
    color: var(--text-muted);
  }
  .ret {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .badge {
    margin-left: 6px;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: none;
    font-size: 11px;
    line-height: 16px;
    color: var(--text-muted);
  }
  .ret .badge {
    margin-left: 0;
  }
  .badge.ilm {
    color: var(--accent);
    border-color: color-mix(in srgb, var(--accent) 50%, var(--border));
  }
  .act {
    padding: 1px 8px;
    font-size: 12.5px;
  }
  .act.danger {
    color: var(--error);
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
