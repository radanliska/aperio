<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { SearchShape } from '../api-types/SearchShape';
  import type { SlowlogResponse } from '../api-types/SlowlogResponse';
  import { api } from '../lib/api';
  import { TableSort } from '../lib/tablesort.svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatDateTime, formatInt } from '../lib/format';
  import { formatDuration } from '../lib/opsinsight';
  import {
    DEFAULT_SLOWLOG_HOURS,
    SHAPE_SORTS,
    SLOWLOG_HOURS,
    SLOWLOG_TOML,
    avgTookMs,
    buildSlowlogQuery,
    findingPath,
    findingSentence,
    formatHours,
    listText,
    prettyShape,
    severityLabel,
    slowlogNotes,
    slowlogReasonSentence,
    sortQueryFindings,
    type ShapeSortKey,
  } from '../lib/searchanalysis';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SearchSlowlogThresholds from './SearchSlowlogThresholds.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    refresh: 'Refresh',
    window: 'Window',
    sortBy: 'Keep the top shapes by',
    loading: 'Reading the slow log…',
    hint: 'Slow-log documents that Filebeat or Elastic Agent shipped into the configured index are read (the most recent 1,000 of the window, only the few fields Aperio needs), grouped by query shape with all literal values replaced by ?, and kept in the memory of the server only for this request. Nothing is written to disk or logged. Which searches are slow enough to be logged depends on the index slow-log thresholds, shown below.',
    hintLabel: 'About the slow log',
    privacy: 'Query bodies can contain sensitive data. Shapes are masked, built in server memory for each request, and never stored or logged.',
    empty: 'No slow-log documents with a request source and a took were found in this window.',
    table: 'Search shapes found in the slow log',
    cols: { shape: 'Shape', seen: 'Logged', total: 'Total took', avg: 'Average took', max: 'Longest took', indices: 'Indices', nodes: 'Nodes', findings: 'Findings' },
    show: 'Show',
    hide: 'Hide',
    details: (id: string) => `details of shape ${id}`,
    truncated: 'cut short',
    truncatedTitle: 'The request source was cut short; this shape is built from the part that was visible.',
    example: 'Masked query',
    noFindings: 'No anti-patterns found.',
    firstSeen: 'First logged',
    lastSeen: 'Last logged',
    shownOf: (n: number, total: number) => (total > n ? `Top ${formatInt(n)} of ${formatInt(total)} shapes` : `${formatInt(n)} ${n === 1 ? 'shape' : 'shapes'}`),
    documents: (n: number, hours: number) => `${formatInt(n)} slow-log ${n === 1 ? 'document' : 'documents'} in the last ${formatHours(hours)}.`,
    copy: 'Copy',
    copied: 'Copied',
  };

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  let hours = $state(DEFAULT_SLOWLOG_HOURS);
  let sort = $state<ShapeSortKey>('count');
  // The server keeps the top shapes by the chosen measure; a click on a header orders the rows that were kept.
  const ts = new TableSort({ sort: '', dir: 'asc' });
  const shapeValue = (s: SearchShape, k: string): string | number | null =>
    k === 'shape' ? s.id : k === 'count' ? s.count : k === 'total' ? s.total_ms : k === 'avg' ? (s.count > 0 ? s.total_ms / s.count : null) : k === 'max' ? s.max_ms : k === 'indices' ? s.indices.join(',') : k === 'nodes' ? s.nodes.join(',') : s.findings.length;
  let data = $state.raw<SlowlogResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let open = $state<ReadonlySet<string>>(new Set());
  let copied = $state(false);
  let controller: AbortController | null = null;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<SlowlogResponse>(`${apiBase}/searchanalysis/slowlog`, buildSlowlogQuery(hours, sort, 50), mine.signal);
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

  function setHours(h: number): void {
    hours = h;
    void load();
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

  async function copyToml(): Promise<void> {
    try {
      await navigator.clipboard.writeText(SLOWLOG_TOML);
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch {
      copied = false;
    }
  }

  $effect(() => {
    untrack(() => void load());
    return () => controller?.abort();
  });
</script>

<div class="panel" data-testid="slowlog-panel">
  <div class="toolbar">
    <button type="button" onclick={() => void load()} disabled={loading}>{TEXT.refresh}</button>
    <div class="seg" role="group" aria-label={TEXT.window}>
      {#each SLOWLOG_HOURS as h (h.hours)}
        <button type="button" class="segbtn" aria-pressed={hours === h.hours} data-testid="slowlog-hours-{h.hours}" onclick={() => setHours(h.hours)}>{h.label}</button>
      {/each}
    </div>
    <div class="seg" role="group" aria-label={TEXT.sortBy}>
      {#each SHAPE_SORTS as s (s.id)}
        <button type="button" class="segbtn" aria-pressed={sort === s.id} data-testid="slowlog-sort-{s.id}" onclick={() => setSort(s.id)}>{s.label}</button>
      {/each}
    </div>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data?.available}<span class="grow" role="status">{TEXT.shownOf(data.shapes.length, data.total_shapes)}</span>{/if}
  </div>
  <p class="note" data-testid="slowlog-privacy">{TEXT.privacy}</p>

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    {#if !data.available}
      <div class="unavailable" data-testid="slowlog-unavailable" data-reason={data.reason ?? ''}>
        <p>{slowlogReasonSentence(data.reason, data.index_pattern)}</p>
        {#if data.reason === 'not_configured'}
          <pre class="example" data-testid="slowlog-toml">{SLOWLOG_TOML}</pre>
          <p><button type="button" onclick={() => void copyToml()}>{copied ? TEXT.copied : TEXT.copy}</button></p>
        {/if}
      </div>
    {:else}
      <p class="note" data-testid="slowlog-coverage">{TEXT.documents(data.documents, data.hours)}</p>
      {#each slowlogNotes(data) as n (n)}<p class="note" data-testid="slowlog-note">{n}</p>{/each}

      {#if data.shapes.length === 0}
        <p class="state" data-testid="slowlog-empty">{TEXT.empty}</p>
      {:else}
        <div class="scroll">
          <table use:resizableTable={{ id: 'search.slowlog' }} aria-label={TEXT.table} data-testid="slowlog-table">
            <thead>
              <tr>
                <SortTh label={TEXT.cols.shape} {...ts.col('shape')} />
                <SortTh label={TEXT.cols.seen} {...ts.col('count', 'number')} />
                <SortTh label={TEXT.cols.total} {...ts.col('total', 'number')} />
                <SortTh label={TEXT.cols.avg} {...ts.col('avg', 'number')} />
                <SortTh label={TEXT.cols.max} {...ts.col('max', 'number')} />
                <SortTh label={TEXT.cols.indices} {...ts.col('indices')} />
                <SortTh label={TEXT.cols.nodes} {...ts.col('nodes')} />
                <SortTh label={TEXT.cols.findings} {...ts.col('findings', 'number')} />
              </tr>
            </thead>
            <tbody>
              {#each ts.apply(data.shapes, shapeValue, (s) => s.id) as s (s.id)}
                {@const isOpen = open.has(s.id)}
                {@const findings = sortQueryFindings(s.findings)}
                <tr data-testid="slowlog-row">
                  <td class="wrap">
                    <button type="button" class="linkbtn mono" aria-expanded={isOpen} aria-controls="slow-{s.id}" aria-label="{isOpen ? TEXT.hide : TEXT.show} {TEXT.details(s.id)}" onclick={() => toggle(s.id)}>{isOpen ? '▾' : '▸'} {s.id}</button>
                    {#if s.truncated}<span class="tag" title={TEXT.truncatedTitle}>{TEXT.truncated}</span>{/if}
                  </td>
                  <td class="num">{formatInt(s.count)}</td>
                  <td class="num">{formatDuration(s.total_ms)}</td>
                  <td class="num">{formatDuration(avgTookMs(s))}</td>
                  <td class="num">{formatDuration(s.max_ms)}</td>
                  <td class="wrap mono">{listText(s.indices, s.indices_total)}</td>
                  <td class="wrap">{listText(s.nodes)}</td>
                  <td class="num">{findings.length === 0 ? EM_DASH : findings.length}</td>
                </tr>
                {#if isOpen}
                  <tr id="slow-{s.id}" data-testid="slowlog-details">
                    <td colspan="8">
                      <div class="detail">
                        <div>
                          <h3>{TEXT.example}</h3>
                          <pre class="example">{prettyShape(s.example)}</pre>
                          <p class="note">{TEXT.firstSeen}: {s.first_seen > 0 ? formatDateTime(s.first_seen) : EM_DASH}. {TEXT.lastSeen}: {s.last_seen > 0 ? formatDateTime(s.last_seen) : EM_DASH}.</p>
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
  {/if}

  <SearchSlowlogThresholds {ctx} {apiBase} />
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
  }
  .unavailable {
    padding: 8px 16px;
    max-width: 52rem;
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
    .unavailable {
      padding-left: 8px;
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
