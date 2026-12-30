<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import type { ShardRow } from '../api-types/ShardRow';
  import { clusterHash } from '../lib/route';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import VList from './VList.svelte';

  let { clusterId, shards }: { clusterId: string; shards: ShardRow[] } = $props();

  const stateClass = (s: string) => s.toLowerCase();
</script>

{#if shards.length === 0}
  <p class="empty">No shards are allocated for this index (closed indices have none).</p>
{:else}
  <div class="head row" role="presentation">
    <div>Shard</div>
    <div>Type</div>
    <div>State</div>
    <div class="num">Docs</div>
    <div class="num">Store</div>
    <div>Node</div>
    <div>Details</div>
  </div>
  <VList items={shards} rowHeight={30} label="Shards">
    {#snippet row(s: ShardRow)}
      <div class="row line">
        <div>{s.shard}</div>
        <div>{s.primary ? 'primary' : 'replica'}</div>
        <div><span class="state {stateClass(s.state)}">{s.state.toLowerCase()}</span></div>
        <div class="num">{s.docs === null ? EM_DASH : formatInt(s.docs)}</div>
        <div class="num">{formatBytes(s.store_bytes)}</div>
        <div class="node">
          {#if s.node}<span class="mono"><EntityLink cluster={clusterId} kind="node" name={s.node} /></span>{:else}{EM_DASH}{/if}
        </div>
        <div class="detail">
          {#if s.relocating_to}moving to <span class="mono"><EntityLink cluster={clusterId} kind="node" name={s.relocating_to} /></span>{/if}
          {#if s.unassigned_reason}<code>{s.unassigned_reason}</code>{/if}
        </div>
      </div>
    {/snippet}
  </VList>
{/if}

<style>
  .row {
    display: grid;
    grid-template-columns: 70px 80px 120px 130px 100px minmax(160px, 1fr) minmax(160px, 1fr);
    column-gap: 16px;
    align-items: center;
    padding: 0 16px;
  }
  .head {
    height: 30px;
    background: var(--surface-2);
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
    font-size: 12px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
  }
  .line {
    height: 100%;
    background: var(--surface);
    border-bottom: 1px solid var(--row-border);
  }
  .line:hover {
    background: var(--row-hover);
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .mono,
  code {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .node,
  .detail {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .state {
    padding: 0 8px;
    border-radius: 9px;
    font-size: 12px;
    border: 1px solid var(--border);
  }
  .state.started {
    color: var(--ok-text);
    border-color: var(--ok);
  }
  .state.initializing,
  .state.relocating {
    color: var(--warn-text);
    border-color: var(--warn);
  }
  .state.unassigned {
    color: var(--error);
    border-color: var(--error);
  }
  .empty {
    text-align: center;
    color: var(--text-muted);
    padding: 32px 16px;
  }
</style>
