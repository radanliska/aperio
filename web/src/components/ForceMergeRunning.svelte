<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import EntityLink from './EntityLink.svelte';
  import Loading from './Loading.svelte';
  // The force merges running now, one row per index, from GET forcemerge/running. It refreshes
  // itself (every 5 s while a merge runs, every 20 s otherwise, never in a hidden tab) and on the
  // "Refresh now" of the top bar. There is no overall percent and no time estimate on purpose (see
  // the hints): only what Elasticsearch really reports.
  import { onDestroy, untrack } from 'svelte';
  import type { RunningMergeRow } from '../api-types/RunningMergeRow';
  import type { RunningMergesResponse } from '../api-types/RunningMergesResponse';
  import { needLines } from '../lib/access';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH } from '../lib/format';
  import {
    CAPPED_TEXT,
    INPUT_HINT,
    MONITOR_HINT,
    OUTPUT_HINT,
    PHASE_HINT,
    SEGMENTS_HINT,
    buildRunningQuery,
    endedText,
    inFlightText,
    nextRefreshMs,
    outputText,
    phaseLabel,
    segmentsText,
    statsProblemText,
    summaryText,
  } from '../lib/mergewatch';
  import { mergesEnded } from '../lib/notify';
  import { clusterLabel, notifyEnded } from '../lib/notifyBrowser';
  import { formatDuration } from '../lib/opsinsight';
  import { TableSort } from '../lib/tablesort.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    title: 'Running force merges',
    hintLabel: 'About the running force merges',
    refresh: 'Refresh',
    loading: 'Looking for running force merges…',
    table: 'Running force merges',
    prev: 'Previous',
    next: 'Next',
    checkedAt: 'Checked',
  };
  const PAGE = 50;

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  const ts = new TableSort({ sort: 'running', dir: 'desc' });
  let data = $state.raw<RunningMergesResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let offset = $state(0);
  let controller: AbortController | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function schedule(): void {
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (typeof document !== 'undefined' && document.hidden) schedule();
      else void load();
    }, nextRefreshMs(data?.rows));
  }

  async function load(): Promise<void> {
    clearTimeout(timer);
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<RunningMergesResponse>(`${apiBase}/forcemerge/running`, buildRunningQuery({ sort: ts.sort, dir: ts.dir, offset, limit: PAGE }), mine.signal);
      if (controller !== mine) return;
      // A merge that ended since the last answer: a notification (only if the user opted in and the tab is not in front).
      const ended = mergesEnded(data?.rows ?? null, r.rows, r.offset === 0 && r.total === r.rows.length);
      if (ended.length > 0) notifyEnded({ kind: 'forcemerge', cluster: clusterLabel(ctx), names: ended });
      data = r;
      error = null;
      // A page that no longer exists (rows ended) goes back to the first one.
      if (r.offset > 0 && r.rows.length === 0) offset = 0;
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) {
        loading = false;
        schedule();
      }
    }
  }

  $effect(() => {
    void ts.sort;
    void ts.dir;
    void offset;
    untrack(() => void load());
  });
  $effect(() => ctx.onInvalidate(() => void load()));
  onDestroy(() => {
    clearTimeout(timer);
    controller?.abort();
  });

  const rows = $derived(data?.rows ?? []);
  const needs = needLines('forcemerge.running');
  const total = $derived(data?.total ?? 0);
  const hasPrev = $derived(offset > 0);
  const hasNext = $derived(data !== null && data.offset + data.rows.length < data.total);

  function outputClass(r: RunningMergeRow): string {
    return r.output === 'known' ? 'known' : 'muted';
  }
</script>

