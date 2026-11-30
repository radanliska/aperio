<script lang="ts">
  import { untrack } from 'svelte';
  import type { DataStreamRatesResponse } from '../api-types/DataStreamRatesResponse';
  import type { IndexRatesResponse } from '../api-types/IndexRatesResponse';
  import type { RatesResponse } from '../api-types/RatesResponse';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import { ariaSort, pageRange } from '../lib/opsinsight';
  import {
    BUSIEST_LIMIT,
    buildBusiestQuery,
    busiestPath,
    deviationWord,
    formatDeleteRate,
    formatDeviation,
    formatDocsRate,
    formatGetRate,
    formatQueryRate,
    formatShare,
    initialBusiestState,
    maxRate,
    rateBarWidth,
    rateSparkText,
    rateSparkline,
    sampleNote,
    seriesOf,
    windowText,
    type BusiestState,
    type RateScope,
    type RateSortKey,
  } from '../lib/rates';
  import { clusterHash } from '../lib/route';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Loading the rates…',
    hint: 'Rates are approximations: the server compares the counters of Elasticsearch between two samples, and it samples only while someone has this page (or an index, node, or overview chip) open. They are averaged over about the last 30 seconds. Elasticsearch gives the indexing counters of an index as one total, so the split between primary and replica copies is not available: indexing counts every copy of a document. Only the top 100 are listed; use the name filter to find one.',
    hintLabel: 'About rates',
    totals: 'Cluster totals',
    nodes: 'Nodes',
    nodesTable: 'Rates per node',
    busiest: 'Busiest',
    busiestTable: 'Busiest indices and data streams by rate',
    scope: 'What to list',
    sortBy: 'Sort by',
    filter: 'Name contains',
    filterPlaceholder: 'Filter by name',
    prev: 'Previous',
    next: 'Next',
    cols: { node: 'Node', indexing: 'Indexing', share: 'Share of indexing', deviation: 'Compared to average', search: 'Search', name: 'Name', docs: 'Documents', size: 'Size', backing: 'Backing indices' },
    emptyNodes: 'No node reported counters.',
    emptyBusiest: 'No index with an indexing or search rate above zero in the current window.',
    emptyFiltered: 'No index matches the name filter.',
    waiting: 'The busiest list appears after the second refresh.',
    truncated: 'The cluster has more indices than the server keeps counters for; some are missing.',
    cards: { indexing: 'Indexing', search: 'Search queries', get: 'Get requests', delete: 'Deletes' },
    scopes: [
      { id: 'indices' as RateScope, label: 'Indices' },
      { id: 'datastreams' as RateScope, label: 'Data streams' },
    ],
    sorts: [
      { id: 'indexing' as RateSortKey, label: 'Indexing' },
      { id: 'search' as RateSortKey, label: 'Search' },
    ],
    shown: (n: number, matching: number) => (matching > n ? `Top ${formatInt(n)} of ${formatInt(matching)}` : `${formatInt(n)} shown`),
  };

  const NODE_PAGE = 50;

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  // ---- cluster and nodes
  let data = $state.raw<RatesResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | null = null;
  let nodeOffset = $state(0);

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<RatesResponse>(`${apiBase}/rates`, undefined, mine.signal);
      if (controller !== mine) return;
      data = r;
      error = null;
      if (nodeOffset >= r.nodes.length) nodeOffset = 0;
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) loading = false;
    }
  }

  // ---- busiest indices and data streams
  let b = $state<BusiestState>(initialBusiestState());
  let busy = $state.raw<IndexRatesResponse | DataStreamRatesResponse | null>(null);
  let busyScope = $state<RateScope>('indices');
  let busyError = $state<unknown>(null);
  let busyLoading = $state(false);
  let busyController: AbortController | null = null;
  let nameText = $state('');
  let nameTimer: ReturnType<typeof setTimeout> | undefined;

  async function loadBusiest(): Promise<void> {
    busyController?.abort();
    const mine = new AbortController();
    busyController = mine;
    busyLoading = true;
    const scope = b.scope;
    try {
      const r = await api.get<IndexRatesResponse | DataStreamRatesResponse>(`${apiBase}/${busiestPath(scope)}`, buildBusiestQuery(b), mine.signal);
      if (busyController !== mine) return;
      busy = r;
      busyScope = scope;
      busyError = null;
    } catch (e) {
      if (mine.signal.aborted) return;
      busyError = e;
    } finally {
      if (busyController === mine) busyLoading = false;
    }
  }

  function changeBusiest(patch: Partial<BusiestState>): void {
    b = { ...b, ...patch };
    void loadBusiest();
  }

  function onName(): void {
    clearTimeout(nameTimer);
    nameTimer = setTimeout(() => changeBusiest({ q: nameText }), 300);
  }

  function refreshAll(): void {
    void load();
    void loadBusiest();
  }

  $effect(() => {
    untrack(() => refreshAll());
    return () => {
      controller?.abort();
      busyController?.abort();
      clearTimeout(nameTimer);
    };
  });
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => refreshAll(), 2000));

  const cards = $derived(
    data
      ? [
          { id: 'indexing', label: TEXT.cards.indexing, value: data.totals.indexing_per_s, key: 'indexing_per_s' as const, unit: 'docs', fmt: formatDocsRate },
          { id: 'search', label: TEXT.cards.search, value: data.totals.search_per_s, key: 'search_per_s' as const, unit: 'queries', fmt: formatQueryRate },
          { id: 'get', label: TEXT.cards.get, value: data.totals.get_per_s, key: 'get_per_s' as const, unit: 'gets', fmt: formatGetRate },
          { id: 'delete', label: TEXT.cards.delete, value: data.totals.delete_per_s, key: 'delete_per_s' as const, unit: 'deletes', fmt: formatDeleteRate },
        ]
      : [],
  );
  const nodeMax = $derived(maxRate(data?.nodes.map((n) => n.indexing_per_s) ?? []));
  const nodeWindow = $derived(data ? data.nodes.slice(nodeOffset, nodeOffset + NODE_PAGE) : []);
  const busyMax = $derived(maxRate(busy?.rows.map((r) => (b.sort === 'indexing' ? r.indexing_per_s : r.search_per_s)) ?? []));
  const busySort = $derived({ sort: b.sort, dir: 'desc' as const });
