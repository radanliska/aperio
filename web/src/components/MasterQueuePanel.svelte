<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { PendingTaskRow } from '../api-types/PendingTaskRow';
  import type { PendingTasksResponse } from '../api-types/PendingTasksResponse';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatInt } from '../lib/format';
  import { formatDuration, priorityLevel } from '../lib/opsinsight';
  import { TableSort } from '../lib/tablesort.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Loading the master queue…',
    empty: 'The master has no pending task.',
    hint: 'Pending tasks are cluster state updates (mappings, settings, shard moves) that wait for the elected master. A long queue or a long wait means the master is the bottleneck.',
    hintLabel: 'About the master queue',
    count: 'Pending',
    executing: 'Executing',
    maxWait: 'Longest wait',
    byPriority: 'By priority',
    table: 'Pending master tasks',
    cols: { priority: 'Priority', source: 'Source', wait: 'Time in queue', executing: 'Executing' },
    yes: 'Yes',
    no: 'No',
    truncated: 'Only the longest waiting tasks are shown.',
  };

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  let data = $state.raw<PendingTasksResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | null = null;
  const ts = new TableSort({ sort: 'wait', dir: 'desc' });
  /** Most urgent first when ascending. */
  const PRIORITY = ['IMMEDIATE', 'URGENT', 'HIGH', 'NORMAL', 'LOW', 'LANGUID'];
  const rowValue = (r: PendingTaskRow, k: string): string | number | null =>
    k === 'priority' ? (PRIORITY.indexOf(r.priority.toUpperCase()) + 1 || PRIORITY.length + 1) : k === 'source' ? r.source : k === 'wait' ? r.time_in_queue_ms : r.executing ? 1 : 0;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<PendingTasksResponse>(`${apiBase}/pending-tasks`, { limit: 100 }, mine.signal);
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

  $effect(() => {
    untrack(() => void load());
    return () => controller?.abort();
  });
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void load(), 2000));
</script>

<div class="panel" data-testid="queue-panel">
  <div class="toolbar">
    <button type="button" onclick={() => void load()} disabled={loading}>{TEXT.refresh}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
  </div>

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    <dl class="stats" data-testid="queue-stats">
      <div><dt>{TEXT.count}</dt><dd>{formatInt(data.count)}</dd></div>
      <div><dt>{TEXT.executing}</dt><dd>{formatInt(data.executing)}</dd></div>
      <div><dt>{TEXT.maxWait}</dt><dd>{formatDuration(data.max_time_in_queue_ms)}</dd></div>
      <div>
        <dt>{TEXT.byPriority}</dt>
        <dd>{#if data.by_priority.length === 0}{formatInt(0)}{:else}{data.by_priority.map((p) => `${p.priority} ${formatInt(p.count)}`).join(', ')}{/if}</dd>
      </div>
    </dl>
    {#if data.rows.length === 0}
      <p class="state" data-testid="queue-empty">{TEXT.empty}</p>
    {:else}
      <div class="scroll">
        <table use:resizableTable={{ id: 'masterqueue' }} aria-label={TEXT.table} data-testid="queue-table">
          <thead>
            <tr>
              <SortTh label={TEXT.cols.priority} {...ts.col('priority')} />
              <SortTh label={TEXT.cols.source} {...ts.col('source')} />
              <SortTh label={TEXT.cols.wait} {...ts.col('wait', 'number')} />
              <SortTh label={TEXT.cols.executing} {...ts.col('executing')} />
            </tr>
          </thead>
          <tbody>
            {#each ts.apply(data.rows, rowValue, (r) => r.source) as r (r.insert_order)}
              <tr>
                <td class={priorityLevel(r.priority) === 'warn' ? 'warn-v' : ''}>{r.priority}</td>
                <td class="mono" title={r.source}>{r.source}</td>
                <td class="num">{formatDuration(r.time_in_queue_ms)}</td>
                <td>{r.executing ? TEXT.yes : TEXT.no}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if data.truncated}<p class="note">{TEXT.truncated}</p>{/if}
    {/if}
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
  }
  .stats {
    display: flex;
    flex-wrap: wrap;
    gap: 8px 28px;
    margin: 0;
    padding: 8px 16px;
  }
  .stats div {
    display: flex;
    flex-direction: column;
  }
  dt {
    font-size: 12px;
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    font-size: 16px;
    font-variant-numeric: tabular-nums;
  }
  @media (max-width: 700px) {
    .stats {
      padding: 8px;
    }
  }
  .scroll {
    overflow-x: auto;
  }
</style>
