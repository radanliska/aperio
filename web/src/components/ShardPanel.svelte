<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { entityHref } from '../lib/entityLinks';
  import Loading from './Loading.svelte';
  import type { ShardRow } from '../api-types/ShardRow';
  import { access } from '../lib/access.svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import type { PanelInfo } from '../lib/gridInfo';
  import { clusterHash } from '../lib/route';
  import type { ShardsCache } from '../lib/shards';
  import { TableSort } from '../lib/tablesort.svelte';
  import AccessReason from './AccessReason.svelte';
  import HealthDot from './HealthDot.svelte';
  import RelocateDialog from './RelocateDialog.svelte';
  import SortTh from './SortTh.svelte';

  interface Props {
    ctx: ClusterContext;
    cache: ShardsCache;
    info: PanelInfo;
    /** Changes whenever the grid reloaded for a new snapshot: the shard list is fetched again. */
    version: number | null;
    onclose: () => void;
    onzoom: (row: number) => void;
    /** Called after a relocation was accepted, so the grid can refresh. */
    onmoved: () => void;
  }

  let { ctx, cache, info, version, onclose, onzoom, onmoved }: Props = $props();

  let shards = $state.raw<ShardRow[] | null>(null);
  // Shard number first, the primary before its replicas (the order the server sends).
  const ts = new TableSort({ sort: 'shard', dir: 'asc' });
  const rowValue = (s: ShardRow, k: string): string | number | null =>
    k === 'shard' ? s.shard : k === 'state' ? s.state : k === 'docs' ? s.docs : k === 'size' ? s.store_bytes : s.node;
  const tie = (s: ShardRow): string => `${String(s.shard).padStart(8, '0')}${s.primary ? 0 : 1}${s.node ?? ''}`;
  let error = $state<string | null>(null);
  let relocating = $state.raw<ShardRow | null>(null);
  let notice = $state('');

  const indexName = $derived(info.kind === 'index' ? info.name : null);

  $effect(() => {
    const name = indexName;
    void version;
    if (name === null) {
      shards = null;
      return;
    }
    const ac = new AbortController();
    error = null;
    cache
      .get(name)
      .then((r) => {
        if (!ac.signal.aborted) shards = r.shards;
      })
      .catch((e: unknown) => {
        if (ac.signal.aborted) return;
        shards = null;
        error = e instanceof Error ? e.message : 'Could not load the shards.';
      });
    return () => ac.abort();
  });

  // The list of another index must not linger while the new one loads.
  $effect(() => {
    void indexName;
    notice = '';
  });

  const TEXT = {
    relocateOff: 'Relocating shards is off.',
  };

  // One sentence for every Relocate button of the table: they all need the same privilege.
  const relocateGate = $derived(access.gate('shards.relocate'));

  const stateClass = (s: string) => s.toLowerCase();
  const canRelocate = (s: ShardRow) => s.state === 'STARTED' && s.node !== null;
  const onSelectedNode = (s: ShardRow) => info.kind === 'index' && info.node !== undefined && s.node === info.node;

  async function moved() {
    relocating = null;
    notice = 'Relocation requested. Elasticsearch moves the shard in the background.';
    if (indexName) cache.invalidate(indexName);
    onmoved();
  }
</script>

