<script lang="ts">
  // A snapshot state as a word in a tinted box: the word carries the meaning, the tint only helps.
  import { stateTone } from '../lib/snapshots';

  let { state }: { state: string } = $props();
  const tone = $derived(stateTone(state));
</script>

<span class="badge {tone}" data-testid="state-badge" data-state={state}>{state.replace('_', ' ')}</span>

<style>
  .badge {
    display: inline-block;
    padding: 0 8px;
    border-radius: 10px;
    border: 1px solid var(--border);
    font-size: 11.5px;
    font-weight: 600;
    letter-spacing: 0.02em;
    line-height: 18px;
    white-space: nowrap;
  }
  .ok {
    color: var(--ok-text);
    border-color: color-mix(in srgb, var(--ok) 55%, var(--border));
    background: color-mix(in srgb, var(--ok) 12%, var(--surface));
  }
  .warn {
    color: var(--warn-text);
    border-color: color-mix(in srgb, var(--warn) 60%, var(--border));
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
  }
  .bad {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 55%, var(--border));
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
  }
  .run {
    color: var(--g-started, #1f6fb5);
    border-color: color-mix(in srgb, var(--g-started, #1f6fb5) 55%, var(--border));
    background: color-mix(in srgb, var(--g-started, #1f6fb5) 12%, var(--surface));
  }
  .muted {
    color: var(--text-muted);
  }
</style>