<section class="monitor" aria-label={TEXT.title} data-testid="fm-running">
  <div class="head">
    <h2>{TEXT.title}</h2>
    <Hint text={MONITOR_HINT} label={TEXT.hintLabel} />
    <button type="button" onclick={() => void load()} disabled={loading} data-testid="fm-running-refresh">{TEXT.refresh}</button>
    {#if data}<span class="muted" role="status" data-testid="fm-running-summary">{summaryText(total, data.ended)}</span>{/if}
  </div>

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <p class="muted pad"><Loading text={TEXT.loading} /></p>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    {#if data.stats_problem}
      <p class="note" role="status" data-testid="fm-running-problem">
        {statsProblemText(data.stats_problem)}
        {#if data.stats_problem === 'forbidden'}
          <span class="needs">{#each needs as line (line)}<span class="line">{line}</span>{/each}</span>
        {/if}
      </p>
    {/if}
    {#if data.capped}<p class="note" role="status" data-testid="fm-running-capped">{CAPPED_TEXT}</p>{/if}

    {#if rows.length > 0}
      <div class="scroll">
        <table use:resizableTable={{ id: 'forcemerge.running' }} aria-label={TEXT.table} data-testid="fm-running-table">
          <thead>
            <tr>
              <SortTh label="Index" {...ts.col('index')} />
              <SortTh label="Phase" {...ts.col('phase')}><Hint text={PHASE_HINT} label="About the phases" /></SortTh>
              <SortTh label="Segments" {...ts.col('segments', 'number')}><Hint text={SEGMENTS_HINT} label="About the segment count" /></SortTh>
              <SortTh label="Merges in flight" {...ts.col('merges', 'number')}><Hint text={INPUT_HINT} label="About the merges in flight" /></SortTh>
              <SortTh label="Output of the final merge" {...ts.col('output', 'number')}><Hint text={OUTPUT_HINT} label="About the output of the final merge" /></SortTh>
              <SortTh label="Running time" {...ts.col('running', 'number')} />
            </tr>
          </thead>
          <tbody>
            {#each rows as r (r.index)}
              <tr data-testid="fm-running-row" data-phase={r.phase} data-output={r.output}>
                <th scope="row" class="name"><span class="mono"><EntityLink cluster={ctx.id} kind="index" name={r.index} /></span></th>
                <td>
                  <span class="phase {r.phase}">{phaseLabel(r)}</span>
                  {#if r.phase === 'ended'}<span class="meta">{endedText(r, formatDuration)}</span>{/if}
                </td>
                <td class="num">{segmentsText(r)}</td>
                <td>{inFlightText(r)}</td>
                <td class={outputClass(r)}>
                  {#if r.output === 'known' && r.output_percent !== null}
                    <progress max="100" value={Math.min(99, r.output_percent)} aria-label="Output written"></progress>
                  {/if}
                  {outputText(r)}
                </td>
                <td class="num">{r.running_ms > 0 ? formatDuration(r.running_ms) : EM_DASH}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if hasPrev || hasNext}
        <div class="pager">
          <button type="button" onclick={() => (offset = Math.max(0, offset - PAGE))} disabled={!hasPrev || loading}>{TEXT.prev}</button>
          <span data-testid="fm-running-range">{data.offset + 1}-{data.offset + rows.length} of {total}</span>
          <button type="button" onclick={() => (offset += PAGE)} disabled={!hasNext || loading}>{TEXT.next}</button>
        </div>
      {/if}
    {/if}
    <p class="muted pad when">{TEXT.checkedAt} {new Date(data.taken_at).toLocaleTimeString()}</p>
  {/if}
</section>

<style>
  .monitor {
    margin: 0 16px 8px;
    padding: 8px 0;
    border-bottom: 1px solid var(--border);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .head h2 {
    margin: 0;
    font-size: 15px;
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .pad {
    margin: 6px 0 0;
  }
  .note {
    margin: 6px 0;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-left: 6px solid var(--warn);
    border-radius: 6px;
    background: var(--surface);
    overflow-wrap: anywhere;
  }
  .needs {
    display: block;
    color: var(--text-muted);
    font-size: 13px;
  }
  .needs .line {
    display: block;
  }
  .scroll {
    overflow-x: auto;
    margin-top: 6px;
  }
  table {
    border-collapse: collapse;
    width: 100%;
  }
  table :global(th),
  td {
    text-align: left;
    vertical-align: top;
    padding: 6px 10px 6px 0;
    border-bottom: 1px solid var(--border);
    overflow-wrap: anywhere;
  }
  table :global(thead th.num) {
    text-align: left; /* the cells are text such as "112 -> 40 segments", so the headers stay on the left */
  }
  table :global(thead th) {
    overflow-wrap: normal;
    font-size: 12px;
    color: var(--text-muted);
    font-weight: 600;
  }
  .name {
    font-weight: 400;
  }
  .mono {
    font-family: var(--mono, monospace);
    font-weight: 600;
  }
  .num {
    font-variant-numeric: tabular-nums;
  }
  .meta {
    display: block;
    color: var(--text-muted);
    font-size: 12px;
  }
  .phase {
    display: inline-block;
    padding: 1px 8px;
    border-radius: 10px;
    border: 1px solid var(--border);
    font-size: 12px;
    font-weight: 600;
  }
  .phase.final {
    border-color: var(--accent);
  }
  .phase.ended,
  .phase.unknown {
    color: var(--text-muted);
  }
  progress {
    display: block;
    width: 140px;
    max-width: 100%;
    height: 8px;
  }
  .pager {
    display: flex;
    align-items: center;
    gap: 12px;
    padding-top: 8px;
    flex-wrap: wrap;
  }
  @media (max-width: 800px) {
    .monitor {
      margin-left: 8px;
      margin-right: 8px;
    }
  }
</style>
