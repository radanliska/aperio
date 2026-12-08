<script lang="ts">
  // "Test connection": probes one target stage by stage (host name, connection, TLS, HTTP, account,
  // Elasticsearch identity, a minimal read) from the machine that runs Aperio, and shows one line
  // per stage with the first failure explained by the connection doctor. The target is a configured
  // cluster (or a `m.` token) or a typed address; an account is optional and used for this test only
  // (the server never keeps it). Nothing here stores or echoes a password.
  import { onDestroy } from 'svelte';
  import type { ConnectionTestRequest } from '../api-types/ConnectionTestRequest';
  import type { ConnectionTestResponse } from '../api-types/ConnectionTestResponse';
  import { api } from '../lib/api';
  import { STAGE_HELP, STAGE_LABEL, STATUS_LABEL, STATUS_MARK, msText, stageText, summaryText } from '../lib/connectionTest';
  import DiagnosisBlock from './DiagnosisBlock.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';

  interface Props {
    /** A configured cluster id or a `m.` token. Exactly one of `cluster` and `url`. */
    cluster?: string;
    /** A typed address. */
    url?: string;
    insecure?: boolean;
    caBundle?: string;
    /**
     * The account of a form that already has the fields (the cluster sign-in); the test then shows no
     * fields of its own. Empty values test without an account.
     */
    account?: () => { username: string; password: string };
    /** Heading of the block. */
    title?: string;
  }

  let { cluster, url, insecure = false, caBundle = '', account, title = 'Test connection' }: Props = $props();

  let username = $state('');
  let password = $state('');
  let busy = $state(false);
  let result = $state.raw<ConnectionTestResponse | null>(null);
  let failure = $state.raw<unknown>(null);
  let controller: AbortController | null = null;

  const target = $derived(cluster ?? url ?? '');
  const canRun = $derived(!busy && (cluster !== undefined ? cluster !== '' : (url ?? '').trim() !== ''));

  onDestroy(() => controller?.abort());

  async function run() {
    if (!canRun) return;
    busy = true;
    failure = null;
    result = null;
    controller?.abort();
    controller = new AbortController();
    const who = account ? account() : { username, password };
    const body: ConnectionTestRequest = { insecure: false };
    if (cluster !== undefined) body.cluster = cluster;
    else {
      body.url = (url ?? '').trim();
      body.insecure = insecure;
      if (caBundle) body.ca_bundle = caBundle;
    }
    if (who.username.trim() && who.password) {
      body.username = who.username.trim();
      body.password = who.password;
    }
    try {
      result = await api.post<ConnectionTestResponse>('api/connection-test', body, controller.signal);
    } catch (err) {
      if (!(err instanceof DOMException && err.name === 'AbortError')) failure = err;
    } finally {
      busy = false;
    }
  }
</script>

<section class="probe" aria-labelledby="probe-title" data-testid="connection-test" data-target={target}>
  <h3 id="probe-title">
    {title}
    <Hint
      text="Checks, one step at a time, whether the machine that runs Aperio can reach the address, speak TLS and HTTP to it, sign in, and read from Elasticsearch, and says where it stops and the most probable reason. Type an account to test the sign-in and the read too; it is used for this test only and never stored."
      label="About the connection test"
    />
  </h3>
  {#if !account}
    <div class="account">
      <label>
        Username (optional)
        <input bind:value={username} name="probe-username" autocomplete="off" spellcheck="false" data-testid="probe-username" />
      </label>
      <label>
        Password (optional)
        <input bind:value={password} name="probe-password" type="password" autocomplete="off" data-testid="probe-password" />
      </label>
    </div>
  {/if}
  <div>
    <button type="button" onclick={run} disabled={!canRun} data-testid="probe-run">
      {busy ? 'Testing…' : title}
    </button>
  </div>

  {#if failure}
    <ErrorView error={failure} compact />
  {/if}

  {#if result}
    <div class="result" data-testid="probe-result" data-ok={result.ok}>
      <p class="summary" role="status" data-testid="probe-summary">
        {summaryText(result)}
        <span class="total">{msText(result.total_ms)}</span>
      </p>
      {#if result.insecure}
        <p class="warn" role="alert" data-testid="probe-insecure">
          <strong>Certificate not verified.</strong> This test skipped the TLS certificate check, as the connection would.
        </p>
      {/if}
      <ol class="stages">
        {#each result.stages as s (s.stage)}
          <li class="stage {s.status}" data-testid="probe-stage-{s.stage}" data-status={s.status} data-code={s.code}>
            <div class="line">
              <span class="mark" aria-hidden="true">{STATUS_MARK[s.status]}</span>
              <span class="label">{STAGE_LABEL[s.stage]}<Hint text={STAGE_HELP[s.stage]} label="About the {STAGE_LABEL[s.stage]} step" /></span>
              <span class="status">{STATUS_LABEL[s.status]}</span>
              <span class="ms">{msText(s.ms)}</span>
            </div>
            <p class="text" data-testid="probe-stage-text">{stageText(s)}</p>
            {#if s.raw}<p class="raw">It said: <q>{s.raw}</q></p>{/if}
            {#if s.diagnosis}<DiagnosisBlock diagnosis={s.diagnosis} />{/if}
          </li>
        {/each}
      </ol>
    </div>
  {/if}
</section>

<style>
  .probe {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 16px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  h3 {
    margin: 0;
    font-size: 14px;
  }
  .account {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 8px;
  }
  .account label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
    color: var(--text-muted);
  }
  .summary {
    margin: 0;
    font-weight: 600;
  }
  .total {
    margin-left: 8px;
    color: var(--text-muted);
    font-weight: 400;
    font-size: 12px;
  }
  .warn {
    margin: 0;
    padding: 8px 12px;
    border: 2px solid var(--error);
    border-radius: 6px;
    background: color-mix(in srgb, var(--error) 14%, var(--surface));
  }
  .warn strong {
    color: var(--error);
  }
  ol.stages {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .stage {
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-left-width: 4px;
    border-radius: 6px;
  }
  .stage.ok {
    border-left-color: var(--ok);
  }
  .stage.warn {
    border-left-color: var(--warn);
  }
  .stage.failed {
    border-left-color: var(--error);
  }
  .stage.skipped {
    border-left-color: var(--border);
    color: var(--text-muted);
  }
  .line {
    display: flex;
    align-items: baseline;
    gap: 8px;
    flex-wrap: wrap;
  }
  .mark {
    width: 1.2em;
    font-weight: 700;
  }
  .label {
    font-weight: 600;
  }
  .status {
    font-size: 12px;
    color: var(--text-muted);
  }
  .stage.failed .status {
    color: var(--error);
    font-weight: 600;
  }
  .ms {
    margin-left: auto;
    font-size: 12px;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .text,
  .raw {
    margin: 2px 0 0 calc(1.2em + 8px);
    overflow-wrap: anywhere;
  }
  .raw {
    color: var(--text-muted);
    font-size: 12px;
  }
  .raw q {
    font-family: var(--mono);
  }
</style>
