<script lang="ts">
  import { untrack } from 'svelte';
  import type { NodeRow } from '../api-types/NodeRow';
  import type { RatesResponse } from '../api-types/RatesResponse';
  import { followRefresh } from '../lib/autorefresh';
  import { nodeRateCell, nodeRateMap, nodeRateTitle, type NodeRateMap } from '../lib/nodeRates';
  import { formatBareRate } from '../lib/rates';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatInt, formatLoad, formatUptime, roleLabel } from '../lib/format';
  import { resetRoleSelection } from '../lib/nodeRoleFilter';
  import { loadKnownZones, resetZoneSelection } from '../lib/nodeZones';
  import { formatCpuCores, formatUsedOfMax, pctOf } from '../lib/nodeUnits';
  import { loadNodeUnits, saveNodeUnits, type NodeUnits } from '../lib/prefs';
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
  import Hint from './Hint.svelte';
  import NodeRoleFilter from './NodeRoleFilter.svelte';
  import ZoneFilter from './ZoneFilter.svelte';
  import PercentCell from './PercentCell.svelte';
  import RestrictedNote from './RestrictedNote.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  const view = untrack(() => ctx.nodeView);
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

  $effect(() => {
    const q = copyNodeQuery(view);
    untrack(() => list.setQuery(q, q.q !== list.query.q ? 250 : 0));
  });

  // The figure columns are wider in absolute mode ("28.8 / 32 GB", "12.5 of 16 cores").
  const columns = $derived<Column[]>([
    { key: 'name', label: 'Name', sort: 'name', width: 'minmax(200px, 1fr)' },
    { key: 'ip', label: 'IP', sort: 'ip', width: '130px' },
    ...(zones.length > 0 ? [{ key: 'zone', label: 'Zone', sort: 'zone', width: '90px' }] : []),
    { key: 'roles', label: 'Roles', sort: 'roles', width: '170px' },
    { key: 'master', label: 'Master', sort: 'master', width: '84px' },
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
    { key: 'disk', label: 'Disk', sort: 'disk', kind: 'number' as const, width: absolute ? '210px' : '130px' },
    ...(watermarks?.enabled ? [{ key: 'mark', label: 'To watermark', sort: 'watermark', width: '210px' }] : []),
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
        placeholder="Filter by name (substring or * glob)"
        bind:value={view.q}
        autocomplete="off"
        spellcheck="false"
      />
    </label>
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

  {#if marksNote}
    <p class="marksnote" data-testid="nodes-marks-note">
      {marksNote}
      {#if watermarks?.enabled}<Hint text={MARKS_HINT} label="About the disk watermarks" />{/if}
    </p>
  {/if}

  <VirtualTable
    {list}
    {columns}
    sort={view.sort}
    dir={view.dir}
    {onsort}
    label="Nodes"
    minWidth={(watermarks?.enabled ? 1484 : 1274) + (ratesShown ? 234 : 0)}
    emptyText={hasNodeFilter(view) ? 'No nodes match the filter.' : 'No nodes.'}
  >
    {#snippet cell(row: NodeRow, col: Column)}
      {#if col.key === 'name'}
        <a class="mono namelink" title={row.name} href={clusterHash(ctx.id, 'node', row.name)}>{row.name}</a>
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
