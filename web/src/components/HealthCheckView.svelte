<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import type { HealthCheckResponse } from '../api-types/HealthCheckResponse';
  import { api } from '../lib/api';
  import { WorkLoad } from '../lib/workprogress.svelte';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatDateTime } from '../lib/format';
  import { cellSortValue, columnKind } from '../lib/sorting';
  import { TableSort } from '../lib/tablesort.svelte';
  import {
    countStatuses,
    disabledText,
    FILTERS,
    filterChecks,
    filterCount,
    filterLabel,
    hiddenCount,
    hiddenLine,
    hideToggleLabel,
    hintLines,
    HINT_INTRO,
    linkHref,
    linkLabel,
    loadHidden,
    needsLines,
    MIN_REFRESH_MS,
    NOT_RUN_HINT,
    overallStatus,
    refreshIntervalMs,
    saveHidden,
    sortChecks,
    statusLabel,
    summaryText,
    toggleHidden,
    visibleChecks,
    whyText,
    type StatusFilter,
  } from '../lib/healthcheck';
  import { DATED_CHECK_ID } from '../lib/datedstreams';
  import DatedStreamsPanel from './DatedStreamsPanel.svelte';
  import ErrorView from './ErrorView.svelte';
  import LoadProgress from './LoadProgress.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  // One order per check for its table of offenders (the server lists the worst first; the columns re-sort that list).
  const sorts = new Map<string, TableSort>();
  function sortFor(id: string): TableSort {
    let ts = sorts.get(id);
    if (!ts) {
      ts = new TableSort({ sort: '', dir: 'asc' });
      sorts.set(id, ts);
    }
    return ts;
  }

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Running the checks…',
    summary: 'Result of the health check',
    filters: 'Filter by status',
    list: 'Checks',
    empty: 'No check has this status.',
    why: 'Why it matters',
    offenders: 'Worst offenders',
    more: 'Showing the worst {shown} of {total}.',
    hint: HINT_INTRO,
    aboutChecks: 'What every check looks at',
    show: 'show',
    hintLabel: 'About the health check',
    notRun: NOT_RUN_HINT,
    checkedAt: 'Checked',
    expand: 'Show details of',
    noDetail: 'Nothing more to show.',
  };

  let { ctx }: { ctx: ClusterContext; arg?: string; sub?: string } = $props();
  const apiBase = untrack(() => ctx.apiBase);

  let data = $state.raw<HealthCheckResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let filter = $state<StatusFilter>('all');
  let open = $state<Record<string, boolean>>({});
  // Checks this browser hides (kept in localStorage; a blocked storage only loses the choice on reload).
  let hidden = $state<string[]>(loadHidden());
  let first = true;
  let controller: AbortController | null = null;
  const work = new WorkLoad();
  onDestroy(() => work.stop());

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await work.run<HealthCheckResponse>(`${apiBase}/healthcheck`, undefined, mine.signal);
      if (controller !== mine) return;
      data = r;
      error = null;
      if (first) {
        first = false;
        // Open what needs attention on the first load; later runs keep the choices of the user.
        open = Object.fromEntries(r.checks.filter((c) => c.status === 'critical').map((c) => [c.id, true]));
      }
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) loading = false;
    }
  }

  const shown = $derived(data ? visibleChecks(data.checks, hidden) : []);
  const counts = $derived(countStatuses(shown));
  const nHidden = $derived(data ? hiddenCount(data.checks, hidden) : 0);
  const rows = $derived(filterChecks(sortChecks(shown), filter));
  const disabled = $derived(disabledText(data?.disabled ?? []));

  $effect(() => {
    untrack(() => void load());
    return () => controller?.abort();
  });
  // Every refresh interval, but not more often than every 30 s (the server caches a run for 15 s).
  $effect(() => followRefresh(refreshIntervalMs(ctx.refreshMs), (h) => ctx.onInvalidate(h), () => void load(), MIN_REFRESH_MS));

  function toggle(id: string): void {
    open = { ...open, [id]: !open[id] };
  }

  function hideCheck(id: string): void {
    hidden = toggleHidden(hidden, id);
    saveHidden(hidden);
  }

  function showAll(): void {
    hidden = [];
    saveHidden(hidden);
  }
</script>

