<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { NodeNetworkResponse } from '../api-types/NodeNetworkResponse';
  import type { RelocationRow } from '../api-types/RelocationRow';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import { NET_HINT, NET_MODES, netCell, netMap, netTitle, type NetMap, type NetMode } from '../lib/nodeNetwork';
  import { loadNodeNet, saveNodeNet } from '../lib/prefs';
  import {
    NODE_STRIP_COLLAPSED,
    REASON_HELP,
    emptyActiveText,
    ThroughputTracker,
    formatDuration,
    formatEstimate,
    overallEstimateMs,
    remainingMs,
    formatProgress,
    nodeBars,
    progressOf,
    reasonLabel,
    type PanelTarget,
  } from '../lib/relocating';
  import { RelocationSource, relocatingViewFor } from '../lib/relocating.svelte';
  import { relocationEnded } from '../lib/notify';
  import { clusterLabel, notifyEnded } from '../lib/notifyBrowser';
  import { clusterHash } from '../lib/route';
  import Hint from './Hint.svelte';
  import ProgressBar from './ProgressBar.svelte';
  import RelocationPanel from './RelocationPanel.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  const view = untrack(() => relocatingViewFor(ctx)).active;
  const source = new RelocationSource(
    untrack(() => ctx.apiBase),
    { sort: view.sort, dir: view.dir, q: view.q },
  );
  const list = source.list;

  let selected = $state.raw<PanelTarget | null>(null);
  let showAllNodes = $state(false);

  // Network traffic of the nodes on the cards: one `GET node-network` per refresh while cards exist
  // and a kind is chosen (the same preference as the Nodes table; the server caches it for 2 s).
  let netMode = $state<NetMode>(loadNodeNet());
  let netRows = $state.raw<NetMap>(new Map());
  let netReady = $state(false);
  let netController: AbortController | null = null;
  async function loadNet(kind: 'transport' | 'http'): Promise<void> {
    netController?.abort();
    const mine = new AbortController();
    netController = mine;
    try {
      const r = await api.get<NodeNetworkResponse>(`${untrack(() => ctx.apiBase)}/node-network?kind=${kind}`, undefined, mine.signal);
      if (netController !== mine) return;
      netRows = netMap(r);
      netReady = r.ready;
    } catch {
      if (!mine.signal.aborted) netRows = new Map();
    }
  }
  function chooseNet(next: NetMode): void {
    netMode = next;
    saveNodeNet(next);
    if (next === 'off') netRows = new Map();
  }
  $effect(() => {
    void list.rev;
    const kind = netMode;
    if (kind === 'off' || untrack(() => bars.length) === 0) return;
    untrack(() => void loadNet(kind));
  });
  $effect(() => () => netController?.abort());

  // Registered for ticks and change events: the table is refetched on every one of them, because the
  // progress of a recovery moves all the time. While the event stream is live the context only polls as
  // a slow safety net, so the table runs its own timer at the selected interval.
  $effect(() => {
    const unregister = ctx.register(list);
    untrack(() => list.ensureRange(0, 0));
    return () => {
      unregister();
      source.destroy();
    };
  });

  $effect(() => {
    const ms = ctx.refreshMs;
    if (ms <= 0 || ctx.live.connection !== 'live') return;
    const id = setInterval(() => {
      if (!document.hidden) list.refresh();
    }, ms);
    return () => clearInterval(id);
  });

  $effect(() => {
    const q = { sort: view.sort, dir: view.dir, q: view.q };
    untrack(() => source.setQuery(q, q.q !== list.query.q ? 250 : 0));
  });

  const columns: Column[] = [
    { key: 'index', label: 'Index', sort: 'index', width: 'minmax(220px, 1.3fr)' },
    { key: 'shard', label: 'Shard', sort: 'shard', width: '78px', align: 'right' },
    { key: 'reason', label: 'Why', sort: 'reason', width: '150px' },
    { key: 'stage', label: 'Stage', sort: 'stage', width: '104px', fit: true },
    { key: 'from', label: 'From', sort: 'source', width: 'minmax(140px, 0.7fr)' },
    { key: 'to', label: '→ To', sort: 'target', width: 'minmax(150px, 0.7fr)' },
    { key: 'bytes', label: 'Bytes copied', sort: 'progress', kind: 'number', width: 'minmax(250px, 1fr)' },
    { key: 'files', label: 'Files', sort: 'files', kind: 'number', width: '110px' },
    { key: 'time', label: 'Elapsed', sort: 'time', width: '90px', align: 'right' },
    { key: 'eta', label: 'Estimated', sort: 'eta', width: '100px', align: 'right' },
  ];

  const onsort = (next: SortState) => Object.assign(view, next);
  const open = (row: RelocationRow) => (selected = { kind: 'active', row });

  // Keep the panel's row current when the table refreshes (same index, shard, and target node).
  $effect(() => {
    void list.rev;
    const s = untrack(() => selected);
    if (s?.kind !== 'active') return;
    for (let i = 0, n = Math.min(list.count, 2000); i < n; i++) {
      const r = list.getRow(i);
      if (r && r.index === s.row.index && r.shard === s.row.shard && r.target_node === s.row.target_node) {
        if (r !== s.row) untrack(() => (selected = { kind: 'active', row: r }));
        return;
      }
    }
  });

  const summary = $derived(source.summary);
  const total = $derived(list.total);
  const overall = $derived(
    summary.bytes_to_copy > 0 ? Math.min(100, (summary.bytes_recovered * 100) / summary.bytes_to_copy) : null,
  );
  const tracker = new ThroughputTracker();
  let rate = $state<number | null>(null);
  $effect(() => {
    const at = source.takenAt;
    const done = summary.bytes_recovered;
    if (at !== null) rate = untrack(() => tracker.push(at, done));
  });
  // A notification when the last active recovery ends (only while the tab is not in front, and only when the user opted in).
  let lastActive: number | null = null;
  $effect(() => {
    const at = source.takenAt;
    const active = summary.relocating + summary.other;
    if (at === null) return;
    untrack(() => {
      if (relocationEnded(lastActive, active)) notifyEnded({ kind: 'relocation', cluster: clusterLabel(ctx), names: [] });
      lastActive = active;
    });
  });
  const overallEta = $derived(overallEstimateMs(summary.bytes_remaining, rate));
  const bars = $derived(nodeBars(source.nodes));
  const visibleBars = $derived(showAllNodes ? bars : bars.slice(0, NODE_STRIP_COLLAPSED));
  const asOf = $derived(source.takenAt === null ? '' : new Date(source.takenAt).toLocaleTimeString([], { hour12: false }));
  const countText = $derived(
    list.matched === null ? ' ' : `${formatInt(list.matched)}${list.matched !== total ? ` of ${formatInt(total)}` : ''} recoveries`,
  );
  const STRIP_HINT =
    'Every card is a node that takes part in at least one active recovery, busiest first (incoming plus outgoing recoveries). ' +
    'The bars and numbers count recoveries, not bytes or shards moved so far. ' +
    'Down arrow, blue: recoveries that copy a shard TO this node (it is the target). ' +
    'Up arrow, orange: recoveries that copy a shard FROM this node (it is the source). ' +
    'All bars share one scale: a full bar is the highest count on any node. ' +
    'The counts include relocations and other recoveries (new replicas, restores) and ignore the filter box; the byte figures are in the table.';
  const BYTES_HINT =
    'Bytes left to copy over all active recoveries (the filter does not change it), out of the bytes those recoveries have to copy in total. ' +
    'The bar and its percent show bytes copied so far. Recoveries that have not reported a size yet count as zero.';
  const ETA_ROW_HINT =
    'Estimated time left of this recovery, extrapolated from the share of bytes copied so far over its elapsed time. ' +
    'Shown only once the recovery is at least 5 seconds old and has copied something. The speed can change, so it is approximate.';
  const OVERALL_HINT =
    'Approximate time to finish all active recoveries: the bytes left divided by the speed observed over the last refreshes (all recoveries together). ' +
    'It needs two refreshes to measure and changes as recoveries start and finish.';
  const idle = $derived(list.matched !== null && total === 0 && view.q.trim() === '');
