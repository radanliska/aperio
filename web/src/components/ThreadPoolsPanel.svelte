<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { OpsFinding } from '../api-types/OpsFinding';
  import type { ThreadPoolsResponse } from '../api-types/ThreadPoolsResponse';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatInt } from '../lib/format';
  import {
    buildPoolsQuery,
    formatDuration,
    formatQueueSize,
    formatRate,
    initialPoolsState,
    PAGE_SIZES,
    normalizePageSize,
    offsetAfterRefresh,
    offsetForPageSize,
    pageLabel,
    pageRange,
    queueLevel,
    rejectionLevel,
    showRatesHint,
    sparkText,
    sparkline,
    type PoolSortKey,
    type PoolsState,
  } from '../lib/opsinsight';
  import { clusterHash } from '../lib/route';
  import { loadSub, resolveSub, saveSub } from '../lib/subtabs';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';
  import SubTabs from './SubTabs.svelte';

  const TEXT = {
    pool: 'Pool',
    allPools: 'All pools',
    node: 'Node',
    nodePlaceholder: 'Filter by node name',
    refresh: 'Refresh',
    loading: 'Loading the thread pools…',
    empty: 'No thread pool matches the filters.',
    rates: 'Rates (per second) appear after the second refresh: they need two samples.',
    summaries: 'Thread pools of the whole cluster',
    table: 'Thread pools per node',
    approx: 'approx. wait',
    approxHint:
      'Elasticsearch does not report how long items wait in a thread pool queue. This figure is only an estimate: the queue length divided by the recent completion rate. It is empty when the rate is unknown or about zero.',
    approxLabel: 'About the approximate wait',
    rejectedHint: 'Rejected counts are cumulative since the node started; the per-second figure is the recent change.',
    rejectedLabel: 'About rejections',
    queued: 'queue not empty',
    rejecting: 'rejecting now',
    hadRejections: 'has rejected requests',
    prev: 'Previous page',
    perPage: 'Rows per page',
    pagerLabel: 'Pages',
    next: 'Next page',
    hotThreads: 'Hot threads',
    queueWord: 'queue',
    activeWord: 'active',
    rejectedS: 'rejected/s',
    topQueue: 'Longest queues',
    topRejected: 'Most rejections',
    filterPool: (p: string) => `Show only the ${p} pool`,
    nodes: (n: number) => `${formatInt(n)} ${n === 1 ? 'node' : 'nodes'}`,
    hotFor: (n: string) => `Get hot threads of ${n}`,
    sections: 'Thread pool sections',
    subPools: 'Pools',
    subNodes: 'Nodes',
    sample: (n: number, s: number) => `${n} ${n === 1 ? 'sample' : 'samples'} over ${formatDuration(s * 1000)}`,
  };

  const COLUMNS: ReadonlyArray<{ key: PoolSortKey; label: string; num: boolean }> = [
    { key: 'node', label: 'Node', num: false },
    { key: 'pool', label: 'Pool', num: false },
    { key: 'active', label: 'Active', num: true },
    { key: 'threads', label: 'Threads', num: true },
    { key: 'queue', label: 'Queue', num: true },
    { key: 'queue_size', label: 'Queue size', num: true },
    { key: 'rejected', label: 'Rejected', num: true },
    { key: 'rejected_per_s', label: 'Rejected/s', num: true },
    { key: 'completed', label: 'Completed', num: true },
    { key: 'completed_per_s', label: 'Completed/s', num: true },
    { key: 'largest', label: 'Largest', num: true },
    { key: 'approx_wait_ms', label: 'Approx. wait', num: true },
  ];

  let { ctx, apiBase, sub, onfindings }: { ctx: ClusterContext; apiBase: string; sub?: string; onfindings: (l: OpsFinding[]) => void } = $props();

  // ---- sections: the summaries of the pools, and the table of every node and pool; the route names one
  // (`#/c/<id>/ops/pools/nodes`), else the one used last. One request serves both.
  const SUBS = ['pools', 'nodes'] as const;
  type PoolsSub = (typeof SUBS)[number];
  const SUB_KEY = 'ap.poolsSub';
  let remembered = $state<string | null>(loadSub(SUB_KEY));
  const section = $derived<PoolsSub>(resolveSub(SUBS, sub, remembered, 'pools'));
  const subLinks = $derived(SUBS.map((id) => ({ id, label: id === 'pools' ? TEXT.subPools : TEXT.subNodes, href: clusterHash(ctx.id, 'ops', 'pools', id) })));
  function pickSub(id: string): void {
    remembered = id;
    saveSub(SUB_KEY, id);
  }
  $effect(() => {
    if (sub && (SUBS as readonly string[]).includes(sub)) pickSub(sub);
  });

  let q = $state<PoolsState>(initialPoolsState());
  let nodeText = $state('');
  let data = $state.raw<ThreadPoolsResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let controller: AbortController | null = null;
  let generation = 0;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    const gen = ++generation;
    loading = true;
    try {
      const r = await api.get<ThreadPoolsResponse>(`${apiBase}/threadpools`, buildPoolsQuery(q), mine.signal);
      if (gen !== generation) return;
      data = r;
      error = null;
      onfindings(r.findings);
      const off = offsetAfterRefresh(q.offset, r.total, q.limit);
      if (off !== q.offset) {
        q = { ...q, offset: off };
        void load();
      }
    } catch (e) {
      if (gen !== generation || mine.signal.aborted) return;
      error = e;
    } finally {
      if (gen === generation) loading = false;
    }
  }

  function change(patch: Partial<PoolsState>): void {
    q = { ...q, offset: 0, ...patch };
    void load();
  }

  function setPageSize(value: string): void {
    const limit = normalizePageSize(Number(value));
    q = { ...q, limit, offset: offsetForPageSize(q.offset, limit) };
    void load();
  }

  function page(delta: number): void {
    q = { ...q, offset: Math.max(0, q.offset + delta * q.limit) };
    void load();
  }

  let timer: ReturnType<typeof setTimeout> | undefined;
  function onNode(): void {
    clearTimeout(timer);
    timer = setTimeout(() => change({ node: nodeText }), 300);
  }

  $effect(() => {
    untrack(() => void load());
    return () => {
      clearTimeout(timer);
      controller?.abort();
    };
  });
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void load(), 2000));

  const lvlClass = (l: 'ok' | 'warn' | 'crit') => (l === 'crit' ? 'crit-v' : l === 'warn' ? 'warn-v' : '');
