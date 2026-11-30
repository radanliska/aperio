<script lang="ts">
  import type { IndexAction } from '../api-types/IndexAction';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { describeOpError, needsConfirm, opDef, buildOpRequest, confirmPhrase, parseMaxSegments, previewTarget, runOp, selectionCount, type OpErrorInfo, type OpOutcome, type OpProgress } from '../lib/ops';
  import type { Selection, SelectionStore } from '../lib/selection.svelte';
  import { access } from '../lib/access.svelte';
  import { forbiddenGroups, opActionId } from '../lib/accessSelection';
  import { fetchIndexWindow } from '../lib/windows';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import OpRunDialog from './OpRunDialog.svelte';

  type Phase = 'idle' | 'confirm' | 'running' | 'done' | 'error';

  interface Props {
    ctx: ClusterContext;
    /** Cleared after a filter run or a delete (the selection is stale then); re-counted after a 409. */
    sel?: SelectionStore | undefined;
    /** `idle` while no dialog is open and nothing runs. */
    phase?: Phase;
  }

  let { ctx, sel, phase = $bindable('idle') }: Props = $props();

  /** What the dialogs are about: copied when the user clicked, so later selection changes do not matter. */
  let action = $state<IndexAction>('refresh');
  let snapshot = $state.raw<Selection>({ mode: 'names', names: new Set() });
  let maxSegments = $state('');
  let expunge = $state(false);
  let progress = $state<OpProgress>({ done: 0, total: 0, failed: 0 });
  let outcome = $state.raw<OpOutcome | null>(null);
  let errorInfo = $state.raw<OpErrorInfo | null>(null);
  let controller: AbortController | undefined;

  const def = $derived(opDef(action));
  const preview = $derived(previewTarget(snapshot, 10));
  const phrase = $derived(confirmPhrase(action, snapshot));
  const segments = $derived(parseMaxSegments(maxSegments));

  /**
   * Starts `a` on `target` (a copy is taken, so later selection changes do not matter): asks for
   * confirmation where the rules of `needsConfirm` say so, then runs the operation. `preset` fills the
 * parameters of the confirmation (the advisor starts a force merge with `maxSegments: '1'`).
   */
  export function start(a: IndexAction, target: Selection, preset?: { maxSegments?: string }) {
    if (phase !== 'idle') return;
    if (target.mode === 'names' ? target.names.size === 0 : target.count === 0) return;
    action = a;
    const v = target;
    snapshot = v.mode === 'names' ? { mode: 'names', names: new Set(v.names) } : { ...v, filter: { ...v.filter } };
    maxSegments = preset?.maxSegments ?? '';
    expunge = false;
    if (needsConfirm(a, snapshot)) phase = 'confirm';
    else void execute();
  }

  async function execute() {
    let params: { max_num_segments?: number | undefined; only_expunge_deletes?: boolean } | undefined;
    if (action === 'forcemerge') {
      const s = parseMaxSegments(maxSegments);
      if (!s.ok) return;
      params = { max_num_segments: s.value, only_expunge_deletes: expunge };
    }
    let req;
    try {
      req = buildOpRequest(action, snapshot, params);
    } catch (e) {
      errorInfo = describeOpError(e);
      phase = 'error';
      return;
    }
    phase = 'running';
    progress = { done: 0, total: selectionCount(snapshot), failed: 0 };
    outcome = null;
    errorInfo = null;
    controller = new AbortController();
    const mine = controller;
    try {
      outcome = await runOp(ctx.apiBase, req, (p) => (progress = p), mine.signal);
      phase = 'done';
      afterRun();
    } catch (e) {
      errorInfo = describeOpError(e);
      phase = 'error';
      if (errorInfo.kind === 'conflict') void refreshSelectionCount();
    } finally {
      if (controller === mine) controller = undefined;
    }
  }

  /** The server changed things (or may have): refresh the summary and every list on screen. */
  function afterRun() {
    // Indices that refused the operation with a 403 inside the stream are greyed out from now on.
    if (outcome?.status === 'finished') {
      for (const g of forbiddenGroups(outcome.failed)) access.learnFailure(opActionId(action), g.names, 403, g.message);
    }
    // A selection by filter or of deleted indices is stale now; the user selects again.
    if (snapshot.mode === 'filter' || action === 'delete') sel?.clear();
    void ctx.refreshNow();
  }

  /** After a 409: the filter selection must carry the count that is true now. */
  async function refreshSelectionCount() {
    if (snapshot.mode !== 'filter' || !sel) return;
    const f = snapshot.filter;
    try {
      const w = await fetchIndexWindow(ctx.apiBase)(
        {
          sort: 'name',
          dir: 'asc',
          q: f.q ?? '',
          shardState: f.shard_state ? f.shard_state.split(',') : [],
          health: f.health ? f.health.split(',') : [],
          status: f.status ? f.status.split(',') : [],
        },
        0,
        1,
        new AbortController().signal,
      );
      if (w.matched > 0) sel.selectAllMatching(f, w.matched);
      else sel.clear();
      void ctx.refreshNow();
    } catch {
      /* the list refresh will show the problem */
    }
  }

  function cancelRun() {
    controller?.abort();
  }

  function close() {
    phase = 'idle';
    outcome = null;
    errorInfo = null;
  }
