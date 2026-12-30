<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import Loading from './Loading.svelte';
  // One index in full: the explain information and the actions on it. Opens beside the table. Retry is only
  // enabled for a failed step; Move to a step starts from the current step; Remove and Assign change who
  // manages the index. Every write goes through the review step.
  import type { IlmIndexDetail } from '../api-types/IlmIndexDetail';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { EM_DASH, formatDateTime } from '../lib/format';
  import { assignWrite, currentStep, moveWrite, removeWrite, retryWrite, type IlmWrite } from '../lib/ilm';
  import { clusterHash } from '../lib/route';
  import AccessReason from './AccessReason.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';
  import IlmAssignDialog from './IlmAssignDialog.svelte';
  import IlmMoveDialog from './IlmMoveDialog.svelte';
  import IlmReview from './IlmReview.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    label: (i: string) => `ILM details of ${i}`,
    close: 'Close',
    closeLabel: 'Close the details',
    reload: 'Reload',
    loading: 'Loading the index state…',
    reloading: 'Reloading…',
    openIndex: 'Open the index',
    unmanaged: 'This index has no lifecycle policy. Nothing moves it through phases or deletes it.',
    facts: {
      policy: 'Policy',
      phase: 'Phase',
      action: 'Action',
      step: 'Step',
      age: 'Age',
      phaseTime: 'In this phase since',
      retryable: 'Retried by Elasticsearch',
      retries: 'Retries so far',
    },
    hints: {
      phase: 'The phase of the policy the index is in now: new (not started), hot, warm, cold, frozen, delete, or completed. Each phase starts when the index is old enough (min_age).',
      action: 'The lifecycle action that is running in the phase, for example rollover, migrate, shrink, forcemerge, or delete. complete means the phase has nothing left to do.',
      step: 'The step inside the action. check-... steps wait for a condition, for example the rollover conditions or enough nodes in the tier. ERROR means the step failed and ILM stopped on this index until the problem is fixed and the step is retried.',
      age: 'Time since the date lifecycle ages count from: the rollover, or the creation of the index when it never rolled over. Phases start by this age.',
    },
    labels: { phase: 'About the phase', action: 'About the action', step: 'About the step', age: 'About the age' },
    failed: 'Failed step',
    failedHint: 'The step that went wrong. Fix the cause (for example a missing rollover alias or too few nodes in the tier), then retry the step. Elasticsearch retries some errors by itself.',
    failedHintLabel: 'About the failed step',
    reason: 'Reason',
    yes: 'yes',
    no: 'no',
    explain: 'Explain output',
    retry: 'Retry',
    retryOff: 'Only a failed step can be retried.',
    move: 'Move to step…',
    remove: 'Remove policy',
    assign: (has: boolean) => (has ? 'Change policy…' : 'Assign policy…'),
    sent: 'Elasticsearch acknowledged the request.',
    jsonLabel: 'The explain output of Elasticsearch for the index',
  };

  interface Props {
    apiBase: string;
    clusterId: string;
    index: string;
    onclose: () => void;
    /** A write was acknowledged: the table behind the drawer reloads. */
    onchanged: () => void;
  }

  let { apiBase, clusterId, index, onclose, onchanged }: Props = $props();

  let detail = $state.raw<IlmIndexDetail | null>(null);
  let error = $state.raw<unknown>(null);
  let loading = $state(false);
  let notice = $state('');
  type Dialog = { kind: 'move' } | { kind: 'assign' } | { kind: 'review'; write: IlmWrite };
  let dialog = $state<Dialog | null>(null);
  let controller: AbortController | undefined;

  async function load() {
    controller?.abort();
    const c = new AbortController();
    controller = c;
    loading = true;
    try {
      const d = await api.get<IlmIndexDetail>(`${apiBase}/indices/${encodeURIComponent(index)}/ilm`, undefined, c.signal);
      if (c.signal.aborted) return;
      detail = d;
      error = null;
    } catch (e) {
      if (!c.signal.aborted) error = e;
    } finally {
      if (!c.signal.aborted) loading = false;
    }
  }

  $effect(() => {
    void index;
    detail = null;
    notice = '';
    void load();
    return () => controller?.abort();
  });

  // The four actions need the same index privilege: one sentence for all of them.
  const gate = $derived(access.gate('ilm.index', index));
  $effect(() => {
    void access.checkIndices([index]);
  });

  const s = $derived(detail?.summary ?? null);
  const step = $derived(s ? currentStep(s) : null);
  const json = $derived(detail ? JSON.stringify(detail.explain, null, 2) : '');

  let root = $state<HTMLElement>();

  /** Escape closes the drawer when focus is inside it and no dialog or editor handled the key. */
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape' && !dialog && !e.defaultPrevented && e.target instanceof Node && root?.contains(e.target)) onclose();
  }

  function sent() {
    dialog = null;
    notice = TEXT.sent;
    void load();
    onchanged();
  }
