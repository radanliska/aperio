<script lang="ts">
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
    deltaClass,
    formatDays,
    formatDelta,
    phasesToForm,
    tierLabel,
    type IlmForm,
  } from '../lib/capacity';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatDateTime, formatInt } from '../lib/format';
  import CapacityNameRow from './CapacityNameRow.svelte';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    formLabel: 'ILM what-if',
    policy: 'Policy name',
    policyPlaceholder: 'e.g. logs',
    load: 'Load policy',
    loading: 'Loading…',
    loadHint: 'Fills the ages below with the stored min_age of the phases of the policy (exact name only), so you edit from the real values.',
    loaded: (name: string) => `Loaded ${name}. Ages are the stored min_age of each phase, in days.`,
    exactOnly: 'Loading needs the exact policy name.',
    notFound: (name: string) => `No policy named ${name}.`,
    phasesTitle: 'Phase start (days from the age counted by the policy)',
    days: 'days',
    remove: 'Remove this phase',
    stored: (days: string | null) => (days === null ? 'not in the policy' : `stored: ${days} d`),
    forcemerge: 'Force merge factor',
    forcemergePlaceholder: '1 = none',
    forcemergeHint:
      'Size of an index after a force merge in the warm phase, as a fraction of today (0.1 to 1). 0.8 means 20 % smaller. It applies to the edited policy only.',
    calculate: 'Calculate',
    calculating: 'Calculating…',
    cancel: 'Cancel',
    cancelled: 'The calculation was cancelled.',
    asOf: (t: string) => `Numbers as of ${t}`,
    policiesLine: (names: string[]) => `${names.length === 1 ? 'Policy' : 'Policies'}: ${names.join(', ') || EM_DASH}`,
    managed: (n: number, bytes: string) => `${formatInt(n)} managed ${n === 1 ? 'index' : 'indices'}, ${bytes}`,
    ingest: 'Daily ingest',
    ingestTitle:
      'The size of the indices by creation date, over the last 14 days or the span of the data, whichever is shorter. Steady state is the disk a tier needs when data keeps coming in at this rate.',
    ingestUnknown: 'unknown (not enough data)',
    cols: ['Tier', 'Indices before → after', 'Data before → after', 'Change', 'Days in tier before → after', 'Steady state before → after'],
    deleteNote: 'Data in the Delete row is removed from the cluster: more bytes there means more data is deleted, not stored.',
    changeTitle: 'Negative: the edit frees this much in the tier; positive: it needs this much more.',
    keptLine: (n: number, bytes: string) => `Kept in place: ${formatInt(n)} ${n === 1 ? 'index' : 'indices'}, ${bytes}`,
    keptTitle:
      'ILM never moves an index back to an earlier phase. An index that is already further along than the edited policy would place it stays where it is.',
    skipped: (n: number) => `Skipped: ${formatInt(n)} ${n === 1 ? 'index' : 'indices'} without a usable age (not started, or in error); they are left out of the numbers.`,
    warningsTitle: 'Warnings',
    exact: (n: number) => `${formatInt(n)} bytes`,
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
  const tierOrder = ['hot', 'warm', 'cold', 'frozen', 'delete'];
  const rows = $derived(result ? [...result.tiers].sort((a, b) => tierOrder.indexOf(a.tier) - tierOrder.indexOf(b.tier)) : []);
  const arrow = (a: string, b: string) => `${a} → ${b}`;
  const bytesOrDash = (n: number | null) => (n === null ? EM_DASH : formatBytes(n));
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

  <fieldset class="phases">
    <legend>{TEXT.phasesTitle}</legend>
    {#each ILM_EDIT_PHASES as p (p)}
      <div class="phase">
        <label class="field">
          <span>{tierLabel(p)}</span>
          <span class="inline">
            <input
              type="text"
              inputmode="decimal"
              bind:value={form[p].days}
              disabled={form[p].remove}
              aria-label={`${tierLabel(p)} ${TEXT.days}`}
              placeholder={stored ? TEXT.stored(stored[p] ?? null) : TEXT.days}
              data-testid={`cap-ilm-days-${p}`}
              autocomplete="off"
            />
            <span class="muted">{TEXT.days}</span>
          </span>
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={form[p].remove} data-testid={`cap-ilm-remove-${p}`} />
          {TEXT.remove}
        </label>
      </div>
    {/each}
    <label class="field fm">
      <span>{TEXT.forcemerge} <Hint text={TEXT.forcemergeHint} label={TEXT.forcemerge} /></span>
      <input type="text" inputmode="decimal" bind:value={form.forcemerge} placeholder={TEXT.forcemergePlaceholder} data-testid="cap-ilm-forcemerge" autocomplete="off" />
    </label>
  </fieldset>

  <div class="actions">
    <button type="submit" class="primary" disabled={running || !built.ok} data-testid="cap-ilm-calc">
      {running ? TEXT.calculating : TEXT.calculate}
    </button>
    {#if running}
      <button type="button" onclick={cancel} data-testid="cap-ilm-cancel">{TEXT.cancel}</button>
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
    <p class="line" title={TEXT.ingestTitle} data-testid="cap-ilm-ingest">
      {TEXT.ingest}:
      <strong title={r.daily_ingest_bytes === null ? undefined : TEXT.exact(r.daily_ingest_bytes)}
        >{r.daily_ingest_bytes === null ? TEXT.ingestUnknown : `${formatBytes(r.daily_ingest_bytes)} / day`}</strong
      >
    </p>

    <div class="wrap">
      <table data-testid="cap-ilm-tier-table">
        <thead>
          <tr>
            {#each TEXT.cols as c, i (c)}<th class:num={i > 0} title={i === 3 ? TEXT.changeTitle : i === 5 ? TEXT.ingestTitle : undefined}>{c}</th>{/each}
          </tr>
        </thead>
        <tbody>
          {#each rows as t (t.tier)}
            {@const gone = t.tier === 'delete'}
            <tr data-testid={`cap-ilm-tier-${t.tier}`}>
              <td><strong>{tierLabel(t.tier)}</strong></td>
              <td class="num">{arrow(formatInt(t.indices_before), formatInt(t.indices_after))}</td>
              <td class="num" title={`${TEXT.exact(t.bytes_before)} → ${TEXT.exact(t.bytes_after)}`}>{arrow(formatBytes(t.bytes_before), formatBytes(t.bytes_after))}</td>
              <td class="num delta {gone ? 'info' : deltaClass(t.delta)}" title={TEXT.exact(Math.abs(t.delta))}>{formatDelta(t.delta)}</td>
              <td class="num">{arrow(formatDays(t.days_before), formatDays(t.days_after))}</td>
              <td class="num">{gone ? EM_DASH : arrow(bytesOrDash(t.steady_before), bytesOrDash(t.steady_after))}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="muted">{TEXT.deleteNote}</p>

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
  .phases {
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 8px 12px 12px;
    display: flex;
    flex-wrap: wrap;
    gap: 10px 24px;
  }
  .phases legend {
    font-size: 13px;
    color: var(--text-muted);
    padding: 0 6px;
  }
  .phase {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 13px;
  }
  .field > span:first-child {
    color: var(--text-muted);
  }
  .field.fm {
    align-self: flex-end;
  }
  .inline {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .inline input {
    width: 130px;
  }
  .check {
    display: flex;
    gap: 6px;
    align-items: center;
    font-size: 12px;
    color: var(--text-muted);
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
  .wrap {
    overflow-x: auto;
    margin-top: 8px;
  }
  table {
    border-collapse: collapse;
    width: 100%;
    min-width: 760px;
  }
  th,
  td {
    text-align: left;
    padding: 5px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  th {
    color: var(--text-muted);
    font-weight: 600;
    font-size: 12px;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .delta.frees {
    color: var(--ok);
  }
  .delta.needs {
    color: var(--warn-text);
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