<aside class="panel" aria-label="Shard details" data-testid="shard-panel">
  <header>
    {#if info.kind === 'index'}
      <h2 title={info.name}>
        <EntityLink cluster={ctx.id} kind="index" name={info.name} />
      </h2>
    {:else}
      <h2>{formatInt(info.count)} {info.count === 1 ? 'index' : 'indices'}</h2>
    {/if}
    <button type="button" class="close" aria-label="Close panel" onclick={onclose}>&times;</button>
  </header>

  {#if info.kind === 'index'}
    <p class="meta">
      <HealthDot status={info.health} />
      <span>{info.status === 'close' ? 'closed' : 'open'}</span>
      {#if info.node !== undefined}
        <span class="sep">on</span>
        {#if info.node === null}
          <span class="unassigned">unassigned column</span>
        {:else}
          <span class="mono"><EntityLink cluster={ctx.id} kind="node" name={info.node} /></span>
        {/if}
      {/if}
    </p>

    {#if notice}<p class="ok" role="status">{notice}</p>{/if}
    {#if error}
      <p class="err" role="alert">{error}</p>
    {:else if shards === null}
      <Loading text="Loading shards…" />
    {:else if shards.length === 0}
      <p class="muted">No shards are allocated for this index (closed indices have none).</p>
    {:else}
      {#if relocateGate.disabled}
        <p class="meta">
          <span>{TEXT.relocateOff}</span>
          <AccessReason action="shards.relocate" />
        </p>
      {/if}
      <div class="scroll">
        <table data-resize-exempt="dialog, drawer, popup or nested table">
          <thead>
            <tr>
              <SortTh label="Shard" {...ts.col('shard', 'number')} />
              <SortTh label="State" {...ts.col('state')} />
              <SortTh label="Docs" {...ts.col('docs', 'number')} />
              <SortTh label="Size" {...ts.col('size', 'number')} />
              <SortTh label="Node" {...ts.col('node')} />
            </tr>
          </thead>
          <tbody>
            {#each ts.apply(shards, rowValue, tie) as s (`${s.shard}-${s.primary}-${s.node}-${s.unassigned_reason ?? ''}`)}
              <tr class:here={onSelectedNode(s)} data-state={stateClass(s.state)}>
                <td class="sh">
                  {s.shard}
                  <span class="pr" class:primary={s.primary} title={s.primary ? 'primary' : 'replica'}>{s.primary ? 'P' : 'R'}</span>
                </td>
                <td>
                  <span class="chip {stateClass(s.state)}">{s.state.toLowerCase()}</span>
                </td>
                <td class="num">{s.docs === null ? EM_DASH : formatInt(s.docs)}</td>
                <td class="num">{formatBytes(s.store_bytes)}</td>
                <td class="node">
                  {#if s.node}
                    <span class="mono"><EntityLink cluster={ctx.id} kind="node" name={s.node} /></span>
                    {#if s.relocating_to}<span class="muted"> &rarr; {s.relocating_to}</span>{/if}
                    {#if canRelocate(s)}
                      <button
                        type="button"
                        class="reloc"
                        disabled={relocateGate.disabled}
                        aria-describedby={relocateGate.describedby}
                        title={relocateGate.reason}
                        onclick={() => (relocating = s)}
                        data-testid="relocate-btn">Relocate&hellip;</button
                      >
                    {/if}
                  {:else}
                    <code title="Why the shard is unassigned">{s.unassigned_reason ?? EM_DASH}</code>
                  {/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {:else}
    <p class="meta">
      Indices <span class="mono">{info.first}</span>{#if info.count > 1} &hellip; <span class="mono">{info.last}</span>{/if}
    </p>
    <dl>
      <dt>Red</dt>
      <dd>{formatInt(info.red)}</dd>
      <dt>Yellow</dt>
      <dd>{formatInt(info.yellow)}</dd>
      <dt>Closed</dt>
      <dd>{formatInt(info.closed)}</dd>
      {#if info.node !== undefined}
        <dt>Column</dt>
        <dd>
          {#if info.node === null}unassigned{:else}{info.node}{#if info.nodeBucket > 1} (and the next {info.nodeBucket - 1} nodes){/if}{/if}
        </dd>
      {/if}
      {#if info.tile}
        <dt>Shard copies</dt>
        <dd>{formatInt(info.tile.total)}</dd>
        <dt>Started</dt>
        <dd>{formatInt(info.tile.started)}</dd>
        <dt>Relocating</dt>
        <dd>{formatInt(info.tile.relocating)}</dd>
        <dt>Initializing</dt>
        <dd>{formatInt(info.tile.initializing)}</dd>
        <dt>Unassigned</dt>
        <dd>
          {formatInt(info.tile.unassigned)}{#if info.tile.unassignedPrimaries > 0} ({formatInt(info.tile.unassignedPrimaries)} primary){/if}
        </dd>
      {/if}
    </dl>
    <p class="muted">This is an aggregate of several indices. Zoom in to see single indices and their shards.</p>
    <button type="button" class="primary" onclick={() => onzoom(info.row)}>Zoom to this range</button>
  {/if}
</aside>

{#if relocating && info.kind === 'index'}
  <RelocateDialog
    {ctx}
    index={info.name}
    shard={relocating}
    onclose={(m) => (m ? void moved() : (relocating = null))}
  />
{/if}

<style>
  .panel {
    width: 480px;
    max-width: 45vw;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px 14px;
    background: var(--surface);
    border-left: 1px solid var(--border);
    overflow: auto;
  }
  header {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  h2 {
    flex: 1;
    min-width: 0;
    font-size: 15px;
    font-family: var(--mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  h2 :global(a) {
    color: var(--text);
  }
  .close {
    font-size: 18px;
    line-height: 1;
    padding: 0 8px;
  }
  .meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 8px;
    margin: 0;
  }
  .sep,
  .muted {
    color: var(--text-muted);
  }
  p {
    margin: 0;
  }
  .unassigned {
    color: var(--g-unassigned);
    font-weight: 600;
  }
  .ok {
    padding: 6px 8px;
    border-left: 3px solid var(--ok);
    background: color-mix(in srgb, var(--ok) 12%, var(--surface));
  }
  .err {
    color: var(--error);
  }
  .scroll {
    overflow: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 12.5px;
  }
  table :global(th) {
    text-align: left;
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
    padding: 3px 6px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  td {
    padding: 4px 6px;
    border-bottom: 1px solid var(--row-border);
    vertical-align: middle;
  }
  tr.here td {
    background: var(--g-select-row);
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .node {
    overflow-wrap: anywhere;
  }
  .sh {
    white-space: nowrap;
  }
  .node .reloc {
    margin-left: 6px;
  }
  .mono,
  code {
    font-family: var(--mono);
    font-size: 12px;
  }
  .pr {
    display: inline-block;
    width: 18px;
    text-align: center;
    border-radius: 3px;
    font-weight: 700;
    font-size: 11px;
    border: 1px solid var(--g-started);
    background: var(--g-started-light);
    color: var(--g-ink-light);
  }
  .pr.primary {
    background: var(--g-started);
    color: var(--g-ink-strong);
  }
  .chip {
    display: inline-block;
    padding: 0 6px;
    border-radius: 3px;
    border: 1px solid;
    font-size: 11.5px;
  }
  .chip.started {
    border-color: var(--g-started);
    background: var(--g-started-light);
    color: var(--g-ink-light);
  }
  .chip.relocating {
    border-color: var(--g-relocating);
    background: var(--g-relocating-light);
    color: var(--g-ink-light);
  }
  .chip.relocating::before {
    content: '\25B6\00a0';
    font-size: 9px;
  }
  .chip.initializing {
    border-color: var(--g-initializing);
    background: var(--g-initializing-light);
    color: var(--g-ink-light);
  }
  .chip.initializing::before {
    content: '\25CB\00a0';
    font-size: 10px;
  }
  .chip.unassigned,
  .chip.unknown {
    border-color: var(--g-unassigned);
    background: repeating-linear-gradient(135deg, var(--g-unassigned-light) 0 4px, transparent 4px 7px);
    color: var(--g-ink-light);
  }
  .reloc {
    font-size: 12px;
    padding: 0 8px;
    white-space: nowrap;
  }
  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 3px 14px;
    margin: 0;
  }
  dt {
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    font-variant-numeric: tabular-nums;
  }
</style>
