<script lang="ts">
  import Loading from './Loading.svelte';
  import { onMount } from 'svelte';
  import type { NodeRow } from '../api-types/NodeRow';
  import type { ShardRow } from '../api-types/ShardRow';
  import type { Window } from '../api-types/Window';
  import { access } from '../lib/access.svelte';
  import { ApiError, api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import { relocate } from '../lib/shards';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';

  interface Props {
    ctx: ClusterContext;
    index: string;
    shard: ShardRow;
    /** `moved` is true when Elasticsearch accepted the command. */
    onclose: (moved: boolean) => void;
  }

  let { ctx, index, shard, onclose }: Props = $props();

  const gate = $derived(access.gate('shards.relocate', undefined, 'dialog'));

  let nodes = $state.raw<NodeRow[]>([]);
  let loadError = $state<string | null>(null);
  let loading = $state(true);
  let target = $state('');
  let filter = $state('');
  let busy = $state(false);
  let error = $state<string | null>(null);
  let privilege = $state<string | null>(null);

  const candidates = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    return nodes.filter((n) => n.name !== shard.node && (q === '' || n.name.toLowerCase().includes(q) || n.ip.includes(q)));
  });

  onMount(() => {
    const ac = new AbortController();
    api
      .get<Window<NodeRow>>(`${ctx.apiBase}/nodes`, { limit: 500, sort: 'name', dir: 'asc' }, ac.signal)
      .then((w) => {
        nodes = w.rows;
        loading = false;
      })
      .catch((e: unknown) => {
        if (ac.signal.aborted) return;
        loading = false;
        loadError = e instanceof Error ? e.message : 'Could not load the node list.';
      });
    return () => ac.abort();
  });

  // Keep the chosen node valid while the filter narrows the list.
  $effect(() => {
    if (!candidates.some((n) => n.name === target)) target = candidates[0]?.name ?? '';
  });

  async function go() {
    if (!shard.node || !target) return;
    busy = true;
    error = null;
    privilege = null;
    try {
      await relocate(ctx.apiBase, { index, shard: shard.shard, from_node: shard.node, to_node: target });
      onclose(true);
    } catch (e) {
      // Show what Elasticsearch said, verbatim.
      if (e instanceof ApiError) {
        error = e.es?.reason ?? e.message;
        privilege = e.es?.privilege ?? null;
      } else {
        error = e instanceof Error ? e.message : 'The relocation failed.';
      }
    } finally {
      busy = false;
    }
  }
</script>

<ConfirmDialog
  title="Relocate shard {shard.shard} of {index}"
  tone="warn"
  confirmLabel="Relocate shard"
  confirmDisabled={target === '' || loading || gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  error={error ? (privilege ? `${error} (missing privilege: ${privilege})` : error) : null}
  {busy}
  onconfirm={() => void go()}
  oncancel={() => onclose(false)}
>
  {#snippet reason()}<AccessReason action="shards.relocate" suffix="dialog" align="end" />{/snippet}
  <p class="lead">
    Move the {shard.primary ? 'primary' : 'replica'} copy of shard <strong>{shard.shard}</strong> of
    <code>{index}</code> ({formatBytes(shard.store_bytes)}, {shard.docs === null ? EM_DASH : formatInt(shard.docs)} docs)
    from <code>{shard.node}</code> to another node.
  </p>
  <p class="note">
    Elasticsearch copies the shard to the target node and then removes it from <code>{shard.node}</code>. While it
    copies, the shard shows as relocating and the target holds an initializing copy; large shards take a while and
    add disk and network load. Elasticsearch may refuse the move (a node that already holds a copy, allocation
    filters, disk watermarks); its answer is shown here.
  </p>

  <div class="pick">
    <label>
      <span>Filter nodes</span>
      <input type="text" bind:value={filter} placeholder="Name or IP" autocomplete="off" spellcheck="false" />
    </label>
    <label>
      <span>Target node</span>
      {#if loading}
        <Loading text="Loading nodes…" />
      {:else if loadError}
        <span class="invalid" role="alert">{loadError}</span>
      {:else}
        <select bind:value={target} aria-label="Target node" data-testid="relocate-target">
          {#each candidates as n (n.name)}
            <option value={n.name}>{n.name} ({n.ip}, {n.roles})</option>
          {/each}
          {#if candidates.length === 0}<option value="">No matching node</option>{/if}
        </select>
      {/if}
    </label>
  </div>
</ConfirmDialog>

<style>
  .lead,
  .note {
    margin: 0;
  }
  .note {
    color: var(--text-muted);
    font-size: 13px;
  }
  code {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .pick {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .pick label {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .invalid {
    color: var(--error);
  }
</style>
