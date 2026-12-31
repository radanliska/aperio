<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import { onDestroy, untrack } from 'svelte';
  import type { ForceMergeResponse } from '../api-types/ForceMergeResponse';
  import type { ForceMergeRow } from '../api-types/ForceMergeRow';
  import { access } from '../lib/access.svelte';
  import { checkableNames, firstWhenAllDenied, opActionId } from '../lib/accessSelection';
  import { api } from '../lib/api';
  import { WorkLoad } from '../lib/workprogress.svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatBytes, formatDateTime, formatInt } from '../lib/format';
  import {
    FILTERS,
    HEURISTICS_HINT,
    PAGE_SIZE,
    RUN_HINT,
    buildQuery,
    daysText,
    deletedText,
    filterLabel,
    isSelectable,
    noteText,
    pageOffsets,
    rangeText,
    reasonTexts,
    reclaimText,
    recommendedNames,
    segmentsText,
    thresholdLines,
    transientText,
    verdictLabel,
    verdictSymbol,
    type VerdictFilter,
  } from '../lib/forcemerge';
  import { checkIndicesSoon } from '../lib/indexCheck';
  import { SelectionStore } from '../lib/selection.svelte';
  import { TableSort } from '../lib/tablesort.svelte';
  import AccessReason from './AccessReason.svelte';
  import ErrorView from './ErrorView.svelte';
  import LoadProgress from './LoadProgress.svelte';
  import Hint from './Hint.svelte';
  import ForceMergeRunning from './ForceMergeRunning.svelte';
  import OpFlow from './OpFlow.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    refresh: 'Refresh',
    loading: 'Looking at the indices…',
    filterName: 'Filter indices by name',
    verdicts: 'Filter by verdict',
    list: 'Indices and the advice for each',
    empty: 'No index matches.',
    hint: HEURISTICS_HINT,
    hintLabel: 'About the force merge advice',
    thresholds: 'Thresholds in effect',
    thresholdsNote: 'Set in the [force_merge] section of the configuration file.',
    select: 'Select',
    selectRecommended: 'Select the recommended ones on this page',
    clear: 'Clear selection',
    selected: '{n} selected',
    run: 'Force merge selected',
    runHint: RUN_HINT,
    selectFirst: 'Select indices first',
    prev: 'Previous',
    next: 'Next',
    analyzed: '{a} of {c} candidates analyzed on this page',
    counts: '{t} indices, {c} candidates for a merge',
    checkedAt: 'Checked',
    notSelectable: 'A merge is not advised for this index',
    afterRun: 'The advice is cached for 10 seconds; refresh to see the segments after the merge.',
  };

  let { ctx, apiBase }: { ctx: ClusterContext; apiBase: string } = $props();

  const sel = new SelectionStore();
  let flow = $state<OpFlow>();
  let phase = $state<'idle' | 'confirm' | 'running' | 'done' | 'error'>('idle');
  let ran = $state(false);

  let data = $state.raw<ForceMergeResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let verdict = $state<VerdictFilter>('all');
  let q = $state('');
  let offset = $state(0);
  let controller: AbortController | null = null;
  const work = new WorkLoad();
  onDestroy(() => work.stop());
  let reloadTick = $state(0);

  async function load(v: { verdict: VerdictFilter; q: string; offset: number }): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    loading = true;
    try {
      const r = await work.run<ForceMergeResponse>(`${apiBase}/forcemerge/advice`, buildQuery(v), mine.signal);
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

  // A typed name waits a moment; a click on a filter or a page loads at once.
  $effect(() => {
    const v = { verdict, q, offset };
    void reloadTick;
    const t = setTimeout(() => untrack(() => void load(v)), q === '' ? 0 : 300);
    return () => clearTimeout(t);
  });
  $effect(() => () => controller?.abort());

  // After a merge ran, load the page again (the server may answer from its 10 second cache).
  $effect(() => {
    if (phase !== 'idle') ran = true;
    else if (ran) {
      ran = false;
      untrack(() => (reloadTick += 1));
    }
  });

  function setVerdict(v: VerdictFilter): void {
    verdict = v;
    offset = 0;
  }
  function setQuery(e: Event): void {
    q = (e.currentTarget as HTMLInputElement).value;
    offset = 0;
  }

  // ---- selection and the run ----
  $effect(() => checkIndicesSoon(checkableNames(sel.value)));
  const count = $derived(sel.size);
  const rows = $derived(data?.rows ?? []);
  // The advisor reads segments page by page, so its columns sort the rows of the page that is shown. With no
  // column chosen the order is the advisor's own: the largest candidates first, then write indices, then the skipped.
  const ts = new TableSort({ sort: '', dir: 'asc' });
  const VERDICT_RANK: Record<string, number> = { recommended: 0, optional: 1, not_useful: 2, do_not_write_index: 3, skipped: 4 };
  const rowValue = (r: ForceMergeRow, k: string): string | number | null =>
    k === 'index' ? r.index : k === 'verdict' ? (VERDICT_RANK[r.verdict] ?? 9) : k === 'segments' ? r.segments_avg : k === 'deleted' ? r.deleted_percent : k === 'reclaim' ? r.reclaim_bytes : k === 'transient' ? r.transient_bytes : reasonTexts(r, data!.thresholds).join(' ');
  const sortedRows = $derived(ts.apply(rows, rowValue, (r) => r.index));
  const pager = $derived(data ? pageOffsets(data.offset, rows.length, data.matched, PAGE_SIZE) : { prev: null, next: null });
  const recommended = $derived(recommendedNames(rows));

  const gate = $derived.by(() => {
    const id = opActionId('forcemerge');
    const first = firstWhenAllDenied(checkableNames(sel.value), (n) => access.can(id, n).allowed === false);
    if (first === undefined) return { disabled: false, reason: undefined, describedby: undefined, scope: undefined, show: false };
    return { ...access.gate(id, first, 'forcemerge'), scope: first, show: true };
  });

  function toggle(name: string): void {
    sel.toggle(name);
  }
  function run(): void {
    if (sel.size === 0) return;
    flow?.start('forcemerge', sel.value, { maxSegments: '1' });
  }
  const tooltip = (n: number) => (n === 0 ? TEXT.selectFirst : TEXT.runHint);
</script>

<div class="panel" data-testid="fm-indices">
  <ForceMergeRunning {ctx} {apiBase} />
  <div class="toolbar">
    <label class="search">
      <span class="sr">{TEXT.filterName}</span>
      <input type="search" placeholder={filterPlaceholder('forceMerge')} value={q} oninput={setQuery} autocomplete="off" data-testid="fm-q" />
    </label>
    <Hint text={filterHint('forceMerge')} label={FILTER_HINT_LABEL} />
    <button type="button" onclick={() => (reloadTick += 1)} disabled={loading} data-testid="fm-refresh">{TEXT.refresh}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if data}<span class="when">{TEXT.checkedAt} {formatDateTime(data.taken_at)}</span>{/if}
  </div>

  <div class="filters" role="group" aria-label={TEXT.verdicts}>
    {#each FILTERS as f (f)}
      <button type="button" class="chip" aria-pressed={verdict === f} onclick={() => setVerdict(f)} data-testid="fm-filter-{f}">{filterLabel(f)}</button>
    {/each}
  </div>

  {#if error && !data}
    <ErrorView {error} onretry={() => (reloadTick += 1)} />
  {:else if !data}
    <LoadProgress load={work} label="Progress of the force merge advice" fallback={TEXT.loading} />
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => (reloadTick += 1)} />{/if}

    {#each data.notes as n (n.code)}
      <p class="note {n.level}" role={n.level === 'warning' ? 'alert' : 'status'} data-testid="fm-note-{n.code}">
        <strong>{n.level === 'warning' ? 'Warning' : 'Note'}:</strong>
        {noteText(n)}
      </p>
    {/each}

    <p class="summary" data-testid="fm-summary">
      {TEXT.counts.replace('{t}', formatInt(data.total)).replace('{c}', formatInt(data.candidates))}.
      {TEXT.analyzed.replace('{a}', formatInt(data.analyzed)).replace('{c}', formatInt(data.candidates))}.
    </p>

    <details class="thresholds">
      <summary>{TEXT.thresholds}</summary>
      <ul>
        {#each thresholdLines(data.thresholds) as line (line)}<li>{line}</li>{/each}
      </ul>
      <p class="muted">{TEXT.thresholdsNote}</p>
    </details>

    <div class="selbar" aria-live="polite" data-testid="fm-selbar">
      <span>{TEXT.selected.replace('{n}', formatInt(count))}</span>
      {#if recommended.length > 0}
        <button type="button" class="link" onclick={() => sel.setMany(recommended, true)} data-testid="fm-select-recommended">{TEXT.selectRecommended}</button>
      {/if}
      {#if count > 0}<button type="button" class="link" onclick={() => sel.clear()}>{TEXT.clear}</button>{/if}
      <span class="opgroup">
        <button
          type="button"
          class="op"
          disabled={count === 0 || phase !== 'idle' || gate.disabled}
          aria-describedby={gate.describedby}
          title={gate.reason ?? tooltip(count)}
          onclick={run}
          data-testid="fm-run">{TEXT.run}</button
        >
        {#if gate.show}<AccessReason action={opActionId('forcemerge')} scope={gate.scope} suffix="forcemerge" />{/if}
      </span>
      <span class="muted run-hint">{TEXT.runHint}</span>
    </div>

    {#if rows.length === 0}
      <p class="state" data-testid="fm-empty">{TEXT.empty}</p>
    {:else}
      <div class="list" role="region" aria-label={TEXT.list} tabindex="-1">
        <table data-resize-exempt="scrolls inside a fixed layout, not resizable yet" data-testid="fm-table">
          <thead>
            <tr>
              <SortTh label={TEXT.select} exempt="The selection checkboxes, not data" />
              <SortTh label="Index" {...ts.col('index')} />
              <SortTh label="Verdict" {...ts.col('verdict')} />
              <SortTh label="Segments per shard" {...ts.col('segments', 'number')} />
              <SortTh label="Deleted documents" {...ts.col('deleted', 'number')} />
              <SortTh label="Est. reclaim" {...ts.col('reclaim', 'number')} />
              <SortTh label="Transient disk" {...ts.col('transient', 'number')} />
              <SortTh label="Why" {...ts.col('why')} />
            </tr>
          </thead>
          <tbody>
            {#each sortedRows as r (r.index)}
              <tr data-testid="fm-row" data-verdict={r.verdict}>
                <td class="pick" data-label={TEXT.select}>
                  <input
                    type="checkbox"
                    checked={sel.isSelected(r.index)}
                    disabled={!isSelectable(r) && !sel.isSelected(r.index)}
                    title={isSelectable(r) ? undefined : TEXT.notSelectable}
                    aria-label="{TEXT.select} {r.index}"
                    onchange={() => toggle(r.index)}
                  />
                </td>
                <th scope="row" class="name" data-label="Index">
                  <span class="mono"><EntityLink cluster={ctx.id} kind="index" name={r.index} /></span>
                  <span class="meta">{formatBytes(r.size_bytes)}, {r.primaries}p/{r.replicas}r{#if r.policy}, {r.policy}{/if}{#if r.age_days !== null}, {daysText(r.age_days)} old{/if}</span>
                </th>
                <td data-label="Verdict"><span class="verdict {r.verdict}"><span aria-hidden="true">{verdictSymbol(r.verdict)}</span> {verdictLabel(r.verdict)}</span></td>
                <td data-label="Segments per shard">{segmentsText(r)}</td>
                <td data-label="Deleted documents">{deletedText(r)}</td>
                <td data-label="Est. reclaim">{reclaimText(r.reclaim_bytes)}</td>
                <td data-label="Transient disk">{transientText(r)}</td>
                <td class="why" data-label="Why">
                  <ul>
                    {#each reasonTexts(r, data.thresholds) as t (t)}<li>{t}</li>{/each}
                  </ul>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="pager">
        <button type="button" onclick={() => (offset = pager.prev ?? 0)} disabled={pager.prev === null || loading}>{TEXT.prev}</button>
        <span data-testid="fm-range">{rangeText(data.offset, rows.length, data.matched)}</span>
        <button type="button" onclick={() => (offset = pager.next ?? offset)} disabled={pager.next === null || loading}>{TEXT.next}</button>
      </div>
      <p class="muted after">{TEXT.afterRun}</p>
    {/if}
  {/if}
</div>

<OpFlow bind:this={flow} {ctx} {sel} bind:phase />

<style>
  .panel {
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
  .search input {
    min-width: 0;
    width: min(280px, 100%);
  }
  .when {
    margin-left: auto;
    color: var(--text-muted);
    font-size: 13px;
  }
  .filters {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding: 0 16px 8px;
  }
  .chip[aria-pressed='true'] {
    font-weight: 600;
    outline: 2px solid var(--accent);
    outline-offset: -2px;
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
  .summary {
    margin: 0 16px 6px;
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .thresholds {
    margin: 0 16px 8px;
  }
  .thresholds summary {
    cursor: pointer;
  }
  .thresholds ul {
    margin: 6px 0;
    padding-left: 22px;
  }
  .selbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    padding: 6px 16px;
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .opgroup {
    display: inline-flex;
    align-items: center;
  }
  .op {
    padding: 2px 10px;
  }
  .run-hint {
    flex-basis: 100%;
  }
  .link {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  .link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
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
    overflow-wrap: normal; /* a header word is never broken in the middle */
    font-size: 12px;
    color: var(--text-muted);
    font-weight: 600;
  }
  .name {
    font-weight: 400;
  }
  .mono {
    font-family: var(--mono, monospace);
    font-weight: 600;
  }
  .meta {
    display: block;
    color: var(--text-muted);
    font-size: 12px;
  }
  .why ul {
    margin: 0;
    padding-left: 16px;
    font-size: 13px;
  }
  .verdict {
    display: inline-block;
    padding: 1px 8px;
    border-radius: 10px;
    border: 1px solid var(--border);
    font-size: 12px;
    font-weight: 600;
    white-space: nowrap;
  }
  .verdict.recommended {
    color: var(--ok-text);
    border-color: var(--ok);
  }
  .verdict.optional {
    color: var(--warn-text);
    border-color: var(--warn);
  }
  .verdict.do_not_write_index {
    color: var(--error);
    border-color: var(--error);
  }
  .verdict.not_useful,
  .verdict.skipped {
    color: var(--text-muted);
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
    .filters,
    .selbar,
    .list,
    .pager,
    .after {
      padding-left: 8px;
      padding-right: 8px;
    }
    .note,
    .summary,
    .thresholds {
      margin-left: 8px;
      margin-right: 8px;
    }
    .when {
      margin-left: 0;
      flex-basis: 100%;
    }
    /* One card per index: the table's rows stack, each cell with its column name in front. */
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
    tr {
      padding: 8px 0;
      border-bottom: 1px solid var(--border);
    }
    table :global(th),
    td {
      border-bottom: none;
      padding: 2px 0;
    }
    td[data-label]::before {
      content: attr(data-label) ': ';
      color: var(--text-muted);
      font-size: 12px;
    }
    td.pick::before {
      content: none;
    }
    .why ul {
      display: inline-block;
      vertical-align: top;
    }
  }
</style>
