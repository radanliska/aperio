<script lang="ts">
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import { debug } from '../lib/debug.svelte';
  import { EM_DASH, formatBytes, formatDateTime, formatInt, formatMmSs } from '../lib/format';
  import Hint from './Hint.svelte';

  const TEXT = {
    title: 'Diagnostics',
    intro:
      'Extended debug mode records what this server and this browser do while you reproduce a problem, so the result can be attached to a bug report. It is off by default and costs nothing while it is off.',
    statusHeading: 'Status',
    state: 'Extended debug mode',
    off: 'Off',
    on: (level: string) => `On (${level})`,
    since: 'Switched on',
    autoOff: 'Automatic switch-off in',
    autoOffNever: 'never',
    buffer: 'Server buffer',
    bufferValue: (events: string, bytes: string, mb: number) => `${events} events, ${bytes} of ${mb} MB`,
    dropped: 'Dropped events',
    droppedHint: 'Events pushed out of the server buffer because it was full (the newest are kept). Raise debug.buffer_mb to keep more.',
    browser: 'Browser events held by the server',
    uptime: 'Server uptime',
    version: 'Server version',
    loading: 'Loading the debug status…',
    loadFailed: 'The debug status is not available on this server.',
    retry: 'Retry',
    offHint: 'Extended debug mode is off, so there is nothing to show here yet.',
    offHowTo: 'Press Ctrl+K (Cmd+K on a Mac) and choose "Switch on debug mode", or start the server with debug enabled ([debug] enabled in the configuration, APERIO_DEBUG, or --debug). This screen is listed in the navigation while debug mode is on.',
    offFixed: 'Switching it on from the browser is disabled on this server (debug.allow_runtime_toggle is false). Start the server with debug enabled ([debug] enabled in the configuration, APERIO_DEBUG, or --debug).',
    controlsHeading: 'Switch',
    level: 'Level',
    levelDebug: 'debug: requests, calls to Elasticsearch, phases',
    levelTrace: 'trace: everything of debug plus more detail',
    switchOn: 'Switch on',
    switchOff: 'Switch off',
    working: 'Working…',
    toggleBlocked: 'Switching debug mode on or off from here is disabled on this server (debug.allow_runtime_toggle is false). Ask the administrator, or restart the server with --debug.',
    levelHint: 'trace records more events and fills the buffer faster. Use debug first.',
    bundleHeading: 'Diagnostic bundle',
    download: 'Download diagnostic bundle',
    downloading: 'Preparing the bundle…',
    bundleText:
      'One JSON file with a summary, the events of the server, and the events of this browser. Attach it to a bug report, and glance through it first: it is plain text. Download it before you switch debug mode off, because switching off drops everything that was recorded.',
    collectedHeading: 'What is collected',
    collected: [
      'timings and statuses of requests and of calls to Elasticsearch',
      'route and endpoint names, counts, and the phases of the snapshot refresh',
      'authentication steps, without credentials',
      'error types and truncated Elasticsearch error reasons',
      'the configuration with every secret removed',
      'browser-side errors and API timings',
    ],
    neverHeading: 'What is never collected',
    never: [
      'passwords, cookies, Authorization headers, session keys, and connection tokens',
      'login request bodies',
      'Elasticsearch response bodies, other than a truncated error reason',
      'document contents',
      'index names in routes (they are replaced by *)',
    ],
    whereHeading: 'Where the data goes',
    where:
      'It stays in memory on the server, it is written to the server log (stderr) while debug mode is on, and it is dropped when debug mode is switched off. Nothing is sent anywhere else, and this browser keeps nothing on disk.',
  } as const;

  let pick = $state<'debug' | 'trace' | null>(null);
  /** The level the selector shows: the one in force while on, else the pick (default: the configured level). */
  const level = $derived(debug.status?.enabled ? (debug.status.level === 'trace' ? 'trace' : 'debug') : (pick ?? debug.defaultLevel));

  $effect(() => {
    untrack(() => void debug.load());
    return debug.startTicker();
  });

  const status = $derived(debug.status);
  const remaining = $derived(debug.remainingSeconds);
  const canToggle = $derived(status?.allow_runtime_toggle ?? false);
  const errorText = $derived(debug.error === null ? null : debug.error instanceof Error ? debug.error.message : 'The request failed.');

  async function toggle() {
    if (!status) return;
    await debug.setEnabled(!status.enabled, level);
  }
</script>