<div class="view health" data-testid="health-view">
  <div class="toolbar">
    <button type="button" onclick={() => void load()} disabled={loading} data-testid="health-refresh">{TEXT.refresh}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data}<span class="when">{TEXT.checkedAt} {formatDateTime(data.taken_at)}</span>{/if}
  </div>

  <details class="about" data-testid="health-about">
    <summary>{TEXT.aboutChecks}</summary>
    <dl>
      {#each hintLines() as l (l.id)}
        <dt>{l.title}</dt>
        <dd>{l.why}</dd>
      {/each}
    </dl>
  </details>

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <LoadProgress load={work} label="Progress of the health check" fallback={TEXT.loading} />
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}

    <section class="bar {overallStatus(counts)}" aria-label={TEXT.summary} data-testid="health-summary">
      <strong>{summaryText(counts)}</strong>
    </section>

    {#if disabled}
      <p class="disabled" data-testid="health-disabled">{disabled}</p>
    {/if}
    {#if nHidden > 0}
      <p class="hiddenline" data-testid="health-hidden-line">
        {hiddenLine(nHidden)}
        <button type="button" class="link" onclick={showAll} data-testid="health-show-hidden">{TEXT.show}</button>
      </p>
    {/if}

    <div class="filters" role="group" aria-label={TEXT.filters}>
      {#each FILTERS as f (f)}
        <button type="button" class="chip {f}" aria-pressed={filter === f} onclick={() => (filter = f)} data-testid="health-filter-{f}">
          {filterLabel(f)} <span class="n">{filterCount(counts, f)}</span>
        </button>
      {/each}
    </div>

    {#if rows.length === 0}
      <p class="state" data-testid="health-empty">{TEXT.empty}</p>
    {:else}
      <ul class="checks" aria-label={TEXT.list}>
        {#each rows as c (c.id)}
          {@const expanded = !!open[c.id]}
          <li class="check {c.status}" data-testid="health-check-{c.id}">
            <div class="row">
              <button type="button" class="head" aria-expanded={expanded} aria-controls="hc-{c.id}" onclick={() => toggle(c.id)}>
                <span class="badge {c.status}">{statusLabel(c.status)}</span>
                <span class="title">{c.title}</span>
                <span class="sum">{c.summary}</span>
                <span class="chev" aria-hidden="true">{expanded ? '▾' : '▸'}</span>
                <span class="sr">{TEXT.expand} {c.title}</span>
              </button>
              <button
                type="button"
                class="hide"
                aria-pressed={hidden.includes(c.id)}
                title={hideToggleLabel(hidden.includes(c.id))}
                onclick={() => hideCheck(c.id)}
                data-testid="health-hide-{c.id}">{hideToggleLabel(hidden.includes(c.id))}</button
              >
            </div>
            {#if expanded}
              <div class="body" id="hc-{c.id}">
                {#if whyText(c.id)}<p class="why"><strong>{TEXT.why}:</strong> {whyText(c.id)}</p>{/if}
                {#if c.status === 'not_checked'}<p class="note">{TEXT.notRun}</p>{/if}
                {#if c.needs && c.needs.length > 0}
                  <p class="note needs" data-testid="health-needs-{c.id}">
                    {#each needsLines(c.needs) as line (line)}<span class="line">{line}</span>{/each}
                  </p>
                {:else if c.note}<p class="note">{c.note}</p>{/if}
                {#if c.detail && c.id === DATED_CHECK_ID}
                  <DatedStreamsPanel {ctx} />
                {:else if c.detail}
                  <div class="scroll">
                    <table data-resize-exempt="at most four columns" aria-label="{TEXT.offenders}: {c.title}">
                      <thead>
                        <tr>{#each c.detail.columns as col, j (col)}<SortTh label={col} {...sortFor(c.id).col(String(j), columnKind(c.detail.rows, j))} />{/each}</tr>
                      </thead>
                      <tbody>
                        {#each sortFor(c.id).apply(c.detail.rows.map((cells, i) => ({ cells, tip: c.detail?.tips?.[i] })), (r, k) => cellSortValue(r.cells[Number(k)])) as r, i (i)}
                          <tr title={r.tip || undefined}>{#each r.cells as cell, j (j)}<td>{cell}</td>{/each}</tr>
                        {/each}
                      </tbody>
                    </table>
                  </div>
                  {#if c.detail.total > c.detail.rows.length}
                    <p class="note">{TEXT.more.replace('{shown}', String(c.detail.rows.length)).replace('{total}', String(c.detail.total))}</p>
                  {/if}
                {:else if !c.note && !c.needs && c.status !== 'not_checked' && !whyText(c.id)}
                  <p class="note">{TEXT.noDetail}</p>
                {/if}
                {#if c.link}<p class="go"><a href={linkHref(ctx.id, c.link)}>{linkLabel(c.link)}</a></p>{/if}
              </div>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
</div>

<style>
  .view {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    flex-direction: column;
    padding-bottom: 16px;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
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
  .bar {
    margin: 0 16px 8px;
    padding: 10px 14px;
    border: 1px solid var(--border);
    border-left: 6px solid var(--text-muted);
    border-radius: 6px;
    background: var(--surface);
    overflow-wrap: anywhere;
  }
  .bar.critical {
    border-left-color: var(--error);
  }
  .bar.warning {
    border-left-color: var(--warn);
  }
  .bar.ok {
    border-left-color: var(--ok);
  }
  .filters {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding: 0 16px 8px;
  }
  .chip {
    display: inline-flex;
    gap: 6px;
    align-items: center;
  }
  .chip[aria-pressed='true'] {
    font-weight: 600;
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .n {
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .checks {
    list-style: none;
    margin: 0;
    padding: 0 16px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .check {
    border: 1px solid var(--border);
    border-left: 6px solid var(--text-muted);
    border-radius: 6px;
    background: var(--surface);
  }
  .check.critical {
    border-left-color: var(--error);
  }
  .check.warning {
    border-left-color: var(--warn);
  }
  .check.ok {
    border-left-color: var(--ok);
  }
  .row {
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  .row .head {
    flex: 1;
    min-width: 0;
  }
  .hide {
    margin: 8px 8px 0 0;
    padding: 1px 8px;
    font-size: 12px;
    white-space: nowrap;
    color: var(--text-muted);
  }
  .hide[aria-pressed='true'] {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .about {
    margin: 0 16px 8px;
    font-size: 13px;
  }
  .about summary {
    cursor: pointer;
    color: var(--text-muted);
  }
  .about dl {
    margin: 6px 0 0;
  }
  .about dt {
    font-weight: 600;
    margin-top: 6px;
  }
  .about dd {
    margin: 0;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .disabled,
  .hiddenline {
    margin: 0 16px 8px;
    color: var(--text-muted);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .disabled {
    opacity: 0.75;
    font-style: italic;
  }
  .link {
    all: unset;
    color: var(--accent);
    text-decoration: underline;
    cursor: pointer;
  }
  .link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .head {
    all: unset;
    box-sizing: border-box;
    width: 100%;
    display: grid;
    grid-template-columns: auto 1fr auto;
    grid-template-areas: 'badge title chev' 'sum sum sum';
    gap: 2px 10px;
    align-items: center;
    padding: 8px 12px;
    cursor: pointer;
  }
  .head:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .badge {
    grid-area: badge;
    font-size: 12px;
    font-weight: 600;
    padding: 1px 10px;
    border-radius: 10px;
    border: 1px solid transparent;
    letter-spacing: normal;
    line-height: 18px;
    white-space: nowrap;
    color: var(--st-text);
    background: var(--st-neutral-bg);
  }
  .badge.critical {
    background: var(--st-critical-bg);
  }
  .badge.warning {
    background: var(--st-warning-bg);
  }
  .badge.ok {
    background: var(--st-ok-bg);
  }
  .badge.not_checked,
  .badge.not_used {
    background: var(--st-neutral-bg);
  }
  .title {
    grid-area: title;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .sum {
    grid-area: sum;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .chev {
    grid-area: chev;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .body {
    padding: 4px 12px 12px;
    border-top: 1px solid var(--border);
  }
  .why,
  .needs .line {
    display: block;
  }
  .note,
  .go {
    margin: 6px 0;
    overflow-wrap: anywhere;
  }
  .note {
    color: var(--text-muted);
    font-size: 13px;
  }
  .scroll {
    overflow-x: auto;
  }
  table {
    border-collapse: collapse;
    min-width: 100%;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 4px 10px 4px 0;
    border-bottom: 1px solid var(--border);
    vertical-align: top;
    overflow-wrap: anywhere;
  }
  table :global(th) {
    font-size: 12px;
    color: var(--text-muted);
    font-weight: 600;
  }
  @media (max-width: 700px) {
    .toolbar,
    .filters,
    .about,
    .disabled,
    .hiddenline,
    .checks {
      padding-left: 8px;
      padding-right: 8px;
    }
    .bar {
      margin-left: 8px;
      margin-right: 8px;
    }
    .when {
      margin-left: 0;
      flex-basis: 100%;
    }
  }
</style>
