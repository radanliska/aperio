<script lang="ts">
  import { EM_DASH, formatPercent, percentLevel } from '../lib/format';

  // `label` replaces the percentage text (absolute figures such as "3.2 / 8 GB"); the bar and the
  // warning level always come from `value`.
  // `marks` draw ticks on the bar (disk watermarks, positions in percent of the bar) and `levelFrom`
  // replaces the percentage thresholds with the level the marks say.
  let {
    value,
    label = null,
    marks = [],
    levelFrom = null,
  }: {
    value: number | null;
    label?: string | null;
    marks?: { name: string; pct: number; title: string }[];
    levelFrom?: 'ok' | 'warn' | 'crit' | null;
  } = $props();
  const level = $derived(value === null ? 'ok' : (levelFrom ?? percentLevel(value)));
  const levelText = $derived(level === 'ok' ? 'normal' : level === 'warn' ? 'warning' : 'critical');
</script>

{#if value === null}
  <span class="none">{EM_DASH}</span>
{:else}
  <span
    class="pct {level}"
    title={label ? `${label} (${formatPercent(value)}, ${levelText})` : `${formatPercent(value)} (${levelText})`}
  >
    <span class="bar"
      ><span class="fill" style:width="{Math.min(100, Math.max(0, value))}%"></span>{#each marks as m (m.name)}<span
          class="mark {m.name}"
          data-mark={m.name}
          style:left="{m.pct}%"
          title={m.title}
        ></span>{/each}</span
    >
    <span class="num" class:abs={label !== null}>{label ?? formatPercent(value)}</span>
  </span>
{/if}

<style>
  .pct {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    width: 100%;
  }
  .bar {
    flex: 1;
    height: 6px;
    border-radius: 3px;
    background: var(--bar-bg);
    overflow: hidden;
    min-width: 24px;
    position: relative;
  }
  .mark {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 2px;
    margin-left: -1px;
    background: var(--text-muted);
  }
  .mark.high {
    background: var(--warn-text);
  }
  .mark.flood {
    background: var(--error);
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--ok);
  }
  .warn .fill {
    background: var(--warn);
  }
  .crit .fill {
    background: var(--error);
  }
  .num {
    min-width: 34px;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .num.abs {
    min-width: 0;
    white-space: nowrap;
  }
  .warn .num {
    color: var(--warn-text);
    font-weight: 600;
  }
  .crit .num {
    color: var(--error);
    font-weight: 600;
  }
  .none {
    color: var(--text-muted);
  }
</style>
