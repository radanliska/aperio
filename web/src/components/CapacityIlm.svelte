<script lang="ts">
  import ElapsedProgress from './ElapsedProgress.svelte';
  // "ILM what-if": an edited copy of a stored policy (nothing is saved) and what it would do to the
  // data of the indices that the policy manages, tier by tier.
  import { onDestroy, untrack } from 'svelte';
  import type { CapacityIlmResult } from '../api-types/CapacityIlmResult';
  import type { IlmPolicyDetail } from '../api-types/IlmPolicyDetail';
  import { ApiError, api } from '../lib/api';
  import {
    ILM_EDIT_PHASES,
    MATCH_KINDS,
    buildIlmRequest,
    phasesToForm,
    type IlmForm,
  } from '../lib/capacity';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import CapacityNameRow from './CapacityNameRow.svelte';
  import CapacityPhaseInputs from './CapacityPhaseInputs.svelte';
  import CapacityTierTable from './CapacityTierTable.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    formLabel: 'ILM what-if',
    policy: 'Policy name',
    policyPlaceholder: 'e.g. logs',
    load: 'Load policy',
    loading: 'Reading…',
    loadHint: 'Fills the ages below with the stored min_age of the phases of the policy (exact name only), so you edit from the real values.',
    loaded: (name: string) => `Loaded ${name}. Ages are the stored min_age of each phase, in days.`,
    exactOnly: 'Loading needs the exact policy name.',
    notFound: (name: string) => `No policy named ${name}.`,
    calculate: 'Calculate',
    calculating: 'Calculating…',
    running: 'Reading the policies and index data and working out the result…',
    cancel: 'Cancel',
    cancelled: 'The calculation was cancelled.',
    asOf: (t: string) => `Numbers as of ${t}`,
    policiesLine: (names: string[]) => `${names.length === 1 ? 'Policy' : 'Policies'}: ${names.join(', ') || EM_DASH}`,
    managed: (n: number, bytes: string) => `${formatInt(n)} managed ${n === 1 ? 'index' : 'indices'}, ${bytes}`,
    keptLine: (n: number, bytes: string) => `Kept in place: ${formatInt(n)} ${n === 1 ? 'index' : 'indices'}, ${bytes}`,
    keptTitle:
      'ILM never moves an index back to an earlier phase. An index that is already further along than the edited policy would place it stays where it is.',
    skipped: (n: number) => `Skipped: ${formatInt(n)} ${n === 1 ? 'index' : 'indices'} without a usable age (not started, or in error); they are left out of the numbers.`,
    warningsTitle: 'Warnings',
  };

  let { ctx, form }: { ctx: ClusterContext; form: IlmForm } = $props();

  const apiBase = untrack(() => ctx.apiBase);
  let result = $state<CapacityIlmResult | null>(null);
  let running = $state(false);
  let inline = $state('');
  let error = $state<unknown>(null);
  let note = $state('');
  let loadingPolicy = $state(false);
  let loadNote = $state('');
  let loadProblem = $state('');
  /** Stored ages (days text) of the policy that was loaded; null: the policy has no such phase. */
  let stored = $state<Record<string, string | null> | null>(null);
  let controller: AbortController | undefined;
  let loadController: AbortController | undefined;

  const built = $derived(buildIlmRequest(form));
  const problem = $derived(built.ok ? '' : built.problem);
  const canLoad = $derived(form.policy.kind === 'exact' && form.policy.value.trim() !== '');
  const kinds = MATCH_KINDS;

  async function loadPolicy() {
    if (!canLoad || loadingPolicy) return;
    loadController?.abort();
    const c = new AbortController();
    loadController = c;
    loadingPolicy = true;
    loadNote = '';
    loadProblem = '';
    const name = form.policy.value.trim();
    try {
      const d = await api.get<IlmPolicyDetail>(`${apiBase}/ilm/policies/${encodeURIComponent(name)}`, undefined, c.signal);
      if (c.signal.aborted) return;
      const f = phasesToForm(d.phases);
      const s: Record<string, string | null> = {};
      for (const p of ILM_EDIT_PHASES) {
        form[p].days = f[p].days;
        form[p].remove = false;
        s[p] = f[p].days === '' ? null : f[p].days;
      }
      stored = s;
      loadNote = TEXT.loaded(name);
    } catch (e) {
      if (c.signal.aborted) return;
      loadProblem = e instanceof ApiError && e.status === 404 ? TEXT.notFound(name) : e instanceof Error ? e.message : String(e);
    } finally {
      if (loadController === c) {
        loadingPolicy = false;
        loadController = undefined;
      }
    }
  }

  async function calculate() {
    const b = buildIlmRequest(form);
    if (!b.ok || running) return;
    controller?.abort();
    const c = new AbortController();
    controller = c;
    running = true;
    inline = '';
    error = null;
    note = '';
    try {
      const r = await api.post<CapacityIlmResult>(`${apiBase}/capacity/ilm`, b.request, c.signal);
      if (c.signal.aborted) return;
      result = r;
    } catch (e) {
      if (c.signal.aborted) return;
      if (e instanceof ApiError && e.kind === 'http' && e.status === 400) inline = e.message;
      else error = e;
      result = null;
    } finally {
      if (controller === c) {
        running = false;
        controller = undefined;
      }
    }
  }

  function cancel() {
    controller?.abort();
    controller = undefined;
    running = false;
    note = TEXT.cancelled;
  }

  onDestroy(() => {
    controller?.abort();
    loadController?.abort();
  });

  const asOf = $derived(result ? formatDateTime(result.taken_at) : '');
