<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import { untrack } from 'svelte';
  import type { NodeRow } from '../api-types/NodeRow';
  import type { NodeDiskFillResponse } from '../api-types/NodeDiskFillResponse';
  import type { NodeNetworkResponse } from '../api-types/NodeNetworkResponse';
  import type { RatesResponse } from '../api-types/RatesResponse';
  import { followRefresh } from '../lib/autorefresh';
  import { DiskFillTrackers, FILL_HINT, fillMap, fillView } from '../lib/diskFill';
  import {
    NET_HINT,
    NET_MODES,
    NET_SORT_KEYS,
    netCell,
    netColumnLabels,
    netGroupLabel,
    netMap,
    netTitle,
    type NetKind,
  } from '../lib/nodeNetwork';
  import { nodeRateCell, nodeRateMap, nodeRateTitle, type NodeRateMap } from '../lib/nodeRates';
  import { formatBareRate } from '../lib/rates';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatInt, formatLoad, formatUptime, roleLabel } from '../lib/format';
  import { resetRoleSelection } from '../lib/nodeRoleFilter';
  import { loadKnownZones, resetZoneSelection } from '../lib/nodeZones';
  import { formatCpuCores, formatUsedOfMax, pctOf } from '../lib/nodeUnits';
  import { loadNodeNet, loadNodeUnits, saveNodeNet, saveNodeUnits, type NodeNetMode, type NodeUnits } from '../lib/prefs';
  import type { Watermarks } from '../api-types/Watermarks';
  import { markLevel, markPositions, markTitle, nextMark, toMarkText, watermarkSource } from '../lib/watermarks';
  import { api } from '../lib/api';
  import { clusterHash } from '../lib/route';
  import { WindowedList } from '../lib/windowed.svelte';
  import {
    copyNodeQuery,
    fetchNodeWindow,
    hasNodeFilter,
    resetNodeFilter,
    type NodeQuery,
  } from '../lib/windows';
  import { TEXT as LIMIT_TEXT, nodesView } from '../lib/restricted';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import Hint from './Hint.svelte';
  import NodeRoleFilter from './NodeRoleFilter.svelte';
  import ZoneFilter from './ZoneFilter.svelte';
  import PercentCell from './PercentCell.svelte';
  import RestrictedNote from './RestrictedNote.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  const view = untrack(() => ctx.nodeView);
  // Which network traffic the network columns and sorts use. Set before the list is built, so the
  // first request already carries it.
  let netMode = $state<NodeNetMode>(loadNodeNet());
  untrack(() => {
    view.net = netMode === 'off' ? undefined : netMode;
  });
  // The node-type selection is per view and starts empty whenever the Nodes tab is entered (the
  // name filter and the sort are kept).
  untrack(() => {
    resetRoleSelection(view);
    resetZoneSelection(view);
  });

  // The zone values of the whole cluster (not only of the loaded window), read once when the tab
  // opens. A failure, or an account that may not read the node attributes, leaves no zones: no
  // column and no buttons.
  let knownZones = $state<string[]>([]);
  $effect(() => {
    const ac = new AbortController();
    void loadKnownZones(untrack(() => ctx.apiBase), ac.signal).then((z) => {
      if (!ac.signal.aborted) knownZones = z;
    });
    return () => ac.abort();
  });
  const zones = $derived(knownZones);

  let units = $state<NodeUnits>(loadNodeUnits());
  const absolute = $derived(units === 'absolute');
  function chooseUnits(next: NodeUnits) {
    units = next;
    saveNodeUnits(next);
  }
  const UNITS: ReadonlyArray<{ id: NodeUnits; label: string }> = [
    { id: 'percent', label: 'Percent' },
    { id: 'absolute', label: 'Absolute' },
  ];
  const UNITS_HINT =
    'Percent shows how full each node is. Absolute shows used / capacity: heap is the JVM heap, RAM is the memory of the machine, disk is the data path file system, and CPU is the cores in use ("1.2 of 4 cores", the CPU percentage times the processors allocated to the node). A dash means Elasticsearch did not report the figure. Sorting always uses the percentages.';
  const ROLES_HINT =
    'Show only nodes that have these roles. With several roles, OR keeps nodes that have any of them and AND only nodes that have all of them. "coordinating" means a node without data, master, ingest, ml, or transform roles.';

  const ZONES_HINT =
    'Show only nodes in these zones (the "zone" node attribute, as used for shard allocation awareness). With several zones, nodes in any of them are kept. Combines with the roles and the name filter.';

  /** Cell content in absolute mode: the bar from the percentage (or the byte figures), the text from the bytes. */
  function bytesCell(pct: number | null, used: number | null, max: number | null) {
    const label = formatUsedOfMax(used, max);
    return label === null ? { value: null, label: null } : { value: pct ?? pctOf(used, max), label };
  }
  function cpuCell(pct: number | null, cores: number | null) {
    const label = formatCpuCores(pct, cores);
    return label === null ? { value: null, label: null } : { value: pct, label };
  }
  // The disk watermarks come with every node window; the latest answer is kept for the legend.
  let watermarks = $state.raw<Watermarks | null>(null);
  const fetchWindow = fetchNodeWindow(untrack(() => ctx.apiBase));
  const list = new WindowedList<NodeRow, NodeQuery>({
    query: copyNodeQuery(view),
    fetchPage: async (query, offset, limit, signal) => {
      const w = await fetchWindow(query, offset, limit, signal);
      watermarks = w.watermarks ?? null;
      return w;
    },
  });
  const marksNote = $derived(watermarkSource(watermarks));

  // Indexing and search rates per node: one cheap `GET rates` per refresh (not per row), merged by
  // node name when a row is rendered. Not sortable: the rates come from a separate sample, not
  // from the snapshot the server sorts, so a server-side sort would order by a different moment
  // than the figures shown. No right to read the counters (or no answer): the columns are hidden.
  let rateMap = $state.raw<NodeRateMap>(new Map());
  let ratesShown = $state(false);
  let rateController: AbortController | null = null;
  async function loadRates(): Promise<void> {
    rateController?.abort();
    const mine = new AbortController();
    rateController = mine;
    try {
      const r = await api.get<RatesResponse>(`${untrack(() => ctx.apiBase)}/rates`, undefined, mine.signal);
      if (rateController !== mine) return;
      rateMap = nodeRateMap(r);
      ratesShown = true;
    } catch {
      if (!mine.signal.aborted) ratesShown = false;
    }
  }
  $effect(() => {
    untrack(() => void loadRates());
    return () => rateController?.abort();
  });
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void loadRates(), 2000));
  // Network traffic per node: one `GET node-network` per refresh (all nodes, a few KB), merged by
  // node name like the rates. The columns sort on the server (`sort=net_rx` ...; `net=` says which
  // traffic). No right to read the counters (or no answer): the columns are hidden.
  const netKind = $derived<NetKind | null>(netMode === 'off' ? null : netMode);
  let netResp = $state.raw<NodeNetworkResponse | null>(null);
  let netShown = $state(false);
  const netRows = $derived(netMap(netResp));
  let netController: AbortController | null = null;
  async function loadNet(): Promise<void> {
    netController?.abort();
    const kind = netMode;
    if (kind === 'off') {
      netResp = null;
      netShown = false;
      return;
    }
    const mine = new AbortController();
    netController = mine;
    try {
      const r = await api.get<NodeNetworkResponse>(`${untrack(() => ctx.apiBase)}/node-network`, { kind }, mine.signal);
      if (netController !== mine) return;
      netResp = r;
      netShown = true;
    } catch {
      if (!mine.signal.aborted) netShown = false;
    }
  }
  function chooseNet(next: NodeNetMode) {
    netMode = next;
    saveNodeNet(next);
    netResp = null;
    netShown = false;
    view.net = next === 'off' ? undefined : next;
    if (next === 'off' && (NET_SORT_KEYS as readonly string[]).includes(view.sort)) Object.assign(view, { sort: 'name', dir: 'asc' });
    void loadNet();
  }
  // The time until the data disk reaches each watermark: one `GET node-disk-fill` per refresh. The
  // server gives the point estimate; the trackers turn the successive ones into a range.
  const trackers = new DiskFillTrackers();
  let fillResp = $state.raw<NodeDiskFillResponse | null>(null);
  let fillNow = $state(Date.now());
  let fillShown = $state(false);
  const fillRows = $derived(fillMap(fillResp));
  let fillController: AbortController | null = null;
  async function loadFill(): Promise<void> {
    fillController?.abort();
    const mine = new AbortController();
    fillController = mine;
    try {
      const r = await api.get<NodeDiskFillResponse>(`${untrack(() => ctx.apiBase)}/node-disk-fill`, undefined, mine.signal);
      if (fillController !== mine) return;
      trackers.update(r);
      fillResp = r;
      fillNow = Date.now();
      fillShown = true;
    } catch {
      if (!mine.signal.aborted) fillShown = false;
    }
  }
  $effect(() => {
    untrack(() => {
      void loadNet();
      void loadFill();
    });
    return () => {
      netController?.abort();
      fillController?.abort();
    };
  });
  $effect(() =>
    followRefresh(
      ctx.refreshMs,
      (h) => ctx.onInvalidate(h),
      () => {
        void loadNet();
        void loadFill();
      },
      2000,
    ),
  );
  // A sort whose column is not there would order by name on the server: put the sort back.
  $effect(() => {
    const sort = view.sort;
    const gone = (sort === 'fill' && !fillShown) || ((NET_SORT_KEYS as readonly string[]).includes(sort) && !netShown);
    if (gone) untrack(() => Object.assign(view, { sort: 'name', dir: 'asc' }));
  });
  const NET_MODE_HINT =
    'Network traffic per node, from the node counters. Node-to-node is the traffic between the nodes of the cluster (transport layer); Client HTTP is the payload of the requests the node received and the responses it sent. Off stops reading the counters.';
  const RATES_HINT =
    'Indexing/s and Search/s are documents indexed and queries run per second on the node, from the node counters sampled while someone watches (an approximation; a dash until the second refresh). The small bar is the share of the cluster indexing the node carries. These two columns cannot be sorted.';
  const MARKS_HINT =
    'The ticks on the disk bar are the disk watermarks of the cluster: low (grey), high (orange), and flood stage (red). Above low, Elasticsearch stops allocating new shards to the node; above high it moves shards away; at flood stage it makes the indices with a shard on the node read-only. ' +
    '"To watermark" is the room left to the next mark that is not reached yet; sort by it to find the nodes closest to trouble (a node past flood stage comes first). A percentage mark can be capped by a maximum headroom on big disks, and a mark can also be a free-space size such as 500gb.';

  $effect(() => {
    // Mount/unmount only: nothing in here may be tracked, or the list would be destroyed on state changes.
    const unregister = ctx.register(list, ['nodes']); // event-driven refresh only for this section
    untrack(() => list.ensureRange(0, 0));
    return () => {
      unregister();
      list.destroy();
    };
  });

  // The filter also searches the sampled columns the screen shows (rates, network, disk full in);
  // the server reads them only for a filtered window, so the list is not fetched again for it
  // while the filter is empty.
  $effect(() => {
    const groups = [ratesShown ? 'rates' : '', netShown ? 'net' : '', fillShown ? 'fill' : ''].filter(Boolean).join(',');
    view.with = view.q.trim() !== '' ? groups : '';
  });

  $effect(() => {
    const q = copyNodeQuery(view);
    untrack(() => list.setQuery(q, q.q !== list.query.q ? 250 : 0));
  });

  // The figure columns are wider in absolute mode ("28.8 / 32 GB", "12.5 of 16 cores").
  const columns = $derived<Column[]>([
    { key: 'name', label: 'Name', sort: 'name', width: 'minmax(170px, 1fr)' },
    { key: 'ip', label: 'IP', sort: 'ip', width: '120px' },
    ...(zones.length > 0 ? [{ key: 'zone', label: 'Zone', sort: 'zone', width: '90px' }] : []),
    { key: 'roles', label: 'Roles', sort: 'roles', width: '110px', fit: true },
    { key: 'master', label: 'Master', sort: 'master', width: '76px' },
    { key: 'heap', label: 'Heap', sort: 'heap', kind: 'number' as const, width: absolute ? '190px' : '120px' },
    { key: 'ram', label: 'RAM', sort: 'ram', kind: 'number' as const, width: absolute ? '190px' : '120px' },
    { key: 'cpu', label: 'CPU', sort: 'cpu', kind: 'number' as const, width: absolute ? '200px' : '120px' },
    { key: 'load', label: 'Load', sort: 'load', width: '70px', align: 'right' },
    ...(ratesShown
      ? [
          { key: 'indexing', label: 'Indexing/s', sort: 'indexing', kind: 'number' as const, width: '150px' },
          { key: 'search', label: 'Search/s', sort: 'search', width: '84px', align: 'right' as const },
        ]
      : []),
    ...(netShown && netKind
      ? [
          { key: 'net_rx', label: netColumnLabels(netKind).rx, sort: 'net_rx', kind: 'number' as const, width: '110px', align: 'right' as const },
          { key: 'net_tx', label: netColumnLabels(netKind).tx, sort: 'net_tx', kind: 'number' as const, width: '110px', align: 'right' as const },
          { key: 'net_rx_total', label: netColumnLabels(netKind).rxTotal, sort: 'net_rx_total', kind: 'number' as const, width: '120px', align: 'right' as const },
          { key: 'net_tx_total', label: netColumnLabels(netKind).txTotal, sort: 'net_tx_total', kind: 'number' as const, width: '120px', align: 'right' as const },
        ]
      : []),
    { key: 'disk', label: 'Disk', sort: 'disk', kind: 'number' as const, width: absolute ? '210px' : '130px' },
    ...(watermarks?.enabled ? [{ key: 'mark', label: 'To watermark', sort: 'watermark', width: '210px' }] : []),
    ...(fillShown ? [{ key: 'fill', label: 'Disk full in', sort: 'fill', width: '250px' }] : []),
    { key: 'shards', label: 'Shards', sort: 'shards', width: '84px', align: 'right' },
    { key: 'version', label: 'Version', sort: 'version', width: '90px' },
    { key: 'uptime', label: 'Uptime', sort: 'uptime', kind: 'number' as const, width: '84px', align: 'right' as const },
  ]);

  // What the account may see of the node list (ARCHITECTURE 5.24).
  const nodes = $derived(nodesView(ctx.summary?.limits));
  const namesOnly = $derived(nodes.kind === 'names');

  const onsort = (next: SortState) => Object.assign(view, next);
  const matched = $derived(list.matched);
  const countText = $derived(
    matched === null
      ? '\u00a0'
      : `${formatInt(matched)}${matched !== list.total ? ` of ${formatInt(list.total)}` : ''} nodes`,
  );
