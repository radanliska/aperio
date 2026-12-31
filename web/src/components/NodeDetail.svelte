<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { NodeDetail } from '../api-types/NodeDetail';
  import type { NodeInfo } from '../api-types/NodeInfo';
  import type { NodeStats } from '../api-types/NodeStats';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatDateTime, formatInt, formatLoad } from '../lib/format';
  import { NODE_SECTIONS, nodeSectionHashSub, nodeSectionOf } from '../lib/nodeShards';
  import { clusterHash } from '../lib/route';
  import { TableSort } from '../lib/tablesort.svelte';
  import { formatCompact, formatDuration, ratioPercent, sectionError } from '../lib/units';
  import ErrorView from './ErrorView.svelte';
  import Gauge from './Gauge.svelte';
  import NodeShards from './NodeShards.svelte';
  import NodeTrafficCard from './NodeTrafficCard.svelte';
  import RateChips from './RateChips.svelte';
  import SortTh from './SortTh.svelte';

  let { ctx, arg, sub }: { ctx: ClusterContext; arg?: string; sub?: string } = $props();

  // The section is part of the route (`#/c/<cluster>/node/<name>/shards`), so it can be linked.
  const section = $derived(nodeSectionOf(sub));

  const name = untrack(() => arg ?? '');
  const url = `${untrack(() => ctx.apiBase)}/nodes/${encodeURIComponent(name)}`;

  let detail = $state.raw<NodeDetail | null>(null);
  let error = $state.raw<unknown>(null);
  let loading = $state(true);
  let controller: AbortController | undefined;

  async function load(silent: boolean): Promise<void> {
    controller?.abort();
    const c = new AbortController();
    controller = c;
    if (!silent) loading = true;
    try {
      const d = await api.get<NodeDetail>(url, undefined, c.signal);
      if (c.signal.aborted) return;
      detail = d;
      error = null;
    } catch (e) {
      if (c.signal.aborted) return;
      error = e;
    } finally {
      if (controller === c) {
        loading = false;
        controller = undefined;
      }
    }
  }

  $effect(() => {
    if (name === '') return;
    untrack(() => void load(false));
    return () => controller?.abort();
  });

  // Live numbers follow the refresh interval and manual refreshes.
  $effect(() => {
    if (name === '') return;
    return followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => {
      if (detail) void load(true);
    });
  });

  const info = $derived<NodeInfo | null>(detail?.info.data ?? null);
  const infoError = $derived(detail?.info.error ? sectionError(detail.info.error) : null);
  const stats = $derived<NodeStats | null>(detail?.stats.data ?? null);
  const statsError = $derived(detail?.stats.error ? sectionError(detail.stats.error) : null);

  const heapMax = $derived(stats?.jvm?.mem?.heap_max_in_bytes ?? info?.jvm?.mem?.heap_max_in_bytes ?? null);
  const heapUsed = $derived(stats?.jvm?.mem?.heap_used_in_bytes ?? null);
  const heapPct = $derived(stats?.jvm?.mem?.heap_used_percent ?? ratioPercent(heapUsed, heapMax));
  const cores = $derived(stats?.os?.cpu?.available_processors ?? info?.os?.available_processors ?? null);
  const load1 = $derived(stats?.os?.cpu?.load_average?.['1m'] ?? null);
  const loadPct = $derived(load1 !== null && cores ? ratioPercent(load1, cores) : null);
  const fsTotal = $derived(stats?.fs?.total?.total_in_bytes ?? null);
  const fsFree = $derived(stats?.fs?.total?.free_in_bytes ?? null);
  const fsUsed = $derived(fsTotal !== null && fsFree !== null ? fsTotal - fsFree : null);
  const fdOpen = $derived(stats?.process?.open_file_descriptors ?? null);
  const fdMax = $derived(stats?.process?.max_file_descriptors ?? null);

  const pools = $derived(Object.entries(stats?.thread_pool ?? {}).sort(([a], [b]) => (a < b ? -1 : 1)));
  const poolTotals = $derived({
    active: pools.reduce((n, [, p]) => n + (p.active ?? 0), 0),
    queue: pools.reduce((n, [, p]) => n + (p.queue ?? 0), 0),
    rejected: pools.reduce((n, [, p]) => n + (p.rejected ?? 0), 0),
  });
  const poolSort = new TableSort({ sort: 'pool', dir: 'asc' });
  const gcSort = new TableSort({ sort: 'collector', dir: 'asc' });
  const collectors = $derived(Object.entries(stats?.jvm?.gc?.collectors ?? {}).sort(([a], [b]) => (a < b ? -1 : 1)));
  const breakers = $derived(Object.entries(stats?.breakers ?? {}).sort(([a], [b]) => (a < b ? -1 : 1)));
  const attributes = $derived(Object.entries(info?.attributes ?? {}).sort(([a], [b]) => (a < b ? -1 : 1)));

  const n = (v: number | null | undefined) => (v === null || v === undefined ? EM_DASH : formatInt(v));
