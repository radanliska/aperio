<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  // The per-tier table of a policy estimate (the ILM what-if and the policy switch): indices and
  // data before and after, the change, days in tier, steady state, and the daily ingest line.
  import type { CapacityIlmTier } from '../api-types/CapacityIlmTier';
  import { deltaClass, formatDays, formatDelta, tierLabel } from '../lib/capacity';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import { TableSort } from '../lib/tablesort.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    ingest: 'Daily ingest',
    ingestTitle:
      'The size of the indices by creation date, over the last 14 days or the span of the data, whichever is shorter. Steady state is the disk a tier needs when data keeps coming in at this rate.',
    ingestUnknown: 'unknown (not enough data)',
    cols: ['Tier', 'Indices before → after', 'Data before → after', 'Change', 'Days in tier before → after', 'Steady state before → after'],
    deleteNote: 'Data in the Delete row is removed from the cluster: more bytes there means more data is deleted, not stored.',
    changeTitle: 'Negative: the edit frees this much in the tier; positive: it needs this much more.',
    exact: (n: number) => `${formatInt(n)} bytes`,
  };

  let { tiers, dailyIngest, prefix }: { tiers: CapacityIlmTier[]; dailyIngest: number | null; prefix: string } = $props();

  const tierOrder = ['hot', 'warm', 'cold', 'frozen', 'delete'];
  const ts = new TableSort({ sort: 'tier', dir: 'asc' });
  const KEYS = ['tier', 'indices', 'data', 'change', 'days', 'steady'] as const;
  const value = (t: CapacityIlmTier, k: string): number | null =>
    k === 'tier' ? tierOrder.indexOf(t.tier) : k === 'indices' ? t.indices_after : k === 'data' ? t.bytes_after : k === 'change' ? t.delta : k === 'days' ? t.days_after : t.tier === 'delete' ? null : t.steady_after;
  const rows = $derived(ts.apply(tiers, value, (t) => String(tierOrder.indexOf(t.tier))));
  const arrow = (a: string, b: string) => `${a} → ${b}`;
  const bytesOrDash = (n: number | null) => (n === null ? EM_DASH : formatBytes(n));
</script>

<p class="line" title={TEXT.ingestTitle} data-testid={`${prefix}-ingest`}>
  {TEXT.ingest}:
  <strong title={dailyIngest === null ? undefined : TEXT.exact(dailyIngest)}>{dailyIngest === null ? TEXT.ingestUnknown : `${formatBytes(dailyIngest)} / day`}</strong>
</p>

<div class="wrap">
  <table use:resizableTable={{ id: `capacity.${prefix}` }} data-testid={`${prefix}-tier-table`}>
    <thead>
      <tr>
        {#each TEXT.cols as c, i (c)}<SortTh label={c} {...ts.col(KEYS[i]!, i > 0 ? 'number' : 'text')} title={i === 3 ? TEXT.changeTitle : i === 5 ? TEXT.ingestTitle : undefined} />{/each}
      </tr>
    </thead>
    <tbody>
      {#each rows as t (t.tier)}
        {@const gone = t.tier === 'delete'}
        <tr data-testid={`${prefix}-tier-${t.tier}`}>
          <td><strong>{tierLabel(t.tier)}</strong></td>
          <td class="num">{arrow(formatInt(t.indices_before), formatInt(t.indices_after))}</td>
          <td class="num" title={`${TEXT.exact(t.bytes_before)} → ${TEXT.exact(t.bytes_after)}`}>{arrow(formatBytes(t.bytes_before), formatBytes(t.bytes_after))}</td>
          <td class="num delta {gone ? 'info' : deltaClass(t.delta)}" title={TEXT.exact(Math.abs(t.delta))}>{formatDelta(t.delta)}</td>
          <td class="num">{arrow(formatDays(t.days_before), formatDays(t.days_after))}</td>
          <td class="num">{gone ? EM_DASH : arrow(bytesOrDash(t.steady_before), bytesOrDash(t.steady_after))}</td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>
<p class="muted">{TEXT.deleteNote}</p>

<style>
  .line {
    margin: 2px 0;
    font-size: 13px;
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .wrap {
    overflow-x: auto;
    margin-top: 8px;
  }
  table {
    border-collapse: collapse;
    width: 100%;
    min-width: 760px;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 5px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  table :global(th) {
    color: var(--text-muted);
    font-weight: 600;
    font-size: 12px;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .delta.frees {
    color: var(--ok-text);
  }
  .delta.needs {
    color: var(--warn-text);
  }
</style>
