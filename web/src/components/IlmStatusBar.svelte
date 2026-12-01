<script lang="ts">
  // The global ILM status at the top of the screen: RUNNING, STOPPING, or STOPPED as a colored badge
  // (never color alone: the word and a symbol say it too) and the Start and Stop buttons. Both open the
  // review step; the explanation of what stopping means is in the dialog and in the hint here.
  import { access } from '../lib/access.svelte';
  import { canStart, canStop, modeTone } from '../lib/ilm';
  import AccessReason from './AccessReason.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    label: 'Index lifecycle management',
    unknown: 'unknown',
    start: 'Start ILM',
    stop: 'Stop ILM',
    hint: 'ILM is the cluster-wide switch for index lifecycle management. While it is STOPPED, no policy moves any index to its next phase and no lifecycle action runs. STOPPING means running actions are finishing first. Stopping is for maintenance, for example before a rolling restart or an upgrade.',
    hintLabel: 'About the ILM status',
    symbol: { ok: '●', warn: '◐', off: '■', unknown: '?' },
    problem: (m: string) => `The status could not be read: ${m}`,
    refresh: 'Refresh',
  };

  interface Props {
    mode: string | null;
    problem?: string;
    onstart: () => void;
    onstop: () => void;
  }

  let { mode, problem = '', onstart, onstop }: Props = $props();
  const tone = $derived(modeTone(mode));
  // Start and Stop need the same privilege: one sentence for both.
  const gate = $derived(access.gate('ilm.operate'));
</script>

<div class="bar" data-testid="ilm-status-bar">
  <span class="label">{TEXT.label}</span>
  <span class="badge {tone}" role="status" aria-live="polite" data-testid="ilm-mode" data-mode={mode ?? ''}>
    <span class="sym" aria-hidden="true">{TEXT.symbol[tone]}</span>{mode ?? TEXT.unknown}
  </span>
  <Hint text={TEXT.hint} label={TEXT.hintLabel} />
  <span class="spacer"></span>
  <button
    type="button"
    onclick={onstart}
    disabled={gate.disabled || !canStart(mode)}
    aria-describedby={gate.describedby}
    title={gate.reason}
    data-testid="ilm-start">{TEXT.start}</button
  >
  <button
    type="button"
    class="stop"
    onclick={onstop}
    disabled={gate.disabled || !canStop(mode)}
    aria-describedby={gate.describedby}
    title={gate.reason}
    data-testid="ilm-stop">{TEXT.stop}</button
  >
  <AccessReason action="ilm.operate" align="end" />
  {#if problem}<span class="problem" role="alert" data-testid="ilm-status-problem">{TEXT.problem(problem)}</span>{/if}
</div>

<style>
  .bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .label {
    font-weight: 600;
  }
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 2px 12px;
    border-radius: 12px;
    border: 1px solid var(--border);
    font-weight: 700;
    letter-spacing: 0.04em;
    font-size: 13px;
  }
  .badge.ok {
    color: var(--ok-text);
    border-color: var(--ok);
    background: color-mix(in srgb, var(--ok) 14%, var(--surface));
  }
  .badge.warn {
    color: var(--warn-text);
    border-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 18%, var(--surface));
  }
  .badge.off {
    color: var(--error);
    border-color: var(--error);
    background: color-mix(in srgb, var(--error) 14%, var(--surface));
  }
  .spacer {
    flex: 1;
  }
  .stop:not(:disabled) {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  .problem {
    color: var(--error);
    overflow-wrap: anywhere;
  }
</style>
