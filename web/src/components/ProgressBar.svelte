<script lang="ts">
  import { formatProgress } from '../lib/relocating';

  interface Props {
    /** 0 to 100, null when unknown. */
    value: number | null;
    /** Accessible name, for example "Progress of demo-1 [0]". */
    label: string;
    /** Text after the percent (sizes). */
    detail?: string;
    /** Draw the percent text; the bar alone is enough in tight places. */
    showPercent?: boolean;
  }

  let { value, label, detail = '', showPercent = true }: Props = $props();
  const pct = $derived(value === null ? 0 : Math.min(100, Math.max(0, value)));
  const text = $derived(formatProgress(value));
</script>

<span class="progress">
  <span
    class="bar"
    role="progressbar"
    aria-label={label}
    aria-valuemin="0"
    aria-valuemax="100"
    aria-valuenow={value === null ? undefined : Math.round(pct)}
    aria-valuetext={value === null ? 'unknown' : `${text}${detail ? `, ${detail}` : ''}`}
  >
    <span class="fill" style:width="{pct}%"></span>
  </span>
  {#if showPercent}<span class="num">{text}</span>{/if}
  {#if detail}<span class="detail">{detail}</span>{/if}
</span>

<style>
  .progress {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-width: 0;
  }
  .bar {
    flex: 1 1 60px;
    min-width: 40px;
    height: 8px;
    border-radius: 4px;
    background: var(--bar-bg);
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--g-started, #1f6fb5);
    border-radius: 4px;
    transition: width 0.4s ease;
  }
  .num {
    flex: none;
    width: 40px;
    text-align: right;
    font-variant-numeric: tabular-nums;
    font-weight: 600;
  }
  .detail {
    flex: none;
    color: var(--text-muted);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
  }
  @media (prefers-reduced-motion: reduce) {
    .fill {
      transition: none;
    }
  }
</style>
