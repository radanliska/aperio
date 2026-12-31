<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { SearchShapesResponse } from '../api-types/SearchShapesResponse';
  import type { SearchShape } from '../api-types/SearchShape';
  import { api } from '../lib/api';
  import { TableSort } from '../lib/tablesort.svelte';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatDateTime, formatInt } from '../lib/format';
  import { formatDuration } from '../lib/opsinsight';
  import {
    MIN_SHAPES_REFRESH_MS,
    SHAPE_SORTS,
    buildShapesQuery,
    caveatSentence,
    coverageText,
    findingPath,
    findingSentence,
    listText,
    prettyShape,
    severityLabel,
    shapesRefreshMs,
    sortQueryFindings,
    type ShapeSortKey,
  } from '../lib/searchanalysis';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    sampleNow: 'Sample now',
    sortBy: 'Keep the top 50 by',
    loading: 'Loading the running searches…',
    hint: 'Elasticsearch keeps no history of search queries. This page samples the searches that are running right now (from the task list) every few seconds while it is open, groups them by query shape (all literal values are replaced by ?), and keeps the shapes in the memory of the server only: nothing is written to disk or logged. Searches that finish between two samples are never seen, so short queries are underrepresented.',
    hintLabel: 'About live shapes',
    privacy: 'Query bodies can contain sensitive data. Shapes are masked, kept in memory only, and dropped when nobody watches for a while.',
    empty: 'No running search with a request source has been seen yet. Keep this page open: shapes appear as searches are caught running.',
    table: 'Search shapes seen while running',
    cols: { shape: 'Shape', seen: 'Seen', total: 'Total time', max: 'Longest', indices: 'Indices', nodes: 'Nodes', clients: 'Clients', findings: 'Findings' },
    show: 'Show',
    hide: 'Hide',
    details: (id: string) => `details of shape ${id}`,
    truncated: 'cut short',
    truncatedTitle: 'The request source was cut short; this shape is built from the part that was visible.',
    example: 'Masked query',
    noFindings: 'No anti-patterns found.',
    firstSeen: 'First seen',
    lastSeen: 'Last seen',
    shownOf: (n: number, total: number) => (total > n ? `Top ${formatInt(n)} of ${formatInt(total)} shapes` : `${formatInt(n)} ${n === 1 ? 'shape' : 'shapes'}`),
    autoNote: `Refreshes with the top bar interval, at most every ${MIN_SHAPES_REFRESH_MS / 1000} seconds.`,
  };

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  let sort = $state<ShapeSortKey>('count');
  // The server keeps the top 50 by the chosen measure; a click on a header orders the rows that were kept.
  const ts = new TableSort({ sort: '', dir: 'asc' });
  const shapeValue = (s: SearchShape, k: string): string | number | null =>
    k === 'shape' ? s.id : k === 'count' ? s.count : k === 'total' ? s.total_ms : k === 'max' ? s.max_ms : k === 'indices' ? s.indices.join(',') : k === 'nodes' ? s.nodes.join(',') : k === 'clients' ? s.clients.join(',') : s.findings.length;
  let data = $state.raw<SearchShapesResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let open = $state<ReadonlySet<string>>(new Set());
  let controller: AbortController | null = null;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<SearchShapesResponse>(`${apiBase}/searchanalysis/shapes`, buildShapesQuery(sort, 50), mine.signal);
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

  function setSort(s: ShapeSortKey): void {
    sort = s;
    void load();
  }

  function toggle(id: string): void {
    const next = new Set(open);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    open = next;
  }

  $effect(() => {
    untrack(() => void load());
    return () => controller?.abort();
  });
  $effect(() => followRefresh(shapesRefreshMs(ctx.refreshMs), (h) => ctx.onInvalidate(h), () => void load(), MIN_SHAPES_REFRESH_MS));
</script>

