<script lang="ts">
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import { untrack } from 'svelte';
  import type { IlmPolicyDetail } from '../api-types/IlmPolicyDetail';
  import type { IlmPolicyRow } from '../api-types/IlmPolicyRow';
  import type { IlmPolicyWindow } from '../api-types/IlmPolicyWindow';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import {
    EMPTY_POLICY_TEXT,
    cloneName,
    deletePolicyWrite,
    ilmErrorText,
    ilmPolicyIndicesHash,
    policyBodyText,
    policyParams,
    putPolicyWrite,
    type IlmWrite,
    type PolicyListQuery,
  } from '../lib/ilm';
  import { AGE_NOTE, barSegments, cellTitle, deleteText, retentionText, retentionTitle, tierSpan, tierText } from '../lib/ilmRetention';
  import { loadPolicyView, loadRetentionView, savePolicyView, saveRetentionView, type PolicyView, type RetentionView } from '../lib/prefs';
  import { clusterHash } from '../lib/route';
  import { navigate } from '../lib/router.svelte';
  import { WindowedList } from '../lib/windowed.svelte';
  import AccessReason from './AccessReason.svelte';
  import Hint from './Hint.svelte';
  import IlmBulkDialog from './IlmBulkDialog.svelte';
  import IlmPhaseChips from './IlmPhaseChips.svelte';
  import IlmPolicyDialog from './IlmPolicyDialog.svelte';
  import IlmReview from './IlmReview.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  const TEXT = {
    intro:
      'A lifecycle policy says how an index ages: which phases it goes through (hot, warm, cold, frozen, delete), when each starts, and what runs there (rollover, shrink, force merge, delete, and so on). Every change opens a review of the exact request first.',
    introLabel: 'About policies',
    search: 'Filter policies',
    create: 'New policy',
    move: 'Move…',
    moveTitle: (n: string) => `Move every index of ${n} to another policy, or remove the policy from them, after a preview of the impact`,
    refresh: 'Refresh',
    checked: 'Checked',
    count: (matched: number, total: number) =>
      `${formatInt(matched)}${matched !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'policy' : 'policies'}`,
    empty: 'This cluster has no lifecycle policies.',
    emptySearch: 'No policy matches the filter.',
    table: 'Lifecycle policies',
    columns: {
      name: 'Policy',
      version: 'Version',
      modified: 'Modified',
      phases: 'Phases',
      indices: 'Indices',
      data_streams: 'Data streams',
      templates: 'Templates',
      actions: 'Actions',
      data: 'Data',
      retention: 'Retention',
      hot: 'Hot',
      warm: 'Warm',
      cold: 'Cold',
      frozen: 'Frozen',
      delete: 'Delete after',
    },
    viewGroup: 'Policy columns',
    policyViews: { retention: 'Retention', usage: 'Usage' } as Record<PolicyView, string>,
    dataHint: 'The total size on disk (primaries and replicas) of the indices that use the policy, from the cluster snapshot (at most a refresh interval old). Data stream backing indices are included; closed indices and indices the snapshot does not list count as zero. The sizes are loaded only while this view is open.',
    dataHintLabel: 'About the data size',
    retentionGroup: 'Retention view',
    views: { bar: 'Bar', tiers: 'Tiers' } as Record<RetentionView, string>,
    retentionHint: `How long the policy keeps data. Each tier shows how long an index stays in it (until the next phase the policy has starts), and Delete after is the total age of the index when it is deleted, or forever without a delete phase. A phase the policy lacks shows a dash. Sorting Retention uses the total time until delete. ${AGE_NOTE}`,
    retentionHintLabel: 'About the retention columns',
    barLabel: (text: string) => `Retention: ${text}`,
    usageHint: 'How many indices, data streams, and composable index templates use the policy. A policy that is in use cannot be deleted.',
    usageHintLabel: 'About the usage counts',
    view: 'View',
    edit: 'Edit',
    clone: 'Clone',
    remove: 'Delete',
    viewTitle: (n: string) => `View the policy ${n}`,
    editTitle: (n: string) => `Edit the policy ${n}`,
    cloneTitle: (n: string) => `Create a copy of ${n}`,
    removeTitle: (n: string) => `Delete the policy ${n}`,
    sent: 'Elasticsearch acknowledged the request.',
    dismiss: 'Dismiss',
    problem: (m: string) => `Could not read the policy: ${m}`,
  };

  let { ctx, openPolicy }: { ctx: ClusterContext; openPolicy?: string } = $props();

  let policyView = $state<PolicyView>(loadPolicyView());
  function choosePolicyView(v: PolicyView) {
    policyView = v;
    savePolicyView(v);
  }

  let retentionView = $state<RetentionView>(loadRetentionView());
  function chooseView(v: RetentionView) {
    retentionView = v;
    saveRetentionView(v);
  }

  const apiBase = untrack(() => ctx.apiBase);
  // One sentence next to "New policy" explains every write control of the list (same id).
  const gate = $derived(access.gate('ilm.policy.write'));
  // The sizes of the Usage view are asked for only while that view is open.
  let query = $state<PolicyListQuery>({ sort: '', dir: 'asc', q: '', usage: loadPolicyView() === 'usage' });
  let usageNote = $state('');
  let takenAt = $state<number | null>(null);
  let names = $state<ReadonlySet<string>>(new Set());
  let notice = $state('');
  let problem = $state('');

  type Dialog =
    | { kind: 'policy'; mode: 'view' | 'edit' | 'create'; name: string; text: string; version: number | null; inUse?: { indices: number; dataStreams: number; templates: number } }
    | { kind: 'review'; write: IlmWrite; inUse?: { indices: number; dataStreams: number; templates: number } };
  let dialog = $state<Dialog | null>(null);
  let moving = $state.raw<IlmPolicyRow | null>(null);

  const list = new WindowedList<IlmPolicyRow, PolicyListQuery>({
    query: untrack(() => ({ ...query })),
    fetchPage: async (q, offset, limit, signal) => {
      const w = await api.get<IlmPolicyWindow>(`${apiBase}/ilm/policies`, policyParams(q, offset, limit), signal);
      usageNote = q.usage ? (w.usage_note ?? '') : '';
      if (!signal.aborted) takenAt = w.taken_at;
      return w;
    },
  });

  let unregister: (() => void) | undefined;

  $effect(() => {
    untrack(() => {
      unregister = ctx.register(list, []);
      list.ensureRange(0, 0);
      void loadNames();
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
      if (!document.hidden && !untrack(() => dialog)) list.refresh();
    }, ms);
    return () => clearInterval(id);
  });

  $effect(() => {
    const q = { ...query };
    untrack(() => {
      list.setQuery(q, q.q !== list.query.q ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  /** Every policy name, for the clash warning of a new policy. */
  async function loadNames() {
    try {
      const w = await api.get<IlmPolicyWindow>(`${apiBase}/ilm/policies`, { limit: 500, sort: 'name' });
      names = new Set(w.rows.map((r) => r.name));
    } catch {
      names = new Set();
    }
  }

  const retentionColumns: Column[] = [
    { key: 'retention', label: TEXT.columns.retention, sort: 'retention', width: 'minmax(330px, 2fr)', fit: true },
  ];
  const tierColumns: Column[] = [
    { key: 'hot', label: TEXT.columns.hot, sort: 'hot', width: '72px', align: 'right' },
    { key: 'warm', label: TEXT.columns.warm, sort: 'warm', width: '72px', align: 'right' },
    { key: 'cold', label: TEXT.columns.cold, sort: 'cold', width: '72px', align: 'right' },
    { key: 'frozen', label: TEXT.columns.frozen, sort: 'frozen', width: '72px', align: 'right' },
    { key: 'delete', label: TEXT.columns.delete, sort: 'delete', width: '104px', align: 'right' },
  ];
  const nameColumn: Column = { key: 'name', label: TEXT.columns.name, sort: 'name', width: 'minmax(160px, 1.4fr)' };
  const phasesColumn: Column = { key: 'phases', label: TEXT.columns.phases, sort: 'phases', width: 'minmax(220px, 2fr)', fit: true };
  const actionsColumn: Column = { key: 'actions', label: TEXT.columns.actions, exempt: 'Buttons that act on one row, not data', width: '270px' };
  const usageColumns: Column[] = [
    { key: 'indices', label: TEXT.columns.indices, sort: 'indices', width: '100px', align: 'right' },
    { key: 'data', label: TEXT.columns.data, sort: 'data', width: '120px', align: 'right' },
    { key: 'data_streams', label: TEXT.columns.data_streams, sort: 'data_streams', width: '120px', align: 'right' },
    { key: 'templates', label: TEXT.columns.templates, sort: 'templates', width: '100px', align: 'right' },
  ];
  // Retention: the phases and how long data stays (the sort field follows the column that is shown).
  // Usage: what uses each policy, and how much data that is.
  const tableColumns = $derived.by<Column[]>(() =>
    policyView === 'usage'
      ? [nameColumn, phasesColumn, ...usageColumns, actionsColumn]
      : [
          nameColumn,
          { key: 'version', label: TEXT.columns.version, sort: 'version', width: '88px', align: 'right' },
          { key: 'modified', label: TEXT.columns.modified, sort: 'modified', width: '148px' },
          phasesColumn,
          ...(retentionView === 'bar' ? retentionColumns : tierColumns),
          actionsColumn,
        ],
  );
  const tableMinWidth = $derived(policyView === 'usage' ? 1090 : retentionView === 'bar' ? 1216 : 1278);
  $effect(() => {
    // The sizes are asked for only in the Usage view (the retention view never waits for them).
    const usage = policyView === 'usage';
    untrack(() => (query.usage = usage));
  });
  $effect(() => {
    // A sort on a column that the view does not show would show nothing sorted: fall back to the
    // matching column of the other retention view, else to the name order.
    const sort = untrack(() => query.sort);
    if (policyView === 'retention' && retentionView === 'bar' && ['hot', 'warm', 'cold', 'frozen', 'delete'].includes(sort)) {
      untrack(() => (query.sort = 'retention'));
    } else if (policyView === 'retention' && retentionView === 'tiers' && sort === 'retention') {
      untrack(() => (query.sort = 'delete'));
    } else if (sort !== '' && !tableColumns.some((c) => c.sort === sort)) {
      untrack(() => {
        query.sort = '';
        query.dir = 'asc';
      });
    }
  });

  const onsort = (next: SortState) => Object.assign(query, next);

  const matched = $derived(list.matched);
  const countText = $derived(matched === null ? ' ' : TEXT.count(matched, list.total));
  const emptyText = $derived(query.q.trim() === '' ? TEXT.empty : TEXT.emptySearch);

  const usage = (d: { in_use_indices: number; in_use_data_streams: number; in_use_templates: number }) => ({
    indices: d.in_use_indices,
    dataStreams: d.in_use_data_streams,
    templates: d.in_use_templates,
  });

  async function open(row: IlmPolicyRow, mode: 'view' | 'edit' | 'clone') {
    problem = '';
    try {
      const d = await api.get<IlmPolicyDetail>(`${apiBase}/ilm/policies/${encodeURIComponent(row.name)}`);
      const text = policyBodyText(d.policy);
      if (mode === 'clone') {
        dialog = { kind: 'policy', mode: 'create', name: '', text, version: null };
        cloneNameFor = cloneName(row.name, names);
      } else {
        dialog = { kind: 'policy', mode, name: row.name, text, version: d.version, inUse: usage(row) };
      }
    } catch (e) {
      problem = TEXT.problem(ilmErrorText(e));
    }
  }

  // A link from another table (`ilm/view:<policy>`) opens that policy for viewing once. When the dialog
  // closes, the route goes back to the plain Policies tab (replacing the entry, so Back still returns to the
  // table that linked and a reload does not reopen the dialog).
  let openedFor = '';
  let openedByRoute = false;
  $effect(() => {
    const closed = dialog === null;
    if (openedByRoute && closed) {
      openedByRoute = false;
      navigate(clusterHash(ctx.id, 'ilm'), true);
    }
  });
  $effect(() => {
    const name = openPolicy;
    if (!name || name === openedFor) return;
    openedFor = name;
    untrack(() => void openByName(name));
  });

  async function openByName(name: string) {
    problem = '';
    try {
      const d = await api.get<IlmPolicyDetail>(`${apiBase}/ilm/policies/${encodeURIComponent(name)}`);
      dialog = {
        kind: 'policy',
        mode: 'view',
        name,
        text: policyBodyText(d.policy),
        version: d.version,
        inUse: { indices: d.in_use_by.indices_total, dataStreams: d.in_use_by.data_streams_total, templates: d.in_use_by.templates_total },
      };
      openedByRoute = true;
    } catch (e) {
      problem = TEXT.problem(ilmErrorText(e));
      navigate(clusterHash(ctx.id, 'ilm'), true);
    }
  }

  // The name suggested for a clone is typed into the dialog's field by remounting it with it.
  let cloneNameFor = $state('');

  function review(name: string, body: unknown) {
    dialog = { kind: 'review', write: putPolicyWrite(name, body) };
  }

  function sent() {
    dialog = null;
    notice = TEXT.sent;
    list.refresh();
    void loadNames();
  }
</script>

<div class="view" data-testid="ilm-policies">
  <div class="toolbar" data-testid="ilm-policies-toolbar">
    <label class="search">
      <span class="sr">{TEXT.search}</span>
      <input
        type="search"
        placeholder={filterPlaceholder('ilmPolicies')}
        bind:value={query.q}
        autocomplete="off"
        spellcheck="false"
        data-testid="ilm-policy-search"
      />
    </label>
    <Hint text={filterHint('ilmPolicies')} label={FILTER_HINT_LABEL} />
    <button
      type="button"
      class="primary"
      disabled={gate.disabled}
      aria-describedby={gate.describedby}
      title={gate.reason}
      onclick={() => {
        cloneNameFor = '';
        dialog = { kind: 'policy', mode: 'create', name: '', text: EMPTY_POLICY_TEXT, version: null };
      }}
      data-testid="ilm-policy-new">{TEXT.create}</button
    >
    <AccessReason action="ilm.policy.write" />
    <button type="button" onclick={() => void ctx.refreshNow()}>{TEXT.refresh}</button>
    <fieldset class="seg-group" data-testid="ilm-policy-view-switch" aria-label={TEXT.viewGroup}>
      {#each ['retention', 'usage'] as const as v (v)}
        <label class="segbtn" class:on={policyView === v}>
          <input type="radio" name="ilm-policy-view" value={v} data-view={v} checked={policyView === v} onchange={() => choosePolicyView(v)} />
          {TEXT.policyViews[v]}
        </label>
      {/each}
    </fieldset>
    {#if policyView === 'retention'}
      <fieldset class="seg-group" data-testid="ilm-retention-view" aria-label={TEXT.retentionGroup}>
        {#each ['bar', 'tiers'] as const as v (v)}
          <label class="segbtn" class:on={retentionView === v}>
            <input type="radio" name="ilm-retention-view" value={v} data-view={v} checked={retentionView === v} onchange={() => chooseView(v)} />
            {TEXT.views[v]}
          </label>
        {/each}
      </fieldset>
      <Hint text={TEXT.retentionHint} label={TEXT.retentionHintLabel} />
    {:else}
      <Hint text={TEXT.dataHint} label={TEXT.dataHintLabel} />
    {/if}
    <Hint text={TEXT.intro} label={TEXT.introLabel} />
    <span class="count" role="status" aria-live="polite" data-testid="ilm-policy-count">{countText}</span>
    {#if takenAt !== null}<span class="asof" data-testid="ilm-policy-checked">{TEXT.checked} {formatDateTime(takenAt)}</span>{/if}
  </div>

  {#if notice}
    <div class="notice" role="status" data-testid="ilm-notice">
      <span>{notice}</span>
      <button type="button" class="link" onclick={() => (notice = '')}>{TEXT.dismiss}</button>
    </div>
  {/if}
  {#if problem}
    <div class="problem" role="alert" data-testid="ilm-problem">{problem}</div>
  {/if}
  {#if policyView === 'usage' && usageNote}
    <div class="notice" role="status" data-testid="ilm-usage-note"><span>{usageNote}</span></div>
  {/if}

  <VirtualTable tableId="ilm.policies.{policyView === 'usage' ? 'usage' : retentionView}" {list} columns={tableColumns} sort={query.sort} dir={query.dir} {onsort} label={TEXT.table} minWidth={tableMinWidth} {emptyText}>
    {#snippet cell(row: IlmPolicyRow, col: Column)}
      {#if col.key === 'name'}
        <button type="button" class="name mono" title={TEXT.viewTitle(row.name)} onclick={() => void open(row, 'view')} data-testid="ilm-policy-open">{row.name}</button>
      {:else if col.key === 'version'}
        <span class="num">{row.version === null ? EM_DASH : row.version}</span>
      {:else if col.key === 'modified'}
        <span class="muted">{row.modified_ms === null ? EM_DASH : formatDateTime(row.modified_ms)}</span>
      {:else if col.key === 'phases'}
        <IlmPhaseChips phases={row.phases} />
      {:else if col.key === 'retention'}
        <span class="ret" title={retentionTitle(row.retention, row.phases)} data-testid="ilm-retention">
          <span class="bar" role="img" aria-label={TEXT.barLabel(retentionText(row.retention))} data-testid="ilm-retention-bar">
            {#each barSegments(row.retention) as seg (seg.tier)}
              <span class="seg {seg.tier}" class:open={seg.open} style:flex-grow={seg.weight} data-tier={seg.tier}></span>
            {/each}
            {#if row.retention.delete_after_ms !== null}<span class="seg end" data-tier="delete"></span>{/if}
          </span>
          <span class="rtext" data-testid="ilm-retention-text">{retentionText(row.retention)}</span>
        </span>
      {:else if col.key === 'hot' || col.key === 'warm' || col.key === 'cold' || col.key === 'frozen'}
        <span class="num" class:muted={tierSpan(row.retention, col.key) === undefined} title={cellTitle(row.retention, row.phases, col.key)} data-testid="ilm-tier-{col.key}">{tierText(row.retention, col.key)}</span>
      {:else if col.key === 'delete'}
        <span class="num" class:muted={row.retention.delete_after_ms === null} title={cellTitle(row.retention, row.phases, 'delete')} data-testid="ilm-tier-delete">{deleteText(row.retention)}</span>
      {:else if col.key === 'indices'}
        {#if row.in_use_indices > 0}
          <a class="num cnt" href={ilmPolicyIndicesHash(ctx.id, row.name)} title="Show the indices that use {row.name}" data-testid="ilm-in-use-indices">{formatInt(row.in_use_indices)}</a>
        {:else}
          <span class="num muted" data-testid="ilm-in-use-indices">{formatInt(row.in_use_indices)}</span>
        {/if}
      {:else if col.key === 'data'}
        <span class="num" class:muted={!row.data_bytes} title={row.data_bytes === null ? '' : `${formatInt(row.data_bytes)} bytes`} data-testid="ilm-in-use-data"
          >{row.data_bytes === null ? EM_DASH : formatBytes(row.data_bytes)}</span
        >
      {:else if col.key === 'data_streams'}
        <span class="num" class:muted={row.in_use_data_streams === 0} data-testid="ilm-in-use-streams">{formatInt(row.in_use_data_streams)}</span>
      {:else if col.key === 'templates'}
        <span class="num" class:muted={row.in_use_templates === 0} data-testid="ilm-in-use-templates">{formatInt(row.in_use_templates)}</span>
      {:else}
        <span class="acts">
          <button type="button" class="mini" title={TEXT.viewTitle(row.name)} onclick={() => void open(row, 'view')} data-testid="ilm-policy-view">{TEXT.view}</button>
          <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.editTitle(row.name)} onclick={() => void open(row, 'edit')} data-testid="ilm-policy-edit-row">{TEXT.edit}</button>
          <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.cloneTitle(row.name)} onclick={() => void open(row, 'clone')} data-testid="ilm-policy-clone-row">{TEXT.clone}</button>
          <button type="button" class="mini" disabled={row.in_use_indices === 0} title={TEXT.moveTitle(row.name)} onclick={() => (moving = row)} data-testid="ilm-policy-move">{TEXT.move}</button>
          <button
            type="button"
            class="mini danger"
            disabled={gate.disabled}
            aria-describedby={gate.describedby}
            title={gate.reason ?? TEXT.removeTitle(row.name)}
            onclick={() => (dialog = { kind: 'review', write: deletePolicyWrite(row.name), inUse: usage(row) })}
            data-testid="ilm-policy-delete">{TEXT.remove}</button
          >
        </span>
      {/if}
    {/snippet}
  </VirtualTable>
  {#if policyView === 'usage'}
    <p class="foot">{TEXT.columns.indices}, {TEXT.columns.data_streams}, {TEXT.columns.templates}:<Hint text={TEXT.usageHint} label={TEXT.usageHintLabel} /></p>
  {/if}
</div>

{#if dialog?.kind === 'policy'}
  {#key `${dialog.mode}:${dialog.name}:${cloneNameFor}`}
    <IlmPolicyDialog
      mode={dialog.mode}
      name={dialog.mode === 'create' ? cloneNameFor : dialog.name}
      text={dialog.text}
      version={dialog.version}
      inUse={dialog.inUse}
      existing={names}
      onreview={review}
      onedit={() => dialog?.kind === 'policy' && (dialog = { ...dialog, mode: 'edit' })}
      onclone={() => {
        const row = { name: dialog?.kind === 'policy' ? dialog.name : '' } as IlmPolicyRow;
        void open(row, 'clone');
      }}
      oncancel={() => (dialog = null)}
    />
  {/key}
{:else if dialog?.kind === 'review'}
  <IlmReview {apiBase} write={dialog.write} inUse={dialog.inUse} onsent={sent} oncancel={() => (dialog = null)} />
{/if}

{#if moving}
  <IlmBulkDialog {ctx} target={{ policy: moving.name }} count={moving.in_use_indices} onclose={() => (moving = null)} ondone={() => list.refresh()} />
{/if}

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
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .search input {
    width: 340px;
    max-width: 100%;
  }
  .primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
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
  .notice,
  .problem {
    padding: 6px 16px;
    display: flex;
    gap: 12px;
    align-items: center;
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
  }
  .link {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  .link:focus-visible,
  .name:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .name {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name:hover {
    text-decoration: underline;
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
  .acts {
    display: inline-flex;
    gap: 4px;
  }
  .mini {
    padding: 0 6px;
    font-size: 12px;
    line-height: 20px;
  }
  .mini.danger {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  .ret {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    width: 100%;
  }
  .bar {
    display: flex;
    flex: 0 0 90px;
    height: 10px;
    border: 1px solid var(--border);
    border-radius: 3px;
    overflow: hidden;
    background: var(--surface);
  }
  .seg {
    flex-basis: 0;
    flex-shrink: 0;
    min-width: 0;
    background: var(--g-vermillion, #c8400a);
  }
  .seg + .seg {
    border-left: 1px solid var(--surface);
  }
  .seg.warm {
    background: var(--g-amber, #f2b632);
  }
  .seg.cold {
    background: var(--g-started, #1f6fb5);
  }
  .seg.frozen {
    background: var(--g-initializing, #8e4f9a);
  }
  .seg.open {
    background-image: repeating-linear-gradient(45deg, transparent 0 3px, color-mix(in srgb, var(--surface) 70%, transparent) 3px 5px);
  }
  .seg.end {
    flex: 0 0 4px;
    background: var(--error);
  }
  .rtext {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
    font-size: 12.5px;
  }
  .seg-group {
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
    padding: 3px 12px;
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
  .cnt {
    color: var(--accent);
    text-decoration: none;
  }
  .cnt:hover {
    text-decoration: underline;
  }
  .cnt:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
</style>
