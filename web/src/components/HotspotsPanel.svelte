<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import Loading from './Loading.svelte';
  import { onDestroy, untrack } from 'svelte';
  import type { HotNodesResponse } from '../api-types/HotNodesResponse';
  import type { HotShardsResponse } from '../api-types/HotShardsResponse';
  import type { OpsFinding } from '../api-types/OpsFinding';
  import type { PlacementResponse } from '../api-types/PlacementResponse';
  import type { SkewResponse } from '../api-types/SkewResponse';
  import { api } from '../lib/api';
  import { WorkLoad } from '../lib/workprogress.svelte';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import {
    NODES_SHOWN,
    SHARD_LIMITS,
    barPercent,
    buildShardsQuery,
    buildSkewQuery,
    coverageText,
    factorOf,
    formatRatio,
    markerPosition,
    maxOf,
    placementNote,
    shardKind,
    skewBarText,
    skewInputProblem,
    sourceText,
    tierDeviationWord,
    tierHeading,
    waitingText,
    windowNote,
    type PrimaryChoice,
  } from '../lib/hotspots';
  import { findingSentence, queueLevel, rejectionLevel, severityLabel } from '../lib/opsinsight';
  import { formatDocsRate, formatShare, formatDeviation } from '../lib/rates';
  import { clusterHash } from '../lib/route';
  import { sortRows, type SortState } from '../lib/sorting';
  import { loadSub, resolveSub, saveSub } from '../lib/subtabs';
  import ErrorView from './ErrorView.svelte';
  import LoadProgress from './LoadProgress.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';
  import SubTabs from './SubTabs.svelte';

  const TEXT = {
    refresh: 'Refresh',
    hint: 'Rates are sampled approximations: the server compares the indexing counters of Elasticsearch between two samples, and it samples only while someone has this page open. The counters count every copy of a document, so a replica doubles the write work of a document: a node that holds many replicas is busy too. Elasticsearch gives the indexing counters of an index as one total, so a hot index does not show which copy is busy; the shard table below does, but only for the sampled candidate indices.',
    hintLabel: 'About hot spots',
    loading: 'Loading…',
    sections: 'Hot spots sections',
    subs: { nodes: 'Nodes', shards: 'Shards', skew: 'Skew', placement: 'Placement' },
    nodesHead: 'Hot nodes',
    nodesTable: 'Indexing rate per data node, compared to the average of its tier',
    nodesNote: 'The marker on each bar is the average of the node\'s tier. A node is flagged when it indexes at least twice its tier average and carries at least a quarter of the cluster, in a cluster with at least three data nodes.',
    noNodes: 'No data node was found.',
    poolsMissing: 'The write thread pool is not readable with this account, so queue and rejections are not shown.',
    pressureMissing: 'Indexing pressure is not readable with this account.',
    showAll: (n: number) => `Show all ${formatInt(n)} nodes`,
    showFewer: 'Show fewer',
    cols: { node: 'Node', indexing: 'Indexing', share: 'Share of cluster', vs: 'Compared to tier average', queue: 'Write queue', rejected: 'Rejections', pressure: 'Indexing pressure' },
    hot: 'Hot',
    shardsHead: 'Hot shards',
    shardsTable: 'Shard copies by indexing rate',
    primaryChoice: 'Copies to list',
    choices: [
      { id: 'any' as PrimaryChoice, label: 'All copies' },
      { id: 'true' as PrimaryChoice, label: 'Primaries' },
      { id: 'false' as PrimaryChoice, label: 'Replicas' },
    ],
    limitLabel: 'Rows',
    noShards: 'No sampled shard has an indexing rate above zero in the current window.',
    shardCols: { index: 'Index', shard: 'Shard', kind: 'Copy', node: 'Node', rate: 'Indexing', docs: 'Documents', size: 'Size', act: 'Skew' },
    checkSkew: 'Check skew',
    checkSkewExempt: 'A button that opens the Skew section for this index, not data',
    skewHead: 'Skew inside one index',
    skewHint: 'Compares the primary shards of one index: documents and size per shard, and the largest against the average. Replicas hold the same data as their primary. Uneven shards usually come from routing by a key with a few very common values.',
    skewLabel: 'Index name',
    skewPlaceholder: 'Exact index name',
    skewCheck: 'Check skew',
    skewTable: 'Documents and size per primary shard',
    skewWaiting: 'Type an exact index name, or choose Check skew in the hot shard table.',
    skewNotFound: 'Elasticsearch lists no shard for this name.',
    skewCols: { shard: 'Shard', node: 'Node', docs: 'Documents', size: 'Size' },
    placeHead: 'Placement',
    placeTable: (tier: string) => `Shard copies per node, ${tier}`,
    placeCols: { node: 'Node', shards: 'Shard copies', primaries: 'Primaries' },
    noPlacement: 'No data node was found.',
    avg: (n: number) => `Average ${n.toFixed(1)}`,
    findings: 'Findings of this view',
    noFindings: 'Nothing unusual in the current sample.',
  };

  let { ctx, apiBase, sub, onfindings }: { ctx: ClusterContext; apiBase: string; sub?: string; onfindings?: (list: OpsFinding[]) => void } = $props();

  // ---- sections: the route names one, else the one used last
  const SUBS = ['nodes', 'shards', 'skew', 'placement'] as const;
  type HotSub = (typeof SUBS)[number];
  const SUB_KEY = 'ap.hotspotsSub';
  let remembered = $state<string | null>(loadSub(SUB_KEY));
  const section = $derived<HotSub>(resolveSub(SUBS, sub, remembered, 'nodes'));
  const subLinks = $derived(SUBS.map((id) => ({ id, label: TEXT.subs[id], href: clusterHash(ctx.id, 'ops', 'hotspots', id) })));
  function pickSub(id: string): void {
    remembered = id;
    saveSub(SUB_KEY, id);
  }
  $effect(() => {
    if (sub && (SUBS as readonly string[]).includes(sub)) pickSub(sub);
  });

  // ---- client-side order of the (small, already limited) tables
  let nodesSort = $state<SortState>({ sort: 'indexing', dir: 'desc' });
  let shardsSort = $state<SortState>({ sort: 'rate', dir: 'desc' });
  let skewSort = $state<SortState>({ sort: 'shard', dir: 'asc' });
  let placeSort = $state<SortState>({ sort: 'shards', dir: 'desc' });

  // ---- hot nodes
  let nodes = $state.raw<HotNodesResponse | null>(null);
  let nodesError = $state<unknown>(null);
  let nodesAll = $state(false);
  let nodesController: AbortController | null = null;

  async function loadNodes(): Promise<void> {
    nodesController?.abort();
    const mine = new AbortController();
    nodesController = mine;
    try {
      const r = await api.get<HotNodesResponse>(`${apiBase}/hotspots/nodes`, undefined, mine.signal);
      if (nodesController !== mine) return;
      nodes = r;
      nodesError = null;
    } catch (e) {
      if (!mine.signal.aborted) nodesError = e;
    }
  }

  // ---- hot shards
  let primary = $state<PrimaryChoice>('any');
  let limit = $state(25);
  let shards = $state.raw<HotShardsResponse | null>(null);
  let shardsError = $state<unknown>(null);
  let shardsController: AbortController | null = null;
  const shardsWork = new WorkLoad();
  onDestroy(() => shardsWork.stop());

  async function loadShards(): Promise<void> {
    shardsController?.abort();
    const mine = new AbortController();
    shardsController = mine;
    try {
      const r = await shardsWork.run<HotShardsResponse>(`${apiBase}/hotspots/shards`, buildShardsQuery(primary, limit), mine.signal);
      if (shardsController !== mine) return;
      shards = r;
      shardsError = null;
    } catch (e) {
      if (!mine.signal.aborted) shardsError = e;
    }
  }

  // ---- skew
  let skewText = $state('');
  let skewIndex = $state('');
  let skewProblem = $state<string | null>(null);
  let skew = $state.raw<SkewResponse | null>(null);
  let skewError = $state<unknown>(null);
  let skewController: AbortController | null = null;

  async function loadSkew(): Promise<void> {
    if (!skewIndex) return;
    skewController?.abort();
    const mine = new AbortController();
    skewController = mine;
    try {
      const r = await api.get<SkewResponse>(`${apiBase}/hotspots/skew`, buildSkewQuery(skewIndex), mine.signal);
      if (skewController !== mine) return;
      skew = r;
      skewError = null;
    } catch (e) {
      if (!mine.signal.aborted) skewError = e;
    }
  }

  function checkSkew(name: string): void {
    skewText = name;
    skewProblem = skewInputProblem(name);
    if (skewProblem) return;
    skewIndex = name.trim();
    skew = null;
    skewError = null;
    if (section === 'skew') void loadSkew();
    else location.hash = clusterHash(ctx.id, 'ops', 'hotspots', 'skew');
  }

  // ---- placement
  let placement = $state.raw<PlacementResponse | null>(null);
  let placementError = $state<unknown>(null);
  let placementController: AbortController | null = null;

  async function loadPlacement(): Promise<void> {
    placementController?.abort();
    const mine = new AbortController();
    placementController = mine;
    try {
      const r = await api.get<PlacementResponse>(`${apiBase}/hotspots/placement`, undefined, mine.signal);
      if (placementController !== mine) return;
      placement = r;
      placementError = null;
    } catch (e) {
      if (!mine.signal.aborted) placementError = e;
    }
  }

  /** Hot nodes are always read (they feed the findings strip); the other sections only while they are open. */
  function refreshAll(): void {
    void loadNodes();
    if (section === 'shards') void loadShards();
    else if (section === 'placement') void loadPlacement();
    else if (section === 'skew') void loadSkew();
  }

  function changeShards(): void {
    shards = null;
    void loadShards();
  }

  $effect(() => {
    untrack(() => void loadNodes());
    return () => {
      nodesController?.abort();
      shardsController?.abort();
      skewController?.abort();
      placementController?.abort();
    };
  });
  // A section loads when it opens and stops when it closes; a closed one asks for nothing.
  $effect(() => {
    const open = section;
    untrack(() => {
      if (open !== 'shards') shardsController?.abort();
      if (open !== 'skew') skewController?.abort();
      if (open !== 'placement') placementController?.abort();
      if (open === 'shards') void loadShards();
      else if (open === 'placement') void loadPlacement();
      else if (open === 'skew') void loadSkew();
    });
  });
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => refreshAll(), 2000));

  const sectionFindings = $derived<OpsFinding[]>(section === 'shards' ? (shards?.findings ?? []) : section === 'skew' ? (skew?.findings ?? []) : section === 'placement' ? (placement?.findings ?? []) : []);
  const allFindings = $derived<OpsFinding[]>([...(nodes?.findings ?? []), ...sectionFindings]);
  $effect(() => {
    const list = allFindings;
    untrack(() => onfindings?.(list));
  });

  const nodeMax = $derived(maxOf(nodes?.nodes.map((n) => n.indexing_per_s) ?? []));
  const sortedNodes = $derived(
    nodes
      ? sortRows(nodes.nodes, nodesSort, (n, k) => (k === 'node' ? n.node : k === 'indexing' ? n.indexing_per_s : k === 'share' ? n.share_percent : k === 'vs' ? n.deviation_percent : k === 'queue' ? n.write_queue : k === 'rejected' ? n.write_rejected_per_s : n.pressure_percent), (n) => n.node)
      : [],
  );
  const nodeRows = $derived(nodesAll ? sortedNodes : sortedNodes.slice(0, NODES_SHOWN));
  const sortedShards = $derived(
    shards
      ? sortRows(shards.rows, shardsSort, (r, k) => (k === 'index' ? r.index : k === 'shard' ? r.shard : k === 'kind' ? shardKind(r.primary) : k === 'node' ? r.node : k === 'rate' ? r.indexing_per_s : k === 'docs' ? r.docs : r.size_bytes), (r) => r.index)
      : [],
  );
  const sortedSkew = $derived(
    skew ? sortRows(skew.shards, skewSort, (r, k) => (k === 'shard' ? r.shard : k === 'node' ? r.node : k === 'docs' ? r.docs : r.size_bytes)) : [],
  );
  const sortPlace = <T extends { node: string; shards: number; primaries: number }>(rows: readonly T[]): T[] =>
    sortRows(rows, placeSort, (r, k) => (k === 'node' ? r.node : k === 'shards' ? r.shards : r.primaries), (r) => r.node);
  const shardMax = $derived(maxOf(shards?.rows.map((r) => r.indexing_per_s) ?? []));
  const skewDocsMax = $derived(maxOf(skew?.shards.map((s) => s.docs) ?? []));
  const skewSizeMax = $derived(maxOf(skew?.shards.map((s) => s.size_bytes) ?? []));
  const placeMax = $derived(maxOf(placement?.tiers.flatMap((t) => t.nodes.map((n) => n.shards)) ?? []));

  function submitSkew(e: Event): void {
    e.preventDefault();
    checkSkew(skewText);
  }