</script>

{#if name === ''}
  <p class="state">No node selected. <a href={clusterHash(ctx.id, 'nodes')}>Go to the nodes</a>.</p>
{:else}
<div class="page" class:fixed={section === 'shards'}>
  <header class="head">
    <a class="back" href={clusterHash(ctx.id, 'nodes')}>&larr; All nodes</a>
    <div class="titleline">
      <h1 class="name">{info?.name ?? name}</h1>
      {#if info}
        <span class="mono muted">{info.ip}</span>
        <span class="ver">Elasticsearch {info.version}</span>
        <span class="roles">
          {#each info.roles as r (r)}<span class="role">{r}</span>{/each}
        </span>
      {/if}
      <RateChips {ctx} kind="node" name={info?.name ?? name} />
      <span class="spacer"></span>
      {#if stats?.timestamp}<span class="muted small">stats taken {formatDateTime(stats.timestamp)}</span>{/if}
    </div>
  </header>

  <div class="sections" role="tablist" aria-label="Node sections" data-testid="node-sections">
    {#each NODE_SECTIONS as t (t.id)}
      <a
        role="tab"
        href={entityHref(ctx.id, 'node', name, nodeSectionHashSub(t.id))}
        aria-selected={section === t.id}
        class:active={section === t.id}
        data-testid="node-section-{t.id}">{t.label}</a
      >
    {/each}
  </div>

  {#if section === 'shards'}
    <div class="shardspane" role="tabpanel" data-testid="node-shards">
      {#key name}<NodeShards {ctx} {name} />{/key}
    </div>
  {:else if loading && !detail}
    <div class="state"><Loading text="Loading node…" /></div>
  {:else if error && !detail}
    <ErrorView error={error} onretry={() => void load(false)} />
  {:else if detail}
    {#if error}<ErrorView {error} onretry={() => void load(false)} compact />{/if}
    <div class="body">
      <h2 class="sec">Resources</h2>
      {#if statsError}
        <ErrorView error={statsError} onretry={() => void load(false)} />
      {:else if stats}
        <div class="gauges" data-testid="node-gauges">
          <Gauge
            label="JVM heap"
            percent={heapPct}
            text={formatBytes(heapUsed)}
            sub="of {formatBytes(heapMax)} max"
          />
          <Gauge label="CPU" percent={stats.os?.cpu?.percent ?? null} text="{stats.os?.cpu?.percent ?? EM_DASH}%" sub="process {stats.process?.cpu?.percent ?? EM_DASH}%" />
          <Gauge
            label="Load average (1m)"
            percent={loadPct}
            text={formatLoad(load1)}
            sub="5m {formatLoad(stats.os?.cpu?.load_average?.['5m'])}, 15m {formatLoad(stats.os?.cpu?.load_average?.['15m'])}, {cores ?? EM_DASH} cores"
          />
          <Gauge
            label="OS memory"
            percent={stats.os?.mem?.used_percent ?? null}
            text={formatBytes(stats.os?.mem?.used_in_bytes)}
            sub="of {formatBytes(stats.os?.mem?.total_in_bytes)}"
          />
          <Gauge
            label="Disk"
            percent={ratioPercent(fsUsed, fsTotal)}
            text={formatBytes(fsUsed)}
            sub="of {formatBytes(fsTotal)}, {formatBytes(fsFree)} free"
          />
          <Gauge
            label="File descriptors"
            percent={ratioPercent(fdOpen, fdMax)}
            text={n(fdOpen)}
            sub="of {n(fdMax)}"
          />
        </div>
      {/if}

      <div class="cards">
        {#if stats}
          <section class="card" aria-labelledby="h-pools">
            <h2 id="h-pools">Thread pools</h2>
            <p class="muted small">
              {pools.length} pools, {formatInt(poolTotals.active)} active threads, {formatInt(poolTotals.queue)} queued,
              <span class:bad={poolTotals.rejected > 0}>{formatInt(poolTotals.rejected)} rejected</span>
              &middot; {n(stats.jvm?.threads?.count)} JVM threads (peak {n(stats.jvm?.threads?.peak_count)})
            </p>
            <div class="scroll">
              <table data-resize-exempt="scrolls inside a fixed layout, not resizable yet">
                <thead>
                  <tr>
                    <SortTh label="Pool" {...poolSort.col('pool')} />
                    <SortTh label="Threads" {...poolSort.col('threads', 'number')} />
                    <SortTh label="Active" {...poolSort.col('active', 'number')} />
                    <SortTh label="Queue" {...poolSort.col('queue', 'number')} />
                    <SortTh label="Rejected" {...poolSort.col('rejected', 'number')} />
                    <SortTh label="Completed" {...poolSort.col('completed', 'number')} />
                  </tr>
                </thead>
                <tbody>
                  {#each poolSort.apply(pools, (e, k) => (k === 'pool' ? e[0] : (e[1][k as 'threads' | 'active' | 'queue' | 'rejected' | 'completed'] ?? null)), (e) => e[0]) as [pool, p] (pool)}
                    <tr>
                      <th scope="row" class="mono">{pool}</th>
                      <td class="num">{n(p.threads)}</td>
                      <td class="num">{n(p.active)}</td>
                      <td class="num" class:warn={(p.queue ?? 0) > 0}>{n(p.queue)}</td>
                      <td class="num" class:bad={(p.rejected ?? 0) > 0}>{n(p.rejected)}</td>
                      <td class="num">{formatCompact(p.completed)}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          </section>

          <section class="card" aria-labelledby="h-gc">
            <h2 id="h-gc">Garbage collection</h2>
            <p class="muted small">JVM uptime {formatDuration(stats.jvm?.uptime_in_millis)}</p>
            <table data-resize-exempt="scrolls inside a fixed layout, not resizable yet">
              <thead>
                <tr>
                  <SortTh label="Collector" {...gcSort.col('collector')} />
                  <SortTh label="Runs" {...gcSort.col('runs', 'number')} />
                  <SortTh label="Total time" {...gcSort.col('total', 'number')} />
                  <SortTh label="Average" {...gcSort.col('average', 'number')} />
                </tr>
              </thead>
              <tbody>
                {#each gcSort.apply(collectors, (e, k) => (k === 'collector' ? e[0] : k === 'runs' ? e[1].collection_count : k === 'total' ? e[1].collection_time_in_millis : e[1].collection_count && e[1].collection_time_in_millis !== null ? e[1].collection_time_in_millis / e[1].collection_count : null), (e) => e[0]) as [cname, g] (cname)}
                  <tr>
                    <th scope="row">{cname}</th>
                    <td class="num">{n(g.collection_count)}</td>
                    <td class="num">{formatDuration(g.collection_time_in_millis)}</td>
                    <td class="num">
                      {g.collection_count && g.collection_time_in_millis !== null
                        ? formatDuration(g.collection_time_in_millis / g.collection_count)
                        : EM_DASH}
                    </td>
                  </tr>
                {:else}
                  <tr><td colspan="4" class="muted">No collectors reported.</td></tr>
                {/each}
              </tbody>
            </table>
            <p class="muted small">
              Non-heap memory: {formatBytes(stats.jvm?.mem?.non_heap_used_in_bytes)} used.
            </p>
          </section>

          <section class="card" aria-labelledby="h-br">
            <h2 id="h-br">Circuit breakers</h2>
            <div class="breakers">
              {#each breakers as [bname, b] (bname)}
                <Gauge
                  label={bname}
                  percent={ratioPercent(b.estimated_size_in_bytes, b.limit_size_in_bytes)}
                  text={formatBytes(b.estimated_size_in_bytes)}
                  sub="limit {formatBytes(b.limit_size_in_bytes)}{(b.tripped ?? 0) > 0 ? `, tripped ${b.tripped}x` : ''}"
                />
              {:else}
                <p class="muted">No breakers reported.</p>
              {/each}
            </div>
          </section>

          <section class="card" aria-labelledby="h-http">
            <h2 id="h-http">HTTP and data</h2>
            <dl class="kv">
              <dt>Open HTTP connections</dt><dd>{n(stats.http?.current_open)}</dd>
              <dt>HTTP connections opened</dt><dd>{n(stats.http?.total_opened)}</dd>
              <dt>Documents on node</dt><dd>{n(stats.indices?.docs?.count)}</dd>
              <dt>Deleted documents</dt><dd>{n(stats.indices?.docs?.deleted)}</dd>
              <dt>Store size</dt><dd>{formatBytes(stats.indices?.store?.size_in_bytes)}</dd>
              <dt>Index operations</dt><dd>{n(stats.indices?.indexing?.index_total)}</dd>
              <dt>Indexing time</dt><dd>{formatDuration(stats.indices?.indexing?.index_time_in_millis)}</dd>
              <dt>Queries</dt><dd>{n(stats.indices?.search?.query_total)}</dd>
              <dt>Query time</dt><dd>{formatDuration(stats.indices?.search?.query_time_in_millis)}</dd>
              <dt>Fetches</dt><dd>{n(stats.indices?.search?.fetch_total)}</dd>
            </dl>
          </section>
        {/if}

        <NodeTrafficCard {ctx} {name} />

        <section class="card wide" aria-labelledby="h-info">
          <h2 id="h-info">Node information</h2>
          {#if infoError}
            <ErrorView error={infoError} onretry={() => void load(false)} />
          {:else if info}
            <div class="infogrid">
              <dl class="kv">
                <dt>Node ID</dt><dd class="mono">{info.id}</dd>
                <dt>Host</dt><dd class="mono">{info.host}</dd>
                <dt>IP</dt><dd class="mono">{info.ip}</dd>
                <dt>Transport address</dt><dd class="mono">{info.transport_address}</dd>
                <dt>Version</dt><dd>{info.version}</dd>
                <dt>Roles</dt><dd>{info.roles.join(', ') || EM_DASH}</dd>
              </dl>
              <dl class="kv">
                <dt>Operating system</dt><dd>{info.os?.pretty_name ?? info.os?.name ?? EM_DASH}</dd>
                <dt>Architecture</dt><dd>{info.os?.arch ?? EM_DASH}</dd>
                <dt>Kernel</dt><dd>{info.os?.version ?? EM_DASH}</dd>
                <dt>Processors</dt><dd>{n(info.os?.available_processors)} available, {n(info.os?.allocated_processors)} allocated</dd>
              </dl>
              <dl class="kv">
                <dt>JVM</dt><dd>{info.jvm?.vm_name ?? EM_DASH} {info.jvm?.version ?? ''}</dd>
                <dt>Vendor</dt><dd>{info.jvm?.vm_vendor ?? EM_DASH}</dd>
                <dt>VM version</dt><dd>{info.jvm?.vm_version ?? EM_DASH}</dd>
                <dt>Bundled JDK</dt><dd>{info.jvm?.using_bundled_jdk === null || info.jvm?.using_bundled_jdk === undefined ? EM_DASH : info.jvm.using_bundled_jdk ? 'yes' : 'no'}</dd>
                <dt>JVM started</dt><dd>{formatDateTime(info.jvm?.start_time_in_millis)}</dd>
                <dt>Heap (initial / max)</dt><dd>{formatBytes(info.jvm?.mem?.heap_init_in_bytes)} / {formatBytes(info.jvm?.mem?.heap_max_in_bytes)}</dd>
                <dt>Direct memory max</dt><dd>{formatBytes(info.jvm?.mem?.direct_max_in_bytes)}</dd>
              </dl>
            </div>
            {#if attributes.length > 0}
              <details class="attrs">
                <summary>Node attributes ({attributes.length})</summary>
                <dl class="kv">
                  {#each attributes as [k, v] (k)}
                    <dt class="mono">{k}</dt><dd class="mono">{v}</dd>
                  {/each}
                </dl>
              </details>
            {/if}
          {/if}
        </section>
      </div>
    </div>
  {/if}
</div>
{/if}

<style>
  .page {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: auto;
  }
  .page.fixed {
    overflow: hidden;
  }
  .sections {
    display: flex;
    gap: 2px;
    padding: 0 16px;
    border-bottom: 1px solid var(--border);
  }
  .sections [role='tab'] {
    border-bottom: 2px solid transparent;
    padding: 6px 14px;
    color: var(--text-muted);
    text-decoration: none;
  }
  .sections [role='tab']:hover {
    color: var(--text);
  }
  .sections [role='tab'].active {
    color: var(--text);
    border-bottom-color: var(--accent);
    font-weight: 600;
  }
  .shardspane {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .head {
    padding: 10px 16px 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .back {
    font-size: 13px;
    width: fit-content;
  }
  .titleline {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .name {
    font-family: var(--mono);
    font-size: 18px;
  }
  .ver {
    color: var(--text-muted);
  }
  .roles {
    display: inline-flex;
    gap: 4px;
    flex-wrap: wrap;
  }
  .role {
    font-family: var(--mono);
    font-size: 11.5px;
    background: var(--accent-soft);
    border-radius: 3px;
    padding: 0 6px;
    line-height: 18px;
  }
  .spacer {
    flex: 1;
  }
  .muted {
    color: var(--text-muted);
  }
  .small {
    font-size: 12.5px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
  .body {
    padding: 0 16px 24px;
  }
  .sec {
    font-size: 14px;
    margin: 8px 0;
  }
  .gauges {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
    gap: 16px 24px;
    padding: 14px 16px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(420px, 1fr));
    gap: 16px;
    margin-top: 16px;
    align-items: start;
  }
  .card {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 10px 14px 12px;
    min-width: 0;
  }
  .card.wide {
    grid-column: 1 / -1;
  }
  .card h2 {
    font-size: 14px;
    margin-bottom: 4px;
  }
  .card p {
    margin: 2px 0 8px;
  }
  .scroll {
    max-height: 340px;
    overflow: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
  }
  table :global(th),
  td {
    padding: 3px 8px;
    text-align: left;
    font-weight: normal;
    border-bottom: 1px solid var(--row-border);
  }
  table :global(thead th) {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
    font-weight: 600;
    position: sticky;
    top: 0;
    background: var(--surface);
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .warn {
    color: var(--warn-text);
    font-weight: 600;
  }
  .bad {
    color: var(--error);
    font-weight: 600;
  }
  .breakers {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(180px, 1fr));
    gap: 12px 20px;
  }
  .kv {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 3px 14px;
    margin: 0;
  }
  .kv dt {
    color: var(--text-muted);
  }
  .kv dd {
    margin: 0;
    overflow-wrap: anywhere;
    font-variant-numeric: tabular-nums;
  }
  .infogrid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(320px, 1fr));
    gap: 16px 32px;
  }
  .attrs {
    margin-top: 10px;
  }
  .attrs summary {
    cursor: pointer;
  }
</style>
