<script lang="ts">
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { connectionText } from '../lib/events-model';

  let { ctx }: { ctx: ClusterContext } = $props();

  const text = $derived(connectionText(ctx.live.connection, ctx.live.reason));
</script>

<span
  class="stream {ctx.live.connection}"
  role="status"
  data-testid="stream-state"
  data-state={ctx.live.connection}
  title={text.tooltip}
  aria-label="Live updates: {text.label}. {text.tooltip}"
>
  <span class="dot" aria-hidden="true"></span>
  <span class="label">{text.label}</span>
</span>

<style>
  .stream {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
    color: var(--text-muted);
    cursor: default;
  }
  .dot {
    width: 9px;
    height: 9px;
    border-radius: 50%;
    flex: none;
    background: var(--text-muted);
    opacity: 0.6;
  }
  .live .dot {
    background: var(--ok);
    opacity: 1;
  }
  .connecting .dot,
  .reconnecting .dot {
    background: var(--warn);
    opacity: 1;
    animation: pulse 1.2s ease-in-out infinite;
  }
  @keyframes pulse {
    50% {
      opacity: 0.3;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .dot {
      animation: none !important;
    }
  }
  @media (max-width: 760px) {
    .label {
      display: none;
    }
  }
</style>