</script>

<div class="panel" data-testid="rates-panel">
  <div class="toolbar">
    <button type="button" onclick={refreshAll} disabled={loading}>{TEXT.refresh}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data}<span class="grow" role="status">{windowText(data.sample_count < 2 ? null : data.window_s)}</span>{/if}
  </div>
  {#if data && sampleNote(data.sample_count)}<p class="note" data-testid="rates-wait-note">{sampleNote(data.sample_count)}</p>{/if}

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <p class="state" role="status">{TEXT.loading}</p>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}

    <h2 class="sec">{TEXT.totals}</h2>
    <ul class="cards" aria-label={TEXT.totals} data-testid="rates-cards">
      {#each cards as c (c.id)}
        {@const series = seriesOf(data.history, c.key)}
        {@const sp = rateSparkline(series, 140, 30)}
        <li class="card" data-testid="rates-card-{c.id}">
          <div class="label">{c.label}</div>
          <div class="value">{c.fmt(c.value)}</div>
          <svg class="spark" viewBox="0 0 140 30" width="140" height="30" role="img" aria-label={rateSparkText(c.label, series, c.unit)}>
            {#each sp.lines as l (l)}<polyline points={l} fill="none" stroke="var(--accent)" stroke-width="1.5" />{/each}
            {#each sp.dots as d (d.x)}<circle cx={d.x} cy={d.y} r="1.8" fill="var(--accent)" />{/each}
            {#if sp.lines.length === 0 && sp.dots.length === 0}<line x1="2" y1="28" x2="138" y2="28" stroke="var(--border)" />{/if}
          </svg>
        </li>
      {/each}
    </ul>

    <h2 class="sec">{TEXT.nodes}</h2>
    {#if data.nodes.length === 0}
      <p class="state">{TEXT.emptyNodes}</p>
    {:else}
      <div class="scroll">
        <table aria-label={TEXT.nodesTable} data-testid="rates-nodes">
          <thead>
            <tr>
              <th scope="col">{TEXT.cols.node}</th>
              <th scope="col">{TEXT.cols.indexing}</th>
              <th scope="col" class="num">{TEXT.cols.share}</th>
              <th scope="col" class="num">{TEXT.cols.deviation}</th>
              <th scope="col" class="num">{TEXT.cols.search}</th>
            </tr>
          </thead>
          <tbody>
            {#each nodeWindow as n (n.node)}
              <tr data-testid="rates-node-row">
                <td><a href={clusterHash(ctx.id, 'node', n.node)}>{n.node}</a></td>
                <td class="ratecell">
                  <div class="bar" aria-hidden="true"><span class="fill" style:width="{rateBarWidth(n.indexing_per_s, nodeMax)}%"></span></div>
                  <span class="rv">{formatDocsRate(n.indexing_per_s)}</span>
                </td>
                <td class="num">{formatShare(n.indexing_share_percent)}</td>
                <td class="num">
                  {formatDeviation(n.indexing_deviation_percent)}
                  <span class="sr"> ({deviationWord(n.indexing_deviation_percent)})</span>
                </td>
                <td class="num">{formatQueryRate(n.search_per_s)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if data.nodes.length > NODE_PAGE}
        <div class="pager">
          <button type="button" onclick={() => (nodeOffset = Math.max(0, nodeOffset - NODE_PAGE))} disabled={nodeOffset === 0}>{TEXT.prev}</button>
          <span role="status">{pageRange(nodeOffset, nodeWindow.length, data.nodes.length)}</span>
          <button type="button" onclick={() => (nodeOffset += NODE_PAGE)} disabled={nodeOffset + NODE_PAGE >= data.nodes.length}>{TEXT.next}</button>
        </div>
      {/if}
    {/if}
  {/if}

  <h2 class="sec">{TEXT.busiest}</h2>
  <div class="toolbar" data-testid="busiest-toolbar">
    <div class="seg" role="group" aria-label={TEXT.scope}>
      {#each TEXT.scopes as s (s.id)}
        <button type="button" class="segbtn" aria-pressed={b.scope === s.id} data-testid="busiest-scope-{s.id}" onclick={() => changeBusiest({ scope: s.id })}>{s.label}</button>
      {/each}
    </div>
    <div class="seg" role="group" aria-label={TEXT.sortBy}>
      {#each TEXT.sorts as s (s.id)}
        <button type="button" class="segbtn" aria-pressed={b.sort === s.id} data-testid="busiest-sort-{s.id}" onclick={() => changeBusiest({ sort: s.id })}>{s.label}</button>
      {/each}
    </div>
    <label>
      {TEXT.filter}
      <input type="search" placeholder={TEXT.filterPlaceholder} bind:value={nameText} oninput={onName} data-testid="busiest-name" />
    </label>
    {#if busy && busy.ready}<span class="grow" role="status">{TEXT.shown(busy.rows.length, busy.matching)}</span>{/if}
  </div>

  {#if busyError && !busy}
    <ErrorView error={busyError} onretry={() => void loadBusiest()} />
  {:else if !busy}
    <p class="state" role="status">{TEXT.loading}</p>
  {:else}
    {#if busyError}<ErrorView error={busyError} compact onretry={() => void loadBusiest()} />{/if}
    {#if busy.truncated}<p class="note">{TEXT.truncated}</p>{/if}
    {#if !busy.ready}
      <p class="state" data-testid="busiest-waiting">{TEXT.waiting}</p>
    {:else if busy.rows.length === 0}
      <p class="state" data-testid="busiest-empty">{b.q.trim() ? TEXT.emptyFiltered : TEXT.emptyBusiest}</p>
    {:else}
      <div class="scroll">
        <table aria-label={TEXT.busiestTable} data-testid="busiest-table">
          <thead>
            <tr>
              <th scope="col">{TEXT.cols.name}</th>
              <th scope="col" aria-sort={ariaSort(busySort, 'indexing')}>{TEXT.cols.indexing}</th>
              <th scope="col" aria-sort={ariaSort(busySort, 'search')}>{TEXT.cols.search}</th>
              {#if busyScope === 'datastreams'}<th scope="col" class="num">{TEXT.cols.backing}</th>{/if}
              <th scope="col" class="num">{TEXT.cols.docs}</th>
              <th scope="col" class="num">{TEXT.cols.size}</th>
            </tr>
          </thead>
          <tbody>
            {#each busy.rows as r (('index' in r ? r.index : r.data_stream))}
              {@const name = 'index' in r ? r.index : r.data_stream}
              <tr data-testid="busiest-row">
                <td class="mono"><a href={clusterHash(ctx.id, busyScope === 'datastreams' ? 'datastreams' : 'index', name)}>{name}</a></td>
                <td class="ratecell">
                  <div class="bar" aria-hidden="true"><span class="fill" style:width="{b.sort === 'indexing' ? rateBarWidth(r.indexing_per_s, busyMax) : 0}%"></span></div>
                  <span class="rv">{formatDocsRate(r.indexing_per_s)}</span>
                </td>
                <td class="ratecell">
                  <div class="bar" aria-hidden="true"><span class="fill" style:width="{b.sort === 'search' ? rateBarWidth(r.search_per_s, busyMax) : 0}%"></span></div>
                  <span class="rv">{formatQueryRate(r.search_per_s)}</span>
                </td>
                {#if 'backing_indices' in r}<td class="num">{formatInt(r.backing_indices)}</td>{/if}
                <td class="num">{r.docs === null ? EM_DASH : formatInt(r.docs)}</td>
                <td class="num">{r.size_bytes === null ? EM_DASH : formatBytes(r.size_bytes)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
  }
  .sec {
    margin: 10px 16px 0;
    font-size: 15px;
  }
  .cards {
    list-style: none;
    margin: 0;
    padding: 8px 16px;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 190px), 1fr));
    gap: 10px;
  }
  .card {
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    padding: 8px 12px;
  }
  .label {
    font-size: 12px;
    color: var(--text-muted);
  }
  .value {
    font-size: 18px;
    font-variant-numeric: tabular-nums;
    font-weight: 600;
  }
  .spark {
    display: block;
    max-width: 100%;
  }
  .ratecell {
    min-width: 170px;
  }
  .bar {
    height: 6px;
    background: var(--bar-bg);
    border-radius: 3px;
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .rv {
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
  }
  .seg {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
  }
  .segbtn {
    border: 0;
    border-radius: 0;
    padding: 3px 14px;
    background: var(--surface);
  }
  .segbtn + .segbtn {
    border-left: 1px solid var(--border);
  }
  .segbtn[aria-pressed='true'] {
    background: var(--accent-soft);
    color: var(--text);
    font-weight: 600;
    box-shadow: inset 0 -2px 0 var(--accent);
  }
  @media (max-width: 700px) {
    .cards {
      padding: 8px;
    }
    .sec {
      margin-left: 8px;
    }
  }
</style>
