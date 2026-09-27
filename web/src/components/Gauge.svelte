<script lang="ts">
  import { EM_DASH, percentLevel } from '../lib/format';

  interface Props {
    label: string;
    /** 0-100, null when unknown. */
    percent: number | null;
    /** Main text, e.g. `12.3 GB`. */
    text: string;
    /** Secondary text, e.g. `of 30 GB`. */
    sub?: string;
    /** Colors by level (warn at 75, critical at 90). Turn off for neutral measures. */
    levels?: boolean;
  }

  let { label, percent, text, sub = '', levels = true }: Props = $props();
  const level = $derived(percent === null || !levels ? 'ok' : percentLevel(percent));
</script>

<div class="gauge {level}">
  <div class="label">{label}</div>
  <div class="value">
    <span class="main">{text}</span>
    {#if percent !== null}<span class="pct">{Math.round(percent)}%</span>{/if}
  </div>
  <div
    class="bar"
    role="meter"
    aria-label={label}
    aria-valuemin="0"
    aria-valuemax="100"
    aria-valuenow={percent === null ? undefined : Math.round(percent)}
  >
    <span class="fill" style:width="{percent === null ? 0 : Math.min(100, Math.max(0, percent))}%"></span>
  </div>
  <div class="sub">{sub || (percent === null ? EM_DASH : ' ')}</div>
</div>

<style>
  .gauge {
    min-width: 0;
  }
  .label {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
    font-weight: 600;
  }
  .value {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
    margin: 2px 0 4px;
  }
  .main {
    font-size: 18px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .pct {
    font-variant-numeric: tabular-nums;
    color: var(--text-muted);
  }
  .bar {
    height: 8px;
    border-radius: 4px;
    background: var(--bar-bg);
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--ok);
    transition: width 0.3s;
  }
  .warn .fill {
    background: var(--warn);
  }
  .crit .fill {
    background: var(--error);
  }
  .warn .pct {
    color: var(--warn-text);
    font-weight: 600;
  }
  .crit .pct {
    color: var(--error);
    font-weight: 600;
  }
  .sub {
    font-size: 12px;
    color: var(--text-muted);
    margin-top: 3px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
