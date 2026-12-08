<script lang="ts">
  /**
   * Legend of the shard grid (`grid`, the density map) and of the shard matrix (`matrix`). The
   * swatches use the same `--g-*` tokens as the canvas.
   */
  import { METRIC_UNIT, metricLegend, type GridMetric } from '../lib/grid';

  let {
    variant = 'grid',
    metric = 'state',
    rateReady = null,
    unassigned = true,
  }: { variant?: 'grid' | 'matrix'; metric?: GridMetric; rateReady?: boolean | null; unassigned?: boolean } = $props();

  // The size and rate layers only draw their colors when the data is there.
  const layer = $derived(variant === 'grid' && (metric === 'size' || (metric === 'rate' && rateReady === true)) ? metric : null);
  const steps = $derived(layer ? metricLegend(layer) : []);
</script>

<div class="legend" class:matrix={variant === 'matrix'} aria-label="Legend" data-testid="grid-legend">
  {#if !layer}
  <div class="grp">
    <span class="gt">Shard cells</span>
    {#each [['started', 'started', ''], ['relocating', 'relocating', '▶'], ['initializing', 'initializing', '○'], ['unassigned', 'unassigned', '']].filter(([s]) => unassigned || s !== 'unassigned') as [s, label, glyph] (s)}
      <span class="item">
        <span class="sw primary {s}">{glyph}</span>
        <span class="sw replica {s}">{glyph}</span>
        {label}
      </span>
    {/each}
    {#if variant === 'matrix'}
      <span class="item muted">solid with a bold border = primary, light with a thin border = replica; number = shard number</span>
    {:else}
      <span class="item muted">solid = has a primary, light with outline = replicas only; number = shard copies</span>
    {/if}
  </div>
  {/if}
  {#if layer}
    <div class="grp" data-testid="grid-metric-legend">
      <span class="gt">{layer === 'rate' ? 'Indexing rate' : 'Size'}</span>
      {#each steps as st (st.step)}
        <span class="item"><span class="sw heat" style:background="var(--g-heat-{st.step})"></span>{st.label}</span>
      {/each}
      <span class="item muted">{METRIC_UNIT[layer]}, per cell or tile, logarithmic steps</span>
      <span class="item"><span class="sw heat" style:background="var(--g-heat-2)" style:color="var(--g-ink-light)">▶</span>relocating</span>
      <span class="item"><span class="sw heat" style:background="var(--g-heat-2)" style:color="var(--g-ink-light)">○</span>initializing</span>
      {#if unassigned}<span class="item"><span class="sw primary unassigned"></span>unassigned (state style)</span>{/if}
    </div>
  {:else if variant === 'grid'}
    <div class="grp">
      <span class="gt">Zoomed out</span>
      <span class="item"><span class="ramp" aria-hidden="true"></span>all started, darker = more shards</span>
      <span class="item"><span class="sw tile amber"></span>some relocating, initializing{unassigned ? ' or unassigned' : ''}</span>
      {#if unassigned}<span class="item"><span class="sw tile red"></span>unassigned primary</span>{/if}
    </div>
  {/if}
  <div class="grp">
    <span class="gt">Index health</span>
    <span class="item"><span class="shape circle"></span>green</span>
    <span class="item"><span class="shape triangle"></span>yellow</span>
    <span class="item"><span class="shape square"></span>red</span>
  </div>
</div>

<style>
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 22px;
    font-size: 12px;
    color: var(--text-muted);
  }
  .grp {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 12px;
  }
  .gt {
    font-weight: 600;
    color: var(--text);
  }
  .item {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .sw {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    border-radius: 2px;
    font-size: 9px;
    border: 1px solid transparent;
  }
  .sw.primary {
    color: var(--g-ink-strong);
  }
  .sw.replica {
    color: var(--g-ink-light);
  }
  .sw.primary.started {
    background: var(--g-started);
  }
  .sw.replica.started {
    background: var(--g-started-light);
    border-color: var(--g-started);
  }
  .sw.primary.relocating {
    background: var(--g-relocating);
  }
  .sw.replica.relocating {
    background: var(--g-relocating-light);
    border-color: var(--g-relocating);
  }
  .sw.primary.initializing {
    background: var(--g-initializing);
  }
  .sw.replica.initializing {
    background: var(--g-initializing-light);
    border-color: var(--g-initializing);
  }
  .sw.primary.unassigned {
    background: repeating-linear-gradient(135deg, var(--g-unassigned) 0 3px, var(--g-hatch-on-strong) 3px 5px);
  }
  .sw.replica.unassigned {
    background: repeating-linear-gradient(135deg, var(--g-unassigned-light) 0 3px, var(--g-hatch-on-light) 3px 5px);
    border-color: var(--g-unassigned);
  }
  /* the shard matrix draws unassigned squares with thinner stripes; the swatches match them */
  .matrix .sw.primary.unassigned {
    background-color: var(--g-unassigned);
    background-image: repeating-linear-gradient(135deg, transparent 0 3px, var(--g-hatch-on-strong) 3px 4px);
  }
  .matrix .sw.replica.unassigned {
    background-color: var(--g-unassigned-light);
    background-image: repeating-linear-gradient(135deg, transparent 0 3px, var(--g-hatch-on-light) 3px 4px);
  }
  .sw.heat {
    border-color: var(--g-line);
  }
  .sw.tile.amber {
    background: var(--g-amber);
  }
  .sw.tile.red {
    background: repeating-linear-gradient(135deg, var(--g-vermillion) 0 3px, var(--g-hatch-on-strong) 3px 5px);
  }
  .ramp {
    width: 56px;
    height: 12px;
    border-radius: 2px;
    background: linear-gradient(90deg, var(--g-ramp-0), var(--g-ramp-3), var(--g-ramp-7));
  }
  .shape {
    display: inline-block;
    width: 9px;
    height: 9px;
  }
  .shape.circle {
    border-radius: 50%;
    background: var(--ok);
  }
  .shape.square {
    background: var(--error);
  }
  .shape.triangle {
    width: 0;
    height: 0;
    border-left: 5px solid transparent;
    border-right: 5px solid transparent;
    border-bottom: 9px solid var(--warn);
  }
</style>
