<script lang="ts">
  // The Policies tab of the Snapshots screen: the SLM status with Start, Stop, and the retention run, the
  // statistics, and the paged table of snapshot lifecycle policies (server-side filter, sort, and paging) with
  // New policy, Run now, Edit, Clone, and Delete. Every write opens the review of the exact request first.
  import { untrack } from 'svelte';
  import type { SlmPolicyDetail } from '../api-types/SlmPolicyDetail';
  import type { SlmPolicyRow } from '../api-types/SlmPolicyRow';
  import type { SlmPolicyWindow } from '../api-types/SlmPolicyWindow';
  import type { SlmStats } from '../api-types/SlmStats';
  import type { SlmStatus } from '../api-types/SlmStatus';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  import { EM_DASH, formatDateTime, formatInt } from '../lib/format';
  import type { SortState } from '../lib/sorting';
  import {
    DEFAULT_SNAPSHOT_NAME,
    deletePolicyWrite,
    describeCron,
    emptyForm,
    executeWrite,
    formFromDetail,
    putPolicyWrite,
    relativeTime,
    retentionWrite,
    slmErrorText,
    slmParams,
    startWrite,
    stopWrite,
    type SlmForm,
    type SlmListQuery,
    type SlmWrite,
  } from '../lib/slm';
  import { WindowedList } from '../lib/windowed.svelte';
  import AccessReason from './AccessReason.svelte';
  import Hint from './Hint.svelte';
  import SlmPolicyDialog from './SlmPolicyDialog.svelte';
  import SlmReview from './SlmReview.svelte';
  import SlmStatusStrip from './SlmStatusStrip.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  const TEXT = {
    intro:
      'Snapshot lifecycle management (SLM) takes snapshots of a cluster on a schedule and deletes old ones by a retention rule. A policy says when, into which repository, what to include, and how long to keep the snapshots. Every change opens a review of the exact request first.',
    introLabel: 'About snapshot policies',
    search: 'Filter policies',
    create: 'New policy',
    refresh: 'Refresh',
    checked: 'Checked',
    count: (matched: number, total: number) => `${formatInt(matched)}${matched !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'policy' : 'policies'}`,
    empty: 'No snapshot policy exists in this cluster. SLM takes snapshots on a schedule and deletes old ones by a retention rule; create a policy to start.',
    emptySearch: 'No policy matches the filter.',
    table: 'Snapshot lifecycle policies',
    columns: {
      name: 'Policy',
      schedule: 'Schedule',
      repository: 'Repository',
      indices: 'Indices',
      retention: 'Retention',
      last_success: 'Last success',
      last_failure: 'Last failure',
      next_run: 'Next run',
      taken: 'Taken',
      failed: 'Failed',
      actions: 'Actions',
    },
    never: 'never',
    noRetention: 'keeps everything',
    running: 'running',
    runningTitle: (snap: string) => `Taking the snapshot ${snap} now`,
    successTitle: (snap: string | null, at: number) => `${snap ?? 'A snapshot'} finished ${formatDateTime(at)}`,
    failureTitle: (snap: string | null, at: number, message: string | null) => `${snap ?? 'A snapshot'} failed ${formatDateTime(at)}${message ? `: ${message}` : ''}`,
    nextTitle: (at: number) => formatDateTime(at),
    unscheduled: 'Next run is not scheduled (SLM is stopped or the schedule never fires).',
    view: 'View',
    run: 'Run now',
    edit: 'Edit',
    clone: 'Clone',
    remove: 'Delete',
    viewTitle: (n: string) => `View the policy ${n}`,
    runTitle: (n: string) => `Take a snapshot with the policy ${n} now`,
    editTitle: (n: string) => `Edit the policy ${n}`,
    cloneTitle: (n: string) => `Create a copy of ${n}`,
    removeTitle: (n: string) => `Delete the policy ${n}`,
    sent: 'Elasticsearch acknowledged the request.',
    started: (snap: string) => `Elasticsearch started the snapshot ${snap}. It shows under Running and in the Snapshots list while it runs.`,
    dismiss: 'Dismiss',
    problem: (m: string) => `Could not read the policy: ${m}`,
  };

  /** While the mode is STOPPING it is asked again this often (ms). */
  const STOPPING_POLL_MS = 2000;

  let { ctx, repositories = [] }: { ctx: ClusterContext; repositories?: readonly string[] } = $props();

  const apiBase = untrack(() => ctx.apiBase);
  const gate = $derived(access.gate('slm.policy.write'));
  const execGate = $derived(access.gate('slm.execute'));

  let query = $state<SlmListQuery>({ sort: '', dir: 'asc', q: '' });
  let takenAt = $state<number | null>(null);
  let names = $state<ReadonlySet<string>>(new Set());
  let notice = $state('');
  let problem = $state('');
  let now = $state(Date.now());
  let mode = $state<string | null>(null);
  let statusMissing = $state(false);
  let stats = $state<SlmStats | null>(null);

  type Dialog =
    | { kind: 'policy'; mode: 'view' | 'edit' | 'create'; form: SlmForm; original?: Record<string, unknown>; version: number | null }
    | { kind: 'review'; write: SlmWrite };
  let dialog = $state<Dialog | null>(null);

  const list = new WindowedList<SlmPolicyRow, SlmListQuery>({
    query: untrack(() => ({ ...query })),
    fetchPage: async (q, offset, limit, signal) => {
      const w = await api.get<SlmPolicyWindow>(`${apiBase}/slm/policies`, slmParams(q, offset, limit), signal);
      if (!signal.aborted) takenAt = w.taken_at;
      return w;
    },
  });

  async function loadStatus() {
    try {
      const s = await api.get<SlmStatus>(`${apiBase}/slm/status`);
      mode = s.operation_mode;
      statusMissing = false;
    } catch {
      // A limited account or a cluster without SLM: the strip says so quietly, the table has the full explanation.
      mode = null;
      statusMissing = true;
    }
    try {
      stats = await api.get<SlmStats>(`${apiBase}/slm/stats`);
    } catch {
      stats = null;
    }
  }

  /** Every policy id, for the clash warning of a new policy. */
  async function loadNames() {
    try {
      const w = await api.get<SlmPolicyWindow>(`${apiBase}/slm/policies`, { limit: 500, sort: 'name' });
      names = new Set(w.rows.map((r) => r.name));
    } catch {
      names = new Set();
    }
  }

  let unregister: (() => void) | undefined;

  $effect(() => {
    untrack(() => {
      unregister = ctx.register(list, []);
      list.ensureRange(0, 0);
      void loadStatus();
      void loadNames();
    });
    return () => {
      unregister?.();
      list.destroy();
    };
  });

  $effect(() => {
    const ms = mode === 'STOPPING' ? STOPPING_POLL_MS : ctx.refreshMs;
    if (ms <= 0) return;
    const id = setInterval(() => {
      if (document.hidden) return;
      now = Date.now();
      void loadStatus();
      if (!untrack(() => dialog) && ctx.refreshMs > 0 && ctx.live.connection === 'live') list.refresh();
    }, ms);
    return () => clearInterval(id);
  });

  $effect(() => ctx.onInvalidate(() => void loadStatus()));

  $effect(() => {
    const q = { ...query };
    untrack(() => {
      list.setQuery(q, q.q !== list.query.q ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  const columns: Column[] = [
    { key: 'name', label: TEXT.columns.name, sort: 'name', width: 'minmax(150px, 1.2fr)' },
    { key: 'schedule', label: TEXT.columns.schedule, sort: 'schedule', width: 'minmax(250px, 2fr)', fit: true },
    { key: 'repository', label: TEXT.columns.repository, sort: 'repository', width: 'minmax(110px, 1fr)' },
    { key: 'indices', label: TEXT.columns.indices, sort: 'indices', width: 'minmax(90px, 1fr)' },
    { key: 'retention', label: TEXT.columns.retention, sort: 'retention', width: 'minmax(150px, 1.2fr)', fit: true },
    { key: 'last_success', label: TEXT.columns.last_success, sort: 'last_success', width: '112px' },
    { key: 'last_failure', label: TEXT.columns.last_failure, sort: 'last_failure', width: 'minmax(200px, 2fr)', fit: true },
    { key: 'next_run', label: TEXT.columns.next_run, sort: 'next_run', width: '128px', fit: true },
    { key: 'taken', label: TEXT.columns.taken, sort: 'taken', width: '80px', align: 'right' },
    { key: 'failed', label: TEXT.columns.failed, sort: 'failed', width: '80px', align: 'right' },
    { key: 'actions', label: TEXT.columns.actions, exempt: 'Buttons that act on one row, not data', width: '300px' },
  ];

  const onsort = (next: SortState) => Object.assign(query, next);

  const matched = $derived(list.matched);
  const countText = $derived(matched === null ? ' ' : TEXT.count(matched, list.total));
  const emptyText = $derived(query.q.trim() === '' ? TEXT.empty : TEXT.emptySearch);
  /** A failure after the last success (or without one) is the state to look at. */
  const failing = (r: SlmPolicyRow) => r.last_failure_time_ms !== null && (r.last_success_time_ms === null || r.last_failure_time_ms > r.last_success_time_ms);

  async function open(name: string, as: 'view' | 'edit' | 'clone') {
    problem = '';
    try {
      const d = await api.get<SlmPolicyDetail>(`${apiBase}/slm/policies/${encodeURIComponent(name)}`);
      const form = formFromDetail(d);
      if (as === 'clone') {
        dialog = { kind: 'policy', mode: 'create', form: { ...form, name: cloneId(name) }, version: null };
      } else {
        dialog = { kind: 'policy', mode: as, form, original: d.policy, version: d.version };
      }
    } catch (e) {
      problem = TEXT.problem(slmErrorText(e));
    }
  }

  function cloneId(name: string): string {
    let candidate = `${name}-copy`;
    for (let i = 2; names.has(candidate); i++) candidate = `${name}-copy-${i}`;
    return candidate;
  }

  function review(name: string, body: unknown) {
    dialog = { kind: 'review', write: putPolicyWrite(name, body) };
  }

  function sent(answer: unknown) {
    const w = dialog?.kind === 'review' ? dialog.write : null;
    dialog = null;
    const snap = w?.kind === 'execute' && typeof answer === 'object' && answer !== null ? (answer as Record<string, unknown>)['snapshot_name'] : undefined;
    notice = typeof snap === 'string' ? TEXT.started(snap) : TEXT.sent;
    list.refresh();
    void loadStatus();
    void loadNames();
  }
</script>

<div class="view" data-testid="slm-policies">
  <SlmStatusStrip {mode} {stats} {statusMissing} onstart={() => (dialog = { kind: 'review', write: startWrite() })} onstop={() => (dialog = { kind: 'review', write: stopWrite() })} onretention={() => (dialog = { kind: 'review', write: retentionWrite() })} />

  <div class="toolbar" data-testid="slm-policies-toolbar">
    <label class="search">
      <span class="sr">{TEXT.search}</span>
      <input type="search" placeholder={filterPlaceholder('slmPolicies')} bind:value={query.q} autocomplete="off" spellcheck="false" data-testid="slm-policy-search" />
    </label>
    <Hint text={filterHint('slmPolicies')} label={FILTER_HINT_LABEL} />
    <button
      type="button"
      class="primary"
      disabled={gate.disabled}
      aria-describedby={gate.describedby}
      title={gate.reason}
      onclick={() => (dialog = { kind: 'policy', mode: 'create', form: { ...emptyForm(), snapshotName: DEFAULT_SNAPSHOT_NAME, repository: repositories[0] ?? '' }, version: null })}
      data-testid="slm-policy-new">{TEXT.create}</button
    >
    <AccessReason action="slm.policy.write" />
    <button type="button" onclick={() => void ctx.refreshNow()}>{TEXT.refresh}</button>
    <Hint text={TEXT.intro} label={TEXT.introLabel} />
    <span class="count" role="status" aria-live="polite" data-testid="slm-policy-count">{countText}</span>
    {#if takenAt !== null}<span class="asof" data-testid="slm-policy-checked">{TEXT.checked} {formatDateTime(takenAt)}</span>{/if}
  </div>

  {#if notice}
    <div class="notice" role="status" data-testid="slm-notice">
      <span>{notice}</span>
      <button type="button" class="link" onclick={() => (notice = '')}>{TEXT.dismiss}</button>
    </div>
  {/if}
  {#if problem}
    <div class="problem" role="alert" data-testid="slm-problem">{problem}</div>
  {/if}

  <VirtualTable tableId="slm" {list} {columns} sort={query.sort} dir={query.dir} {onsort} label={TEXT.table} minWidth={1620} {emptyText}>
    {#snippet cell(row: SlmPolicyRow, col: Column)}
      {#if col.key === 'name'}
        <button type="button" class="name mono" title={TEXT.viewTitle(row.name)} onclick={() => void open(row.name, 'view')} data-testid="slm-policy-open">{row.name}</button>
      {:else if col.key === 'schedule'}
        {@const reading = describeCron(row.schedule)}
        <span class="sched" title={reading === null ? row.schedule : `${row.schedule}: ${reading}`} data-testid="slm-schedule"><span class="mono">{row.schedule}</span>{#if reading}<span class="muted"> · {reading}</span>{/if}</span>
      {:else if col.key === 'repository'}
        <span class="mono" title={row.repository}>{row.repository}</span>
      {:else if col.key === 'indices'}
        <span class="mono" title={row.indices}>{row.indices}</span>
      {:else if col.key === 'retention'}
        <span class:muted={row.retention === ''} title={row.retention || TEXT.noRetention} data-testid="slm-retention-text">{row.retention || TEXT.noRetention}</span>
      {:else if col.key === 'last_success'}
        {#if row.last_success_time_ms === null}
          <span class="muted">{TEXT.never}</span>
        {:else}
          <span title={TEXT.successTitle(row.last_success_snapshot, row.last_success_time_ms)} data-testid="slm-last-success">{relativeTime(row.last_success_time_ms, now)}</span>
        {/if}
      {:else if col.key === 'last_failure'}
        {#if row.last_failure_time_ms === null}
          <span class="muted">{EM_DASH}</span>
        {:else}
          <span class="fail" class:bad={failing(row)} title={TEXT.failureTitle(row.last_failure_snapshot, row.last_failure_time_ms, row.last_failure_message)} data-testid="slm-last-failure"
            ><span aria-hidden="true">{failing(row) ? '▲ ' : ''}</span>{relativeTime(row.last_failure_time_ms, now)}{#if row.last_failure_message}<span class="msg"> · {row.last_failure_message}</span>{/if}</span
          >
        {/if}
      {:else if col.key === 'next_run'}
        {#if row.in_progress}
          <span class="runs" title={TEXT.runningTitle(row.in_progress)} data-testid="slm-in-progress"><span aria-hidden="true">● </span>{TEXT.running}</span>
        {:else if row.next_run_time_ms === null}
          <span class="muted" title={TEXT.unscheduled}>{EM_DASH}</span>
        {:else}
          <span title={TEXT.nextTitle(row.next_run_time_ms)} data-testid="slm-next-run">{relativeTime(row.next_run_time_ms, now)}</span>
        {/if}
      {:else if col.key === 'taken'}
        <span class="num" class:muted={!row.snapshots_taken} data-testid="slm-taken">{row.snapshots_taken === null ? EM_DASH : formatInt(row.snapshots_taken)}</span>
      {:else if col.key === 'failed'}
        <span class="num" class:muted={!row.snapshots_failed} class:bad={(row.snapshots_failed ?? 0) > 0}>{row.snapshots_failed === null ? EM_DASH : formatInt(row.snapshots_failed)}</span>
      {:else}
        <span class="acts">
          <button type="button" class="mini" disabled={execGate.disabled} aria-describedby={execGate.describedby} title={execGate.reason ?? TEXT.runTitle(row.name)} onclick={() => (dialog = { kind: 'review', write: executeWrite(row.name) })} data-testid="slm-policy-run">{TEXT.run}</button>
          <button type="button" class="mini" title={TEXT.viewTitle(row.name)} onclick={() => void open(row.name, 'view')} data-testid="slm-policy-view">{TEXT.view}</button>
          <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.editTitle(row.name)} onclick={() => void open(row.name, 'edit')} data-testid="slm-policy-edit-row">{TEXT.edit}</button>
          <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.cloneTitle(row.name)} onclick={() => void open(row.name, 'clone')} data-testid="slm-policy-clone-row">{TEXT.clone}</button>
          <button type="button" class="mini danger" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.removeTitle(row.name)} onclick={() => (dialog = { kind: 'review', write: deletePolicyWrite(row.name) })} data-testid="slm-policy-delete">{TEXT.remove}</button>
        </span>
      {/if}
    {/snippet}
  </VirtualTable>
</div>

{#if dialog?.kind === 'policy'}
  {#key `${dialog.mode}:${dialog.form.name}`}
    <SlmPolicyDialog
      mode={dialog.mode}
      form={dialog.form}
      original={dialog.original}
      version={dialog.version}
      {repositories}
      existing={names}
      onreview={review}
      onedit={() => dialog?.kind === 'policy' && (dialog = { ...dialog, mode: 'edit' })}
      onclone={() => dialog?.kind === 'policy' && void open(dialog.form.name, 'clone')}
      oncancel={() => (dialog = null)}
    />
  {/key}
{:else if dialog?.kind === 'review'}
  <SlmReview {apiBase} write={dialog.write} onsent={sent} oncancel={() => (dialog = null)} />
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
  .sched,
  .fail {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .fail.bad,
  .num.bad {
    color: var(--error);
  }
  .msg {
    color: var(--text-muted);
  }
  .runs {
    color: var(--ok-text);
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
