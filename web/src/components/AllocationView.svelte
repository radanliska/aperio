<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { untrack } from 'svelte';
  import type { AllocationResponse } from '../api-types/AllocationResponse';
  import type { AllocationRow } from '../api-types/AllocationRow';
  import { needLines } from '../lib/access';
  import {
    PAGE_SIZE,
    UNCERTAINTY_HINT,
    allocationParams,
    headline,
    isServerSort,
    listSummary,
    pageOffsets,
    rangeText,
    reasonText,
    settingOf,
    sortValue,
    type AllocationView,
  } from '../lib/allocadvice';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatDateTime } from '../lib/format';
  import { sortRows, type SortState } from '../lib/sorting';
  import AllocationDetail from './AllocationDetail.svelte';
  import Uncertainty from './AllocationUncertainty.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import Loading from './Loading.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Asking Elasticsearch why the shards are where they are…',
    filterIndex: 'Filter by index',
    indexPlaceholder: 'Index (text or a pattern with *)',
    filterNode: 'Filter by node',
    nodePlaceholder: 'Node (text or a pattern with *)',
    hint: 'Shows the shards that are not where they should be: the unassigned ones, and, when this account may read the desired balance, the ones the master plans to move. Elasticsearch is asked to explain only the shards of the page you see (at most 30), and the answers are kept for a few seconds. An unassigned shard is blocked from every node, so the node filter keeps all of them; a started shard matches when it is on the node or the master wants it there.',
    hintLabel: 'About the Allocation screen',
    list: 'Shards that are not where they should be, and why',
    empty: 'No shard matches. Either every shard is where it should be, or the filters are too narrow.',
    emptyFiltered: 'No shard matches the filters.',
    pickTitle: 'Explain any shard',
    pickHint: 'Explains one shard whatever its state, for example to see why a started copy does not move or rebalance.',
    pickIndex: 'Index name',
    pickShard: 'Shard number',
    pickCopy: 'Copy',
    primary: 'Primary',
    replica: 'Replica',
    explain: 'Explain',
    clearPick: 'Clear',
    picked: 'The shard you picked',
    prev: 'Previous',
    next: 'Next',
    expand: 'Show the details of {shard}',
    collapse: 'Hide the details of {shard}',
    checkedAt: 'Checked',
    explainDenied: 'Elasticsearch did not let this account explain shards, so the reasons below come from the shard list only and are rated as guesses.',
    desiredDenied: 'The shards the master plans to move are not listed.',
    noteCached: '{n} of {m} explanations were served from the cache of the last few seconds.',
    noteFailed: '{n} shards could not be explained; open the row to see why.',
    truncated: 'The master wants more shards moved than the {n} listed here; the rest are not shown.',
    sortNote: 'The Reason, Certainty, and Setting columns order the shards of this page; the other columns order the whole list.',
  };

  let { ctx }: { ctx: ClusterContext } = $props();
  const apiBase = untrack(() => ctx.apiBase);
  const clusterId = untrack(() => ctx.id);

  let view = $state<AllocationView>({ index: '', node: '', sort: '', dir: 'asc', offset: 0, pick: null });
  let pickIndex = $state('');
  let pickShard = $state('0');
  let pickPrimary = $state(true);
  let data = $state.raw<AllocationResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let reloadTick = $state(0);
  let open = $state<ReadonlySet<string>>(new Set());
  let controller: AbortController | null = null;

  async function load(v: AllocationView): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<AllocationResponse>(`${apiBase}/allocation-problems`, allocationParams(v), mine.signal);
      if (controller !== mine) return;
      data = r;
      error = null;
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) loading = false;
    }
  }

  // What the server is asked: sorts of the browser-ordered columns are not part of it, so a click on one does not reload.
  const requestKey = $derived(JSON.stringify(allocationParams(view)));
  // A typed filter waits a moment; a click on a column or a page loads at once.
  let lastTyped = '';
  $effect(() => {
    void requestKey;
    void reloadTick;
    const typed = `${view.index}|${view.node}`;
    const wait = typed !== lastTyped ? 300 : 0;
    lastTyped = typed;
    const t = setTimeout(() => untrack(() => void load($state.snapshot(view) as AllocationView)), wait);
    return () => clearTimeout(t);
  });
  $effect(() => () => controller?.abort());

  const rows = $derived(data?.rows ?? []);
  const sortedRows = $derived(
    view.sort === '' || isServerSort(view.sort) ? rows : sortRows(rows, { sort: view.sort, dir: view.dir }, (r, k) => sortValue(r, k), (r) => r.index),
  );
  const pager = $derived(data ? pageOffsets(data.offset, rows.length, data.matched) : { prev: null, next: null });
  const filtered = $derived(view.index.trim() !== '' || view.node.trim() !== '');

  function onsort(next: SortState): void {
    view.sort = next.sort;
    view.dir = next.dir;
    view.offset = 0;
  }
  function setIndex(e: Event): void {
    view.index = (e.currentTarget as HTMLInputElement).value;
    view.offset = 0;
  }
  function setNode(e: Event): void {
    view.node = (e.currentTarget as HTMLInputElement).value;
    view.offset = 0;
  }
  function submitPick(e: Event): void {
    e.preventDefault();
    const name = pickIndex.trim();
    const n = Number(pickShard);
    if (!name || !Number.isInteger(n) || n < 0 || n > 65535) return;
    view.pick = { index: name, shard: n, primary: pickPrimary };
  }
  function clearPick(): void {
    view.pick = null;
  }

  const keyOf = (r: AllocationRow): string => `${r.index}/${r.shard}/${r.primary ? 'p' : 'r'}`;
  const label = (r: AllocationRow): string => `${r.index} shard ${r.shard} ${r.primary ? 'primary' : 'replica'}`;
  // Two copies of one shard can look the same (two unassigned replicas), so a repeated key gets a number.
  const keyed = $derived.by(() => {
    const seen = new Map<string, number>();
    return sortedRows.map((r) => {
      const base = keyOf(r);
      const n = (seen.get(base) ?? 0) + 1;
      seen.set(base, n);
      return { r, key: n === 1 ? base : `${base}#${n}` };
    });
  });
  function toggle(k: string): void {
    const next = new Set(open);
    if (next.has(k)) next.delete(k);
    else next.add(k);
    open = next;
  }
  const dash = (s: string | null): string => s ?? EM_DASH;
