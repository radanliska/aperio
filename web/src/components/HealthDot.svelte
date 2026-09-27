<script lang="ts">
  import { EM_DASH } from '../lib/format';

  let { status, label = true }: { status: string | null | undefined; label?: boolean } = $props();
  const known = $derived(status === 'green' || status === 'yellow' || status === 'red');
</script>

{#if status}
  <span class="health">
    <span class="dot {known ? status : 'unknown'}" aria-hidden="true"></span>
    {#if label}<span>{status}</span>{:else}<span class="sr">{status}</span>{/if}
  </span>
{:else}
  <span class="none">{EM_DASH}</span>
{/if}

<style>
  .health {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .dot {
    width: 9px;
    height: 9px;
    border-radius: 50%;
    flex: none;
    background: var(--text-muted);
  }
  .green {
    background: var(--ok);
  }
  .yellow {
    background: var(--warn);
  }
  .red {
    background: var(--error);
  }
  .none {
    color: var(--text-muted);
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
