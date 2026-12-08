<script lang="ts">
  // The certainty badge of a finding: the level in text (never by color alone) with its meaning as the tooltip.
  import type { Uncertainty } from '../api-types/Uncertainty';
  import { UNCERTAINTY_HELP, UNCERTAINTY_LABEL } from '../lib/allocadvice';

  let { level }: { level: Uncertainty } = $props();
</script>

<span class="badge {level.toLowerCase()}" title={UNCERTAINTY_HELP[level]} data-testid="alloc-certainty" data-level={level}>{level} {UNCERTAINTY_LABEL[level]}</span>

<style>
  .badge {
    display: inline-block;
    padding: 1px 8px;
    border-radius: 10px;
    border: 1px solid var(--border);
    font-size: 12px;
    font-weight: 600;
    white-space: nowrap;
  }
  .u1 {
    color: var(--ok-text);
    border-color: var(--ok);
  }
  .u2,
  .u3 {
    color: var(--warn-text);
    border-color: var(--warn);
  }
  .u4,
  .u5 {
    color: var(--text-muted);
  }
</style>
