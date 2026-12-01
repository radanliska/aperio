<script lang="ts">
  import { untrack } from 'svelte';
  import type { SearchIndexStatsResponse } from '../api-types/SearchIndexStatsResponse';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatBytes, formatInt } from '../lib/format';
  import { formatDuration } from '../lib/opsinsight';
  import { clusterHash } from '../lib/route';
  import {
    INDEX_SORTS,
    buildIndexStatsQuery,
    formatAvgMs,
    formatHitRatio,
    hitRatioWord,
    initialIndexStatsState,
    type IndexSortKey,
    type IndexStatsState,
  } from '../lib/searchanalysis';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Loading the search counters…',
    hint: 'These are counters of Elasticsearch, totals since the shards or nodes started, so the average time per query is a lifetime average and a freshly restarted node starts again from zero. A query here is one shard request (the query phase), not one search. Only the top 100 indices are listed; use the name filter to find one.',
    hintLabel: 'About search counters',
    sortBy: 'Sort by',
    filter: 'Name contains',
    filterPlaceholder: 'Filter by name',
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
  let nameText = $state('');
  let data = $state.raw<SearchIndexStatsResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<SearchIndexStatsResponse>(`${apiBase}/searchanalysis/indices`, buildIndexStatsQuery(q), mine.signal);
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

  function setSort(sort: IndexSortKey): void {
    q = { ...q, sort };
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
    <div class="seg" role="group" aria-label={TEXT.sortBy}>
      {#each INDEX_SORTS as s (s.id)}
        <button type="button" class="segbtn" aria-pressed={q.sort === s.id} data-testid="searchstats-sort-{s.id}" onclick={() => setSort(s.id)}>{s.label}</button>
      {/each}
    </div>
    <label>
      {TEXT.filter}
      <input type="search" placeholder={TEXT.filterPlaceholder} bind:value={nameText} oninput={onName} data-testid="searchstats-name" />
    </label>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data}<span class="grow" role="status">{TEXT.shown(data.rows.length, data.matching)}</span>{/if}
  </div>

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <p class="state" role="status">{TEXT.loading}</p>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    {#if data.truncated}<p class="note">{TEXT.truncated}</p>{/if}

    <h2 class="sec">{TEXT.indices}</h2>
    {#if data.rows.length === 0}
      <p class="state" data-testid="searchstats-empty">{q.q.trim() ? TEXT.emptyFiltered : TEXT.empty}</p>
    {:else}
      <div class="scroll">
        <table aria-label={TEXT.indicesTable} data-testid="searchstats-table">
          <thead>
            <tr>
              <th scope="col">{TEXT.cols.index}</th>
              <th scope="col" class="num" aria-sort={q.sort === 'avg_ms' ? 'descending' : 'none'}>{TEXT.cols.avg}</th>
              <th scope="col" class="num" aria-sort={q.sort === 'queries' ? 'descending' : 'none'}>{TEXT.cols.queries}</th>
              <th scope="col" class="num">{TEXT.cols.queryTime}</th>
              <th scope="col" class="num">{TEXT.cols.fetches}</th>
              <th scope="col" class="num" aria-sort={q.sort === 'fetch_ms' ? 'descending' : 'none'}>{TEXT.cols.fetchTime}</th>
              <th scope="col" class="num">{TEXT.cols.scrolls}</th>
              <th scope="col" class="num" aria-sort={q.sort === 'open_contexts' ? 'descending' : 'none'}>{TEXT.cols.contexts}</th>
            </tr>
          </thead>
          <tbody>
            {#each data.rows as r (r.index)}
              <tr data-testid="searchstats-row">
                <td class="mono wrap"><a href={clusterHash(ctx.id, 'index', r.index)}>{r.index}</a></td>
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
        <table aria-label={TEXT.nodesTable} data-testid="searchstats-nodes">
          <thead>
            <tr>
              <th scope="col">{TEXT.nodeCols.node}</th>
              <th scope="col" class="num">{TEXT.nodeCols.avg}</th>
              <th scope="col" class="num">{TEXT.nodeCols.contexts}</th>
              <th scope="col" class="num">{TEXT.nodeCols.qc}</th>
              <th scope="col" class="num">{TEXT.nodeCols.qcEv}</th>
              <th scope="col" class="num">{TEXT.nodeCols.rc}</th>
              <th scope="col" class="num">{TEXT.nodeCols.rcEv}</th>
              <th scope="col" class="num">{TEXT.nodeCols.fd}</th>
              <th scope="col" class="num">{TEXT.nodeCols.fdEv}</th>
            </tr>
          </thead>
          <tbody>
            {#each data.nodes as n (n.node)}
              <tr data-testid="searchstats-node-row">
                <td class="wrap"><a href={clusterHash(ctx.id, 'node', n.node)}>{n.node}</a></td>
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
</style>
