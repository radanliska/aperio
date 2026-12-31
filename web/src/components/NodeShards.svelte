<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import Hint from './Hint.svelte';
  // "Indices and shards" of one node: the shard copies it holds (one row per shard) or the indices
  // they belong to (one row per index). Windows of the server-side list; the browser never gets
  // the whole list.
  import { untrack } from 'svelte';
  import type { NodeIndexRow } from '../api-types/NodeIndexRow';
  import type { NodeShardRow } from '../api-types/NodeShardRow';
  import type { NodeShardsWindow } from '../api-types/NodeShardsWindow';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import {
    emptyNodeShardsQuery,
    nodeShardsParams,
    type NodeShardsListQuery,
  } from '../lib/nodeShards';
  import { clusterHash } from '../lib/route';
  import { WindowedList } from '../lib/windowed.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  type Row = NodeShardRow | NodeIndexRow;

  const TEXT = {
    views: 'View',
    shardsView: 'Shards',
    indicesView: 'Indices',
    search: 'Filter by index name',
    state: 'State',
    anyState: 'Any state',
    copy: 'Copy',
    anyCopy: 'Primaries and replicas',
    primaryOnly: 'Primaries',
    replicaOnly: 'Replicas',
    count: (matched: number, total: number, view: string) =>
      view === 'indices'
        ? `${formatInt(matched)} ${matched === 1 ? 'index' : 'indices'}, ${formatInt(total)} ${total === 1 ? 'shard' : 'shards'}`
        : `${formatInt(matched)}${matched !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'shard' : 'shards'}`,
    emptyNode: 'This node holds no shards.',
    emptyFilter: 'No shard on this node matches the filter.',
    shardsTable: 'Shards on this node',
    indicesTable: 'Indices on this node',
    openIndex: (name: string) => `Open index ${name}`,
    openShards: (name: string) => `Shards of ${name}`,
    primary: 'primary',
    replica: 'replica',
    moving: 'moving to',
  };

  let { ctx, name }: { ctx: ClusterContext; name: string } = $props();

  const base = untrack(() => `${ctx.apiBase}/nodes/${encodeURIComponent(name)}/shards`);
  let query = $state<NodeShardsListQuery>(emptyNodeShardsQuery());
  let tableLabel = $derived(query.view === 'shards' ? TEXT.shardsTable : TEXT.indicesTable);

  const list = new WindowedList<Row, NodeShardsListQuery>({
    query: untrack(() => ({ ...query })),
    fetchPage: async (q, offset, limit, signal) => {
      const w = await api.get<NodeShardsWindow<Row>>(base, nodeShardsParams(q, offset, limit), signal);
      return w;
    },
  });

  $effect(() => {
    untrack(() => list.ensureRange(0, 0));
    return () => list.destroy();
  });

  // Live numbers: refetch the visible pages on the refresh interval and after changes (the server
  // answers 304 while the snapshot is the same).
  $effect(() => followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => list.refresh()));

  $effect(() => {
    const q = { ...query };
    untrack(() => {
      list.setQuery(q, q.q !== list.query.q ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  const columns = $derived.by((): Column[] =>
    query.view === 'shards'
      ? [
          { key: 'index', label: 'Index', sort: 'index', width: 'minmax(240px, 2fr)' },
          { key: 'shard', label: 'Shard', sort: 'shard', width: '80px', align: 'right' },
          { key: 'copy', label: 'Type', sort: 'copy', width: '96px' },
          { key: 'state', label: 'State', sort: 'state', width: '120px' },
          { key: 'docs', label: 'Docs', sort: 'docs', width: '120px', align: 'right' },
          { key: 'size', label: 'Size', sort: 'size', width: '100px', align: 'right' },
          { key: 'target', label: 'Relocating to', sort: 'target', width: 'minmax(140px, 1fr)' },
        ]
      : [
          { key: 'index', label: 'Index', sort: 'index', width: 'minmax(240px, 2fr)' },
          { key: 'shards', label: 'Shards', sort: 'shards', width: '100px', align: 'right' },
          { key: 'primaries', label: 'Primaries', sort: 'primaries', width: '110px', align: 'right' },
          { key: 'replicas', label: 'Replicas', sort: 'replicas', width: '110px', align: 'right' },
          { key: 'size', label: 'Size', sort: 'size', width: '110px', align: 'right' },
        ],
  );

  function setView(view: 'shards' | 'indices') {
    if (query.view === view) return;
    // The sort of one view may not exist in the other: start from the index order.
    Object.assign(query, { view, sort: 'index', dir: 'asc' });
  }

  const onsort = (next: SortState) => Object.assign(query, next);

  const matched = $derived(list.matched);
  const countText = $derived(matched === null ? ' ' : TEXT.count(matched, list.total, query.view));
  const filtered = $derived(query.q.trim() !== '' || query.state !== '' || query.copy !== '');
  const emptyText = $derived(filtered ? TEXT.emptyFilter : TEXT.emptyNode);
  const isShard = (r: Row): r is NodeShardRow => 'shard' in r;
</script>

<div class="toolbar">
  <div class="views" role="group" aria-label={TEXT.views}>
    <button type="button" class:on={query.view === 'shards'} aria-pressed={query.view === 'shards'} onclick={() => setView('shards')} data-testid="ns-view-shards">{TEXT.shardsView}</button>
    <button type="button" class:on={query.view === 'indices'} aria-pressed={query.view === 'indices'} onclick={() => setView('indices')} data-testid="ns-view-indices">{TEXT.indicesView}</button>
  </div>
  <label class="search">
    <span class="sr">{TEXT.search}</span>
    <input type="search" placeholder={filterPlaceholder('nodeShards')} bind:value={query.q} autocomplete="off" spellcheck="false" data-testid="ns-search" />
  </label>
  <Hint text={filterHint('nodeShards')} label={FILTER_HINT_LABEL} />
  {#if query.view === 'shards'}
    <label>
      <span class="sr">{TEXT.state}</span>
      <select bind:value={query.state} data-testid="ns-state">
        <option value="">{TEXT.anyState}</option>
        <option value="started">started</option>
        <option value="initializing">initializing</option>
        <option value="relocating">relocating</option>
      </select>
    </label>
    <label>
      <span class="sr">{TEXT.copy}</span>
      <select bind:value={query.copy} data-testid="ns-copy">
        <option value="">{TEXT.anyCopy}</option>
        <option value="primary">{TEXT.primaryOnly}</option>
        <option value="replica">{TEXT.replicaOnly}</option>
      </select>
    </label>
  {/if}
  <span class="count" role="status" aria-live="polite" data-testid="ns-count">{countText}</span>
</div>

<VirtualTable tableId="node.shards.{query.view}" {list} {columns} sort={query.sort} dir={query.dir} {onsort} label={tableLabel} minWidth={query.view === 'shards' ? 900 : 700} {emptyText}>
  {#snippet cell(row: Row, col: Column)}
    {#if col.key === 'index'}
      <a class="mono strong link" href={entityHref(ctx.id, 'index', row.index)} title={TEXT.openIndex(row.index)} data-testid="ns-index">{row.index}</a>
    {:else if isShard(row)}
      {#if col.key === 'shard'}
        <a class="link" href={entityHref(ctx.id, 'index', row.index, 'shards')} title={TEXT.openShards(row.index)} data-testid="ns-shard-link">{row.shard}</a>
      {:else if col.key === 'copy'}
        <span>{row.primary ? TEXT.primary : TEXT.replica}</span>
      {:else if col.key === 'state'}
        <span class="state {row.state.toLowerCase()}">{row.state.toLowerCase()}</span>
      {:else if col.key === 'docs'}
        <span class:muted={row.docs === null}>{row.docs === null ? EM_DASH : formatInt(row.docs)}</span>
      {:else if col.key === 'size'}
        <span class:muted={row.store_bytes === null}>{formatBytes(row.store_bytes)}</span>
      {:else if col.key === 'target'}
        {#if row.relocating_to}
          <a class="mono link" href={entityHref(ctx.id, 'node', row.relocating_to)} data-testid="ns-target">{row.relocating_to}</a>
        {:else}<span class="muted">{EM_DASH}</span>{/if}
      {/if}
    {:else if col.key === 'shards'}
      <span>{formatInt(row.shards)}</span>
    {:else if col.key === 'primaries'}
      <span>{formatInt(row.primaries)}</span>
    {:else if col.key === 'replicas'}
      <span>{formatInt(row.replicas)}</span>
    {:else if col.key === 'size'}
      <span>{formatBytes(row.store_bytes)}</span>
    {/if}
  {/snippet}
</VirtualTable>

<style>
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .views {
    display: inline-flex;
  }
  .views button {
    border-radius: 0;
  }
  .views button:first-child {
    border-radius: 4px 0 0 4px;
  }
  .views button:last-child {
    border-radius: 0 4px 4px 0;
    margin-left: -1px;
  }
  .views button.on {
    background: var(--accent-soft);
    border-color: var(--accent);
    font-weight: 600;
  }
  .search input {
    width: 360px;
    max-width: 100%;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .strong {
    font-weight: 600;
  }
  .link {
    color: var(--accent);
    text-decoration: none;
  }
  .link:hover {
    text-decoration: underline;
  }
  .muted {
    color: var(--text-muted);
  }
  .state {
    font-size: 12.5px;
  }
  .state.initializing {
    color: var(--warn-text);
  }
  .state.relocating {
    color: var(--accent);
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
