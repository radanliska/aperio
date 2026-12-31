<script lang="ts">
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { RepositoryRow } from '../api-types/RepositoryRow';
  import type { SnapshotDeleteResult } from '../api-types/SnapshotDeleteResult';
  import type { SnapshotRow } from '../api-types/SnapshotRow';
  import type { SnapshotWindow } from '../api-types/SnapshotWindow';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatDateTime, formatInt } from '../lib/format';
  import { clusterHash } from '../lib/route';
  import {
    MAX_DELETE,
    SNAPSHOT_STATES,
    formatElapsed,
    snapshotParams,
    toggleState,
    type SnapshotListQuery,
  } from '../lib/snapshots';
  import { WindowedList } from '../lib/windowed.svelte';
  import AccessReason from './AccessReason.svelte';
  import Hint from './Hint.svelte';
  import SnapshotCreateDialog from './SnapshotCreateDialog.svelte';
  import SnapshotDeleteDialog from './SnapshotDeleteDialog.svelte';
  import SnapshotDetailPanel from './SnapshotDetailPanel.svelte';
  import SnapshotRestoreDialog from './SnapshotRestoreDialog.svelte';
  import StateBadge from './StateBadge.svelte';
  import VirtualTable, { type Column, type TableSelection } from './VirtualTable.svelte';

  const TEXT = {
    intro:
      'Snapshots are incremental copies of indices (and optionally the cluster state). Restoring one brings its indices back, optionally under new names. Deleting one only frees data that no other snapshot uses.',
    introLabel: 'About snapshots',
    repository: 'Repository',
    search: 'Filter snapshots',
    states: 'State',
    statesLabel: 'Filter by state',
    create: 'Create snapshot',
    restoreOff: 'Restoring is off.',
    deleteSelected: (n: number) => `Delete selected (${formatInt(n)})`,
    refresh: 'Refresh',
    count: (matched: number, total: number) =>
      `${formatInt(matched)}${matched !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'snapshot' : 'snapshots'}`,
    asOf: (time: string) => `as of ${time}`,
    asOfTitle: 'Elasticsearch is asked at most every 5 seconds',
    selected: (n: number) => `${formatInt(n)} selected`,
    clearSelection: 'Clear selection',
    selectLimit: `At most ${MAX_DELETE} snapshots can be selected.`,
    truncated:
      'The repository holds more snapshots than the 20,000 the server keeps. Only the newest listed by Elasticsearch are shown; filtering and sorting apply to these.',
    noRepos: 'No repository is registered in this cluster yet.',
    toRepos: 'Go to Repositories',
    loading: 'Loading the repositories…',
    empty: 'This repository has no snapshots yet.',
    emptySearch: 'No snapshot matches the filter.',
    table: 'Snapshots',
    columns: { name: 'Name', state: 'State', start: 'Started', duration: 'Duration', indices: 'Indices', shards: 'Shards ok / failed', actions: 'Actions' },
    shardsHint: 'Shards saved successfully, and shards that failed. Sorting by this column orders by the number of failures.',
    details: 'Details',
    detailsTitle: (n: string) => `Show the details of ${n}`,
    restore: 'Restore',
    restoreTitle: (n: string) => `Restore ${n}`,
    remove: 'Delete',
    removeTitle: (n: string) => `Delete ${n}`,
    selectRow: (n: string) => `Select ${n}`,
    started: (name: string) => `Snapshot ${name} was started.`,
    restoring: (name: string) => `The restore of ${name} was accepted.`,
    running: 'Follow it on the Running tab',
    deleted: (n: number) => `${formatInt(n)} ${n === 1 ? 'snapshot' : 'snapshots'} deleted.`,
    failedSome: (n: number) => `${formatInt(n)} could not be deleted:`,
    dismiss: 'Dismiss',
  };

  interface Props {
    ctx: ClusterContext;
    apiBase: string;
    repos: RepositoryRow[] | null;
    repo: string;
    onchoose: (name: string) => void;
  }

  let { ctx, apiBase, repos, repo, onchoose }: Props = $props();

  // Create, delete and restore each need one cluster privilege: the sentence sits in the toolbar and every button of that action points at it.
  const createGate = $derived(access.gate('snapshots.create'));
  const deleteGate = $derived(access.gate('snapshots.delete'));
  const restoreGate = $derived(access.gate('snapshots.restore'));

  type ListQuery = SnapshotListQuery & { repo: string };
  let query = $state<ListQuery>({ sort: '', dir: 'desc', q: '', states: [], repo: untrack(() => repo) });
  let takenAt = $state<number | null>(null);
  let truncated = $state(false);
  let notice = $state<{ text: string; running: boolean } | null>(null);
  let failures = $state<{ name: string; reason: string }[]>([]);
  let selected = $state.raw(new Set<string>());
  type Dialog =
    | { kind: 'create' }
    | { kind: 'restore'; name: string }
    | { kind: 'delete'; names: string[] };
  let dialog = $state.raw<Dialog | null>(null);
  let detail = $state<string | null>(null);

  const list = new WindowedList<SnapshotRow, ListQuery>({
    query: untrack(() => ({ ...query, states: [...query.states] })),
    fetchPage: async (q, offset, limit, signal) => {
      const w = await api.get<SnapshotWindow>(
        `${apiBase}/repositories/${encodeURIComponent(q.repo)}/snapshots`,
        snapshotParams(q, offset, limit),
        signal,
      );
      if (!signal.aborted) {
        takenAt = w.taken_at;
        truncated = w.truncated;
      }
      return w;
    },
  });

  $effect(() => {
    const unregister = untrack(() => ctx.register(list, []));
    return () => {
      unregister();
      list.destroy();
    };
  });

  // The repository chosen in the view is the repository of the list.
  $effect(() => {
    const r = repo;
    untrack(() => {
      if (query.repo !== r) {
        query.repo = r;
        selected = new Set();
        detail = null;
      }
    });
  });

  $effect(() => {
    const q = { ...query, states: [...query.states] };
    untrack(() => {
      if (!q.repo) return;
      list.setQuery(q, q.q !== list.query.q ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  // The cluster context only polls as a slow safety net while the event stream is live.
  $effect(() =>
    followRefresh(
      ctx.refreshMs,
      (h) => ctx.onInvalidate(h),
      () => {
        if (!untrack(() => dialog) && query.repo) list.refresh();
      },
      4000,
    ),
  );

  const tableColumns: Column[] = [
    { key: 'name', label: TEXT.columns.name, sort: 'name', width: 'minmax(180px, 2fr)' },
    { key: 'state', label: TEXT.columns.state, sort: 'state', width: '130px' },
    { key: 'start', label: TEXT.columns.start, sort: 'start', kind: 'number', width: '150px' },
    { key: 'duration', label: TEXT.columns.duration, sort: 'duration', width: '110px', align: 'right' },
    { key: 'indices', label: TEXT.columns.indices, sort: 'indices', width: '80px', align: 'right' },
    { key: 'shards', label: TEXT.columns.shards, sort: 'shards', width: '140px', align: 'right' },
    { key: 'actions', label: TEXT.columns.actions, exempt: 'Buttons that act on one row, not data', width: '210px' },
  ];

  const onsort = (next: SortState) => Object.assign(query, next);

  const selection: TableSelection<SnapshotRow> = {
    isSelected: (row) => selected.has(row.name),
    disabled: false,
    get headerState() {
      const visible = visibleRows();
      if (visible.length === 0) return 'none';
      const n = visible.filter((r) => selected.has(r.name)).length;
      return n === 0 ? 'none' : n === visible.length ? 'all' : 'some';
    },
    onToggle: (row) => toggle(row.name),
    onToggleAll: (first, last) => {
      const rows: SnapshotRow[] = [];
      for (let i = first; i <= last; i++) {
        const r = list.getRow(i);
        if (r) rows.push(r);
      }
      const next = new Set(selected);
      if (rows.length > 0 && rows.every((r) => next.has(r.name))) rows.forEach((r) => next.delete(r.name));
      else for (const r of rows) if (next.size < MAX_DELETE) next.add(r.name);
      selected = next;
    },
  };

  function visibleRows(): SnapshotRow[] {
    void list.rev;
    const out: SnapshotRow[] = [];
    const n = Math.min(list.count, 60);
    for (let i = 0; i < n; i++) {
      const r = list.getRow(i);
      if (r) out.push(r);
    }
    return out;
  }

  function toggle(name: string) {
    const next = new Set(selected);
    if (next.has(name)) next.delete(name);
    else if (next.size < MAX_DELETE) next.add(name);
    selected = next;
  }

  const matched = $derived(list.matched);
  const countText = $derived(matched === null ? ' ' : TEXT.count(matched, list.total));
  const asOf = $derived(takenAt === null ? '' : new Date(takenAt).toLocaleTimeString([], { hour12: false }));
  const emptyText = $derived(query.q.trim() === '' && query.states.length === 0 ? TEXT.empty : TEXT.emptySearch);

  function afterDelete(r: SnapshotDeleteResult) {
    dialog = null;
    notice = { text: TEXT.deleted(r.deleted.length), running: false };
    failures = r.failed.map((f) => ({ name: f.name, reason: f.reason }));
    const gone = new Set(r.deleted);
    selected = new Set([...selected].filter((n) => !gone.has(n)));
    if (detail && gone.has(detail)) detail = null;
    list.refresh();
  }

  function clearNotice() {
    notice = null;
    failures = [];
  }

  function numbers(row: SnapshotRow): string {
    if (row.shards_total === null) return EM_DASH;
    return `${formatInt(row.shards_successful ?? 0)} / ${formatInt(row.shards_failed ?? 0)}`;
  }
</script>

<div class="panel" data-testid="snap-panel">
  {#if repos === null}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else if repos.length === 0}
    <p class="state" data-testid="snap-no-repos">
      {TEXT.noRepos} <a href={clusterHash(ctx.id, 'snapshots')}>{TEXT.toRepos}</a>
    </p>
  {:else}
    <div class="toolbar" data-testid="snap-toolbar">
      <label class="repo">
        <span>{TEXT.repository}</span>
        <select value={repo} onchange={(e) => onchoose(e.currentTarget.value)} data-testid="snap-repo">
          {#each repos as r (r.name)}<option value={r.name}>{r.name} ({r.type})</option>{/each}
        </select>
      </label>
      <label class="search">
        <span class="sr">{TEXT.search}</span>
        <input type="search" placeholder={filterPlaceholder('snapshots')} bind:value={query.q} autocomplete="off" spellcheck="false" data-testid="snap-search" />
      </label>
      <Hint text={filterHint('snapshots')} label={FILTER_HINT_LABEL} />
      <div class="states" role="group" aria-label={TEXT.statesLabel}>
        {#each SNAPSHOT_STATES as s (s)}
          <button type="button" class="chip" aria-pressed={query.states.includes(s)} onclick={() => (query.states = toggleState(query.states, s))} data-testid="snap-state-{s}">{s.replace('_', ' ')}</button>
        {/each}
      </div>
      <button
        type="button"
        class="primary"
        disabled={createGate.disabled}
        aria-describedby={createGate.describedby}
        title={createGate.reason}
        onclick={() => (dialog = { kind: 'create' })}
        data-testid="snap-create">{TEXT.create}</button
      >
      <AccessReason action="snapshots.create" />
      <button
        type="button"
        class="danger"
        disabled={deleteGate.disabled || selected.size === 0}
        aria-describedby={deleteGate.describedby}
        title={deleteGate.reason}
        onclick={() => (dialog = { kind: 'delete', names: [...selected] })}
        data-testid="snap-delete-selected">{TEXT.deleteSelected(selected.size)}</button
      >
      <AccessReason action="snapshots.delete" />
      {#if restoreGate.disabled}
        <span class="muted">{TEXT.restoreOff}</span>
        <AccessReason action="snapshots.restore" />
      {/if}
      <button type="button" onclick={() => list.refresh()}>{TEXT.refresh}</button>
      <Hint text={TEXT.intro} label={TEXT.introLabel} />
      <span class="count" role="status" aria-live="polite" data-testid="snap-count">{countText}</span>
      {#if asOf}<span class="asof" title={TEXT.asOfTitle}>{TEXT.asOf(asOf)}</span>{/if}
    </div>

    {#if selected.size > 0}
      <div class="selbar" role="status" data-testid="snap-selection">
        <span>{TEXT.selected(selected.size)}{selected.size >= MAX_DELETE ? ` (${TEXT.selectLimit})` : ''}</span>
        <button type="button" class="link" onclick={() => (selected = new Set())}>{TEXT.clearSelection}</button>
      </div>
    {/if}
    {#if notice}
      <div class="notice" role="status" data-testid="snap-notice">
        <span>{notice.text}</span>
        {#if notice.running}<a href={clusterHash(ctx.id, 'snapshots', 'running')}>{TEXT.running}</a>{/if}
        <button type="button" class="link" onclick={clearNotice}>{TEXT.dismiss}</button>
      </div>
    {/if}
    {#if failures.length > 0}
      <div class="problem" role="alert" data-testid="snap-delete-failures">
        <strong>{TEXT.failedSome(failures.length)}</strong>
        <ul>{#each failures as f (f.name)}<li><span class="mono">{f.name}</span>: {f.reason}</li>{/each}</ul>
      </div>
    {/if}
    {#if truncated}<div class="trunc" role="status" data-testid="snap-truncated">{TEXT.truncated}</div>{/if}

    <div class="main">
      <div class="tablearea">
        <VirtualTable tableId="snapshots" {list} columns={tableColumns} sort={query.sort} dir={query.dir} {onsort} label={TEXT.table} minWidth={980} {emptyText} {selection}>
          {#snippet cell(row: SnapshotRow, col: Column)}
            {#if col.key === 'name'}
              <button type="button" class="namebtn mono" title={TEXT.detailsTitle(row.name)} onclick={() => (detail = row.name)} data-testid="snap-name">{row.name}</button>
            {:else if col.key === 'state'}
              <StateBadge state={row.state} />
            {:else if col.key === 'start'}
              <span title={row.start_time === null ? '' : new Date(row.start_time).toISOString()}>{formatDateTime(row.start_time)}</span>
            {:else if col.key === 'duration'}
              <span>{row.state === 'IN_PROGRESS' ? EM_DASH : formatElapsed(row.duration_ms)}</span>
            {:else if col.key === 'indices'}
              <span>{formatInt(row.indices)}</span>
            {:else if col.key === 'shards'}
              <span class:bad={(row.shards_failed ?? 0) > 0} title={TEXT.shardsHint}>{numbers(row)}</span>
            {:else}
              <span class="acts">
                <button type="button" class="mini" title={TEXT.detailsTitle(row.name)} onclick={() => (detail = row.name)} data-testid="snap-details">{TEXT.details}</button>
                <button type="button" class="mini" disabled={restoreGate.disabled} aria-describedby={restoreGate.describedby} title={restoreGate.reason ?? TEXT.restoreTitle(row.name)} onclick={() => (dialog = { kind: 'restore', name: row.name })} data-testid="snap-restore">{TEXT.restore}</button>
                <button type="button" class="mini danger" disabled={deleteGate.disabled} aria-describedby={deleteGate.describedby} title={deleteGate.reason ?? TEXT.removeTitle(row.name)} onclick={() => (dialog = { kind: 'delete', names: [row.name] })} data-testid="snap-delete">{TEXT.remove}</button>
              </span>
            {/if}
          {/snippet}
        </VirtualTable>
      </div>
      {#if detail}
        <SnapshotDetailPanel
          {apiBase}
          {repo}
          name={detail}
          onclose={() => (detail = null)}
          onrestore={(n) => (dialog = { kind: 'restore', name: n })}
          ondelete={(n) => (dialog = { kind: 'delete', names: [n] })}
        />
      {/if}
    </div>
  {/if}
</div>

{#if dialog?.kind === 'create'}
  <SnapshotCreateDialog
    {apiBase}
    {repo}
    onsent={(name) => {
      dialog = null;
      notice = { text: TEXT.started(name), running: true };
      failures = [];
      list.refresh();
    }}
    oncancel={() => (dialog = null)}
  />
{:else if dialog?.kind === 'restore'}
  <SnapshotRestoreDialog
    {apiBase}
    {repo}
    snapshot={dialog.name}
    onsent={(name) => {
      dialog = null;
      notice = { text: TEXT.restoring(name), running: true };
      failures = [];
    }}
    oncancel={() => (dialog = null)}
  />
{:else if dialog?.kind === 'delete'}
  <SnapshotDeleteDialog {apiBase} {repo} names={dialog.names} onsent={afterDelete} oncancel={() => (dialog = null)} />
{/if}

<style>
  .panel {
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
  .muted {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .repo {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--text-muted);
  }
  .search input {
    width: 280px;
    max-width: 100%;
  }
  .states {
    display: inline-flex;
    gap: 4px;
    flex-wrap: wrap;
  }
  .chip {
    padding: 0 10px;
    font-size: 12px;
    line-height: 22px;
    border-radius: 12px;
  }
  .chip[aria-pressed='true'] {
    background: var(--accent-soft);
    border-color: var(--accent);
    color: var(--text);
    font-weight: 600;
  }
  .primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
  .danger {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  .danger:disabled {
    color: var(--text-muted);
    border-color: var(--border);
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .asof {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .selbar,
  .notice,
  .problem,
  .trunc {
    padding: 6px 16px;
    display: flex;
    gap: 12px;
    align-items: center;
    flex-wrap: wrap;
  }
  .selbar {
    background: var(--accent-soft);
    border-top: 1px solid var(--border);
  }
  .notice {
    background: color-mix(in srgb, var(--ok) 14%, var(--surface));
    border-top: 1px solid var(--ok);
    border-bottom: 1px solid var(--ok);
  }
  .problem {
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
    border-top: 1px solid var(--error);
    border-bottom: 1px solid var(--error);
    overflow-wrap: anywhere;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
  }
  .problem ul {
    margin: 0;
    padding-left: 20px;
  }
  .trunc {
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-top: 1px solid var(--warn);
    border-bottom: 1px solid var(--warn);
  }
  .main {
    flex: 1;
    min-height: 0;
    display: flex;
    position: relative;
  }
  .tablearea {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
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
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .namebtn {
    all: unset;
    cursor: pointer;
    font-family: var(--mono);
    font-size: 12.5px;
    font-weight: 600;
    color: var(--accent);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
  .namebtn:hover {
    text-decoration: underline;
  }
  .namebtn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .bad {
    color: var(--error);
    font-weight: 600;
  }
  .acts {
    display: inline-flex;
    gap: 6px;
  }
  .mini {
    padding: 0 8px;
    font-size: 12px;
    line-height: 20px;
  }
  .mini.danger {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
