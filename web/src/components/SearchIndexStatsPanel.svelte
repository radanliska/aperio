<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import { onDestroy, untrack } from 'svelte';
  import type { SearchIndexStatsResponse } from '../api-types/SearchIndexStatsResponse';
  import { api } from '../lib/api';
  import { WorkLoad } from '../lib/workprogress.svelte';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatBytes, formatInt } from '../lib/format';
  import { formatDuration } from '../lib/opsinsight';
  import type { SortState } from '../lib/sorting';
  import { TableSort } from '../lib/tablesort.svelte';
  import type { SearchNodeRow } from '../api-types/SearchNodeRow';
  import { clusterHash } from '../lib/route';
  import {
    buildIndexStatsQuery,
    formatAvgMs,
    formatHitRatio,
    hitRatioWord,
    initialIndexStatsState,
    type IndexSortKey,
    type IndexStatsState,
  } from '../lib/searchanalysis';
  import ErrorView from './ErrorView.svelte';
  import LoadProgress from './LoadProgress.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Loading the search counters…',
    hint: 'These are counters of Elasticsearch, totals since the shards or nodes started, so the average time per query is a lifetime average and a freshly restarted node starts again from zero. A query here is one shard request (the query phase), not one search. Only the top 100 indices are listed; use the name filter to find one.',
    hintLabel: 'About search counters',
    sortBy: 'Sort by',
    filter: 'Name contains',
    indices: 'Indices',
    nodes: 'Nodes',
    indicesTable: 'Search counters per index',
    nodesTable: 'Search caches per node',
    cols: { index: 'Index', avg: 'Avg query', queries: 'Queries', queryTime: 'Query time', fetches: 'Fetches', fetchTime: 'Fetch time', scrolls: 'Scrolls', contexts: 'Open contexts' },
    nodeCols: { node: 'Node', avg: 'Avg query', contexts: 'Open contexts', qc: 'Query cache hit ratio', qcEv: 'Query cache evictions', rc: 'Request cache hit ratio', rcEv: 'Request cache evictions', fd: 'Fielddata', fdEv: 'Fielddata evictions' },
    empty: 'No index has search counters to show.',
    emptyFiltered: 'No index matches the name filter.',
    truncated: 'The cluster has more indices than the server keeps counters for; some are missing.',
    nodesError: (m: string) => `The node statistics could not be read: ${m}`,
    shown: (n: number, matching: number) => (matching > n ? `Top ${formatInt(n)} of ${formatInt(matching)}` : `${formatInt(n)} shown`),
  };

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  let q = $state<IndexStatsState>(initialIndexStatsState());
  // The node table lists every node: it sorts in the browser.
  const nodeSort = new TableSort({ sort: 'node', dir: 'asc' });
  const nodeValue = (n: SearchNodeRow, k: string): string | number | null =>
    k === 'node' ? n.node : k === 'avg' ? n.avg_query_ms : k === 'contexts' ? n.open_contexts : k === 'qc' ? n.query_cache_hit_percent : k === 'qcEv' ? n.query_cache_evictions : k === 'rc' ? n.request_cache_hit_percent : k === 'rcEv' ? n.request_cache_evictions : k === 'fd' ? n.fielddata_bytes : n.fielddata_evictions;
  let nameText = $state('');
  let data = $state.raw<SearchIndexStatsResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | null = null;
  const work = new WorkLoad();
  onDestroy(() => work.stop());
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await work.run<SearchIndexStatsResponse>(`${apiBase}/searchanalysis/indices`, buildIndexStatsQuery(q), mine.signal);
      if (controller !== mine) return;
      data = r;
      error = null;
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) loading = false;
    }
  }

  function setSort(next: SortState): void {
    q = { ...q, sort: next.sort as IndexSortKey, dir: next.dir };
    void load();
  }

  function onName(): void {
    clearTimeout(timer);
    timer = setTimeout(() => {
      q = { ...q, q: nameText };
      void load();
    }, 300);
  }

  $effect(() => {
    untrack(() => void load());
    return () => {
      controller?.abort();
      clearTimeout(timer);
    };
  });
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void load(), 5000));
</script>

