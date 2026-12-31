<script lang="ts">
  import EntityLink from './EntityLink.svelte';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import { untrack } from 'svelte';
  import type { IlmIndexRow } from '../api-types/IlmIndexRow';
  import type { IlmIndexWindow } from '../api-types/IlmIndexWindow';
  import type { IlmPolicyWindow } from '../api-types/IlmPolicyWindow';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import { INDEX_PHASES, bulkFilter, emptyIndexQuery, hasIndexFilters, indexParams, type IndexListQuery } from '../lib/ilm';
  import { WindowedList } from '../lib/windowed.svelte';
  import ElapsedProgress from './ElapsedProgress.svelte';
  import Hint from './Hint.svelte';
  import IlmBulkDialog from './IlmBulkDialog.svelte';
  import IlmIndexDrawer from './IlmIndexDrawer.svelte';
  import IndexCombobox from './IndexCombobox.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  const TEXT = {
    intro:
      'The lifecycle state of indices: which policy manages each, the phase, action, and step it is on, its age, and whether a step failed. By default only indices that have a policy are listed; the name filter is sent to Elasticsearch, so a huge cluster is never read in full.',
    introLabel: 'About the lifecycle state of indices',
    searchName: 'Filter indices by name',
    policy: 'Policy',
    policyPlaceholder: 'Any policy',
    phase: 'Phase',
    anyPhase: 'Any phase',
    onlyErrors: 'Only errors',
    includeUnmanaged: 'Include unmanaged',
    onlyUnmanaged: 'Only unmanaged',
    includeHint: 'Also list indices that have no policy. On a large cluster this reads every index that matches the name filter: give a name filter first.',
    includeHintLabel: 'About unmanaged indices',
    reset: 'Reset filters',
    bulk: 'Change policy…',
    bulkTitle: 'Assign, change, or remove the policy of every index the filters match, after a preview of the impact',
    refresh: 'Refresh',
    checked: 'Checked',
    count: (matched: number, total: number) =>
      `${formatInt(matched)}${matched !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'index' : 'indices'}`,
    truncated: (n: number) => `Elasticsearch returned more than ${formatInt(n)} indices. Only the first ${formatInt(n)} by name are shown; narrow the name filter.`,
    empty: 'No index has a lifecycle policy.',
    emptyFiltered: 'No index matches the filters.',
    table: 'Lifecycle state of indices',
    columns: { index: 'Index', policy: 'Policy', phase: 'Phase', action: 'Action', step: 'Step', age: 'Age', failed: 'Status', reason: 'Reason', docs: 'Docs', priSize: 'Primary size', size: 'Total size' },
    hints: {
      phase: 'The phase of the policy the index is in: new (not started), hot, warm, cold, frozen, delete, or completed.',
      step: 'The step inside the action. ERROR means the step failed; open the index for the failed step and the reason.',
      age: 'Time since the date lifecycle ages count from (the rollover, or the creation of the index). Sorting by age puts the youngest first.',
      priSize: 'Bytes on disk of the primary shards only (pri.store.size).',
      size: 'Bytes on disk of the primaries and the replicas (store.size).',
      docs: 'Documents in the primary shards (docs.count). Empty for a closed index or when the account may not read _cat/indices.',
      failed: 'failed: the step ended in an error and ILM waits for a fix and a retry.',
    },
    labels: { phase: 'About the phase', step: 'About the step', age: 'About the age', failed: 'About the status', priSize: 'About the primary size', size: 'About the total size', docs: 'About the document count' },
    failed: 'failed',
    ok: 'ok',
    unmanaged: 'no policy',
    details: 'Details',
    detailsTitle: (i: string) => `Show the lifecycle details of ${i}`,
  };

  interface Props {
    ctx: ClusterContext;
    /** An index to open in the drawer (from a link). */
    focus?: string | undefined;
    /** A policy to filter by (from a link); the filter can be cleared as usual. */
    policy?: string | undefined;
    /** Start with only the indices that have no policy (from a link). */
    unmanaged?: boolean;
  }

  let { ctx, focus, policy, unmanaged = false }: Props = $props();

  const apiBase = untrack(() => ctx.apiBase);
  let query = $state<IndexListQuery>({ ...emptyIndexQuery(), q: untrack(() => focus ?? ''), includeUnmanaged: untrack(() => focus !== undefined), policy: untrack(() => policy ?? ''), onlyUnmanaged: untrack(() => unmanaged) });
  let truncated = $state(false);
  let rowsShown = $state(0);
  let takenAt = $state<number | null>(null);
  let policyNames = $state.raw<string[]>([]);
  let selected = $state<string | null>(untrack(() => focus ?? null));
  let bulk = $state(false);

  const list = new WindowedList<IlmIndexRow, IndexListQuery>({
    query: untrack(() => ({ ...query })),
    fetchPage: async (q, offset, limit, signal) => {
      const w = await api.get<IlmIndexWindow>(`${apiBase}/ilm/indices`, indexParams(q, offset, limit), signal);
      if (!signal.aborted) {
        truncated = w.truncated;
        rowsShown = w.total;
        takenAt = w.taken_at;
      }
      return w;
    },
  });

  let unregister: (() => void) | undefined;

  $effect(() => {
    untrack(() => {
      unregister = ctx.register(list, []);
      list.ensureRange(0, 0);
      void api
        .get<IlmPolicyWindow>(`${apiBase}/ilm/policies`, { limit: 500, sort: 'name' })
        .then((w) => (policyNames = w.rows.map((r) => r.name)))
        .catch(() => (policyNames = []));
    });
    return () => {
      unregister?.();
      list.destroy();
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
    const q = { ...query };
    untrack(() => {
      const textChanged = q.q !== list.query.q || q.policy !== list.query.policy;
      list.setQuery(q, textChanged ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  const tableColumns: Column[] = [
    { key: 'index', label: TEXT.columns.index, sort: 'index', width: 'minmax(220px, 2fr)' },
    { key: 'policy', label: TEXT.columns.policy, sort: 'policy', width: 'minmax(140px, 1.2fr)' },
    { key: 'phase', label: TEXT.columns.phase, sort: 'phase', width: '84px' },
    { key: 'action', label: TEXT.columns.action, sort: 'action', width: '110px' },
    { key: 'step', label: TEXT.columns.step, sort: 'step', width: 'minmax(150px, 1.2fr)' },
    { key: 'age', label: TEXT.columns.age, sort: 'age', kind: 'number', width: '80px' },
    { key: 'docs', label: TEXT.columns.docs, sort: 'docs', width: '96px', align: 'right' },
    { key: 'pri_size', label: TEXT.columns.priSize, sort: 'pri_size', width: '110px', align: 'right' },
    { key: 'size', label: TEXT.columns.size, sort: 'size', width: '100px', align: 'right' },
    { key: 'failed', label: TEXT.columns.failed, sort: 'failed', width: '92px' },
    { key: 'reason', label: TEXT.columns.reason, sort: 'reason', width: 'minmax(200px, 2fr)' },
  ];

  const onsort = (next: SortState) => Object.assign(query, next);

  function reset() {
    Object.assign(query, emptyIndexQuery());
  }

  const matched = $derived(list.matched);
  const countText = $derived(matched === null ? ' ' : TEXT.count(matched, list.total));
  const filtered = $derived(hasIndexFilters(query));
  const emptyText = $derived(filtered ? TEXT.emptyFiltered : TEXT.empty);
</script>

<div class="view" data-testid="ilm-indices">
  <div class="toolbar" data-testid="ilm-indices-toolbar" role="search">
    <label class="search">
      <span class="sr">{TEXT.searchName}</span>
      <input
        type="search"
        placeholder={filterPlaceholder('ilmIndices')}
        bind:value={query.q}
        autocomplete="off"
        spellcheck="false"
        data-testid="ilm-index-search"
      />
    </label>
    <Hint text={filterHint('ilmIndices')} label={FILTER_HINT_LABEL} />
    <div class="pol">
      <IndexCombobox bind:value={query.policy} {apiBase} fixed={policyNames} label={TEXT.policy} placeholder={TEXT.policyPlaceholder} testid="ilm-index-policy" />
    </div>
    <label class="sel">
      <span class="sr">{TEXT.phase}</span>
      <select bind:value={query.phase} aria-label={TEXT.phase} data-testid="ilm-index-phase">
        <option value="">{TEXT.anyPhase}</option>
        {#each INDEX_PHASES as p (p)}<option value={p}>{p}</option>{/each}
      </select>
    </label>
    <label class="chk"><input type="checkbox" bind:checked={query.onlyErrors} disabled={query.onlyUnmanaged} data-testid="ilm-index-errors" />{TEXT.onlyErrors}</label>
    <label class="chk"><input type="checkbox" bind:checked={query.includeUnmanaged} disabled={query.onlyUnmanaged} data-testid="ilm-index-unmanaged" />{TEXT.includeUnmanaged}</label>
    <label class="chk"><input type="checkbox" bind:checked={query.onlyUnmanaged} onchange={() => { if (query.onlyUnmanaged) query.onlyErrors = false; }} data-testid="ilm-index-only-unmanaged" />{TEXT.onlyUnmanaged}</label>
    <Hint text={TEXT.includeHint} label={TEXT.includeHintLabel} />
    {#if filtered}<button type="button" onclick={reset} data-testid="ilm-index-reset">{TEXT.reset}</button>{/if}
    <button type="button" disabled={!matched} title={TEXT.bulkTitle} onclick={() => (bulk = true)} data-testid="ilm-bulk-open">{TEXT.bulk}</button>
    <button type="button" onclick={() => void ctx.refreshNow()}>{TEXT.refresh}</button>
    <Hint text={TEXT.intro} label={TEXT.introLabel} />
    {#if matched === null}
      <ElapsedProgress text="Reading the ILM state of the indices…" label="Progress of the ILM index list" />
    {/if}
    <span class="count" role="status" aria-live="polite" data-testid="ilm-index-count">{countText}</span>
    {#if takenAt !== null}<span class="asof" data-testid="ilm-index-checked">{TEXT.checked} {formatDateTime(takenAt)}</span>{/if}
  </div>

  {#if truncated}
    <div class="trunc" role="status" data-testid="ilm-index-truncated">{TEXT.truncated(rowsShown)}</div>
  {/if}

  <div class="tablewrap">
    <VirtualTable tableId="ilm.indices" {list} columns={tableColumns} sort={query.sort} dir={query.dir} {onsort} label={TEXT.table} minWidth={1400} {emptyText}>
      {#snippet cell(row: IlmIndexRow, col: Column)}
        {#if col.key === 'index'}
          <button
            type="button"
            class="name mono"
            class:sel={selected === row.index}
            title={TEXT.detailsTitle(row.index)}
            onclick={() => (selected = row.index)}
            aria-pressed={selected === row.index}
            data-testid="ilm-index-open">{row.index}</button
          >
        {:else if col.key === 'policy'}
          {#if row.policy}
            <span class="mono" class:muted={!row.managed} title={row.policy}><EntityLink cluster={ctx.id} kind="ilm-policy" name={row.policy} testid="ilm-index-policy-link" /></span>
          {:else}
            <span class="mono muted">{EM_DASH}</span>
          {/if}
        {:else if col.key === 'phase'}
          <span class="phase {row.phase ?? ''}" data-testid="ilm-cell-phase">{row.phase ?? EM_DASH}</span>
        {:else if col.key === 'action'}
          <span class="mono">{row.action ?? EM_DASH}</span>
        {:else if col.key === 'step'}
          <span class="mono" class:bad={row.failed} title={row.step ?? ''}>{row.step ?? EM_DASH}</span>
        {:else if col.key === 'age'}
          <span class="num">{row.age ?? EM_DASH}</span>
        {:else if col.key === 'docs'}
          <span class="num" data-testid="ilm-cell-docs">{formatInt(row.docs)}</span>
        {:else if col.key === 'pri_size'}
          <span class="num" title={row.pri_size_bytes === null ? '' : `${formatInt(row.pri_size_bytes)} B`} data-testid="ilm-cell-pri-size">{formatBytes(row.pri_size_bytes)}</span>
        {:else if col.key === 'size'}
          <span class="num" title={row.size_bytes === null ? '' : `${formatInt(row.size_bytes)} B`} data-testid="ilm-cell-size">{formatBytes(row.size_bytes)}</span>
        {:else if col.key === 'failed'}
          {#if !row.managed}
            <span class="muted">{TEXT.unmanaged}</span>
          {:else if row.failed}
            <span class="badge failed" data-testid="ilm-failed"><span aria-hidden="true">✖</span> {TEXT.failed}</span>
          {:else}
            <span class="okay">{TEXT.ok}</span>
          {/if}
        {:else}
          <span class="reason" class:bad={row.failed} title={row.reason ?? ''} data-testid="ilm-cell-reason">{row.reason ?? ''}</span>
        {/if}
      {/snippet}
    </VirtualTable>
    <p class="foot">
      {TEXT.columns.phase}<Hint text={TEXT.hints.phase} label={TEXT.labels.phase} />
      {TEXT.columns.step}<Hint text={TEXT.hints.step} label={TEXT.labels.step} />
      {TEXT.columns.age}<Hint text={TEXT.hints.age} label={TEXT.labels.age} />
      {TEXT.columns.docs}<Hint text={TEXT.hints.docs} label={TEXT.labels.docs} />
      {TEXT.columns.priSize}<Hint text={TEXT.hints.priSize} label={TEXT.labels.priSize} />
      {TEXT.columns.size}<Hint text={TEXT.hints.size} label={TEXT.labels.size} />
      {TEXT.columns.failed}<Hint text={TEXT.hints.failed} label={TEXT.labels.failed} />
    </p>
  </div>

  {#if selected}
    <IlmIndexDrawer {apiBase} clusterId={ctx.id} index={selected} onclose={() => (selected = null)} onchanged={() => list.refresh()} />
  {/if}
</div>

{#if bulk}
  <IlmBulkDialog {ctx} target={{ ilm_filter: bulkFilter(query) }} count={matched ?? undefined} onclose={() => (bulk = false)} ondone={() => list.refresh()} />
{/if}

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    position: relative;
  }
  .tablewrap {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .search input {
    width: 280px;
    max-width: 100%;
  }
  .pol {
    width: 200px;
  }
  .chk {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    white-space: nowrap;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .asof {
    color: var(--text-muted);
    font-size: 13px;
  }
  .trunc {
    padding: 6px 16px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-top: 1px solid var(--warn);
    border-bottom: 1px solid var(--warn);
  }
  .name {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name:hover,
  .name.sel {
    text-decoration: underline;
    font-weight: 600;
  }
  .name:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .num {
    font-variant-numeric: tabular-nums;
  }
  .muted {
    color: var(--text-muted);
  }
  .bad {
    color: var(--error);
    font-weight: 600;
  }
  .reason {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 12.5px;
  }
  .badge.failed {
    padding: 0 8px;
    border: 1px solid var(--error);
    border-radius: 10px;
    color: var(--error);
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
    font-size: 12px;
    font-weight: 700;
  }
  .okay {
    color: var(--ok-text);
  }
  .phase {
    padding: 0 7px;
    border: 1px solid var(--border);
    border-radius: 10px;
    font-size: 12px;
  }
  .phase.hot {
    border-color: var(--g-vermillion, #c8400a);
  }
  .phase.warm {
    border-color: var(--g-amber, #f2b632);
  }
  .phase.cold {
    border-color: var(--g-started, #1f6fb5);
  }
  .phase.frozen {
    border-color: var(--g-initializing, #8e4f9a);
  }
  .phase.delete {
    border-style: dashed;
    border-color: var(--error);
  }
  .foot {
    margin: 0;
    padding: 4px 16px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
