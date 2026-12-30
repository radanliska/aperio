<script lang="ts">
  // The top of the Policies tab: the SLM operation mode as a colored badge (never color alone: the word and a symbol
  // say it too) with Start and Stop, the button that runs the retention now, and the statistics in one compact line.
  import type { SlmStats } from '../api-types/SlmStats';
  import { access } from '../lib/access.svelte';
  import { formatInt } from '../lib/format';
  import { canStart, canStop, modeTone } from '../lib/ilm';
  import AccessReason from './AccessReason.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    label: 'Snapshot lifecycle management',
    unknown: 'unknown',
    start: 'Start SLM',
    stop: 'Stop SLM',
    retention: 'Run retention now',
    retentionTitle: 'Delete the snapshots that no policy keeps any more, now',
    hint: 'SLM is the cluster-wide switch for snapshot lifecycle policies. While it is STOPPED, no policy takes a snapshot on its schedule and no retention rule deletes old snapshots. STOPPING means a running snapshot finishes first. Stopping is for maintenance, for example before an upgrade or while a repository is being moved.',
    hintLabel: 'About the SLM status',
    symbol: { ok: '●', warn: '◐', off: '■', unknown: '?' },
    unavailable: 'The status is not available to your account or this cluster.',
    statsLabel: 'Statistics since the cluster started',
    statsHint: 'Totals of the cluster since its master was last elected (Elasticsearch keeps them in memory): snapshots taken by policies, failed, deleted by retention, and how often the retention ran. The columns Taken and Failed of the table are per policy.',
    statsHintLabel: 'About the statistics',
    taken: 'taken',
    failed: 'failed',
    deleted: 'deleted',
    deletionFailures: 'deletion failures',
    retentionRuns: 'retention runs',
    retentionFailed: 'retention failed',
    timedOut: 'timed out',
  };

  interface Props {
    mode: string | null;
    stats: SlmStats | null;
    /** True when the status could not be read (not a scary error: a limited account sees this). */
    statusMissing?: boolean;
    onstart: () => void;
    onstop: () => void;
    onretention: () => void;
  }

  let { mode, stats, statusMissing = false, onstart, onstop, onretention }: Props = $props();
  const tone = $derived(modeTone(mode));
  const operate = $derived(access.gate('slm.operate'));
  const execute = $derived(access.gate('slm.execute'));

  const figures = $derived.by(() => {
    if (stats === null) return [];
    const f: { key: string; label: string; value: number | null; bad?: boolean }[] = [
      { key: 'taken', label: TEXT.taken, value: stats.total_snapshots_taken },
      { key: 'failed', label: TEXT.failed, value: stats.total_snapshots_failed, bad: true },
      { key: 'deleted', label: TEXT.deleted, value: stats.total_snapshots_deleted },
      { key: 'deletion-failures', label: TEXT.deletionFailures, value: stats.total_snapshot_deletion_failures, bad: true },
      { key: 'retention-runs', label: TEXT.retentionRuns, value: stats.retention_runs },
      { key: 'retention-failed', label: TEXT.retentionFailed, value: stats.retention_failed, bad: true },
      { key: 'timed-out', label: TEXT.timedOut, value: stats.retention_timed_out, bad: true },
    ];
    return f.filter((x) => x.value !== null);
  });
</script>

<div class="bar" data-testid="slm-status-bar">
  <span class="label">{TEXT.label}</span>
  <span class="badge {tone}" role="status" aria-live="polite" data-testid="slm-mode" data-mode={mode ?? ''}>
    <span class="sym" aria-hidden="true">{TEXT.symbol[tone]}</span>{mode ?? TEXT.unknown}
  </span>
  <Hint text={TEXT.hint} label={TEXT.hintLabel} />
  {#if statusMissing && mode === null}<span class="muted" data-testid="slm-status-missing">{TEXT.unavailable}</span>{/if}
  <span class="spacer"></span>
  <button type="button" onclick={onstart} disabled={operate.disabled || !canStart(mode)} aria-describedby={operate.describedby} title={operate.reason} data-testid="slm-start">{TEXT.start}</button>
  <button type="button" class="stop" onclick={onstop} disabled={operate.disabled || !canStop(mode)} aria-describedby={operate.describedby} title={operate.reason} data-testid="slm-stop">{TEXT.stop}</button>
  <AccessReason action="slm.operate" align="end" />
  <button type="button" class="stop" onclick={onretention} disabled={execute.disabled} aria-describedby={execute.describedby} title={execute.reason ?? TEXT.retentionTitle} data-testid="slm-retention">{TEXT.retention}</button>
  <AccessReason action="slm.execute" align="end" />
</div>
{#if figures.length > 0}
  <div class="stats" role="group" aria-label={TEXT.statsLabel} data-testid="slm-stats">
    {#each figures as f (f.key)}
      <span class="fig" class:bad={f.bad && (f.value ?? 0) > 0} data-testid="slm-stat-{f.key}"><strong>{formatInt(f.value)}</strong> {f.label}</span>
    {/each}
    <Hint text={TEXT.statsHint} label={TEXT.statsHintLabel} />
  </div>
{/if}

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
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .stats {
    display: flex;
    gap: 16px;
    align-items: center;
    flex-wrap: wrap;
    padding: 4px 16px;
    border-bottom: 1px solid var(--border);
    color: var(--text-muted);
    font-size: 13px;
    font-variant-numeric: tabular-nums;
  }
  .fig strong {
    color: var(--text);
  }
  .fig.bad strong {
    color: var(--error);
  }
</style>