</script>

<svelte:window onkeydown={onKeydown} />

<aside class="drawer" bind:this={root} aria-label={TEXT.label(index)} data-testid="ilm-drawer">
  <header>
    <h2 class="mono" title={index}>{index}</h2>
    <a href={entityHref(clusterId, 'index', index)} data-testid="ilm-drawer-open-index">{TEXT.openIndex}</a>
    <button type="button" onclick={() => void load()} disabled={loading}>{loading ? TEXT.reloading : TEXT.reload}</button>
    <button type="button" onclick={onclose} aria-label={TEXT.closeLabel} data-testid="ilm-drawer-close">{TEXT.close}</button>
  </header>

  {#if notice}<p class="notice" role="status" data-testid="ilm-drawer-notice">{notice}</p>{/if}
  {#if error}
    <ErrorView {error} compact onretry={() => void load()} />
  {:else if !s}
    <div class="muted"><Loading text={TEXT.loading} /></div>
  {:else}
    {#if !s.managed}
      <p class="muted" data-testid="ilm-drawer-unmanaged">{TEXT.unmanaged}</p>
    {:else}
      <dl class="facts" data-testid="ilm-drawer-facts">
        <div><dt>{TEXT.facts.policy}</dt><dd class="mono">{s.policy ?? EM_DASH}</dd></div>
        <div>
          <dt>{TEXT.facts.phase}<Hint text={TEXT.hints.phase} label={TEXT.labels.phase} /></dt>
          <dd data-testid="ilm-drawer-phase">{s.phase ?? EM_DASH}</dd>
        </div>
        <div>
          <dt>{TEXT.facts.action}<Hint text={TEXT.hints.action} label={TEXT.labels.action} /></dt>
          <dd class="mono" data-testid="ilm-drawer-action">{s.action ?? EM_DASH}</dd>
        </div>
        <div>
          <dt>{TEXT.facts.step}<Hint text={TEXT.hints.step} label={TEXT.labels.step} /></dt>
          <dd class="mono" class:bad={s.failed} data-testid="ilm-drawer-step">{s.step ?? EM_DASH}</dd>
        </div>
        <div>
          <dt>{TEXT.facts.age}<Hint text={TEXT.hints.age} label={TEXT.labels.age} /></dt>
          <dd>{s.age ?? EM_DASH}</dd>
        </div>
        <div><dt>{TEXT.facts.phaseTime}</dt><dd>{s.phase_time_ms === null ? EM_DASH : formatDateTime(s.phase_time_ms)}</dd></div>
      </dl>
      {#if s.failed}
        <section class="fail" role="alert" data-testid="ilm-drawer-failed">
          <h3>{TEXT.failed}<Hint text={TEXT.failedHint} label={TEXT.failedHintLabel} /></h3>
          <p class="mono">{s.failed_step ?? EM_DASH}</p>
          <p><strong>{TEXT.reason}:</strong> <span data-testid="ilm-drawer-reason">{s.reason ?? EM_DASH}</span></p>
          <p class="muted">
            {TEXT.facts.retryable}: {s.retryable === null ? EM_DASH : s.retryable ? TEXT.yes : TEXT.no}.
            {TEXT.facts.retries}: {s.retry_count ?? EM_DASH}.
          </p>
        </section>
      {/if}
    {/if}

    <div class="acts" role="group" aria-label="Actions">
      <button
        type="button"
        onclick={() => (dialog = { kind: 'review', write: retryWrite(index) })}
        disabled={gate.disabled || !s.failed}
        aria-describedby={gate.describedby}
        title={gate.reason ?? (s.failed ? '' : TEXT.retryOff)}
        data-testid="ilm-act-retry">{TEXT.retry}</button
      >
      <button
        type="button"
        onclick={() => (dialog = { kind: 'move' })}
        disabled={gate.disabled || !step}
        aria-describedby={gate.describedby}
        title={gate.reason}
        data-testid="ilm-act-move">{TEXT.move}</button
      >
      <button
        type="button"
        class="danger"
        onclick={() => (dialog = { kind: 'review', write: removeWrite(index) })}
        disabled={gate.disabled || !s.managed}
        aria-describedby={gate.describedby}
        title={gate.reason}
        data-testid="ilm-act-remove">{TEXT.remove}</button
      >
      <button
        type="button"
        onclick={() => (dialog = { kind: 'assign' })}
        disabled={gate.disabled}
        aria-describedby={gate.describedby}
        title={gate.reason}
        data-testid="ilm-act-assign">{TEXT.assign(s.managed)}</button
      >
      <AccessReason action="ilm.index" scope={index} />
    </div>

    {#if s.managed}
      <details class="raw">
        <summary>{TEXT.explain}</summary>
        <JsonEditor value={json} readOnly ariaLabel={TEXT.jsonLabel} height="16rem" testid="ilm-drawer-json" />
      </details>
    {/if}
  {/if}
</aside>

{#if dialog?.kind === 'move' && step}
  <IlmMoveDialog
    {index}
    current={step}
    onreview={(body) => (dialog = { kind: 'review', write: moveWrite(index, body) })}
    oncancel={() => (dialog = null)}
  />
{:else if dialog?.kind === 'assign'}
  <IlmAssignDialog
    {apiBase}
    {index}
    current={s?.policy ?? null}
    onreview={(policy, alias) => (dialog = { kind: 'review', write: assignWrite(index, policy, alias) })}
    oncancel={() => (dialog = null)}
  />
{:else if dialog?.kind === 'review'}
  <IlmReview {apiBase} write={dialog.write} onsent={sent} oncancel={() => (dialog = null)} />
{/if}

<style>
  .drawer {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    width: min(460px, 100%);
    z-index: 20;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    overflow: auto;
    background: var(--surface);
    border-left: 1px solid var(--border);
    box-shadow: -6px 0 18px rgba(0, 0, 0, 0.15);
  }
  header {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  h2 {
    flex: 1 1 100%;
    margin: 0;
    font-size: 15px;
    overflow-wrap: anywhere;
  }
  h3 {
    margin: 0 0 4px;
    font-size: 14px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--text-muted);
    margin: 0;
    font-size: 13px;
  }
  .notice {
    margin: 0;
    padding: 6px 10px;
    border: 1px solid var(--ok);
    border-radius: 4px;
    background: color-mix(in srgb, var(--ok) 14%, var(--surface));
  }
  .facts {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px 12px;
    margin: 0;
  }
  dt {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  dd {
    margin: 0;
  }
  .bad {
    color: var(--error);
    font-weight: 700;
  }
  .fail {
    padding: 8px 10px;
    border: 1px solid var(--error);
    border-radius: 4px;
    background: color-mix(in srgb, var(--error) 10%, var(--surface));
  }
  .fail p {
    margin: 2px 0;
    overflow-wrap: anywhere;
  }
  .acts {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .danger:not(:disabled) {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  .raw summary {
    cursor: pointer;
    margin-bottom: 6px;
  }
</style>
