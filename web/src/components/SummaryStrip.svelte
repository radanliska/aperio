<script lang="ts">
  import Loading from './Loading.svelte';
  import type { Summary } from '../api-types/Summary';
  import { formatBytes, formatInt } from '../lib/format';
  import { applyStripPreset, stripHref, stripLabel, type StripCtx, type StripKey } from '../lib/summaryLinks';
  import { TEXT as LIMIT_TEXT, isDerived, stripGaps } from '../lib/restricted';
  import HealthDot from './HealthDot.svelte';
  import Hint from './Hint.svelte';

  let { summary, ctx }: { summary: Summary | null; ctx?: StripCtx } = $props();

  /** Sets the preset before the hash changes (plain left clicks only; other clicks just open the link). */
  function onclick(e: MouseEvent, key: StripKey): void {
    if (!ctx || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    applyStripPreset(ctx, key);
  }

  // A refused source takes its own figures with it: they show as "n/a" instead of a zero.
  const gaps = $derived(stripGaps(summary?.limits));
  const items = $derived(
    summary
      ? [
          { key: 'indices' as StripKey, label: 'Indices', value: summary.counts.indices, tone: '', na: gaps.indices },
          { key: 'closed' as StripKey, label: 'Closed', value: summary.counts.closed_indices, tone: '', na: gaps.indices },
          { key: null, label: 'Primaries', value: summary.counts.primaries, tone: '', na: gaps.shards },
          { key: null, label: 'Shards', value: summary.counts.shards, tone: '', na: gaps.shards },
          { key: 'nodes' as StripKey, label: 'Nodes', value: summary.counts.nodes, tone: '', na: gaps.nodes },
          { key: 'unassigned' as StripKey, label: 'Unassigned', value: summary.counts.unassigned, tone: summary.counts.unassigned > 0 ? 'crit' : '', na: gaps.shards },
          { key: 'initializing' as StripKey, label: 'Initializing', value: summary.counts.initializing, tone: summary.counts.initializing > 0 ? 'warn' : '', na: gaps.shards },
          { key: 'relocating' as StripKey, label: 'Relocating', value: summary.counts.relocating, tone: summary.counts.relocating > 0 ? 'warn' : '', na: gaps.shards },
        ]
      : [],
  );
  const healthDerived = $derived(isDerived(summary?.limits, 'health'));
  const scoped = $derived(!!summary?.limits?.scope);
  const figure = (value: number, na: boolean) => (na ? LIMIT_TEXT.notAvailable : formatInt(value));

  const PRIMARY_HINT =
    'Disk space used by the primary shards of all open indices (the data once, without replicas). Closed indices have no size and are not included.';
  const TOTAL_HINT =
    'Disk space used by all shard copies of all open indices: primaries plus every replica copy, so it is what the data nodes store. Closed indices have no size and are not included.';
</script>

<div class="strip" role="region" data-testid="summary-strip" aria-label="Cluster summary">
  {#if summary}
    <span class="health {summary.health.status}" data-testid="strip-health">
      <HealthDot status={summary.health.status} />
    </span>
    {#if healthDerived}
      <span class="derived" data-testid="strip-derived-health">visible indices<Hint text={LIMIT_TEXT.healthDerived} label="About this health" /></span>
    {/if}
    {#each items as it (it.label)}
      {#if it.key && ctx}
        {@const key = it.key}
        <a
          class="item link {it.tone}"
          href={stripHref(ctx.id, key)}
          aria-label={it.na ? `${it.label}: ${LIMIT_TEXT.notAvailable}` : stripLabel(key, it.value)}
          data-testid="strip-{key}"
          onclick={(e) => onclick(e, key)}
          ><span class="v">{figure(it.value, it.na)}</span> <span class="l">{it.label}</span></a
        >
      {:else}
        <span class="item {it.tone}"><span class="v">{figure(it.value, it.na)}</span> <span class="l">{it.label}</span></span>
      {/if}
    {/each}
    <span class="item" data-testid="strip-data-primaries" title={`${formatInt(summary.store_bytes_primaries)} bytes`}>
      <span class="v">{formatBytes(summary.store_bytes_primaries)}</span> <span class="l">Primary data</span><Hint text={PRIMARY_HINT} label="About primary data" />
    </span>
    <span class="item" data-testid="strip-data-total" title={`${formatInt(summary.store_bytes_total)} bytes`}>
      <span class="v">{formatBytes(summary.store_bytes_total)}</span> <span class="l">Total data (with replicas)</span><Hint
        text={TOTAL_HINT}
        label="About total data"
        align="end"
      />
    </span>
    {#if scoped}
      <span class="derived" data-testid="strip-scope">{LIMIT_TEXT.scopeShort}<Hint text={LIMIT_TEXT.scope} label="About these counts" align="end" /></span>
    {/if}
  {:else}
    <span class="l"><Loading text="Loading summary…" /></span>
  {/if}
</div>

<style>
  .strip {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 20px;
    min-height: 36px;
    padding: 6px 16px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
    font-size: 13px;
  }
  .health {
    padding: 1px 10px;
    border-radius: 12px;
    font-weight: 600;
    text-transform: uppercase;
    font-size: 12px;
    border: 1px solid var(--border);
  }
  .health.green {
    background: color-mix(in srgb, var(--ok) 16%, var(--surface));
    border-color: var(--ok);
  }
  .health.yellow {
    background: color-mix(in srgb, var(--warn) 18%, var(--surface));
    border-color: var(--warn);
  }
  .health.red {
    background: color-mix(in srgb, var(--error) 16%, var(--surface));
    border-color: var(--error);
  }
  .derived {
    font-size: 12px;
    color: var(--warn-text);
    border: 1px dashed var(--warn);
    border-radius: 10px;
    padding: 0 8px;
  }
  .v {
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .l {
    color: var(--text-muted);
  }
  a.link {
    color: inherit;
    text-decoration: none;
    border-radius: 3px;
  }
  a.link:hover .l,
  a.link:hover .v {
    text-decoration: underline;
  }
  a.link:hover .l {
    color: var(--text);
  }
  a.link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .crit .v {
    color: var(--error);
  }
  .warn .v {
    color: var(--warn-text);
  }
</style>