</script>

<div class="view">
  {#if nodes.kind === 'none'}
    <RestrictedNote panel testid="nodes-unavailable" text={LIMIT_TEXT.nodesNone} refusal={nodes.refusal} />
  {:else}
  {#if namesOnly}
    <RestrictedNote testid="nodes-note" text={LIMIT_TEXT.nodesDerived} />
  {/if}
  <div class="toolbar">
    <label class="search">
      <span class="sr">Filter nodes by name</span>
      <input
        type="search"
        placeholder={filterPlaceholder('nodes')}
        bind:value={view.q}
        autocomplete="off"
        spellcheck="false"
      />
    </label>
    <Hint text={filterHint('nodes')} label={FILTER_HINT_LABEL} />
    <span class="count" role="status" aria-live="polite">
      {countText}
    </span>
  </div>
  <div class="toolbar rolebar">
    <NodeRoleFilter selection={view} hint={ROLES_HINT}>
      {#if zones.length > 0}
        <span class="sep" aria-hidden="true"></span>
        <ZoneFilter selection={view} {zones} hint={ZONES_HINT} />
      {/if}
      <span class="sep" aria-hidden="true"></span>
      <span class="units" data-testid="nodes-units-group">
      <span class="muted">Show as</span>
      <fieldset class="seg" data-testid="nodes-units" aria-label="Show figures as">
        {#each UNITS as u (u.id)}
          <label class="segbtn" class:on={units === u.id}>
            <input
              type="radio"
              name="nodes-units"
              value={u.id}
              data-units={u.id}
              checked={units === u.id}
              onchange={() => chooseUnits(u.id)}
            />
            {u.label}
          </label>
        {/each}
      </fieldset>
      <Hint text={UNITS_HINT} label="About percent and absolute figures" />
      </span>
      <span class="sep" aria-hidden="true"></span>
      <span class="units" data-testid="nodes-net-group">
        <span class="muted">Network</span>
        <fieldset class="seg" data-testid="nodes-net" aria-label="Network traffic to show">
          {#each NET_MODES as m (m.id)}
            <label class="segbtn" class:on={netMode === m.id} title={m.title}>
              <input type="radio" name="nodes-net" value={m.id} data-net={m.id} checked={netMode === m.id} onchange={() => chooseNet(m.id)} />
              {m.label}
            </label>
          {/each}
        </fieldset>
        <Hint text={NET_MODE_HINT} label="About the network columns" />
      </span>
      {#if hasNodeFilter(view)}
        <button type="button" class="link" onclick={() => resetNodeFilter(view)}>Reset filters</button>
      {/if}
    </NodeRoleFilter>
  </div>

  {#if ratesShown}
    <p class="marksnote" data-testid="nodes-rates-note">
      Indexing/s and Search/s are sampled approximations and appear after the second refresh.
      <Hint text={RATES_HINT} label="About the node rates" />
    </p>
  {/if}

  {#if netShown && netKind}
    <p class="marksnote" data-testid="nodes-net-note">
      {netGroupLabel(netKind)} traffic: rates are sampled approximations and appear after the second refresh; a dash means the node reports no figure.
      <Hint text={NET_HINT[netKind]} label="About the network traffic" />
    </p>
  {/if}

  {#if fillShown}
    <p class="marksnote" data-testid="nodes-fill-note">
      Disk full in: the time until the data disk reaches the low, high, and flood-stage watermark, as a range (it needs a few refreshes).
      <Hint text={FILL_HINT} label="About the disk full estimate" />
    </p>
  {/if}

  {#if marksNote}
    <p class="marksnote" data-testid="nodes-marks-note">
      {marksNote}
      {#if watermarks?.enabled}<Hint text={MARKS_HINT} label="About the disk watermarks" />{/if}
    </p>
  {/if}

  <VirtualTable
    {list}
    tableId="nodes"
    {columns}
    sort={view.sort}
    dir={view.dir}
    {onsort}
    label="Nodes"
    minWidth={(watermarks?.enabled ? 1406 : 1196) + (ratesShown ? 234 : 0) + (netShown ? 460 : 0) + (fillShown ? 250 : 0)}
    emptyText={hasNodeFilter(view) ? 'No nodes match the filter.' : 'No nodes.'}
  >
    {#snippet cell(row: NodeRow, col: Column)}
      {#if col.key === 'name'}
        <a class="mono namelink" title={row.name} href={entityHref(ctx.id, 'node', row.name)}>{row.name}</a>
      {:else if col.key === 'ip'}
        <span class="mono">{row.ip || EM_DASH}</span>
      {:else if col.key === 'zone'}
        <span class="mono" data-testid="node-zone">{row.zone || EM_DASH}</span>
      {:else if col.key === 'roles'}
        <span class="roles">
          {#each row.roles.split('') as r, i (i)}
            <abbr class="role" title={roleLabel(r)}>{r}</abbr>
          {:else}
            {EM_DASH}
          {/each}
        </span>
      {:else if col.key === 'master'}
        {#if row.master}<span class="star" title="Elected master" aria-label="Elected master">&#9733;</span>{/if}
      {:else if col.key === 'heap'}
        {#if absolute}
          {@const c = bytesCell(row.heap_pct, row.heap_used_bytes, row.heap_max_bytes)}
          <PercentCell value={c.value} label={c.label} />
        {:else}
          <PercentCell value={row.heap_pct} />
        {/if}
      {:else if col.key === 'ram'}
        {#if absolute}
          {@const c = bytesCell(row.ram_pct, row.ram_used_bytes, row.ram_max_bytes)}
          <PercentCell value={c.value} label={c.label} />
        {:else}
          <PercentCell value={row.ram_pct} />
        {/if}
      {:else if col.key === 'cpu'}
        {#if absolute}
          {@const c = cpuCell(row.cpu_pct, row.cpu_count)}
          <PercentCell value={c.value} label={c.label} />
        {:else}
          <PercentCell value={row.cpu_pct} />
        {/if}
      {:else if col.key === 'load'}
        {formatLoad(row.load_1m)}
      {:else if col.key === 'uptime'}
        <span data-testid="node-uptime" data-ms={row.uptime_ms ?? undefined} title={row.uptime_ms === null ? undefined : `${formatInt(Math.floor(row.uptime_ms / 1000))} s`}>{formatUptime(row.uptime_ms)}</span>
      {:else if col.key === 'indexing'}
        {@const rc = nodeRateCell(rateMap, row.name)}
        <span class="ratecell" title={nodeRateTitle('indexing', rc)} data-testid="node-indexing">
          <span class="ratebar" aria-hidden="true"><span class="ratefill" style:width="{rc.barPercent}%"></span></span>
          <span class="ratenum mono">{formatBareRate(rc.indexing)}</span>
        </span>
      {:else if col.key === 'search'}
        {@const rc = nodeRateCell(rateMap, row.name)}
        <span class="mono" title={nodeRateTitle('search', rc)} data-testid="node-search">{formatBareRate(rc.search)}</span>
      {:else if col.key === 'disk'}
        {@const next = nextMark(row.disk_used_bytes, row.disk_marks)}
        {@const ticks = row.disk_marks
          ? markPositions(row.disk_total_bytes, row.disk_marks).map((m) => ({
              ...m,
              title: markTitle(m.name, watermarks, row.disk_marks![m.name]),
            }))
          : []}
        {#if absolute}
          {@const c = bytesCell(row.disk_pct, row.disk_used_bytes, row.disk_total_bytes)}
          <PercentCell value={c.value} label={c.label} marks={ticks} levelFrom={next ? markLevel(next) : null} />
        {:else}
          <PercentCell value={row.disk_pct} marks={ticks} levelFrom={next ? markLevel(next) : null} />
        {/if}
      {:else if col.key === 'net_rx' || col.key === 'net_tx' || col.key === 'net_rx_total' || col.key === 'net_tx_total'}
        {@const nc = netCell(netRows, row.name)}
        {@const dir = col.key === 'net_rx' || col.key === 'net_rx_total' ? 'rx' : 'tx'}
        <span
          class="mono"
          title={netKind ? netTitle(netKind, dir, netRows.get(row.name), netResp?.ready ?? false) : ''}
          data-testid="node-{col.key}"
          >{col.key === 'net_rx' ? nc.rx : col.key === 'net_tx' ? nc.tx : col.key === 'net_rx_total' ? nc.rxTotal : nc.txTotal}</span
        >
      {:else if col.key === 'fill'}
        {@const fr = fillRows.get(row.name)}
        {#if fr}
          {@const fv = fillView(fr, trackers, fillNow)}
          <span class="fill {fv.level}" title={fv.lines.join('\n')} data-testid="node-fill">{fv.text}</span>
        {:else}
          {EM_DASH}
        {/if}
      {:else if col.key === 'mark'}
        {@const next = nextMark(row.disk_used_bytes, row.disk_marks)}
        <span class="mark-text {markLevel(next)}" data-testid="node-to-mark" title={toMarkText(next)}>{toMarkText(next)}</span>
      {:else if col.key === 'shards'}
        <span
          class="mono"
          data-testid="node-shards"
          title="{formatInt(row.shards_primary)} primaries, {formatInt(row.shards - row.shards_primary)} replicas (shard copies on this node, including the source of a relocation)"
          >{formatInt(row.shards)}</span
        >
      {:else if col.key === 'version'}
        {row.version || EM_DASH}
      {/if}
    {/snippet}
  </VirtualTable>
  {/if}
</div>

<style>
  .view {
    flex: 1;
    min-height: 0;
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
  .marksnote {
    margin: 0;
    padding: 0 16px 6px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .ratecell {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    width: 100%;
  }
  .ratebar {
    flex: 1;
    height: 6px;
    border-radius: 3px;
    background: var(--bar-bg);
    overflow: hidden;
    min-width: 24px;
  }
  .ratefill {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .ratenum {
    min-width: 40px;
    text-align: right;
  }
  .mark-text {
    font-size: 12.5px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .fill {
    font-size: 12.5px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .fill.warn {
    color: var(--warn-text);
    font-weight: 600;
  }
  .fill.crit {
    color: var(--error);
    font-weight: 600;
  }
  .mark-text.warn {
    color: var(--warn-text);
    font-weight: 600;
  }
  .mark-text.crit {
    color: var(--error);
    font-weight: 600;
  }
  .search input {
    width: 320px;
    max-width: 100%;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .toolbar.rolebar {
    padding-top: 0;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12px;
  }
  .units {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .sep {
    align-self: stretch;
    width: 1px;
    background: var(--border);
  }
  .seg {
    display: inline-flex;
    margin: 0;
    padding: 0;
    min-width: 0;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
  }
  .segbtn {
    position: relative;
    padding: 3px 14px;
    background: var(--surface);
    cursor: pointer;
  }
  .segbtn + .segbtn {
    border-left: 1px solid var(--border);
  }
  .segbtn.on {
    background: var(--accent-soft);
    font-weight: 600;
    box-shadow: inset 0 -2px 0 var(--accent);
  }
  .segbtn input {
    position: absolute;
    opacity: 0;
    inset: 0;
    margin: 0;
    cursor: pointer;
  }
  .segbtn:has(input:focus-visible) {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .namelink {
    color: inherit;
    text-decoration: none;
  }
  .namelink:hover {
    color: var(--accent);
    text-decoration: underline;
  }
  .roles {
    display: inline-flex;
    gap: 2px;
  }
  .role {
    text-decoration: none;
    font-family: var(--mono);
    font-size: 11px;
    line-height: 16px;
    min-width: 16px;
    text-align: center;
    border-radius: 3px;
    background: var(--accent-soft);
    color: var(--text);
    cursor: help;
  }
  .star {
    color: var(--warn);
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