<main class="diag" data-testid="diagnostics">
  <div class="page">
    <h2>{TEXT.title}</h2>
    <p class="lead">{TEXT.intro}</p>

    {#if !status}
      {#if debug.loading}
        <div class="muted"><Loading text={TEXT.loading} /></div>
      {:else}
        <p class="muted" data-testid="diag-unavailable">{TEXT.loadFailed}</p>
        {#if errorText}<p class="muted small">{errorText}</p>{/if}
        <button type="button" onclick={() => void debug.load()}>{TEXT.retry}</button>
      {/if}
    {:else}
      <section aria-labelledby="diag-status-h">
        <h3 id="diag-status-h">{TEXT.statusHeading}</h3>
        <dl class="grid" data-testid="diag-status" data-state={status.enabled ? 'on' : 'off'} data-level={status.level}>
          <dt>{TEXT.state}</dt>
          <dd data-testid="diag-state">
            <strong class:on={status.enabled}>{status.enabled ? TEXT.on(status.level) : TEXT.off}</strong>
          </dd>
          {#if status.enabled}
            <dt>{TEXT.since}</dt>
            <dd data-testid="diag-since">{formatDateTime(status.started_at)}</dd>
            <dt>{TEXT.autoOff}</dt>
            <dd data-testid="diag-remaining">{remaining === null ? TEXT.autoOffNever : formatMmSs(remaining)}</dd>
          {/if}
          <dt>{TEXT.buffer}</dt>
          <dd data-testid="diag-buffer">{TEXT.bufferValue(formatInt(status.buffer_events), formatBytes(status.buffer_bytes), status.buffer_mb)}</dd>
          <dt>
            {TEXT.dropped}<Hint text={TEXT.droppedHint} label="About dropped events" />
          </dt>
          <dd data-testid="diag-dropped">{formatInt(status.dropped_events)}</dd>
          <dt>{TEXT.browser}</dt>
          <dd data-testid="diag-browser-events">{formatInt(status.browser_events)}</dd>
          <dt>{TEXT.version}</dt>
          <dd>{status.version || EM_DASH}</dd>
        </dl>
      </section>

      {#if !status.enabled}
        <section class="note" data-testid="diag-off-hint">
          <p><strong>{TEXT.offHint}</strong></p>
          <p class="small">{canToggle ? TEXT.offHowTo : TEXT.offFixed}</p>
        </section>
      {:else}
      <section aria-labelledby="diag-switch-h">
        <h3 id="diag-switch-h">{TEXT.controlsHeading}</h3>
        <div class="controls">
          <label class="level">
            <span>{TEXT.level}<Hint text={TEXT.levelHint} label="About the level" /></span>
            <select
              aria-label={TEXT.level}
              data-testid="diag-level"
              disabled={!canToggle || debug.busy || status.enabled}
              value={level}
              onchange={(e) => (pick = e.currentTarget.value === 'trace' ? 'trace' : 'debug')}
            >
              <option value="debug">{TEXT.levelDebug}</option>
              <option value="trace">{TEXT.levelTrace}</option>
            </select>
          </label>
          <button
            type="button"
            class:primary={!status.enabled}
            data-testid="diag-toggle"
            disabled={!canToggle || debug.busy}
            onclick={() => void toggle()}
          >
            {debug.busy ? TEXT.working : status.enabled ? TEXT.switchOff : TEXT.switchOn}
          </button>
        </div>
        {#if !canToggle}
          <p class="note" data-testid="diag-readonly-note">{TEXT.toggleBlocked}</p>
        {/if}
      </section>
      {/if}
    {/if}

    {#if status && errorText}
      <p class="error" role="alert" data-testid="diag-error">{errorText}</p>
    {/if}

    <section aria-labelledby="diag-bundle-h">
      <h3 id="diag-bundle-h">{TEXT.bundleHeading}</h3>
      <p class="small">{TEXT.bundleText}</p>
      <button type="button" data-testid="diag-download" disabled={debug.downloading} onclick={() => void debug.download()}>
        {debug.downloading ? TEXT.downloading : TEXT.download}
      </button>
    </section>

    <section class="explain" aria-labelledby="diag-collect-h">
      <h3 id="diag-collect-h">{TEXT.collectedHeading}</h3>
      <ul>
        {#each TEXT.collected as line (line)}<li>{line}</li>{/each}
      </ul>
      <h3>{TEXT.neverHeading}</h3>
      <ul>
        {#each TEXT.never as line (line)}<li>{line}</li>{/each}
      </ul>
      <h3>{TEXT.whereHeading}</h3>
      <p class="small">{TEXT.where}</p>
    </section>
  </div>
</main>

<style>
  .diag {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .page {
    max-width: 720px;
    width: 100%;
    margin: 0 auto;
    padding: 24px 16px 48px;
    display: flex;
    flex-direction: column;
    gap: 18px;
  }
  .lead {
    margin: 0;
    color: var(--text-muted);
  }
  section {
    padding: 14px 16px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  h3 {
    margin: 0 0 8px;
    font-size: 13px;
    color: var(--text-muted);
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }
  section > h3:not(:first-child) {
    margin-top: 14px;
  }
  .grid {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 6px 18px;
    margin: 0;
  }
  .grid dt {
    color: var(--text-muted);
  }
  .grid dd {
    margin: 0;
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }
  strong.on {
    color: var(--error);
  }
  .controls {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    gap: 12px;
  }
  .level {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
    color: var(--text-muted);
    min-width: 0;
    max-width: 100%;
  }
  .level select {
    max-width: 100%;
  }
  .note {
    margin: 10px 0 0;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface-2);
  }
  .error {
    margin: 0;
    padding: 8px 10px;
    border: 1px solid var(--error);
    border-radius: 6px;
    color: var(--error);
    background: color-mix(in srgb, var(--error) 10%, var(--surface));
  }
  .muted {
    margin: 0;
    color: var(--text-muted);
  }
  .small {
    margin: 0 0 10px;
    font-size: 13px;
  }
  .explain ul {
    margin: 0 0 6px;
    padding-left: 20px;
  }
  .explain .small {
    margin-bottom: 0;
  }
  @media (max-width: 480px) {
    .grid {
      grid-template-columns: 1fr;
      gap: 2px;
    }
    .grid dd {
      margin-bottom: 8px;
    }
  }
</style>