</script>

<form
  class="form"
  aria-label={TEXT.formLabel}
  data-testid="cap-ilm-form"
  onsubmit={(e) => {
    e.preventDefault();
    void calculate();
  }}
>
  <div class="policy">
    <CapacityNameRow label={TEXT.policy} bind:kind={form.policy.kind} bind:value={form.policy.value} testid="cap-ilm-policy" placeholder={TEXT.policyPlaceholder} {kinds} />
    <div class="loadrow">
      <button type="button" onclick={() => void loadPolicy()} disabled={!canLoad || loadingPolicy} data-testid="cap-ilm-load">
        {loadingPolicy ? TEXT.loading : TEXT.load}
      </button>
      <Hint text={TEXT.loadHint} label={TEXT.load} />
      {#if form.policy.kind !== 'exact'}<span class="muted">{TEXT.exactOnly}</span>{/if}
      {#if loadProblem}<span class="inline-error" role="alert" data-testid="cap-ilm-load-error">{loadProblem}</span>{/if}
      {#if loadNote}<span class="muted" role="status" data-testid="cap-ilm-loaded">{loadNote}</span>{/if}
    </div>
  </div>

  <CapacityPhaseInputs {form} {stored} prefix="cap-ilm" />

  <div class="actions">
    <button type="submit" class="primary" disabled={running || !built.ok} data-testid="cap-ilm-calc">
      {running ? TEXT.calculating : TEXT.calculate}
    </button>
    {#if running}
      <button type="button" onclick={cancel} data-testid="cap-ilm-cancel">{TEXT.cancel}</button>
      <ElapsedProgress text={TEXT.running} label="Progress of the ILM what-if" />
    {:else if problem}
      <span class="muted" data-testid="cap-ilm-reason">{problem}</span>
    {:else if note}
      <span class="muted" role="status">{note}</span>
    {/if}
  </div>
  {#if inline}
    <p class="inline-error" role="alert" data-testid="cap-ilm-server-error">{inline}</p>
  {/if}
</form>

{#if error}
  <ErrorView {error} onretry={() => void calculate()} />
{/if}

{#if result}
  {@const r = result}
  <section class="result" aria-label="Result" data-testid="cap-ilm-result">
    <p class="muted asof">{TEXT.asOf(asOf)}</p>
    <p class="line" data-testid="cap-ilm-policies">{TEXT.policiesLine(r.policies)}</p>
    <p class="line">{TEXT.managed(r.indices, formatBytes(r.bytes))}</p>
    <CapacityTierTable tiers={r.tiers} dailyIngest={r.daily_ingest_bytes} prefix="cap-ilm" />

    <p class="line" title={TEXT.keptTitle} data-testid="cap-ilm-kept">{TEXT.keptLine(r.kept_count, formatBytes(r.kept_bytes))}</p>
    {#if r.skipped > 0}<p class="muted" data-testid="cap-ilm-skipped">{TEXT.skipped(r.skipped)}</p>{/if}

    {#if r.warnings.length > 0}
      <h2>{TEXT.warningsTitle}</h2>
      <ul class="warnings" data-testid="cap-ilm-warnings">
        {#each r.warnings as w (w)}<li>{w}</li>{/each}
      </ul>
    {/if}
  </section>
{/if}

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
    max-width: 900px;
  }
  .policy {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .loadrow {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .actions {
    display: flex;
    gap: 10px;
    align-items: center;
    flex-wrap: wrap;
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .inline-error {
    margin: 0;
    color: var(--error);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .result {
    margin-top: 16px;
  }
  .asof {
    margin: 0 0 6px;
  }
  .line {
    margin: 2px 0;
    font-size: 13px;
  }
  h2 {
    font-size: 15px;
    margin: 18px 0 6px;
  }
  .warnings {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
    color: var(--warn-text);
  }
</style>
