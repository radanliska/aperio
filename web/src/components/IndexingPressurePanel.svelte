<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import EntityLink from './EntityLink.svelte';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { IndexingPressureResponse } from '../api-types/IndexingPressureResponse';
  import type { IndexingPressureRow } from '../api-types/IndexingPressureRow';
  import type { OpsFinding } from '../api-types/OpsFinding';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import { barWidth, formatPct, formatRate, pressureLevel } from '../lib/opsinsight';
  import { TableSort } from '../lib/tablesort.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Loading the indexing pressure…',
    empty: 'No node reported indexing pressure.',
    hint: 'Every node limits the memory held by indexing requests in flight (by default 10 % of the heap). When coordinating plus primary memory reaches the limit, new bulk requests are rejected with HTTP 429 even though the write thread pool shows no queue or rejection. Replicas may use 1.5 times the limit.',
    hintLabel: 'About indexing pressure',
    table: 'Indexing pressure per node',
    cols: { node: 'Node', memory: 'Combined memory vs limit', coordinating: 'Coordinating', primary: 'Primary', replica: 'Replica', rejections: 'Rejections', perS: 'Rejections/s' },
    total: 'Rejections in total',
    now: 'Now',
    nomemlimit: 'limit unknown',
    sample: (n: number) => (n < 2 ? 'Rates appear after the second refresh.' : ''),
    level: { ok: '', warn: ' (high)', crit: ' (critical)' },
  };

  let { ctx, apiBase, onfindings }: { ctx: ClusterContext; apiBase: string; onfindings: (l: OpsFinding[]) => void } = $props();

  let data = $state.raw<IndexingPressureResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | null = null;
  const ts = new TableSort({ sort: 'memory', dir: 'desc' });
  const rowValue = (r: IndexingPressureRow, k: string): string | number | null =>
    k === 'node' ? r.node : k === 'memory' ? r.combined_percent : k === 'coordinating' ? r.coordinating_bytes : k === 'primary' ? r.primary_bytes : k === 'replica' ? r.replica_bytes : k === 'rejections' ? r.coordinating_rejections + r.primary_rejections + r.replica_rejections : r.rejections_per_s;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<IndexingPressureResponse>(`${apiBase}/indexing-pressure`, undefined, mine.signal);
      if (controller !== mine) return;
      data = r;
      error = null;
      onfindings(r.findings);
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

<div class="panel" data-testid="pressure-panel">
  <div class="toolbar">
    <button type="button" onclick={() => void load()} disabled={loading}>{TEXT.refresh}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data}
      <span class="grow" role="status">{TEXT.total}: {formatInt(data.total_rejections)} ({formatRate(data.rejections_per_s)})</span>
    {/if}
  </div>
  {#if data && data.sample_count < 2}<p class="note">{TEXT.sample(data.sample_count)}</p>{/if}

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else if data.rows.length === 0}
    <p class="state" data-testid="pressure-empty">{TEXT.empty}</p>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    <div class="scroll">
      <table use:resizableTable={{ id: 'indexingpressure' }} aria-label={TEXT.table} data-testid="pressure-table">
        <thead>
          <tr>
            <SortTh label={TEXT.cols.node} {...ts.col('node')} />
            <SortTh label={TEXT.cols.memory} {...ts.col('memory', 'number')} />
            <SortTh label={TEXT.cols.coordinating} {...ts.col('coordinating', 'number')} />
            <SortTh label={TEXT.cols.primary} {...ts.col('primary', 'number')} />
            <SortTh label={TEXT.cols.replica} {...ts.col('replica', 'number')} />
            <SortTh label={TEXT.cols.rejections} {...ts.col('rejections', 'number')} />
            <SortTh label={TEXT.cols.perS} {...ts.col('per_s', 'number')} />
          </tr>
        </thead>
        <tbody>
          {#each ts.apply(data.rows, rowValue, (r) => r.node) as r (r.node)}
            {@const lvl = pressureLevel(r.combined_percent)}
            {@const rej = r.coordinating_rejections + r.primary_rejections + r.replica_rejections}
            <tr data-testid="pressure-row">
              <td><EntityLink cluster={ctx.id} kind="node" name={r.node} /></td>
              <td class="memcell">
                <div class="bar" role="meter" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(barWidth(r.combined_percent))} aria-label="{r.node} indexing memory">
                  <span class="fill {lvl}" style:width="{barWidth(r.combined_percent)}%"></span>
                </div>
                <span class="pct">
                  {formatPct(r.combined_percent)} <span class="muted">{formatBytes(r.combined_bytes)} / {r.limit_bytes === null ? TEXT.nomemlimit : formatBytes(r.limit_bytes)}</span>{TEXT.level[lvl]}
                </span>
              </td>
              <td class="num">{formatBytes(r.coordinating_bytes)}</td>
              <td class="num">{formatBytes(r.primary_bytes)}</td>
              <td class="num">{formatBytes(r.replica_bytes)}{#if r.replica_percent !== null}<span class="muted"> ({formatPct(r.replica_percent)})</span>{/if}</td>
              <td class="num {rej > 0 ? 'warn-v' : ''}">{formatInt(rej)}</td>
              <td class="num {r.rejections_per_s !== null && r.rejections_per_s > 0 ? 'crit-v' : ''}">{r.rejections_per_s === null ? EM_DASH : formatRate(r.rejections_per_s)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
  }
  .memcell {
    min-width: 220px;
  }
  .bar {
    height: 8px;
    background: var(--bar-bg);
    border-radius: 4px;
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--ok);
  }
  .fill.warn {
    background: var(--warn);
  }
  .fill.crit {
    background: var(--error);
  }
  .pct {
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
  }
  .muted {
    color: var(--text-muted);
  }
  .scroll {
    overflow-x: auto;
  }
</style>