</script>

{#if phase === 'confirm'}
  <ConfirmDialog
    title="{def.verb} {preview.countText}?"
    tone={def.destructive ? 'danger' : def.action === 'forcemerge' ? 'warn' : 'normal'}
    confirmLabel={def.destructive ? `${def.label} ${preview.countText}` : `${def.label}`}
    {phrase}
    confirmDisabled={action === 'forcemerge' && !segments.ok}
    onconfirm={() => void execute()}
    oncancel={close}
  >
    <p class="lead">
      {def.verb}
      <strong>{preview.countText}</strong>{#if preview.filterText} where {preview.filterText}{/if}.
    </p>
    {#if preview.names.length > 0}
      <ul class="names" data-testid="confirm-names">
        {#each preview.names as n (n)}<li>{n}</li>{/each}
        {#if preview.more > 0}<li class="more">and {preview.more.toLocaleString('en-US')} more</li>{/if}
      </ul>
    {/if}
    {#if snapshot.mode === 'filter'}
      <p class="note">
        The server resolves the filter again when you confirm and refuses to run if the number of matching indices
        is not exactly {preview.countText}.
      </p>
    {/if}
    {#if def.warning}
      <p class="warning" class:danger={def.destructive}>{def.warning}</p>
    {/if}
    {#if action === 'forcemerge'}
      <div class="params">
        <label>
          <span>Max segments (optional)</span>
          <input type="text" inputmode="numeric" bind:value={maxSegments} placeholder="Elasticsearch default" aria-label="Max number of segments" />
        </label>
        {#if !segments.ok}<span class="invalid" role="alert">{segments.message}</span>{/if}
        <label class="check">
          <input type="checkbox" bind:checked={expunge} />
          <span>Only expunge deletes</span>
        </label>
      </div>
    {/if}
  </ConfirmDialog>
{:else if phase === 'running' || phase === 'done' || phase === 'error'}
  <OpRunDialog
    {def}
    countText={preview.countText}
    {phase}
    {progress}
    {outcome}
    error={errorInfo}
    oncancel={cancelRun}
    onclose={close}
  />
{/if}

<style>
  .lead {
    margin: 0;
  }
  .names {
    margin: 0;
    padding: 6px 10px 6px 26px;
    max-height: 190px;
    overflow: auto;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 4px;
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .names .more {
    list-style: none;
    margin-left: -16px;
    font-family: var(--font);
    color: var(--text-muted);
  }
  .note {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .warning {
    margin: 0;
    padding: 8px 10px;
    border-left: 3px solid var(--warn);
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
    font-size: 13px;
  }
  .warning.danger {
    border-left-color: var(--error);
    background: color-mix(in srgb, var(--error) 10%, var(--surface));
  }
  .params {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .params label {
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .params label.check {
    flex-direction: row;
    align-items: center;
    gap: 8px;
  }
  .invalid {
    color: var(--error);
    font-size: 13px;
  }
</style>
