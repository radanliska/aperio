<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { DataStreamRatesResponse } from '../api-types/DataStreamRatesResponse';
  import type { IndexRatesResponse } from '../api-types/IndexRatesResponse';
  import type { RatesResponse } from '../api-types/RatesResponse';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import { pageRange } from '../lib/opsinsight';
  import {
    buildBusiestQuery,
    buildNodesQuery,
    busiestPath,
    deviationWord,
    formatDeleteRate,
    formatDeviation,
    formatDocsRate,
    formatGetRate,
    formatQueryRate,
    formatShare,
    initialBusiestState,
    initialNodeRatesState,
    maxRate,
    RATES_SUB_KEY,
    RATES_SUBS,
    rateBarWidth,
    rateSortKind,
    rateSparkText,
    rateSparkline,
    resolveRatesSub,
    sampleNote,
    seriesOf,
    windowText,
    type BusiestState,
    type NodeRateSortKey,
    type NodeRatesState,
    type RateScope,
    type RateSortKey,
    type RatesSub,
  } from '../lib/rates';
  import { clusterHash } from '../lib/route';
  import { loadSub, saveSub } from '../lib/subtabs';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';
  import SubTabs from './SubTabs.svelte';

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Loading the rates…',
    hint: 'Rates are approximations: the server compares the counters of Elasticsearch between two samples, and it samples only while someone has this page (or an index, node, or overview chip) open. They are averaged over about the last 30 seconds. Elasticsearch gives the indexing counters of an index as one total, so the split between primary and replica copies is not available: indexing counts every copy of a document. Only the top 100 indices or data streams are listed; use the name filter to find one.',
    hintLabel: 'About rates',
    totals: 'Cluster totals',
    sections: 'Rates sections',
    nodes: 'Nodes',
    indices: 'Indices',
    nodesTable: 'Rates per node',
    busiestTable: 'Busiest indices and data streams by rate',
    scope: 'What to list',
    filter: 'Name contains',
    filterNodes: 'Filter nodes by name',
    prev: 'Previous',
    next: 'Next',
    cols: { node: 'Node', indexing: 'Indexing', share: 'Share of indexing', deviation: 'Compared to average', search: 'Search', name: 'Name', docs: 'Documents', size: 'Size', backing: 'Backing indices' },
    emptyNodes: 'No node reported counters.',
    emptyNodesFiltered: 'No node matches the name filter.',
    emptyBusiest: 'No index with an indexing or search rate above zero in the current window.',
    emptyFiltered: 'No index matches the name filter.',
    waiting: 'The busiest list appears after the second refresh.',
    truncated: 'The cluster has more indices than the server keeps counters for; some are missing.',
    cards: { indexing: 'Indexing', search: 'Search queries', get: 'Get requests', delete: 'Deletes' },
    scopes: [
      { id: 'indices' as RateScope, label: 'Indices' },
      { id: 'datastreams' as RateScope, label: 'Data streams' },
    ],
    shown: (n: number, matching: number) => (matching > n ? `Top ${formatInt(n)} of ${formatInt(matching)}` : `${formatInt(n)} shown`),
    nodeCount: (n: number, total: number) => `${formatInt(n)}${n !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'node' : 'nodes'}`,
  };

  const NODE_PAGE = 50;

  let { ctx, apiBase, sub }: { ctx: ClusterContext; apiBase: string; sub?: string } = $props();

  // ---- sections: the route names one, else the one used last
  let remembered = $state<string | null>(loadSub(RATES_SUB_KEY));
  const subTab = $derived<RatesSub>(resolveRatesSub(sub, remembered));
  const subLinks = $derived(
    RATES_SUBS.map((id) => ({ id, label: id === 'nodes' ? TEXT.nodes : TEXT.indices, href: clusterHash(ctx.id, 'ops', 'rates', id) })),
  );
  function pickSub(id: string): void {
    remembered = id;
    saveSub(RATES_SUB_KEY, id);
  }
  // A section in the URL (a link, the back button) becomes the default of the next visit.
  $effect(() => {
    if (sub === 'nodes' || sub === 'indices') pickSub(sub);
  });

  // ---- cluster and nodes
  let data = $state.raw<RatesResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | null = null;
  let nodeOffset = $state(0);
  let nq = $state<NodeRatesState>(initialNodeRatesState());
  let nodeText = $state('');
  let nodeTimer: ReturnType<typeof setTimeout> | undefined;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<RatesResponse>(`${apiBase}/rates`, buildNodesQuery(nq), mine.signal);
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

  function changeNodes(patch: Partial<NodeRatesState>): void {
    nq = { ...nq, ...patch };
    nodeOffset = 0;
    void load();
  }

  function onNodeName(): void {
    clearTimeout(nodeTimer);
    nodeTimer = setTimeout(() => changeNodes({ q: nodeText }), 300);
  }

  // ---- busiest indices and data streams (asked for only while the Indices section is open)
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
    if (b.scope === 'indices' && b.sort === 'backing') b = { ...b, sort: 'indexing', dir: 'desc' };
    void loadBusiest();
  }

  function onName(): void {
    clearTimeout(nameTimer);
    nameTimer = setTimeout(() => changeBusiest({ q: nameText }), 300);
  }

  function refreshAll(): void {
    void load();
    if (subTab === 'indices') void loadBusiest();
  }

  $effect(() => {
    untrack(() => void load());
    return () => {
      controller?.abort();
      busyController?.abort();
      clearTimeout(nodeTimer);
      clearTimeout(nameTimer);
    };
  });
  // The Indices section loads when it opens; a hidden one makes no request.
  $effect(() => {
    if (subTab === 'indices') untrack(() => void loadBusiest());
    else untrack(() => busyController?.abort());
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
  const busyIndexingMax = $derived(maxRate(busy?.rows.map((r) => r.indexing_per_s) ?? []));
  const busySearchMax = $derived(maxRate(busy?.rows.map((r) => r.search_per_s) ?? []));
  const nodeFiltered = $derived(nq.q.trim() !== '');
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
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}

    <h2 class="sr-only">{TEXT.totals}</h2>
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
  {/if}

  <SubTabs label={TEXT.sections} tabs={subLinks} current={subTab} testid="rates-sub" onpick={pickSub} />

  {#if subTab === 'nodes'}
    <section data-testid="rates-section-nodes" aria-label={TEXT.nodes}>
      <div class="toolbar" data-testid="rates-nodes-toolbar">
        <label class="search">
          <span class="sr">{TEXT.filterNodes}</span>
          <input
            type="search"
            placeholder={filterPlaceholder('rates')}
            bind:value={nodeText}
            oninput={onNodeName}
            autocomplete="off"
            spellcheck="false"
            data-testid="rates-node-filter"
          />
        </label>
        <Hint text={filterHint('rates')} label={FILTER_HINT_LABEL} />
        {#if data}<span class="grow count" role="status" data-testid="rates-node-count">{TEXT.nodeCount(data.nodes.length, data.nodes_total)}</span>{/if}
      </div>
      {#if data}
        {#if data.nodes.length === 0}
          <p class="state" data-testid="rates-nodes-empty">{nodeFiltered && data.nodes_total > 0 ? TEXT.emptyNodesFiltered : TEXT.emptyNodes}</p>
        {:else}
          <div class="scroll">
            <table use:resizableTable={{ id: 'rates.nodes' }} aria-label={TEXT.nodesTable} data-testid="rates-nodes">
              <thead>
                <tr>
                  <SortTh label={TEXT.cols.node} key="name" sort={nq.sort} dir={nq.dir} kind="text" onsort={(n) => changeNodes({ sort: n.sort as NodeRateSortKey, dir: n.dir })} />
                  <SortTh label={TEXT.cols.indexing} key="indexing" sort={nq.sort} dir={nq.dir} kind="number" onsort={(n) => changeNodes({ sort: n.sort as NodeRateSortKey, dir: n.dir })} />
                  <SortTh label={TEXT.cols.search} key="search" sort={nq.sort} dir={nq.dir} kind="number" onsort={(n) => changeNodes({ sort: n.sort as NodeRateSortKey, dir: n.dir })} />
                  <SortTh label={TEXT.cols.share} key="share" sort={nq.sort} dir={nq.dir} kind="number" onsort={(n) => changeNodes({ sort: n.sort as NodeRateSortKey, dir: n.dir })} />
                  <SortTh label={TEXT.cols.deviation} key="deviation" sort={nq.sort} dir={nq.dir} kind="number" onsort={(n) => changeNodes({ sort: n.sort as NodeRateSortKey, dir: n.dir })} />
                </tr>
              </thead>
              <tbody>
                {#each nodeWindow as n (n.node)}
                  <tr data-testid="rates-node-row">
                    <td><EntityLink cluster={ctx.id} kind="node" name={n.node} /></td>
                    <td class="ratecell">
                      <div class="bar" aria-hidden="true"><span class="fill" style:width="{rateBarWidth(n.indexing_per_s, nodeMax)}%"></span></div>
                      <span class="rv">{formatDocsRate(n.indexing_per_s)}</span>
                    </td>
                    <td class="num">{formatQueryRate(n.search_per_s)}</td>
                    <td class="num">{formatShare(n.indexing_share_percent)}</td>
                    <td class="num">
                      {formatDeviation(n.indexing_deviation_percent)}
                      <span class="sr"> ({deviationWord(n.indexing_deviation_percent)})</span>
                    </td>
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
    </section>
  {:else}
    <section data-testid="rates-section-indices" aria-label={TEXT.indices}>
      <div class="toolbar" data-testid="busiest-toolbar">
        <div class="seg" role="group" aria-label={TEXT.scope}>
          {#each TEXT.scopes as s (s.id)}
            <button type="button" class="segbtn" aria-pressed={b.scope === s.id} data-testid="busiest-scope-{s.id}" onclick={() => changeBusiest({ scope: s.id })}>{s.label}</button>
          {/each}
        </div>
        <label>
          {TEXT.filter}
          <input type="search" placeholder={filterPlaceholder('rates')} bind:value={nameText} oninput={onName} data-testid="busiest-name" />
        </label>
        <Hint text={filterHint('rates')} label={FILTER_HINT_LABEL} />
        {#if busy && busy.ready}<span class="grow" role="status">{TEXT.shown(busy.rows.length, busy.matching)}</span>{/if}
      </div>

      {#if busyError && !busy}
        <ErrorView error={busyError} onretry={() => void loadBusiest()} />
      {:else if !busy}
        <div class="state"><Loading text={TEXT.loading} /></div>
      {:else}
        {#if busyError}<ErrorView error={busyError} compact onretry={() => void loadBusiest()} />{/if}
        {#if busy.truncated}<p class="note">{TEXT.truncated}</p>{/if}
        {#if !busy.ready}
          <p class="state" data-testid="busiest-waiting">{TEXT.waiting}</p>
        {:else if busy.rows.length === 0}
          <p class="state" data-testid="busiest-empty">{b.q.trim() ? TEXT.emptyFiltered : TEXT.emptyBusiest}</p>
        {:else}
          <div class="scroll">
            <table use:resizableTable={{ id: 'rates.busiest' }} aria-label={TEXT.busiestTable} data-testid="busiest-table">
              <thead>
                <tr>
                  <SortTh label={TEXT.cols.name} key="name" sort={b.sort} dir={b.dir} kind={rateSortKind('name')} onsort={(n) => changeBusiest({ sort: n.sort as RateSortKey, dir: n.dir })} />
                  <SortTh label={TEXT.cols.indexing} key="indexing" sort={b.sort} dir={b.dir} kind="number" onsort={(n) => changeBusiest({ sort: n.sort as RateSortKey, dir: n.dir })} />
                  <SortTh label={TEXT.cols.search} key="search" sort={b.sort} dir={b.dir} kind="number" onsort={(n) => changeBusiest({ sort: n.sort as RateSortKey, dir: n.dir })} />
                  {#if busyScope === 'datastreams'}
                    <SortTh label={TEXT.cols.backing} key="backing" sort={b.sort} dir={b.dir} kind="number" onsort={(n) => changeBusiest({ sort: n.sort as RateSortKey, dir: n.dir })} />
                  {/if}
                  <SortTh label={TEXT.cols.docs} key="docs" sort={b.sort} dir={b.dir} kind="number" onsort={(n) => changeBusiest({ sort: n.sort as RateSortKey, dir: n.dir })} />
                  <SortTh label={TEXT.cols.size} key="size" sort={b.sort} dir={b.dir} kind="number" onsort={(n) => changeBusiest({ sort: n.sort as RateSortKey, dir: n.dir })} />
                </tr>
              </thead>
              <tbody>
                {#each busy.rows as r (('index' in r ? r.index : r.data_stream))}
                  {@const name = 'index' in r ? r.index : r.data_stream}
                  <tr data-testid="busiest-row">
                    <td class="mono"><a href={entityHref(ctx.id, busyScope === 'datastreams' ? 'datastream' : 'index', name)}>{name}</a></td>
                    <td class="ratecell">
                      <div class="bar" aria-hidden="true"><span class="fill" style:width="{rateBarWidth(r.indexing_per_s, busyIndexingMax)}%"></span></div>
                      <span class="rv">{formatDocsRate(r.indexing_per_s)}</span>
                    </td>
                    <td class="ratecell">
                      <div class="bar" aria-hidden="true"><span class="fill" style:width="{rateBarWidth(r.search_per_s, busySearchMax)}%"></span></div>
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
    </section>
  {/if}
</div>

<style>
  section {
    min-width: 0;
  }
  .panel {
    display: flex;
    flex-direction: column;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
  .count {
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .search input {
    width: 340px;
    max-width: 100%;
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
  }
  .scroll {
    overflow-x: auto;
  }
</style>
