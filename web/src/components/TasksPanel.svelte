<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import EntityLink from './EntityLink.svelte';
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { CancelTaskResponse } from '../api-types/CancelTaskResponse';
  import type { OpsFinding } from '../api-types/OpsFinding';
  import type { TaskRow } from '../api-types/TaskRow';
  import type { TasksResponse } from '../api-types/TasksResponse';
  import { aliasErrorText } from '../lib/aliases';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatInt } from '../lib/format';
  import type { SortState } from '../lib/sorting';
  import {
    TASK_PRESETS,
    buildTasksQuery,
    cancelEsPath,
    cancelHadProblem,
    cancelPath,
    cancelResultText,
    childrenLabel,
    formatDuration,
    hasTaskFilters,
    initialTasksState,
    PAGE_SIZES,
    normalizePageSize,
    offsetAfterRefresh,
    offsetForPageSize,
    pageLabel,
    pageRange,
    truncate,
    type TasksState,
  } from '../lib/opsinsight';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import ErrorView from './ErrorView.svelte';
  import EsRequestView from './EsRequestView.svelte';
  import ForceMergeRunning from './ForceMergeRunning.svelte';
  import Hint from './Hint.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    presets: 'Task presets',
    refresh: 'Refresh',
    auto: 'Refresh automatically',
    heavyHint:
      'Listing tasks is a heavy call: Elasticsearch asks every node for its running tasks with details. That is why this list refreshes only when you ask, unless you switch automatic refresh on.',
    heavyLabel: 'About refreshing tasks',
    loading: 'Loading the running tasks…',
    idle: 'Loading…',
    empty: 'No running task matches the preset and filters.',
    node: 'Node',
    action: 'Action',
    minTime: 'Running at least (s)',
    parent: 'Parent task',
    opaque: 'X-Opaque-Id',
    clear: 'Clear filters',
    byNode: 'By node',
    byAction: 'By action',
    maxRun: 'longest',
    table: 'Running tasks',
    cols: { node: 'Node', action: 'Action', description: 'Description', running: 'Running time', parent: 'Parent', opaque: 'Opaque id', cancellable: 'Cancellable', actions: 'Actions' },
    yes: 'Yes',
    no: 'No',
    cancel: 'Cancel',
    cancelTitle: (id: string) => `Cancel task ${id}`,
    notCancellable: 'This task cannot be cancelled',
    dialogTitle: 'Cancel this task?',
    confirm: 'Cancel task',
    working: 'Cancelling…',
    keep: 'Keep running',
    body:
      'Elasticsearch is asked to cancel the task and its children. Work already done by a cancelled bulk, reindex or by-query request is not undone. Tasks stop at their next check, so this may take a moment.',
    dismiss: 'Dismiss',
    filterParent: (id: string) => `Show the children of ${id}`,
    truncated: 'The list was cut: Elasticsearch has more tasks than Aperio reads or this page lies beyond the first 2,000 rows. Narrow the filters.',
    total: (n: number, all: number) => `${formatInt(n)} of ${formatInt(all)} tasks`,
    prev: 'Previous page',
    perPage: 'Rows per page',
    pagerLabel: 'Pages',
    next: 'Next page',
    filterNode: (n: string) => `Show only tasks on ${n}`,
    filterAction: (a: string) => `Show only ${a} tasks`,
    none: EM_DASH,
  };

  let { ctx, apiBase, onfindings, auto = $bindable(false) }: { ctx: ClusterContext; apiBase: string; onfindings: (l: OpsFinding[]) => void; auto?: boolean } = $props();

  let q = $state<TasksState>(initialTasksState());
  let data = $state.raw<TasksResponse | null>(null);
  let error = $state<unknown>(null);
  let loading = $state(false);
  let notice = $state('');
  let problem = $state('');
  let target = $state.raw<TaskRow | null>(null);
  let busy = $state(false);
  let dialogError = $state<string | null>(null);
  let controller: AbortController | null = null;
  let generation = 0;

  const gate = $derived(access.gate('tasks.cancel'));
  const dialogGate = $derived(access.gate('tasks.cancel', undefined, 'dialog'));

  async function load(): Promise<void> {
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    const gen = ++generation;
    loading = true;
    try {
      const r = await api.get<TasksResponse>(`${apiBase}/tasks`, buildTasksQuery(q), mine.signal);
      if (gen !== generation) return;
      data = r;
      error = null;
      onfindings(r.findings);
      const off = offsetAfterRefresh(q.offset, r.total, q.limit);
      if (off !== q.offset) {
        q = { ...q, offset: off };
        void load();
      }
    } catch (e) {
      if (gen !== generation || mine.signal.aborted) return;
      error = e;
    } finally {
      if (gen === generation) loading = false;
    }
  }

  function change(patch: Partial<TasksState>): void {
    q = { ...q, offset: 0, ...patch };
    void load();
  }

  function sortBy(next: SortState): void {
    change({ sort: next.sort, dir: next.dir });
  }

  function setPageSize(value: string): void {
    const limit = normalizePageSize(Number(value));
    q = { ...q, limit, offset: offsetForPageSize(q.offset, limit) };
    void load();
  }

  function page(delta: number): void {
    q = { ...q, offset: Math.max(0, q.offset + delta * q.limit) };
    void load();
  }

  let timer: ReturnType<typeof setTimeout> | undefined;
  /** Text filters apply after a short pause so typing does not fire a heavy call per key. */
  function typed(patch: Partial<TasksState>): void {
    q = { ...q, ...patch };
    clearTimeout(timer);
    timer = setTimeout(() => change({}), 500);
  }

  async function cancel(row: TaskRow): Promise<void> {
    busy = true;
    dialogError = null;
    try {
      const r = await api.post<CancelTaskResponse>(`${apiBase}/${cancelPath(row.id)}`);
      const text = cancelResultText(row.id, r);
      target = null;
      if (cancelHadProblem(r)) {
        problem = text;
        notice = '';
      } else {
        notice = text;
        problem = '';
      }
      await load();
    } catch (e) {
      dialogError = aliasErrorText(e);
    } finally {
      busy = false;
    }
  }

  $effect(() => {
    untrack(() => void load());
    return () => {
      clearTimeout(timer);
      controller?.abort();
    };
  });
  // Off by default: the call is heavy. Manual refreshes (the button, the top bar) still reload.
  $effect(() => {
    if (!auto) return;
    return followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => void load(), 5000);
  });