<div class="panel" data-testid="searchstats-panel">
  <div class="toolbar">
    <button type="button" onclick={() => void load()} disabled={loading}>{TEXT.refresh}</button>
    <label>
      {TEXT.filter}
      <input type="search" placeholder={filterPlaceholder('searchStats')} bind:value={nameText} oninput={onName} data-testid="searchstats-name" />
    </label>
    <Hint text={filterHint('searchStats')} label={FILTER_HINT_LABEL} />
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data}<span class="grow" role="status">{TEXT.shown(data.rows.length, data.matching)}</span>{/if}
  </div>

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <LoadProgress load={work} label="Progress of the search statistics" fallback={TEXT.loading} />
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    {#if data.truncated}<p class="note">{TEXT.truncated}</p>{/if}

    <h2 class="sec">{TEXT.indices}</h2>
    {#if data.rows.length === 0}
      <p class="state" data-testid="searchstats-empty">{q.q.trim() ? TEXT.emptyFiltered : TEXT.empty}</p>
    {:else}
      <div class="scroll">
        <table use:resizableTable={{ id: 'search.stats.indices' }} aria-label={TEXT.indicesTable} data-testid="searchstats-table">
          <thead>
            <tr>
              <SortTh label={TEXT.cols.index} key="index" sort={q.sort} dir={q.dir} onsort={setSort} />
              <SortTh label={TEXT.cols.avg} key="avg_ms" kind="number" sort={q.sort} dir={q.dir} onsort={setSort} />
              <SortTh label={TEXT.cols.queries} key="queries" kind="number" sort={q.sort} dir={q.dir} onsort={setSort} />
              <SortTh label={TEXT.cols.queryTime} key="query_ms" kind="number" sort={q.sort} dir={q.dir} onsort={setSort} />
              <SortTh label={TEXT.cols.fetches} key="fetches" kind="number" sort={q.sort} dir={q.dir} onsort={setSort} />
              <SortTh label={TEXT.cols.fetchTime} key="fetch_ms" kind="number" sort={q.sort} dir={q.dir} onsort={setSort} />
              <SortTh label={TEXT.cols.scrolls} key="scrolls" kind="number" sort={q.sort} dir={q.dir} onsort={setSort} />
              <SortTh label={TEXT.cols.contexts} key="open_contexts" kind="number" sort={q.sort} dir={q.dir} onsort={setSort} />
            </tr>
          </thead>
          <tbody>
            {#each data.rows as r (r.index)}
              <tr data-testid="searchstats-row">
                <td class="mono wrap"><EntityLink cluster={ctx.id} kind="index" name={r.index} /></td>
                <td class="num">{formatAvgMs(r.avg_query_ms)}</td>
                <td class="num">{formatInt(r.queries)}</td>
                <td class="num">{formatDuration(r.query_ms)}</td>
                <td class="num">{formatInt(r.fetches)}</td>
                <td class="num">{formatDuration(r.fetch_ms)}</td>
                <td class="num">{formatInt(r.scrolls)}</td>
                <td class="num">{formatInt(r.open_contexts)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}

    <h2 class="sec">{TEXT.nodes}</h2>
    {#if data.nodes === null}
      <p class="note" role="status" data-testid="searchstats-nodes-error">{TEXT.nodesError(data.nodes_error ?? '')}</p>
    {:else}
      <div class="scroll">
        <table use:resizableTable={{ id: 'search.stats.nodes' }} aria-label={TEXT.nodesTable} data-testid="searchstats-nodes">
          <thead>
            <tr>
              <SortTh label={TEXT.nodeCols.node} {...nodeSort.col('node')} />
              <SortTh label={TEXT.nodeCols.avg} {...nodeSort.col('avg', 'number')} />
              <SortTh label={TEXT.nodeCols.contexts} {...nodeSort.col('contexts', 'number')} />
              <SortTh label={TEXT.nodeCols.qc} {...nodeSort.col('qc', 'number')} />
              <SortTh label={TEXT.nodeCols.qcEv} {...nodeSort.col('qcEv', 'number')} />
              <SortTh label={TEXT.nodeCols.rc} {...nodeSort.col('rc', 'number')} />
              <SortTh label={TEXT.nodeCols.rcEv} {...nodeSort.col('rcEv', 'number')} />
              <SortTh label={TEXT.nodeCols.fd} {...nodeSort.col('fd', 'number')} />
              <SortTh label={TEXT.nodeCols.fdEv} {...nodeSort.col('fdEv', 'number')} />
            </tr>
          </thead>
          <tbody>
            {#each nodeSort.apply(data.nodes, nodeValue, (n) => n.node) as n (n.node)}
              <tr data-testid="searchstats-node-row">
                <td class="wrap"><EntityLink cluster={ctx.id} kind="node" name={n.node} /></td>
                <td class="num">{formatAvgMs(n.avg_query_ms)}</td>
                <td class="num">{formatInt(n.open_contexts)}</td>
                <td class="num">{formatHitRatio(n.query_cache_hit_percent)} <span class="word">({hitRatioWord(n.query_cache_hit_percent)})</span></td>
                <td class="num">{formatInt(n.query_cache_evictions)}</td>
                <td class="num">{formatHitRatio(n.request_cache_hit_percent)} <span class="word">({hitRatioWord(n.request_cache_hit_percent)})</span></td>
                <td class="num">{formatInt(n.request_cache_evictions)}</td>
                <td class="num">{formatBytes(n.fielddata_bytes)}</td>
                <td class="num">{formatInt(n.fielddata_evictions)}</td>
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
  .word {
    color: var(--text-muted);
    font-size: 12px;
  }
  .scroll {
    overflow-x: auto;
  }
</style>