<div class="panel" data-testid="shapes-panel">
  <div class="toolbar">
    <button type="button" onclick={() => void load()} disabled={loading}>{TEXT.sampleNow}</button>
    <div class="seg" role="group" aria-label={TEXT.sortBy}>
      {#each SHAPE_SORTS as s (s.id)}
        <button type="button" class="segbtn" aria-pressed={sort === s.id} data-testid="shapes-sort-{s.id}" onclick={() => setSort(s.id)}>{s.label}</button>
      {/each}
    </div>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data}<span class="grow" role="status">{TEXT.shownOf(data.shapes.length, data.total_shapes)}</span>{/if}
  </div>
  <p class="note" data-testid="shapes-privacy">{TEXT.privacy} {TEXT.autoNote}</p>

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    <p class="note" data-testid="shapes-coverage"><strong>Coverage:</strong> {coverageText(data)}</p>
    <ul class="caveats" data-testid="shapes-caveats">
      {#each data.caveats as c (c)}<li>{caveatSentence(c)}</li>{/each}
    </ul>

    {#if data.shapes.length === 0}
      <p class="state" data-testid="shapes-empty">{TEXT.empty}</p>
    {:else}
      <div class="scroll">
        <table use:resizableTable={{ id: 'search.shapes' }} aria-label={TEXT.table} data-testid="shapes-table">
          <thead>
            <tr>
              <SortTh label={TEXT.cols.shape} {...ts.col('shape')} />
              <SortTh label={TEXT.cols.seen} {...ts.col('count', 'number')} />
              <SortTh label={TEXT.cols.total} {...ts.col('total', 'number')} />
              <SortTh label={TEXT.cols.max} {...ts.col('max', 'number')} />
              <SortTh label={TEXT.cols.indices} {...ts.col('indices')} />
              <SortTh label={TEXT.cols.nodes} {...ts.col('nodes')} />
              <SortTh label={TEXT.cols.clients} {...ts.col('clients')} />
              <SortTh label={TEXT.cols.findings} {...ts.col('findings', 'number')} />
            </tr>
          </thead>
          <tbody>
            {#each ts.apply(data.shapes, shapeValue, (s) => s.id) as s (s.id)}
              {@const isOpen = open.has(s.id)}
              {@const findings = sortQueryFindings(s.findings)}
              <tr data-testid="shape-row">
                <td class="wrap">
                  <button type="button" class="linkbtn mono" aria-expanded={isOpen} aria-controls="shape-{s.id}" aria-label="{isOpen ? TEXT.hide : TEXT.show} {TEXT.details(s.id)}" onclick={() => toggle(s.id)}>{isOpen ? '▾' : '▸'} {s.id}</button>
                  {#if s.truncated}<span class="tag" title={TEXT.truncatedTitle}>{TEXT.truncated}</span>{/if}
                </td>
                <td class="num">{formatInt(s.count)}</td>
                <td class="num">{formatDuration(s.total_ms)}</td>
                <td class="num">{formatDuration(s.max_ms)}</td>
                <td class="wrap mono">{listText(s.indices, s.indices_total)}</td>
                <td class="wrap">{listText(s.nodes)}</td>
                <td class="wrap">{listText(s.clients)}</td>
                <td class="num">{findings.length === 0 ? EM_DASH : findings.length}</td>
              </tr>
              {#if isOpen}
                <tr id="shape-{s.id}" data-testid="shape-details">
                  <td colspan="8">
                    <div class="detail">
                      <div>
                        <h3>{TEXT.example}</h3>
                        <pre class="example">{prettyShape(s.example)}</pre>
                        <p class="note">{TEXT.firstSeen}: {formatDateTime(s.first_seen)}. {TEXT.lastSeen}: {formatDateTime(s.last_seen)}.</p>
                      </div>
                      <div>
                        <h3>Findings</h3>
                        {#if findings.length === 0}
                          <p class="note">{TEXT.noFindings}</p>
                        {:else}
                          <ul class="findings">
                            {#each findings as f, i (i)}
                              <li class={f.severity}>
                                <strong>{severityLabel(f.severity)}:</strong>
                                {findingSentence(f)}
                                {#if f.path}<span class="where">{findingPath(f)}</span>{/if}
                              </li>
                            {/each}
                          </ul>
                        {/if}
                      </div>
                    </div>
                  </td>
                </tr>
              {/if}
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
  .caveats {
    margin: 0;
    padding: 0 16px 6px 34px;
    color: var(--text-muted);
    font-size: 13px;
  }
  .detail {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    gap: 16px;
  }
  .detail h3 {
    margin: 0 0 4px;
    font-size: 13px;
    color: var(--text-muted);
  }
  @media (max-width: 700px) {
    .caveats {
      padding-left: 26px;
      padding-right: 8px;
    }
    .detail {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .scroll {
    overflow-x: auto;
  }
</style>
