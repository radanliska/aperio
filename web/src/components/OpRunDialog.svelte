<script lang="ts">
  import { onMount } from 'svelte';
  import { formatInt } from '../lib/format';
  import {
    failuresToText,
    summarizeOutcome,
    type OpDef,
    type OpErrorInfo,
    type OpOutcome,
    type OpProgress,
  } from '../lib/ops';

  interface Props {
    def: Pick<OpDef, 'label' | 'verb' | 'past'>;
    countText: string;
    phase: 'running' | 'done' | 'error';
    progress: OpProgress;
    outcome: OpOutcome | null;
    error: OpErrorInfo | null;
    /** Aborts the request. Batches that already finished stay applied. */
    oncancel: () => void;
    onclose: () => void;
  }

  let { def, countText, phase, progress, outcome, error, oncancel, onclose }: Props = $props();

  const MAX_LISTED = 200;
  let dialog = $state<HTMLDialogElement>();
  let copied = $state<'idle' | 'ok' | 'failed'>('idle');
  let opener: Element | null = null;

  const processed = $derived(progress.done + progress.failed);
  const pct = $derived(progress.total > 0 ? Math.min(100, Math.round((processed / progress.total) * 100)) : 0);
  const failures = $derived(outcome?.status === 'finished' ? outcome.failed : []);
  const summary = $derived(outcome ? summarizeOutcome(def, outcome) : '');

  onMount(() => {
    opener = document.activeElement;
    dialog?.showModal();
    return () => {
      if (dialog?.open) dialog.close();
      if (opener instanceof HTMLElement && document.contains(opener)) opener.focus();
    };
  });

  function onCancelEvent(e: Event) {
    e.preventDefault();
    if (phase !== 'running') onclose();
  }

  async function copy() {
    const text = failuresToText(failures);
    try {
      await navigator.clipboard.writeText(text);
      copied = 'ok';
    } catch {
      // Clipboard API unavailable (insecure context): fall back to a temporary textarea.
      try {
        const ta = document.createElement('textarea');
        ta.value = text;
        ta.style.position = 'fixed';
        ta.style.opacity = '0';
        document.body.appendChild(ta);
        ta.select();
        const ok = document.execCommand('copy');
        ta.remove();
        copied = ok ? 'ok' : 'failed';
      } catch {
        copied = 'failed';
      }
    }
  }
</script>

<dialog
  bind:this={dialog}
  class="run"
  aria-labelledby="run-title"
  oncancel={onCancelEvent}
  data-testid="op-run-dialog"
>
  <div class="inner">
    <h2 id="run-title">
      {#if phase === 'running'}{def.verb} {countText}&hellip;{:else if phase === 'error'}{def.label} failed{:else}{def.label}: result{/if}
    </h2>

    {#if phase === 'running'}
      <div
        class="bar"
        role="progressbar"
        aria-label="Progress"
        aria-valuemin="0"
        aria-valuemax={progress.total || 100}
        aria-valuenow={processed}
      >
        <div class="fill" style:width="{pct}%"></div>
      </div>
      <p class="numbers" aria-live="polite" data-testid="op-progress">
        <span><strong>{formatInt(progress.done)}</strong> done</span>
        <span>of <strong>{formatInt(progress.total)}</strong></span>
        <span class:bad={progress.failed > 0}><strong>{formatInt(progress.failed)}</strong> failed</span>
      </p>
      <p class="hint">
        Cancel stops starting new batches. Batches that already finished stay applied; there is no undo.
      </p>
      <div class="actions">
        <button type="button" onclick={oncancel} data-testid="op-cancel">Cancel</button>
      </div>
    {:else if phase === 'error' && error}
      <div class="error" role="alert" data-kind={error.kind}>
        <strong>{error.title}</strong>
        <span>{error.detail}</span>
        {#if error.privilege}<span>Missing privilege: <code>{error.privilege}</code></span>{/if}
      </div>
      <div class="actions">
        <button type="button" class="primary" onclick={onclose} data-testid="op-close">Close</button>
      </div>
    {:else}
      <p class="summary" role="status" data-testid="op-summary" class:bad={failures.length > 0 || outcome?.status !== 'finished'}>
        {summary}
      </p>
      {#if failures.length > 0}
        <div class="failures" data-testid="op-failures">
          <div class="frow head"><span>Index</span><span>Status</span><span>Reason</span></div>
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <div class="flist" tabindex="0" role="list" aria-label="Failed indices">
            {#each failures.slice(0, MAX_LISTED) as f (f.index)}
              <div class="frow" role="listitem">
                <span class="mono">{f.index}</span>
                <span>{f.status}</span>
                <span class="reason">{f.reason}</span>
              </div>
            {/each}
          </div>
          {#if failures.length > MAX_LISTED}
            <p class="hint">{formatInt(failures.length - MAX_LISTED)} more are not listed; copy gets all {formatInt(failures.length)}.</p>
          {/if}
        </div>
      {/if}
      <div class="actions">
        {#if failures.length > 0}
          <button type="button" onclick={copy} data-testid="op-copy">Copy failures</button>
          {#if copied === 'ok'}<span class="hint" role="status">Copied.</span>{/if}
          {#if copied === 'failed'}<span class="hint" role="status">Could not copy.</span>{/if}
        {/if}
        <span class="grow"></span>
        <button type="button" class="primary" onclick={onclose} data-testid="op-close">Close</button>
      </div>
    {/if}
  </div>
</dialog>

<style>
  dialog {
    width: min(680px, calc(100vw - 32px));
    max-height: calc(100vh - 48px);
    padding: 0;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.35);
    overflow: auto;
  }
  dialog::backdrop {
    background: rgba(10, 12, 16, 0.55);
  }
  .inner {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 18px 20px;
  }
  h2 {
    font-size: 17px;
  }
  .bar {
    height: 12px;
    border-radius: 6px;
    background: var(--bar-bg);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: var(--accent);
    transition: width 0.15s linear;
  }
  .numbers {
    display: flex;
    gap: 16px;
    margin: 0;
    font-variant-numeric: tabular-nums;
  }
  .bad {
    color: var(--error);
  }
  .hint {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .summary {
    margin: 0;
    font-weight: 600;
  }
  .error {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 10px 12px;
    border: 1px solid var(--error);
    border-radius: 4px;
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
    overflow-wrap: anywhere;
  }
  .error[data-kind='conflict'] {
    border-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
  }
  .failures {
    border: 1px solid var(--border);
    border-radius: 4px;
    overflow: hidden;
  }
  .flist {
    max-height: 260px;
    overflow: auto;
  }
  .frow {
    display: grid;
    grid-template-columns: minmax(120px, 1.2fr) 52px minmax(160px, 2fr);
    gap: 10px;
    padding: 4px 10px;
    border-top: 1px solid var(--row-border);
    font-size: 13px;
  }
  .frow.head {
    border-top: none;
    background: var(--surface-2);
    font-weight: 600;
    font-size: 12px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
  .reason {
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .grow {
    flex: 1;
  }
  .actions button {
    padding: 6px 16px;
  }
</style>
