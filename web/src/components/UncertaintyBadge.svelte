<script lang="ts">
  // The certainty badge of a finding or a diagnosis: the level word (never by color alone), with
  // the level code and its meaning as the tooltip. Shared by the allocation advice and the connection doctor, which
  // each pass their own meaning of the five levels.
  import type { Uncertainty } from '../api-types/Uncertainty';
  import { UNCERTAINTY_LABEL } from '../lib/allocadvice';

  let {
    level,
    help,
    testid = 'alloc-certainty',
  }: {
    level: Uncertainty;
    /** What the level means here (the tooltip). */
    help: Record<Uncertainty, string>;
    testid?: string;
  } = $props();
</script>

<span class="cert {level.toLowerCase()}" title="{level}: {help[level]}" data-testid={testid} data-level={level}>{UNCERTAINTY_LABEL[level]}</span>

<style>
  .cert {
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