</script>

{#snippet summaryCells(r: AllocationRow)}
  <td class="mono keep" data-label="State">{r.state}{#if r.kind === 'undesired'} <span class="muted">(move planned)</span>{/if}</td>
  <td class="mono" data-label="Current node">{#if r.node}<EntityLink cluster={clusterId} kind="node" name={r.node} />{:else}{EM_DASH}{/if}</td>
  <td class="mono" data-label="Desired node">{#if r.desired}<EntityLink cluster={clusterId} kind="node" name={r.desired} />{:else}{EM_DASH}{/if}</td>
  <td class="reason" data-label="Reason">{reasonText(r)}</td>
  <td data-label="Certainty">
    {#if headline(r)}<Uncertainty level={headline(r)!.uncertainty} />{:else}{EM_DASH}{/if}
  </td>
  <td class="mono" data-label="Setting">{dash(settingOf(r))}</td>
{/snippet}

<div class="panel" data-testid="alloc-view">
  <div class="toolbar">
    <label class="search">
      <span class="sr">{TEXT.filterIndex}</span>
      <input type="search" placeholder={TEXT.indexPlaceholder} value={view.index} oninput={setIndex} autocomplete="off" data-testid="alloc-index" />
    </label>
    <label class="search">
      <span class="sr">{TEXT.filterNode}</span>
      <input type="search" placeholder={TEXT.nodePlaceholder} value={view.node} oninput={setNode} autocomplete="off" data-testid="alloc-node" />
    </label>
    <button type="button" onclick={() => (reloadTick += 1)} disabled={loading} data-testid="alloc-refresh">{TEXT.refresh}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data}<span class="when">{TEXT.checkedAt} {formatDateTime(data.taken_at)}</span>{/if}
  </div>

  <form class="pick" onsubmit={submitPick} aria-label={TEXT.pickTitle} data-testid="alloc-pick">
    <strong>{TEXT.pickTitle}</strong>
    <Hint text={TEXT.pickHint} label={TEXT.pickTitle} />
    <label><span class="sr">{TEXT.pickIndex}</span><input type="text" placeholder={TEXT.pickIndex} bind:value={pickIndex} autocomplete="off" data-testid="alloc-pick-index" /></label>
    <label><span class="sr">{TEXT.pickShard}</span><input class="shardno" type="number" min="0" max="65535" placeholder="Shard" bind:value={pickShard} data-testid="alloc-pick-shard" /></label>
    <label>
      <span class="sr">{TEXT.pickCopy}</span>
      <select bind:value={pickPrimary} data-testid="alloc-pick-copy">
        <option value={true}>{TEXT.primary}</option>
        <option value={false}>{TEXT.replica}</option>
      </select>
    </label>
    <button type="submit" disabled={pickIndex.trim() === ''} data-testid="alloc-pick-go">{TEXT.explain}</button>
    {#if view.pick}<button type="button" onclick={clearPick} data-testid="alloc-pick-clear">{TEXT.clearPick}</button>{/if}
  </form>

  {#if error && !data}
    <ErrorView {error} onretry={() => (reloadTick += 1)} />
  {:else if !data}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => (reloadTick += 1)} />{/if}

    {#if !data.explain.available}
      <div class="note warning" role="alert" data-testid="alloc-note-explain">
        <strong>Warning:</strong>
        {TEXT.explainDenied}
        {#if data.explain.reason}<span class="line">{data.explain.reason}</span>{/if}
        {#each needLines('allocation.read') as line (line)}<span class="line">{line}</span>{/each}
      </div>
    {/if}
    {#if !data.desired.available}
      <div class="note" role="status" data-testid="alloc-note-desired">
        <strong>Note:</strong>
        {TEXT.desiredDenied}
        {#if data.desired.reason}<span class="line">{data.desired.reason}</span>{/if}
      </div>
    {:else if data.desired.truncated}
      <div class="note" role="status" data-testid="alloc-note-truncated">
        <strong>Note:</strong>
        {TEXT.truncated.replace('{n}', data.total.toLocaleString('en-US'))}
      </div>
    {/if}
    {#if data.explain.failed > 0 && data.explain.available}
      <div class="note" role="status" data-testid="alloc-note-failed">
        <strong>Note:</strong>
        {TEXT.noteFailed.replace('{n}', String(data.explain.failed))}
      </div>
    {/if}

    {#if data.picked}
      <section class="picked" data-testid="alloc-picked" aria-label={TEXT.picked}>
        <h3>{TEXT.picked}: <span class="mono">{label(data.picked)}</span> <span class="muted">{data.picked.state}{#if data.picked.node}, on {data.picked.node}{/if}</span></h3>
        <AllocationDetail row={data.picked} {clusterId} />
      </section>
    {/if}

    <p class="summary" data-testid="alloc-summary">
      {listSummary(data)}.
      {#if data.desired.available}{data.desired.undesired.toLocaleString('en-US')} the master wants elsewhere.{/if}
    </p>

    {#if rows.length === 0}
      <p class="state" data-testid="alloc-empty">{filtered ? TEXT.emptyFiltered : TEXT.empty}</p>
    {:else}
      <div class="list" role="region" aria-label={TEXT.list} tabindex="-1">
        <table data-resize-exempt="scrolls inside a fixed layout, not resizable yet" data-testid="alloc-table">
          <thead>
            <tr>
              <SortTh label="Index" {...{ key: 'index', sort: view.sort, dir: view.dir, onsort }} />
              <SortTh label="Shard" {...{ key: 'shard', kind: 'number' as const, sort: view.sort, dir: view.dir, onsort }} />
              <SortTh label="Copy" {...{ key: 'copy', sort: view.sort, dir: view.dir, onsort }} />
              <SortTh label="State" {...{ key: 'state', sort: view.sort, dir: view.dir, onsort }} />
              <SortTh label="Current node" {...{ key: 'node', sort: view.sort, dir: view.dir, onsort }} />
              <SortTh label="Desired node" {...{ key: 'desired', sort: view.sort, dir: view.dir, onsort }} />
              <SortTh label="Reason" {...{ key: 'reason', sort: view.sort, dir: view.dir, onsort }} />
              <SortTh label="Certainty" {...{ key: 'uncertainty', sort: view.sort, dir: view.dir, onsort }}><Hint text={UNCERTAINTY_HINT} label="About the certainty levels" align="end" /></SortTh>
              <SortTh label="Setting" {...{ key: 'setting', sort: view.sort, dir: view.dir, onsort }} />
            </tr>
          </thead>
          <tbody>
            {#each keyed as { r, key } (key)}
              {@const shown = open.has(key)}
              <tr class="shard" data-testid="alloc-row" data-kind={r.kind} data-open={shown}>
                <th scope="row" class="name" data-label="Index">
                  <button
                    type="button"
                    class="expander"
                    aria-expanded={shown}
                    aria-label={(shown ? TEXT.collapse : TEXT.expand).replace('{shard}', label(r))}
                    onclick={() => toggle(key)}
                    data-testid="alloc-expand"><span aria-hidden="true">{shown ? '▾' : '▸'}</span></button
                  >
                  <span class="mono"><EntityLink cluster={clusterId} kind="index" name={r.index} /></span>
                </th>
                <td class="num" data-label="Shard">{r.shard}</td>
                <td class="keep" data-label="Copy">{r.primary ? TEXT.primary : TEXT.replica}</td>
                {@render summaryCells(r)}
              </tr>
              {#if shown}
                <tr class="more" data-testid="alloc-more">
                  <td colspan="9"><AllocationDetail row={r} {clusterId} /></td>
                </tr>
              {/if}
            {/each}
          </tbody>
        </table>
      </div>
      <div class="pager">
        <button type="button" onclick={() => (view.offset = pager.prev ?? 0)} disabled={pager.prev === null || loading}>{TEXT.prev}</button>
        <span data-testid="alloc-range">{rangeText(data.offset, rows.length, data.matched)}</span>
        <button type="button" onclick={() => (view.offset = pager.next ?? view.offset)} disabled={pager.next === null || loading}>{TEXT.next}</button>
        {#if data.explain.cached > 0}<span class="muted">{TEXT.noteCached.replace('{n}', String(data.explain.cached)).replace('{m}', String(data.explain.explained + data.explain.failed))}</span>{/if}
      </div>
      <p class="muted after">{TEXT.sortNote} {PAGE_SIZE} shards per page.</p>
    {/if}
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    padding-bottom: 16px;
  }
  .toolbar,
  .pick {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .pick {
    padding-top: 0;
  }
  .search {
    flex: 1 1 220px;
    max-width: 320px;
  }
  .search input {
    min-width: 0;
    width: 100%;
  }
  td.keep {
    white-space: nowrap;
  }
  .pick input[type='text'] {
    min-width: 0;
    width: min(260px, 100%);
  }
  .shardno {
    width: 80px;
  }
  .when {
    margin-left: auto;
    color: var(--text-muted);
    font-size: 13px;
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
  .note {
    margin: 0 16px 8px;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-left: 6px solid var(--text-muted);
    border-radius: 6px;
    background: var(--surface);
    overflow-wrap: anywhere;
  }
  .note.warning {
    border-left-color: var(--warn);
  }
  .line {
    display: block;
    color: var(--text-muted);
    font-size: 13px;
  }
  .picked {
    margin: 0 16px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .picked h3 {
    margin: 0;
    padding: 8px 12px 0;
    font-size: 14px;
    overflow-wrap: anywhere;
  }
  .summary {
    margin: 0 16px 6px;
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .list {
    padding: 0 16px;
  }
  table {
    border-collapse: collapse;
    width: 100%;
  }
  table :global(th),
  td {
    text-align: left;
    vertical-align: top;
    padding: 6px 10px 6px 0;
    border-bottom: 1px solid var(--border);
    overflow-wrap: anywhere;
  }
  table :global(thead th) {
    overflow-wrap: normal;
    font-size: 12px;
    color: var(--text-muted);
    font-weight: 600;
  }
  td.num {
    text-align: right;
    padding-right: 16px;
  }
  .name {
    font-weight: 400;
  }
  .mono {
    font-family: var(--mono, monospace);
  }
  .name .mono {
    font-weight: 600;
  }
  .expander {
    all: unset;
    cursor: pointer;
    width: 20px;
    text-align: center;
    color: var(--accent);
  }
  .expander:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .reason {
    min-width: 12em;
  }
  tr.more td {
    padding: 0 0 8px;
  }
  .pager {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 16px 0;
    flex-wrap: wrap;
  }
  .after {
    padding: 0 16px;
    margin: 6px 0 0;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  @media (max-width: 800px) {
    .toolbar,
    .pick,
    .list,
    .pager,
    .after {
      padding-left: 8px;
      padding-right: 8px;
    }
    .note,
    .summary,
    .picked {
      margin-left: 8px;
      margin-right: 8px;
    }
    .when {
      margin-left: 0;
      flex-basis: 100%;
    }
    /* One card per shard: the rows stack, each cell with its column name in front. */
    thead {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
    table,
    tbody,
    tr,
    table :global(th),
    td {
      display: block;
    }
    tr.shard {
      padding: 8px 0 0;
      border-bottom: 1px solid var(--border);
    }
    table :global(th),
    td {
      border-bottom: none;
      padding: 2px 0;
    }
    td.num {
      text-align: left;
    }
    td[data-label]::before {
      content: attr(data-label) ': ';
      color: var(--text-muted);
      font-size: 12px;
    }
    tr.more {
      border-bottom: 1px solid var(--border);
    }
  }
</style>
