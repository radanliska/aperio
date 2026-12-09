<script lang="ts">
  // A time estimate as a range ("5 h - 5 h 30 min"), or "cannot estimate yet". Use it for every
  // estimated duration so the format and the honesty rules stay the same everywhere.
  //   <Estimate range={tracker.range(now)} />
  import { formatRange, type EstimateRange } from '../lib/estimate';
  import Hint from './Hint.svelte';

  let {
    range,
    hint = true,
  }: {
    range: EstimateRange | null | undefined;
    /** Show the "?" that explains what the range means. */
    hint?: boolean;
  } = $props();

  const text = $derived(formatRange(range));
</script>

<span class="estimate" class:none={!range}>{text}</span>
{#if hint}
  <Hint
    text="An estimate, shown as a range: it covers the spread of the estimates measured so far, and it narrows as they agree more closely."
    label="About this estimate"
  />
{/if}

<style>
  .estimate {
    font-variant-numeric: tabular-nums;
  }
  .none {
    color: var(--muted, inherit);
    font-style: italic;
  }
</style>