</script>

<div class="body">
  <div class="main">
    <div class="toolbar">
      <div class="totals" data-testid="reloc-totals" role="status" aria-live="polite">
        {#if source.takenAt === null}
          <span class="muted"><Loading text="Loading…" /></span>
        {:else}
          <span class="tot"><b data-testid="reloc-moving">{formatInt(summary.relocating)}</b> relocating</span>
          {#if summary.other > 0}
            <span class="tot" title="Initializing replicas, restores, and other recoveries"><b>{formatInt(summary.other)}</b> other recoveries</span>
          {/if}
          {#if total > 0}
            <span class="tot overall">
              <b>{formatBytes(summary.bytes_remaining)}</b> left of {formatBytes(summary.bytes_to_copy)}
              <span class="mini"><ProgressBar value={overall} label="All active recoveries together" /></span><Hint
                text={BYTES_HINT}
                label="About the byte totals"
              />
              <span class="eta" data-testid="reloc-overall-eta" title={OVERALL_HINT}
                >{#if overallEta !== null && rate !== null}about {formatEstimate(overallEta)} left at {formatBytes(rate)}/s (approximate){:else}time left: measuring&hellip;{/if}</span
              >
            </span>
          {/if}
        {/if}
      </div>
      <label class="search">
        <span class="sr">Filter active moves</span>
        <input
          type="search"
          placeholder={filterPlaceholder('active')}
          bind:value={view.q}
          autocomplete="off"
          spellcheck="false"
          data-testid="reloc-filter"
        />
      </label>
      <Hint text={filterHint('active')} label={FILTER_HINT_LABEL} />
      <button type="button" onclick={() => void ctx.refreshNow()}>Refresh</button>
      <span class="count" data-testid="reloc-count">{countText}</span>
      {#if asOf}<span class="asof" title="Elasticsearch is asked at most every 2 seconds">as of {asOf}</span>{/if}
    </div>

    {#if source.truncated}
      <div class="trunc" role="status">Elasticsearch listed more than 20,000 active recoveries; only the first 20,000 are shown.</div>
    {/if}

    {#if bars.length > 0}
      <section class="nodes" aria-label="Moves per node" data-testid="reloc-nodes">
        <div class="nodes-head" data-testid="reloc-nodes-legend">
          <b>Recoveries per node</b>
          <Hint text={STRIP_HINT} label="About the node strip" />
          <span class="key"><span class="dir in" aria-hidden="true">&darr;</span> incoming (this node is the target)</span>
          <span class="key"><span class="dir out" aria-hidden="true">&uarr;</span> outgoing (this node is the source)</span>
          <span class="muted">bars: number of recoveries</span>
          <label class="netsel muted" title="Network traffic of each node, shown on its card">
            Traffic
            <select data-testid="reloc-net" value={netMode} onchange={(e) => chooseNet(e.currentTarget.value as NetMode)}>
              {#each NET_MODES as m (m.id)}<option value={m.id} title={m.title}>{m.label}</option>{/each}
            </select>
          </label>
          {#if netMode !== 'off'}<Hint text={NET_HINT[netMode]} label="About the traffic figures" />{/if}
        </div>
        <div class="cards" class:withnet={netMode !== 'off'}>
          {#each visibleBars as n (n.name)}
            <div
              class="card"
              title="{n.name}: {n.incoming} incoming recoveries (this node is the target), {n.outgoing} outgoing (this node is the source). Bars show counts, not bytes."
            >
              <span class="nm mono"><EntityLink cluster={ctx.id} kind="node" name={n.name} /></span>
              <span class="row"
                ><span class="dir in" aria-hidden="true">&darr;</span><span class="track"><span class="fill in" style:width="{n.inPct}%"></span></span><span
                  class="n">{n.incoming}<span class="sr"> incoming</span></span
                ></span
              >
              <span class="row"
                ><span class="dir out" aria-hidden="true">&uarr;</span><span class="track"><span class="fill out" style:width="{n.outPct}%"></span></span><span
                  class="n">{n.outgoing}<span class="sr"> outgoing</span></span
                ></span
              >
              {#if netMode !== 'off'}
                {@const nc = netCell(netRows, n.name)}
                {@const nr = netRows.get(n.name)}
                <span
                  class="net mono"
                  data-testid="reloc-node-net"
                  title="{nc.available ? `${netTitle(netMode, 'rx', nr, netReady)} ${netTitle(netMode, 'tx', nr, netReady)}` : 'This node reports no figure of this kind.'}"
                  ><span class="part">in {nc.rx}</span> <span class="part">out {nc.tx}</span></span
                >
              {/if}
            </div>
          {/each}
        </div>
        {#if bars.length > NODE_STRIP_COLLAPSED}
          <button type="button" class="link" data-testid="reloc-nodes-more" onclick={() => (showAllNodes = !showAllNodes)}>
            {showAllNodes
              ? 'Show fewer nodes'
              : source.nodesTotal > bars.length
                ? `Show the busiest ${formatInt(bars.length)} of ${formatInt(source.nodesTotal)} nodes`
                : `Show all ${formatInt(bars.length)} nodes`}
          </button>
        {/if}
      </section>
    {/if}

    {#if idle}
      <p class="idle" data-testid="reloc-idle">
        Nothing is relocating. Shards move when Elasticsearch rebalances; the Planned tab shows what the master intends to
        move next.
      </p>
    {:else}
    <VirtualTable
      {list}
      tableId="relocating.active"
      {columns}
      sort={view.sort}
      dir={view.dir}
      {onsort}
      label="Active shard moves"
      minWidth={1280}
      emptyText={emptyActiveText(view.q)}
    >
      {#snippet cell(row: RelocationRow, col: Column)}
        {#if col.key === 'index'}
          <button
            type="button"
            class="link mono idx"
            title="{row.index}: details"
            aria-label="Details of {row.index} shard {row.shard}"
            aria-pressed={selected?.kind === 'active' && selected.row.index === row.index && selected.row.shard === row.shard}
            onclick={() => open(row)}>{row.index}</button
          >
        {:else if col.key === 'shard'}
          <span class="mono">{row.shard}</span>
        {:else if col.key === 'reason'}
          <span class="why {row.reason}" title={REASON_HELP[row.reason] ?? ''}>{reasonLabel(row.reason)}</span>
        {:else if col.key === 'stage'}
          <span class="mono">{row.stage || EM_DASH}</span>
        {:else if col.key === 'from'}
          {#if row.source_node}<span class="mono" title={row.source_node}><EntityLink cluster={ctx.id} kind="node" name={row.source_node} /></span>{:else}<span class="muted">{EM_DASH}</span>{/if}
        {:else if col.key === 'to'}
          <span class="arrow" aria-hidden="true">&rarr;</span>
          {#if row.target_node}<span class="mono" title={row.target_node}><EntityLink cluster={ctx.id} kind="node" name={row.target_node} /></span>{:else}<span class="muted">{EM_DASH}</span>{/if}
        {:else if col.key === 'bytes'}
          <ProgressBar
            value={progressOf(row)}
            label="Bytes copied of {row.index} shard {row.shard}"
            detail="{formatBytes(row.bytes_recovered)} / {formatBytes(row.bytes_to_copy)}"
          />
        {:else if col.key === 'files'}
          <span title="{formatInt(row.files_recovered)} of {formatInt(row.files_to_copy)} files">{formatProgress(row.files_percent)}</span>
        {:else if col.key === 'time'}
          <span class="mono">{formatDuration(row.time_ms)}</span>
        {:else if col.key === 'eta'}
          <span class="mono" title={ETA_ROW_HINT}>{formatEstimate(remainingMs(row))}</span>
        {/if}
      {/snippet}
    </VirtualTable>
    {/if}
  </div>

  {#if selected}
    <RelocationPanel {ctx} target={selected} onclose={() => (selected = null)} />
  {/if}
</div>

<style>
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .totals {
    display: flex;
    align-items: center;
    gap: 6px 18px;
    flex-wrap: wrap;
  }
  .tot b {
    font-variant-numeric: tabular-nums;
    font-size: 15px;
  }
  .overall {
    display: inline-flex;
    gap: 6px;
    align-items: center;
  }
  .eta {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .mini {
    width: 120px;
    display: inline-block;
  }
  .search input {
    width: 280px;
    max-width: 100%;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .asof,
  .muted {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .trunc {
    padding: 6px 16px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-top: 1px solid var(--warn);
    border-bottom: 1px solid var(--warn);
  }
  .idle {
    margin: 0;
    padding: 10px 16px;
    color: var(--text-muted);
    max-width: 90ch;
  }
  .netsel {
    margin-left: auto;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12px;
  }
  .netsel select {
    font: inherit;
  }
  .net {
    font-size: 11.5px;
    color: var(--text-muted);
  }
  /* The two figures wrap between "in" and "out" when a card is narrow, never in the middle of one. */
  .net .part {
    white-space: nowrap;
  }
  .nodes {
    padding: 4px 16px 8px;
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: 6px 12px;
  }
  .nodes-head {
    flex-basis: 100%;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 16px;
    font-size: 12.5px;
  }
  .nodes-head b {
    margin-right: -10px;
  }
  .key {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--text-muted);
  }
  .cards {
    flex: 1;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(168px, 1fr));
    gap: 6px;
  }
  /* With the traffic line a card is wide enough for "in 999 MB/s out 999 MB/s". */
  .cards.withnet {
    grid-template-columns: repeat(auto-fill, minmax(214px, 1fr));
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 3px;
    padding: 5px 8px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    min-width: 0;
  }
  .nm {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
    font-weight: 600;
    text-decoration: none;
  }
  .nm:hover {
    color: var(--accent);
    text-decoration: underline;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .dir {
    width: 12px;
    font-weight: 700;
    font-size: 12px;
  }
  .dir.in {
    color: var(--g-started);
  }
  .dir.out {
    color: var(--g-relocating);
  }
  .track {
    flex: 1;
    height: 6px;
    border-radius: 3px;
    background: var(--bar-bg);
    overflow: hidden;
  }
  .fill {
    display: block;
    height: 100%;
    border-radius: 3px;
  }
  .fill.in {
    background: var(--g-started);
  }
  .fill.out {
    background: var(--g-relocating);
  }
  .n {
    width: 22px;
    text-align: right;
    font-variant-numeric: tabular-nums;
    font-size: 12px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .idx {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: left;
    text-decoration: none;
    color: var(--text);
  }
  .idx:hover,
  .idx[aria-pressed='true'] {
    color: var(--accent);
    text-decoration: underline;
  }
  .arrow {
    color: var(--g-relocating);
    font-weight: 700;
    margin-right: 6px;
  }
  .why {
    font-size: 12px;
    padding: 1px 7px;
    border-radius: 9px;
    border: 1px solid var(--border);
    white-space: nowrap;
    cursor: help;
  }
  .why.relocation {
    border-color: var(--g-relocating);
    color: var(--warn-text);
    background: color-mix(in srgb, var(--g-relocating) 10%, var(--surface));
  }
  .why.replica_recovery {
    border-color: var(--g-initializing);
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