</script>

<div class="panel" data-testid="pools-panel">
  <div class="toolbar">
    <label>
      {TEXT.pool}
      <select value={q.pool} onchange={(e) => change({ pool: e.currentTarget.value })} data-testid="pools-pool">
        <option value="">{TEXT.allPools}</option>
        {#each data?.pool_names ?? [] as p (p)}<option value={p}>{p}</option>{/each}
      </select>
    </label>
    <label>
      {TEXT.node}
      <input type="search" placeholder={TEXT.nodePlaceholder} bind:value={nodeText} oninput={onNode} data-testid="pools-node" />
    </label>
    <button type="button" onclick={() => void load()} disabled={loading}>{TEXT.refresh}</button>
    {#if data}<span class="grow" role="status">{TEXT.sample(data.sample_count, data.sample_span_s)}</span>{/if}
  </div>

  {#if showRatesHint(data)}
    <p class="note" data-testid="pools-rates-note">{TEXT.rates}</p>
  {/if}

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}

    <SubTabs label={TEXT.sections} tabs={subLinks} current={section} testid="pools-sub" onpick={pickSub} />
    {#if section === 'pools'}
    <ul class="cards" aria-label={TEXT.summaries} data-testid="pools-cards">
      {#each data.pools as p (p.pool)}
        {@const sp = sparkline(p.history, 120, 28)}
        <li class="card">
          <div class="head">
            <button type="button" class="linkbtn mono" title={TEXT.filterPool(p.pool)} onclick={() => { change({ pool: p.pool }); location.hash = clusterHash(ctx.id, 'ops', 'pools', 'nodes'); }}>{p.pool}</button>
            <span class="muted">{TEXT.nodes(p.nodes)}</span>
          </div>
          <dl>
            <div>
              <dt>{TEXT.queueWord}</dt>
              <dd class={lvlClass(queueLevel(p.queue, p.queue_size))}>
                {formatInt(p.queue)}{#if p.queue > 0}<span class="sr"> ({TEXT.queued})</span>{/if}
              </dd>
            </div>
            <div>
              <dt>{TEXT.activeWord}</dt>
              <dd>{formatInt(p.active)}/{formatInt(p.threads)}</dd>
            </div>
            <div>
              <dt>{TEXT.rejectedS}</dt>
              <dd class={lvlClass(rejectionLevel(p.rejected, p.rejected_per_s))}>
                {formatRate(p.rejected_per_s)}
                {#if p.rejected_per_s !== null && p.rejected_per_s > 0}<span class="sr"> ({TEXT.rejecting})</span>{/if}
              </dd>
            </div>
          </dl>
          <svg class="spark" viewBox="0 0 120 28" width="120" height="28" role="img" aria-label={sparkText(p.pool, p.history)}>
            {#if sp.line}<polyline points={sp.line} fill="none" stroke="var(--accent)" stroke-width="1.5" />{:else}<line x1="2" y1="26" x2="118" y2="26" stroke="var(--border)" />{/if}
          </svg>
          {#if p.top_by_queue.length > 0}
            <p class="top"><span class="muted">{TEXT.topQueue}:</span> {p.top_by_queue.map((n) => `${n.node} (${formatInt(n.queue)})`).join(', ')}</p>
          {/if}
          {#if p.top_by_rejections.length > 0}
            <p class="top"><span class="muted">{TEXT.topRejected}:</span> {p.top_by_rejections.map((n) => `${n.node} (${formatInt(n.rejected)})`).join(', ')}</p>
          {/if}
        </li>
      {/each}
    </ul>
    {:else}
    {#if data.rows.length === 0}
      <p class="state" data-testid="pools-empty">{TEXT.empty}</p>
    {:else}
      <div class="scroll">
        <table use:resizableTable={{ id: 'threadpools' }} aria-label={TEXT.table} data-testid="pools-table">
          <thead>
            <tr>
              {#each COLUMNS as c (c.key)}
                <SortTh label={c.label} key={c.key} kind={c.num ? 'number' : 'text'} sort={q.sort} dir={q.dir} onsort={(n) => change({ sort: n.sort as PoolSortKey, dir: n.dir })}>
                  {#if c.key === 'approx_wait_ms'}<Hint text={TEXT.approxHint} label={TEXT.approxLabel} align="end" />{/if}
                  {#if c.key === 'rejected'}<Hint text={TEXT.rejectedHint} label={TEXT.rejectedLabel} align="end" />{/if}
                </SortTh>
              {/each}
            </tr>
          </thead>
          <tbody>
            {#each data.rows as r (`${r.node}|${r.pool}`)}
              <tr data-testid="pools-row">
                <td>
                  <a href={clusterHash(ctx.id, 'ops', 'threads', r.node)} title={TEXT.hotFor(r.node)}>{r.node}</a>
                </td>
                <td class="mono">{r.pool}</td>
                <td class="num">{formatInt(r.active)}</td>
                <td class="num">{formatInt(r.threads)}</td>
                <td class="num {lvlClass(queueLevel(r.queue, r.queue_size))}">{formatInt(r.queue)}{#if r.queue > 0}<span class="sr"> ({TEXT.queued})</span>{/if}</td>
                <td class="num">{formatQueueSize(r.queue_size)}</td>
                <td class="num {lvlClass(rejectionLevel(r.rejected, null))}">{formatInt(r.rejected)}{#if r.rejected > 0}<span class="sr"> ({TEXT.hadRejections})</span>{/if}</td>
                <td class="num {lvlClass(rejectionLevel(0, r.rejected_per_s))}">{formatRate(r.rejected_per_s)}{#if r.rejected_per_s !== null && r.rejected_per_s > 0}<span class="sr"> ({TEXT.rejecting})</span>{/if}</td>
                <td class="num">{formatInt(r.completed)}</td>
                <td class="num">{formatRate(r.completed_per_s)}</td>
                <td class="num">{formatInt(r.largest)}</td>
                <td class="num" title={TEXT.approxHint}>{r.approx_wait_ms === null ? EM_DASH : `~${formatDuration(r.approx_wait_ms)}`}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="pager" role="group" aria-label={TEXT.pagerLabel}>
        <button type="button" onclick={() => page(-1)} disabled={q.offset === 0 || loading}>{TEXT.prev}</button>
        <span role="status" data-testid="pager-range">{pageRange(data.offset, data.rows.length, data.total)}</span>
        <span class="muted">{pageLabel(data.offset, data.total, q.limit)}</span>
        <button type="button" onclick={() => page(1)} disabled={data.offset + data.rows.length >= data.total || loading}>{TEXT.next}</button>
        <label class="perpage">{TEXT.perPage}
          <select value={q.limit} onchange={(e) => setPageSize(e.currentTarget.value)} data-testid="page-size">
            {#each PAGE_SIZES as n (n)}<option value={n}>{n}</option>{/each}
          </select>
        </label>
      </div>
    {/if}
    {/if}
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
  }
  .cards {
    list-style: none;
    margin: 0;
    padding: 8px 16px;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));
    gap: 8px;
  }
  .card {
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    padding: 8px 10px;
    min-width: 0;
  }
  .head {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    align-items: baseline;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  dl {
    display: flex;
    gap: 14px;
    margin: 6px 0 2px;
    flex-wrap: wrap;
  }
  dl div {
    display: flex;
    flex-direction: column;
  }
  dt {
    font-size: 12px;
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    font-variant-numeric: tabular-nums;
    font-size: 15px;
  }
  .spark {
    display: block;
    max-width: 100%;
  }
  .top {
    margin: 2px 0 0;
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
  @media (max-width: 700px) {
    .cards {
      padding: 8px;
    }
  }
  .scroll {
    overflow-x: auto;
  }
</style>
