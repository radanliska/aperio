<script lang="ts">
  // A card of the node detail: the time until this node's disk reaches the three watermarks (as
  // ranges) and its network traffic, node-to-node and client HTTP side by side. Both come from one
  // cheap `_nodes/stats` read per refresh (all nodes, a few KB); the card shows nothing when the
  // account may not read them.
  import { untrack } from 'svelte';
  import type { NodeDiskFillResponse } from '../api-types/NodeDiskFillResponse';
  import type { NodeNetworkResponse } from '../api-types/NodeNetworkResponse';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { DiskFillTrackers, FILL_HINT, fillMap, fillView } from '../lib/diskFill';
  import { EM_DASH, formatBytes } from '../lib/format';
  import { NET_HINT, formatByteRate, netMap, netTitle, netUnavailableText, type NetKind, type NetMap } from '../lib/nodeNetwork';
  import Hint from './Hint.svelte';

  let { ctx, name }: { ctx: ClusterContext; name: string } = $props();

  const apiBase = untrack(() => ctx.apiBase);
  const trackers = new DiskFillTrackers();
  let fill = $state.raw<NodeDiskFillResponse | null>(null);
  let now = $state(Date.now());
  let transport = $state.raw<NetMap | null>(null);
  let transportReady = $state(false);
  let http = $state.raw<NetMap | null>(null);
  let httpReady = $state(false);
  let controller: AbortController | null = null;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    const get = <T,>(path: string) => api.get<T>(`${apiBase}/${path}`, undefined, mine.signal).catch(() => null);
    const [f, t, h] = await Promise.all([
      get<NodeDiskFillResponse>('node-disk-fill'),
      get<NodeNetworkResponse>('node-network?kind=transport'),
      get<NodeNetworkResponse>('node-network?kind=http'),
    ]);
    if (controller !== mine || mine.signal.aborted) return;
    if (f) trackers.update(f);
    fill = f;
    now = Date.now();
    transport = t ? netMap(t) : null;
    transportReady = t?.ready ?? false;
    http = h ? netMap(h) : null;
    httpReady = h?.ready ?? false;
  }

  $effect(() => {
    if (name === '') return;
    untrack(() => void load());
    return () => controller?.abort();
  });
  $effect(() => {
    if (name === '') return;
    return followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void load(), 2000);
  });

  const row = $derived(fill ? (fillMap(fill).get(name) ?? null) : null);
  const view = $derived(row ? fillView(row, trackers, now) : null);

  const KINDS: ReadonlyArray<{ kind: NetKind; label: string }> = [
    { kind: 'transport', label: 'Node-to-node' },
    { kind: 'http', label: 'Client HTTP payload' },
  ];
  const shown = $derived(row !== null || transport?.has(name) === true || http?.has(name) === true);
</script>

{#if shown}
  <section class="card" aria-labelledby="h-traffic" data-testid="node-traffic">
    <h2 id="h-traffic">Disk growth and network</h2>
    {#if row && view}
      <h3 class="sub">Time until the disk is full <Hint text={FILL_HINT} label="About the disk estimate" /></h3>
      <p class="head" data-testid="node-fill-text">{view.text}</p>
      <ul class="lines" data-testid="node-fill-lines">
        {#each view.lines as l (l)}<li>{l}</li>{/each}
      </ul>
    {/if}
    {#if transport || http}
      <h3 class="sub">Network traffic</h3>
      <dl class="kv" data-testid="node-net">
        {#each KINDS as k (k.kind)}
          {@const map = k.kind === 'transport' ? transport : http}
          {@const ready = k.kind === 'transport' ? transportReady : httpReady}
          {@const r = map?.get(name)}
          <dt>{k.label} <Hint text={NET_HINT[k.kind]} label="About {k.label}" /></dt>
          {#if r && r.available}
            <dd class="mono" title="{netTitle(k.kind, 'rx', r, ready)} {netTitle(k.kind, 'tx', r, ready)}">
              in {formatByteRate(r.rx_per_s)}, out {formatByteRate(r.tx_per_s)}
              <span class="muted">(since start: in {formatBytes(r.rx_total)}, out {formatBytes(r.tx_total)})</span>
            </dd>
          {:else}
            <dd class="mono muted" title={netUnavailableText(k.kind)}>{EM_DASH}</dd>
          {/if}
        {/each}
      </dl>
    {/if}
  </section>
{/if}

<style>
  .sub {
    margin: 10px 0 4px;
    font-size: 13px;
    font-weight: 600;
  }
  .head {
    margin: 0 0 4px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .lines {
    margin: 0;
    padding-left: 18px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .kv {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 3px 14px;
    margin: 0;
    font-size: 12.5px;
  }
  .kv dt {
    color: var(--text-muted);
  }
  .kv dd {
    margin: 0;
  }
  .mono {
    font-family: var(--mono);
  }
  .muted {
    color: var(--text-muted);
  }
</style>