</script>

<div class="panel" data-testid="hotspots-panel">
  <div class="toolbar">
    <button type="button" onclick={refreshAll}>{TEXT.refresh}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if nodes && windowNote(nodes.sample_count < 2 ? null : nodes.window_s)}<span class="grow" role="status">{windowNote(nodes.window_s)}</span>{/if}
  </div>

  <SubTabs label={TEXT.sections} tabs={subLinks} current={section} testid="hotspots-sub" onpick={pickSub} />

  <!-- ---------------------------------------------------------- hot nodes -->
  {#if section === 'nodes'}
  <section data-testid="hotspots-section-nodes" aria-label={TEXT.nodesHead}>
  <h2 class="sec">{TEXT.nodesHead}</h2>
  {#if nodesError && !nodes}
    <ErrorView error={nodesError} onretry={() => void loadNodes()} />
  {:else if !nodes}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if nodesError}<ErrorView error={nodesError} compact onretry={() => void loadNodes()} />{/if}
    {#if !nodes.ready}<p class="note" data-testid="hotnodes-wait">{waitingText('nodes')}</p>{/if}
    {#if !nodes.thread_pools_available}<p class="note">{TEXT.poolsMissing}</p>{/if}
    {#if !nodes.pressure_available}<p class="note">{TEXT.pressureMissing}</p>{/if}
    <p class="note">{TEXT.nodesNote}</p>
    {#if nodes.nodes.length === 0}
      <p class="state">{TEXT.noNodes}</p>
    {:else}
      {#each nodes.tiers as tier (tier.tier)}
        {@const rows = nodeRows.filter((n) => n.tier === tier.tier)}
        {#if rows.length > 0}
          <h3 class="tier">{tierHeading(tier.tier)} <span class="muted">({formatInt(tier.nodes)} {tier.nodes === 1 ? 'node' : 'nodes'}, average {formatDocsRate(tier.average_per_s)})</span></h3>
          <div class="scroll">
            <table use:resizableTable={{ id: 'hotspots.nodes' }} aria-label="{TEXT.nodesTable}: {tierHeading(tier.tier)}" data-testid="hotnodes-table">
              <thead>
                <tr>
                  <SortTh label={TEXT.cols.node} key="node" sort={nodesSort.sort} dir={nodesSort.dir} onsort={(n) => (nodesSort = n)} />
                  <SortTh label={TEXT.cols.indexing} key="indexing" kind="number" sort={nodesSort.sort} dir={nodesSort.dir} onsort={(n) => (nodesSort = n)} />
                  <SortTh label={TEXT.cols.share} key="share" kind="number" sort={nodesSort.sort} dir={nodesSort.dir} onsort={(n) => (nodesSort = n)} />
                  <SortTh label={TEXT.cols.vs} key="vs" kind="number" sort={nodesSort.sort} dir={nodesSort.dir} onsort={(n) => (nodesSort = n)} />
                  <SortTh label={TEXT.cols.queue} key="queue" kind="number" sort={nodesSort.sort} dir={nodesSort.dir} onsort={(n) => (nodesSort = n)} />
                  <SortTh label={TEXT.cols.rejected} key="rejected" kind="number" sort={nodesSort.sort} dir={nodesSort.dir} onsort={(n) => (nodesSort = n)} />
                  <SortTh label={TEXT.cols.pressure} key="pressure" kind="number" sort={nodesSort.sort} dir={nodesSort.dir} onsort={(n) => (nodesSort = n)} />
                </tr>
              </thead>
              <tbody>
                {#each rows as n (n.node)}
                  <tr data-testid="hotnodes-row" class:hotrow={n.hot}>
                    <td>
                      <EntityLink cluster={ctx.id} kind="node" name={n.node} />
                      {#if n.hot}<span class="badge crit" data-testid="hotnodes-hot">{TEXT.hot}</span>{/if}
                    </td>
                    <td class="ratecell">
                      <div class="bar" aria-hidden="true">
                        <span class="fill" style:width="{barPercent(n.indexing_per_s, nodeMax)}%"></span>
                        {#if n.tier_average_per_s !== null}<span class="mark" style:left="{markerPosition(n.tier_average_per_s, nodeMax)}%"></span>{/if}
                      </div>
                      <span class="rv">{formatDocsRate(n.indexing_per_s)}</span>
                    </td>
                    <td class="num">{formatShare(n.share_percent)}</td>
                    <td class="num">
                      {formatDeviation(n.deviation_percent)}
                      {#if factorOf(n.indexing_per_s, n.tier_average_per_s) !== null}<span class="muted"> ({formatRatio(factorOf(n.indexing_per_s, n.tier_average_per_s))})</span>{/if}
                      <span class="sr"> ({tierDeviationWord(n.deviation_percent)})</span>
                    </td>
                    <td class="num">
                      {#if n.write_queue === null}{EM_DASH}{:else}
                        <span class="badge {queueLevel(n.write_queue, null)}">{n.write_queue > 0 ? `${formatInt(n.write_queue)} waiting` : 'empty'}</span>
                      {/if}
                    </td>
                    <td class="num">
                      {#if n.write_rejected_per_s === null}{EM_DASH}{:else}
                        <span class="badge {rejectionLevel(0, n.write_rejected_per_s)}">{n.write_rejected_per_s > 0 ? `${n.write_rejected_per_s.toFixed(1)}/s rejected` : 'none'}</span>
                      {/if}
                    </td>
                    <td class="num">{n.pressure_percent === null ? EM_DASH : formatShare(n.pressure_percent)}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {/if}
      {/each}
      {#if nodes.nodes.length > NODES_SHOWN}
        <div class="pager">
          <button type="button" onclick={() => (nodesAll = !nodesAll)} aria-pressed={nodesAll}>{nodesAll ? TEXT.showFewer : TEXT.showAll(nodes.nodes.length)}</button>
        </div>
      {/if}
    {/if}
  {/if}

  </section>
  {/if}

  <!-- ---------------------------------------------------------- hot shards -->
  {#if section === 'shards'}
  <section data-testid="hotspots-section-shards" aria-label={TEXT.shardsHead}>
  <h2 class="sec">{TEXT.shardsHead}</h2>
  <div class="toolbar">
    <div class="seg" role="group" aria-label={TEXT.primaryChoice}>
      {#each TEXT.choices as c (c.id)}
        <button type="button" class="segbtn" aria-pressed={primary === c.id} data-testid="hotshards-copy-{c.id}" onclick={() => { primary = c.id; changeShards(); }}>{c.label}</button>
      {/each}
    </div>
    <label>
      {TEXT.limitLabel}
      <select bind:value={limit} onchange={changeShards} data-testid="hotshards-limit">
        {#each SHARD_LIMITS as n (n)}<option value={n}>{n}</option>{/each}
      </select>
    </label>
  </div>
  {#if shardsError && !shards}
    <ErrorView error={shardsError} onretry={() => void loadShards()} />
  {:else if !shards}
    <LoadProgress load={shardsWork} label="Progress of the hot shards" fallback={TEXT.loading} />
  {:else}
    {#if shardsError}<ErrorView error={shardsError} compact onretry={() => void loadShards()} />{/if}
    <p class="note" data-testid="hotshards-coverage">{coverageText(shards.candidates, shards.candidates_capped, shards.max_candidates)}</p>
    <ul class="sources" aria-label="Candidate sources">
      {#each shards.sources as s (s.source)}<li>{sourceText(s)}</li>{/each}
    </ul>
    {#if !shards.ready}
      <p class="state" data-testid="hotshards-wait">{waitingText('shards')}</p>
    {:else if shards.rows.length === 0}
      <p class="state" data-testid="hotshards-empty">{TEXT.noShards}</p>
    {:else}
      <p class="note" role="status">{windowNote(shards.window_s)} {formatInt(shards.rows.length)} of {formatInt(shards.matching)} shown, from {formatInt(shards.sampled_shards)} sampled shard copies.</p>
      <div class="scroll">
        <table use:resizableTable={{ id: 'hotspots.shards' }} aria-label={TEXT.shardsTable} data-testid="hotshards-table">
          <thead>
            <tr>
              <SortTh label={TEXT.shardCols.index} key="index" sort={shardsSort.sort} dir={shardsSort.dir} onsort={(n) => (shardsSort = n)} />
              <SortTh label={TEXT.shardCols.shard} key="shard" kind="number" sort={shardsSort.sort} dir={shardsSort.dir} onsort={(n) => (shardsSort = n)} />
              <SortTh label={TEXT.shardCols.kind} key="kind" sort={shardsSort.sort} dir={shardsSort.dir} onsort={(n) => (shardsSort = n)} />
              <SortTh label={TEXT.shardCols.node} key="node" sort={shardsSort.sort} dir={shardsSort.dir} onsort={(n) => (shardsSort = n)} />
              <SortTh label={TEXT.shardCols.rate} key="rate" kind="number" sort={shardsSort.sort} dir={shardsSort.dir} onsort={(n) => (shardsSort = n)} />
              <SortTh label={TEXT.shardCols.docs} key="docs" kind="number" sort={shardsSort.sort} dir={shardsSort.dir} onsort={(n) => (shardsSort = n)} />
              <SortTh label={TEXT.shardCols.size} key="size" kind="number" sort={shardsSort.sort} dir={shardsSort.dir} onsort={(n) => (shardsSort = n)} />
              <SortTh label={TEXT.shardCols.act} exempt={TEXT.checkSkewExempt} />
            </tr>
          </thead>
          <tbody>
            {#each sortedShards as r (`${r.index}/${r.shard}/${r.primary}/${r.node}`)}
              <tr data-testid="hotshards-row">
                <td class="mono"><EntityLink cluster={ctx.id} kind="index" name={r.index} /></td>
                <td class="num">{r.shard}</td>
                <td>{shardKind(r.primary)}</td>
                <td>{#if r.node}<EntityLink cluster={ctx.id} kind="node" name={r.node} />{:else}{EM_DASH}{/if}</td>
                <td class="ratecell">
                  <div class="bar" aria-hidden="true"><span class="fill" style:width="{barPercent(r.indexing_per_s, shardMax)}%"></span></div>
                  <span class="rv">{formatDocsRate(r.indexing_per_s)}</span>
                </td>
                <td class="num">{r.docs === null ? EM_DASH : formatInt(r.docs)}</td>
                <td class="num">{r.size_bytes === null ? EM_DASH : formatBytes(r.size_bytes)}</td>
                <td><button type="button" class="linkbtn" onclick={() => checkSkew(r.index)} aria-label="{TEXT.checkSkew}: {r.index}">{TEXT.checkSkew}</button></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {/if}

  </section>
  {/if}

  <!-- ---------------------------------------------------------- skew -->
  {#if section === 'skew'}
  <section data-testid="hotspots-section-skew" aria-label={TEXT.skewHead}>
  <h2 class="sec">{TEXT.skewHead} <Hint text={TEXT.skewHint} label="About skew" /></h2>
  <form class="toolbar" onsubmit={submitSkew}>
    <label>
      {TEXT.skewLabel}
      <input type="text" bind:value={skewText} placeholder={TEXT.skewPlaceholder} spellcheck="false" autocomplete="off" aria-invalid={skewProblem ? 'true' : undefined} aria-describedby={skewProblem ? 'skew-problem' : undefined} data-testid="skew-input" />
    </label>
    <button type="submit" data-testid="skew-check">{TEXT.skewCheck}</button>
    {#if skewProblem}<span id="skew-problem" class="warn-v" role="alert">{skewProblem}</span>{/if}
  </form>
  {#if skewError && !skew}
    <ErrorView error={skewError} onretry={() => void loadSkew()} />
  {:else if !skewIndex}
    <p class="note">{TEXT.skewWaiting}</p>
  {:else if !skew}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else if !skew.found}
    <p class="state" data-testid="skew-notfound">{TEXT.skewNotFound}</p>
  {:else}
    {#if skewError}<ErrorView error={skewError} compact onretry={() => void loadSkew()} />{/if}
    <p class="note" role="status" data-testid="skew-summary">
      <strong class="mono">{skew.index}</strong>: {formatInt(skew.primaries)} {skew.primaries === 1 ? 'primary shard' : 'primary shards'}, {formatInt(skew.replicas)} {skew.replicas === 1 ? 'replica' : 'replicas'} each.
      Documents: largest is {formatRatio(skew.docs_ratio)} the average. Size: largest is {formatRatio(skew.size_ratio)} the average.
      {#if skew.findings.length === 0 && skew.primaries >= 2}No skew worth reporting.{/if}
    </p>
    <div class="scroll">
      <table use:resizableTable={{ id: 'hotspots.skew' }} aria-label={TEXT.skewTable} data-testid="skew-table">
        <thead>
          <tr>
            <SortTh label={TEXT.skewCols.shard} key="shard" kind="number" sort={skewSort.sort} dir={skewSort.dir} onsort={(n) => (skewSort = n)} />
            <SortTh label={TEXT.skewCols.node} key="node" sort={skewSort.sort} dir={skewSort.dir} onsort={(n) => (skewSort = n)} />
            <SortTh label={TEXT.skewCols.docs} key="docs" kind="number" sort={skewSort.sort} dir={skewSort.dir} onsort={(n) => (skewSort = n)} />
            <SortTh label={TEXT.skewCols.size} key="size" kind="number" sort={skewSort.sort} dir={skewSort.dir} onsort={(n) => (skewSort = n)} />
          </tr>
        </thead>
        <tbody>
          {#each sortedSkew as s (s.shard)}
            <tr data-testid="skew-row">
              <td class="num">{s.shard}</td>
              <td>{#if s.node}<EntityLink cluster={ctx.id} kind="node" name={s.node} />{:else}{EM_DASH}{/if}</td>
              <td class="ratecell">
                <div class="bar" role="img" aria-label={skewBarText('docs', s.shard, s.docs === null ? EM_DASH : formatInt(s.docs), factorOf(s.docs, skew.docs_average))}>
                  <span class="fill" style:width="{barPercent(s.docs, skewDocsMax)}%"></span>
                  {#if skew.docs_average !== null}<span class="mark" style:left="{markerPosition(skew.docs_average, skewDocsMax)}%"></span>{/if}
                </div>
                <span class="rv">{s.docs === null ? EM_DASH : formatInt(s.docs)}</span>
              </td>
              <td class="ratecell">
                <div class="bar" role="img" aria-label={skewBarText('size', s.shard, s.size_bytes === null ? EM_DASH : formatBytes(s.size_bytes), factorOf(s.size_bytes, skew.size_average))}>
                  <span class="fill" style:width="{barPercent(s.size_bytes, skewSizeMax)}%"></span>
                  {#if skew.size_average !== null}<span class="mark" style:left="{markerPosition(skew.size_average, skewSizeMax)}%"></span>{/if}
                </div>
                <span class="rv">{s.size_bytes === null ? EM_DASH : formatBytes(s.size_bytes)}</span>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="note">The marker on each bar is the average over the primary shards.</p>
    {#if skew.findings.length > 0}
      <ul class="finds" aria-label={TEXT.findings}>
        {#each skew.findings as f, i (i)}<li class={f.severity}><strong>{severityLabel(f.severity)}:</strong> {findingSentence(f)}</li>{/each}
      </ul>
    {/if}
  {/if}

  </section>
  {/if}

  <!-- ---------------------------------------------------------- placement -->
  {#if section === 'placement'}
  <section data-testid="hotspots-section-placement" aria-label={TEXT.placeHead}>
  <h2 class="sec">{TEXT.placeHead}</h2>
  {#if placementError && !placement}
    <ErrorView error={placementError} onretry={() => void loadPlacement()} />
  {:else if !placement}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if placementError}<ErrorView error={placementError} compact onretry={() => void loadPlacement()} />{/if}
    {#each placement.notes as n (n)}<p class="note">{placementNote(n)}</p>{/each}
    {#if placement.findings.length > 0}
      <ul class="finds" aria-label={TEXT.findings} data-testid="placement-findings">
        {#each placement.findings as f, i (i)}<li class={f.severity}><strong>{severityLabel(f.severity)}:</strong> {findingSentence(f)}</li>{/each}
      </ul>
    {:else}
      <p class="note">{TEXT.noFindings}</p>
    {/if}
    {#if placement.tiers.length === 0}
      <p class="state">{TEXT.noPlacement}</p>
    {:else}
      {#each placement.tiers as t (t.tier)}
        <h3 class="tier">{tierHeading(t.tier)} <span class="muted">({TEXT.avg(t.average_shards)}, {formatInt(t.min_shards)} to {formatInt(t.max_shards)})</span></h3>
        <div class="scroll">
          <table use:resizableTable={{ id: 'hotspots.placement' }} aria-label={TEXT.placeTable(tierHeading(t.tier))} data-testid="placement-table">
            <thead>
              <tr>
                <SortTh label={TEXT.placeCols.node} key="node" sort={placeSort.sort} dir={placeSort.dir} onsort={(n) => (placeSort = n)} />
                <SortTh label={TEXT.placeCols.shards} key="shards" kind="number" sort={placeSort.sort} dir={placeSort.dir} onsort={(n) => (placeSort = n)} />
                <SortTh label={TEXT.placeCols.primaries} key="primaries" kind="number" sort={placeSort.sort} dir={placeSort.dir} onsort={(n) => (placeSort = n)} />
              </tr>
            </thead>
            <tbody>
              {#each sortPlace(t.nodes).slice(0, nodesAll ? undefined : NODES_SHOWN) as n (n.node)}
                <tr>
                  <td><EntityLink cluster={ctx.id} kind="node" name={n.node} /></td>
                  <td class="ratecell">
                    <div class="bar" aria-hidden="true">
                      <span class="fill" style:width="{barPercent(n.shards, placeMax)}%"></span>
                      <span class="mark" style:left="{markerPosition(t.average_shards, placeMax)}%"></span>
                    </div>
                    <span class="rv">{formatInt(n.shards)}</span>
                  </td>
                  <td class="num">{formatInt(n.primaries)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
        {#if t.nodes.length > NODES_SHOWN}
          <div class="pager">
            <button type="button" onclick={() => (nodesAll = !nodesAll)} aria-pressed={nodesAll} data-testid="placement-show-all">{nodesAll ? TEXT.showFewer : `Show all ${formatInt(t.nodes.length)} nodes`}</button>
            {#if !nodesAll}<span class="note">Showing the first {NODES_SHOWN} of {formatInt(t.nodes.length)} nodes in the current order.</span>{/if}
          </div>
        {/if}
      {/each}
    {/if}
  {/if}
  </section>
  {/if}
</div>

<style>
  section {
    min-width: 0;
  }
  .panel {
    display: flex;
    flex-direction: column;
    padding-bottom: 24px;
  }
  .sec {
    margin: 14px 16px 0;
    font-size: 15px;
  }
  .tier {
    margin: 10px 16px 4px;
    font-size: 13.5px;
  }
  .muted {
    color: var(--text-muted);
    font-weight: normal;
  }
  .sources {
    margin: 0;
    padding: 0 16px 4px 32px;
    color: var(--text-muted);
    font-size: 13px;
  }
  .ratecell {
    min-width: 170px;
  }
  .bar {
    position: relative;
    height: 6px;
    background: var(--bar-bg);
    border-radius: 3px;
  }
  .fill {
    display: block;
    height: 100%;
    background: var(--accent);
    border-radius: 3px;
  }
  .mark {
    position: absolute;
    top: -3px;
    width: 2px;
    height: 12px;
    background: var(--text);
    transform: translateX(-1px);
  }
  .rv {
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
  }
  .badge {
    display: inline-block;
    padding: 0 7px;
    border-radius: 9px;
    border: 1px solid var(--border);
    /* The global .badge is a filled red label; these are outlined status chips, so neither its fill nor its white text applies. */
    background: transparent;
    color: var(--text-muted);
    font-size: 12px;
    line-height: 18px;
    white-space: nowrap;
  }
  .badge.warn {
    border-color: var(--warn);
    color: var(--warn-text);
    font-weight: 600;
  }
  .badge.crit {
    border-color: var(--error);
    color: var(--error);
    font-weight: 700;
  }
  .hotrow {
    background: color-mix(in srgb, var(--warn) 8%, transparent);
  }
  .finds {
    list-style: none;
    margin: 6px 16px;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .finds li {
    padding: 3px 10px;
    border-left: 4px solid var(--border);
    border-radius: 3px;
    overflow-wrap: anywhere;
  }
  .finds li.crit {
    border-left-color: var(--error);
    background: color-mix(in srgb, var(--error) 10%, var(--surface));
  }
  .finds li.warn {
    border-left-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
  }
  .finds li.info {
    border-left-color: var(--accent);
  }
  .seg {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
  }
  .segbtn {
    border: 0;
    border-radius: 0;
    padding: 3px 14px;
    background: var(--surface);
  }
  .segbtn + .segbtn {
    border-left: 1px solid var(--border);
  }
  .segbtn[aria-pressed='true'] {
    background: var(--accent-soft);
    color: var(--text);
    font-weight: 600;
    box-shadow: inset 0 -2px 0 var(--accent);
  }
  input[type='text'] {
    min-width: 0;
    width: min(100%, 320px);
  }
  @media (max-width: 700px) {
    .sec,
    .tier,
    .finds {
      margin-left: 8px;
      margin-right: 8px;
    }
    .sources {
      padding-left: 24px;
    }
  }
  .scroll {
    overflow-x: auto;
  }
</style>
