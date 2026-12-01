<script lang="ts">
  // Every group of dated data streams, a window at a time from the server (the check itself lists
  // only the first ten): the groups that still grow first, filters, sorting by every column, a list
  // of names to copy, a link to Data Streams, and a per-browser ignore list.
  import { untrack } from 'svelte';
  import type { DatedStreamsPage } from '../api-types/DatedStreamsPage';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import {
    DATED_PAGE_SIZE,
    DATED_TEXT as TEXT,
    addIgnored,
    countsText,
    datedAriaSort,
    datedParams,
    emptyDatedQuery,
    groupState,
    loadIgnored,
    namesText,
    newCell,
    nextDatedSort,
    openInDataStreamsHref,
    pageBounds,
    prevOffset,
    rangeText,
    removeIgnored,
    saveIgnored,
    type DatedQuery,
  } from '../lib/datedstreams';
  import { formatBytes } from '../lib/format';
  import ErrorView from './ErrorView.svelte';

  const COLUMNS: { key: string; label: string; num?: boolean }[] = [
    { key: 'group', label: 'Group' },
    { key: 'members', label: 'Streams now', num: true },
    { key: 'new', label: 'New in 7 days' },
    { key: 'shards', label: 'Shards now', num: true },
    { key: 'size', label: 'Size now', num: true },
    { key: 'forecast', label: 'Forecast' },
    { key: 'first', label: 'First stream' },
    { key: 'last', label: 'Last stream' },
  ];

  let { ctx }: { ctx: ClusterContext } = $props();
  const apiBase = untrack(() => ctx.apiBase);

  let query = $state<DatedQuery>(emptyDatedQuery());
  let ignored = $state<string[]>(loadIgnored());
  let offset = $state(0);
  let page = $state.raw<DatedStreamsPage | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let copyMessage = $state('');
  let controller: AbortController | null = null;

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await api.get<DatedStreamsPage>(`${apiBase}/healthcheck/dated-streams`, datedParams(query, offset, ignored), mine.signal);
      if (controller !== mine) return;
      // A window past the end (groups were ignored or resolved meanwhile) goes back to the start.
      if (r.groups.length === 0 && r.matched > 0 && offset > 0) {
        offset = 0;
        return;
      }
      page = r;
      error = null;
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) loading = false;
    }
  }

  // Runs again when a filter, the sort, the ignore list, or the window changes.
  $effect(() => {
    void [query.sort, query.dir, query.onlyActive, query.hideResolved, ignored.length, offset];
    untrack(() => void load());
    return () => controller?.abort();
  });

  function changeQuery(change: Partial<DatedQuery>): void {
    Object.assign(query, change);
    offset = 0;
  }

  function sortBy(key: string): void {
    changeQuery(nextDatedSort(query, key));
  }

  function ignore(base: string): void {
    ignored = addIgnored(ignored, base);
    saveIgnored(ignored);
    offset = 0;
  }

  function unignore(base: string): void {
    ignored = removeIgnored(ignored, base);
    saveIgnored(ignored);
    offset = 0;
  }

  async function copyNames(): Promise<void> {
    copyMessage = '';
    try {
      const r = await api.get<DatedStreamsPage>(`${apiBase}/healthcheck/dated-streams`, { ...datedParams(query, 0, ignored, true), limit: 1 });
      await navigator.clipboard.writeText(namesText(r.names ?? []));
      copyMessage = TEXT.copied;
    } catch {
      copyMessage = TEXT.copyFailed;
    }
  }

  const bounds = $derived(page ? pageBounds(page.offset, page.groups.length, page.matched) : { prev: false, next: false });
</script>

