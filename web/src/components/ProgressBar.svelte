<script lang="ts">
  // The one progress indicator of the UI. `variant="bar"` (the default) is the thin bar of the table
  // cells; `mark` (about 22 px) and `mark-lg` (about 40 px) draw the Aperio mark as a ring: dim, and
  // filled in full color by a clockwise sweep from 12 o'clock, the angle being the real percentage.
  // An indeterminate phase (one long call of unknowable duration) has no value: the mark pulses and
  // the text carries the elapsed seconds. The graphic is decorative (aria-hidden); the text and the
  // progressbar attributes carry the meaning.
  import { resolveUrl } from '../lib/api';
  import { percentToAngle } from '../lib/progressmark';
  import { formatProgress } from '../lib/relocating';

  interface Props {
    /** 0 to 100, null when unknown. */
    value: number | null;
    /** Accessible name, for example "Progress of demo-1 [0]". */
    label: string;
    /** Text after the percent (sizes, or `37 of 120 chunks`). */
    detail?: string;
    /** Draw the percent text; the bar alone is enough in tight places. */
    showPercent?: boolean;
    /**
     * One long call of unknowable duration: no `aria-valuenow`, no percentage, the elapsed
     * seconds instead. Never used to fake a percentage.
     */
    indeterminate?: boolean;
    /** What the server is doing now (`Reading segments`), shown next to the mark or above the bar. */
    text?: string;
    /** Seconds since the work began, shown while indeterminate. */
    elapsedSec?: number;
    variant?: 'bar' | 'mark' | 'mark-lg';
  }

  let { value, label, detail = '', showPercent = true, indeterminate = false, text = '', elapsedSec, variant = 'bar' }: Props = $props();
  const pct = $derived(value === null ? 0 : Math.min(100, Math.max(0, value)));
  const angle = $derived(percentToAngle(indeterminate ? null : value));
  const percentText = $derived(formatProgress(value));
  const elapsedText = $derived(elapsedSec !== undefined && elapsedSec >= 1 ? `${Math.floor(elapsedSec)} s` : '');
  const valueText = $derived(
    indeterminate
      ? [text, detail, elapsedText].filter((p) => p !== '').join(', ') || 'working'
      : value === null
        ? 'unknown'
        : [text, percentText, detail].filter((p) => p !== '').join(', '),
  );
  const now = $derived(indeterminate || value === null ? undefined : Math.round(pct));
  const markUrl = resolveUrl('icon.svg');
</script>

{#if variant === 'bar'}
  <span class="progress" class:stacked={text !== ''}>
    {#if text}<span class="phase" data-testid="progress-phase">{text}</span>{/if}
    <span class="row">
      <span
        class="bar"
        class:indeterminate
        role="progressbar"
        aria-label={label}
        aria-valuemin="0"
        aria-valuemax="100"
        aria-valuenow={now}
        aria-valuetext={valueText}
        data-testid="progressbar"
      >
        <span class="fill" style:width={indeterminate ? undefined : `${pct}%`}></span>
      </span>
      {#if indeterminate}
        {#if elapsedText}<span class="num wide" data-testid="progress-elapsed">{elapsedText}</span>{/if}
      {:else if showPercent}
        <span class="num" data-testid="progress-percent">{percentText}</span>
      {/if}
      {#if detail}<span class="detail" data-testid="progress-detail">{detail}</span>{/if}
    </span>
  </span>
{:else}
  <span
    class="ring v-{variant}"
    role="progressbar"
    aria-label={label}
    aria-valuemin="0"
    aria-valuemax="100"
    aria-valuenow={now}
    aria-valuetext={valueText}
    data-testid="progressbar"
    data-sweep={indeterminate ? undefined : angle}
  >
    <span
      class="mark"
      class:pulse={indeterminate}
      aria-hidden="true"
      data-testid="progress-mark"
      style:--p={angle}
      style:--mark-url="url('{markUrl}')"
    ></span>
    <span class="txt">
      {#if text}<span class="phase" data-testid="progress-phase">{text}</span>{/if}
      <span class="meta">
        {#if indeterminate}
          {#if elapsedText}<span class="elapsed" data-testid="progress-elapsed">{elapsedText}</span>{/if}
        {:else if showPercent}
          <span class="pct" data-testid="progress-percent">{percentText}</span>
        {/if}
        {#if detail}<span class="detail" data-testid="progress-detail">{detail}</span>{/if}
      </span>
    </span>
  </span>
{/if}

<style>
  @property --p {
    syntax: '<number>';
    inherits: false;
    initial-value: 0;
  }
  .progress {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-width: 0;
  }
  .progress.stacked {
    flex-direction: column;
    align-items: stretch;
    gap: 4px;
  }
  .row {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-width: 0;
  }
  .phase {
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .bar {
    flex: 1 1 60px;
    min-width: 40px;
    height: 8px;
    border-radius: 4px;
    background: var(--bar-bg);
    overflow: hidden;
    position: relative;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--g-started, #1f6fb5);
    border-radius: 4px;
    transition: width 0.4s ease;
  }
  .indeterminate .fill {
    position: absolute;
    width: 35%;
    transition: none;
    animation: slide 1.4s ease-in-out infinite;
  }
  @keyframes slide {
    from {
      left: -35%;
    }
    to {
      left: 100%;
    }
  }
  .num {
    flex: none;
    width: 40px;
    text-align: right;
    font-variant-numeric: tabular-nums;
    font-weight: 600;
  }
  .num.wide {
    width: auto;
    min-width: 40px;
    font-weight: 400;
    color: var(--text-muted);
  }
  .detail {
    flex: none;
    color: var(--text-muted);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
  }

  /* The mark as a ring. The mark is the mask; the background is the sweep: full color up to --p
     degrees (clockwise from 12 o'clock), dim after it. */
  .ring {
    --size: 22px;
    display: inline-flex;
    align-items: center;
    gap: 10px;
    max-width: 100%;
    min-width: 0;
  }
  .ring.v-mark-lg {
    --size: 40px;
    gap: 14px;
  }
  .mark {
    flex: none;
    width: var(--size);
    height: var(--size);
    --mark-dim: color-mix(in srgb, var(--text-muted) 38%, transparent);
    background: conic-gradient(from 0deg, var(--accent) calc(var(--p) * 1deg), var(--mark-dim) calc(var(--p) * 1deg));
    -webkit-mask: var(--mark-url) center / contain no-repeat;
    mask: var(--mark-url) center / contain no-repeat;
    /* Moves only between real values, over a short time; it never runs ahead of the report. */
    transition: --p 0.35s linear;
  }
  .mark.pulse {
    background: var(--accent);
    animation: pulse 1.6s ease-in-out infinite;
  }
  @keyframes pulse {
    0%,
    100% {
      opacity: 0.35;
    }
    50% {
      opacity: 1;
    }
  }
  .txt {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .meta {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 8px;
    color: var(--text-muted);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
  }
  .pct {
    color: var(--text);
    font-weight: 600;
  }
  .ring.v-mark-lg .phase {
    font-size: 15px;
  }
  @media (prefers-reduced-motion: reduce) {
    .fill {
      transition: none;
    }
    .indeterminate .fill {
      animation: none;
      left: 0;
    }
    .mark {
      transition: none;
    }
    .mark.pulse {
      animation: none;
      opacity: 0.6;
    }
  }
</style>