</script>

<div class="panel" data-testid="tasks-panel">
  <div class="chips" role="group" aria-label={TEXT.presets}>
    {#each TASK_PRESETS as p (p.id)}
      <button type="button" class="chip" class:on={q.preset === p.id} aria-pressed={q.preset === p.id} onclick={() => change({ preset: p.id })} data-testid="preset-{p.id}">{p.label}</button>
    {/each}
  </div>

  {#if q.preset === 'merge'}
    <ForceMergeRunning {ctx} {apiBase} />
  {/if}

  <div class="toolbar">
    <label>{TEXT.node} <input type="search" value={q.node} oninput={(e) => typed({ node: e.currentTarget.value })} data-testid="tasks-node" /></label>
    <label>{TEXT.action} <input type="search" value={q.action} oninput={(e) => typed({ action: e.currentTarget.value })} data-testid="tasks-action" /></label>
    <label>{TEXT.minTime} <input type="number" min="0" step="1" class="short" value={q.minSeconds} oninput={(e) => typed({ minSeconds: e.currentTarget.value })} /></label>
    <label>{TEXT.parent} <input type="search" value={q.parent} oninput={(e) => typed({ parent: e.currentTarget.value })} /></label>
    <label>{TEXT.opaque} <input type="search" value={q.opaque} oninput={(e) => typed({ opaque: e.currentTarget.value })} /></label>
    {#if hasTaskFilters(q)}
      <button type="button" onclick={() => change({ node: '', action: '', minSeconds: '', parent: '', opaque: '' })}>{TEXT.clear}</button>
    {/if}
  </div>
  <div class="toolbar">
    <button type="button" onclick={() => void load()} disabled={loading} data-testid="tasks-refresh">{TEXT.refresh}</button>
    <label><input type="checkbox" bind:checked={auto} data-testid="tasks-auto" /> {TEXT.auto}</label>
    <Hint text={TEXT.heavyHint} label={TEXT.heavyLabel} />
    {#if data}<span class="grow" role="status" data-testid="tasks-total">{TEXT.total(data.total, data.total_all)}</span>{/if}
  </div>

  {#if notice}
    <div class="notice" role="status" data-testid="tasks-notice"><span>{notice}</span><button type="button" class="linkbtn" onclick={() => (notice = '')}>{TEXT.dismiss}</button></div>
  {/if}
  {#if problem}
    <div class="problem" role="alert" data-testid="tasks-problem"><span>{problem}</span><button type="button" class="linkbtn" onclick={() => (problem = '')}>{TEXT.dismiss}</button></div>
  {/if}

  {#if error && !data}
    <ErrorView {error} onretry={() => void load()} />
  {:else if !data}
    <div class="state"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if error}<ErrorView {error} compact onretry={() => void load()} />{/if}
    {#if data.truncated}<p class="note" role="status">{TEXT.truncated}</p>{/if}

    <div class="sums">
      <div>
        <h2>{TEXT.byNode}</h2>
        <ul>
          {#each data.by_node as n (n.node)}
            <li><button type="button" class="linkbtn" title={TEXT.filterNode(n.node)} onclick={() => change({ node: n.node })}>{n.node}</button> {formatInt(n.tasks)} <span class="muted">({TEXT.maxRun} {formatDuration(n.max_running_ms)})</span></li>
          {/each}
        </ul>
      </div>
      <div>
        <h2>{TEXT.byAction}</h2>
        <ul>
          {#each data.by_action as a (a.action)}
            <li><button type="button" class="linkbtn mono" title={TEXT.filterAction(a.action)} onclick={() => change({ action: a.action })}>{a.action}</button> {formatInt(a.tasks)} <span class="muted">({TEXT.maxRun} {formatDuration(a.max_running_ms)})</span></li>
          {/each}
        </ul>
      </div>
    </div>

    {#if data.rows.length === 0}
      <p class="state" data-testid="tasks-empty">{TEXT.empty}</p>
    {:else}
      <div class="scroll">
        <table use:resizableTable={{ id: 'tasks' }} aria-label={TEXT.table} data-testid="tasks-table">
          <thead>
            <tr>
              <SortTh label={TEXT.cols.node} key="node" sort={q.sort} dir={q.dir} onsort={sortBy} />
              <SortTh label={TEXT.cols.action} key="action" sort={q.sort} dir={q.dir} onsort={sortBy} />
              <SortTh label={TEXT.cols.description} key="description" sort={q.sort} dir={q.dir} onsort={sortBy} />
              <SortTh label={TEXT.cols.running} key="running" kind="number" sort={q.sort} dir={q.dir} onsort={sortBy} />
              <SortTh label={TEXT.cols.parent} key="parent" sort={q.sort} dir={q.dir} onsort={sortBy} />
              <SortTh label={TEXT.cols.opaque} key="opaque" sort={q.sort} dir={q.dir} onsort={sortBy} />
              <SortTh label={TEXT.cols.cancellable} key="cancellable" sort={q.sort} dir={q.dir} onsort={sortBy} />
              <SortTh label={TEXT.cols.actions} exempt="Buttons that cancel one task, not data" />
            </tr>
          </thead>
          <tbody>
            {#each data.rows as r (r.id)}
              <tr data-testid="tasks-row" data-id={r.id}>
                <td><EntityLink cluster={ctx.id} kind="node" name={r.node} /></td>
                <td class="mono">{r.action}</td>
                <td class="desc" title={r.description ?? ''}>{truncate(r.description) || TEXT.none}</td>
                <td class="num">{formatDuration(r.running_ms)}</td>
                <td class="mono">
                  {#if r.parent_id}<button type="button" class="linkbtn" title={TEXT.filterParent(r.parent_id)} onclick={() => change({ parent: r.parent_id ?? '' })}>{r.parent_id}</button>{:else}{TEXT.none}{/if}
                  {#if r.children > 0}
                    <button type="button" class="badge" title={TEXT.filterParent(r.id)} onclick={() => change({ parent: r.id })} data-testid="tasks-children">{childrenLabel(r.children)}</button>
                  {/if}
                </td>
                <td class="mono">{r.opaque_id ?? TEXT.none}</td>
                <td>{r.cancellable ? TEXT.yes : TEXT.no}</td>
                <td>
                  {#if r.cancellable}
                    <button type="button" class="mini danger" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.cancelTitle(r.id)} onclick={() => { dialogError = null; target = r; }} data-testid="task-cancel">{TEXT.cancel}</button>
                  {:else}
                    <span class="muted" title={TEXT.notCancellable}>{TEXT.none}</span>
                  {/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="pager" role="group" aria-label={TEXT.pagerLabel}>
        <button type="button" onclick={() => page(-1)} disabled={q.offset === 0 || loading}>{TEXT.prev}</button>
        <span role="status" data-testid="pager-range">{pageRange(data.offset, data.rows.length, data.total)}</span>
        <span class="muted">{pageLabel(data.offset, data.total, q.limit)}</span>
        <button type="button" onclick={() => page(1)} disabled={data.offset + data.rows.length >= data.total || loading}>{TEXT.next}</button>
        <label class="perpage">{TEXT.perPage}
          <select value={q.limit} onchange={(e) => setPageSize(e.currentTarget.value)} data-testid="page-size">
            {#each PAGE_SIZES as n (n)}<option value={n}>{n}</option>{/each}
          </select>
        </label>
        <AccessReason action="tasks.cancel" />
      </div>
    {/if}
  {/if}
</div>

{#if target}
  {@const t = target}
  <ConfirmDialog title={TEXT.dialogTitle} tone="danger" confirmLabel={busy ? TEXT.working : TEXT.confirm} cancelLabel={TEXT.keep} {busy} error={dialogError} confirmDisabled={dialogGate.disabled} confirmDescribedby={dialogGate.describedby} confirmTitle={dialogGate.reason} onconfirm={() => void cancel(t)} oncancel={() => (target = null)}>
    {#snippet reason()}<AccessReason action="tasks.cancel" suffix="dialog" align="end" />{/snippet}
    <dl class="facts" data-testid="cancel-facts">
      <dt>Task</dt><dd class="mono">{t.id}</dd>
      <dt>Node</dt><dd>{t.node}</dd>
      <dt>Action</dt><dd class="mono">{t.action}</dd>
      <dt>Running time</dt><dd>{formatDuration(t.running_ms)}</dd>
      {#if t.description}<dt>Description</dt><dd class="mono desc-full">{truncate(t.description, 300)}</dd>{/if}
    </dl>
    <p class="text">{TEXT.body}</p>
    <p class="text">This request will be sent:</p>
    <EsRequestView request={{ method: 'POST', path: cancelEsPath(t.id), body: '' }} testid="task-cancel-request" />
  </ConfirmDialog>
{/if}

<style>
  .panel {
    display: flex;
    flex-direction: column;
  }
  .chips {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
    padding: 8px 16px 0;
  }
  .chip {
    border-radius: 14px;
    padding: 2px 12px;
  }
  .chip.on {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
  .short {
    width: 5.5em;
  }
  .sums {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(260px, 1fr));
    gap: 8px 24px;
    padding: 4px 16px 8px;
  }
  .sums h2 {
    margin: 0 0 2px;
    font-size: 13px;
    color: var(--text-muted);
  }
  .sums ul {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 9em;
    overflow: auto;
  }
  .muted {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .desc {
    max-width: 28em;
    overflow-wrap: anywhere;
    font-family: var(--mono);
    font-size: 12px;
  }
  .badge {
    /* The global .badge is a filled red label; this is a plain chip button. */
    background: transparent;
    color: var(--text);
    border: 1px solid var(--border);
    margin-left: 6px;
    padding: 0 8px;
    font-size: 12px;
    border-radius: 10px;
    line-height: 18px;
  }
  .facts {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 2px 12px;
    margin: 0 0 8px;
  }
  .facts dt {
    color: var(--text-muted);
  }
  .facts dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .desc-full {
    max-height: 7em;
    overflow: auto;
    font-size: 12px;
  }
  .text {
    margin: 0 0 6px;
  }
  @media (max-width: 700px) {
    .chips,
    .sums {
      padding-left: 8px;
      padding-right: 8px;
    }
  }
  .scroll {
    overflow-x: auto;
  }
</style>