<div class="dated" data-testid="dated-panel">
  <h3>{TEXT.title}</h3>
  <div class="bar">
    <label>
      <input type="checkbox" checked={query.onlyActive} onchange={(e) => changeQuery({ onlyActive: e.currentTarget.checked })} data-testid="dated-only-active" />
      <span title={TEXT.onlyActiveTitle}>{TEXT.onlyActive}</span>
    </label>
    <label>
      <input type="checkbox" checked={query.hideResolved} onchange={(e) => changeQuery({ hideResolved: e.currentTarget.checked })} data-testid="dated-hide-resolved" />
      <span title={TEXT.hideResolvedTitle}>{TEXT.hideResolved}</span>
    </label>
    <button type="button" onclick={() => void copyNames()} disabled={!page || page.matched === 0} data-testid="dated-copy">{TEXT.copyNames}</button>
    {#if copyMessage}<span role="status" data-testid="dated-copy-message">{copyMessage}</span>{/if}
    {#if page}<span class="counts" data-testid="dated-counts">{countsText(page.active, page.inactive)}</span>{/if}
  </div>

  {#if ignored.length > 0}
    <p class="note" data-testid="dated-ignored">
      {TEXT.ignoredLine(ignored.length)}
      {#each ignored as p (p)}
        <button type="button" class="chip" title={TEXT.unignore} onclick={() => unignore(p)} data-testid="dated-unignore">{p} ✕</button>
      {/each}
    </p>
  {/if}
  {#if page && page.ignored > ignored.length}
    <p class="note" data-testid="dated-ignored-config">{TEXT.ignoredConfig(page.ignored - ignored.length)}</p>
  {/if}

  {#if error && !page}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !page}
    <p class="note" role="status">{TEXT.loading}</p>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    {#if page.groups.length === 0}
      <p class="note" data-testid="dated-empty">{TEXT.empty}</p>
    {:else}
      <div class="scroll" aria-busy={loading}>
        <table aria-label={TEXT.title} data-testid="dated-table">
          <thead>
            <tr>
              {#each COLUMNS as c (c.key)}
                <th scope="col" class:num={c.num} aria-sort={datedAriaSort(query, c.key)}>
                  <button type="button" class="sortbtn" onclick={() => sortBy(c.key)} data-testid="dated-sort-{c.key}">
                    {c.label}<span class="arrow" aria-hidden="true">{query.sort === c.key ? (query.dir === 'asc' ? ' ▲' : ' ▼') : ''}</span>
                  </button>
                </th>
              {/each}
              <!-- Not sortable: these are the buttons of the row, not data. -->
              <th scope="col"><span class="sr">Actions</span></th>
            </tr>
          </thead>
          <tbody>
            {#each page.groups as g (g.display)}
              {@const state = groupState(g)}
              <tr title={g.tip} class={state} data-testid="dated-row">
                <td>
                  {g.display}
                  {#if state === 'resolved'}<span class="gstate" title={TEXT.resolvedTitle}>{TEXT.resolvedBadge}</span>
                  {:else if state === 'idle'}<span class="gstate" title={TEXT.idleTitle}>{TEXT.idleBadge}</span>{/if}
                </td>
                <td class="num">{g.members}</td>
                <td>{newCell(g)}</td>
                <td class="num">{g.shards} ({g.primary_shards} primary)</td>
                <td class="num">{formatBytes(g.store)} ({formatBytes(g.primary_store)} primary)</td>
                <td>{g.forecast}</td>
                <td>{g.first}</td>
                <td>{g.last}</td>
                <td class="actions">
                  <a href={openInDataStreamsHref(ctx.id, g)} data-testid="dated-open">{TEXT.open}</a>
                  <button type="button" title={TEXT.ignoreTitle} onclick={() => ignore(g.base)} data-testid="dated-ignore">{TEXT.ignore}</button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="pager">
        <button type="button" disabled={!bounds.prev} onclick={() => (offset = prevOffset(offset))} data-testid="dated-prev">{TEXT.prev}</button>
        <span data-testid="dated-range">{rangeText(page.offset, page.groups.length, page.matched)}</span>
        <button type="button" disabled={!bounds.next} onclick={() => (offset = offset + DATED_PAGE_SIZE)} data-testid="dated-next">{TEXT.next}</button>
      </div>
    {/if}
  {/if}
</div>

<style>
  .dated {
    margin-top: 12px;
  }
  h3 {
    margin: 0 0 6px;
    font-size: 14px;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 12px;
    margin-bottom: 6px;
  }
  .counts {
    margin-left: auto;
    color: var(--text-muted);
    font-size: 13px;
  }
  .note {
    margin: 6px 0;
    color: var(--text-muted);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .chip {
    margin: 0 4px 0 0;
    padding: 0 8px;
    font-size: 12px;
  }
  .scroll {
    overflow-x: auto;
  }
  table {
    border-collapse: collapse;
    min-width: 100%;
  }
  th,
  td {
    text-align: left;
    padding: 4px 10px 4px 0;
    border-bottom: 1px solid var(--border);
    vertical-align: top;
    overflow-wrap: anywhere;
  }
  th {
    font-size: 12px;
    color: var(--text-muted);
    font-weight: 600;
  }
  .num {
    font-variant-numeric: tabular-nums;
  }
  tr.resolved,
  tr.idle {
    color: var(--text-muted);
  }
  .gstate {
    display: inline-block;
    margin-left: 6px;
    padding: 0 8px;
    border: 1px solid var(--border);
    border-radius: 10px;
    font-size: 11px;
    white-space: nowrap;
  }
  .actions {
    white-space: nowrap;
  }
  .actions button {
    margin-left: 8px;
    padding: 1px 8px;
    font-size: 12px;
  }
  .sortbtn {
    all: unset;
    cursor: pointer;
    display: inline-flex;
    gap: 4px;
    align-items: center;
    padding: 2px 0;
  }
  .sortbtn:hover {
    color: var(--text);
  }
  .sortbtn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    border-radius: 2px;
  }
  .arrow {
    display: inline-block;
    min-width: 1ch;
    font-size: 9px;
    color: var(--accent);
  }
  .pager {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-top: 8px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
