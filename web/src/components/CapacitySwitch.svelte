<script lang="ts">
  import ElapsedProgress from './ElapsedProgress.svelte';
  // "Switch policy": what would happen to the data of the selected indices if they got another ILM
  // policy (a stored one, or an ad-hoc edit of one). Nothing is changed in the cluster.
  import { onDestroy, untrack } from 'svelte';
  import type { CapacitySwitchResult } from '../api-types/CapacitySwitchResult';
  import type { IlmPolicyDetail } from '../api-types/IlmPolicyDetail';
  import { ApiError, api } from '../lib/api';
  import { ILM_EDIT_PHASES, MATCH_KINDS, buildSwitchRequest, phasesToForm, type SwitchForm } from '../lib/capacity';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatBytes, formatDateTime, formatInt } from '../lib/format';
  import { TableSort } from '../lib/tablesort.svelte';
  import CapacityNameRow from './CapacityNameRow.svelte';
  import CapacityPhaseInputs from './CapacityPhaseInputs.svelte';
  import CapacityTierTable from './CapacityTierTable.svelte';
  import ErrorView from './ErrorView.svelte';
  import SortTh from './SortTh.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    formLabel: 'Switch policy',
    selection: 'Selection',
    selectionHint: 'The filters combine with AND; at least one is required.',
    names: 'Index names',
    dataStream: 'Data stream',
    current: 'Current ILM policy',
    hidden: 'Include hidden (dot-prefixed) indices',
    newPolicy: 'New policy',
    stored: 'Stored policy',
    adhoc: 'Ad-hoc',
    storedName: 'Policy name',
    storedPlaceholder: 'exact name, e.g. logs',
    base: 'Start from',
    basePlaceholder: 'exact name (optional)',
    load: 'Load policy',
    loading: 'Reading…',
    loadHint: 'Fills the ages below with the stored min_age of the phases of the policy, so you edit from the real values. Without it, only the phases you give are in the policy.',
    loaded: (name: string) => `Loaded ${name}. Ages are the stored min_age of each phase, in days.`,
    notFound: (name: string) => `No policy named ${name}.`,
    calculate: 'Calculate',
    calculating: 'Calculating…',
    running: 'Reading the policies and index data and working out the result…',
    cancel: 'Cancel',
    cancelled: 'The calculation was cancelled.',
    asOf: (t: string) => `Numbers as of ${t}`,
    adhocName: 'Ad hoc policy',
    newLine: (n: string) => `New policy: ${n}`,
    cards: { selected: 'Selected indices', data: 'Data', unmanaged: 'Unmanaged indices', kept: 'Kept in place', skipped: 'Skipped' },
    unmanagedNote: 'no ILM policy',
    keptTitle:
      'ILM never moves an index back to an earlier phase. An index that is already further along than the new policy would place it stays where it is.',
    skippedTitle: 'Managed indices without a usable age (not started, or in error) or size; they are left out of the numbers.',
    policiesTitle: 'Current policies',
    cols: ['Policy', 'Indices', 'Data'],
    noPolicy: 'No policy',
    warningsTitle: 'Warnings',
    exact: (n: number) => `${formatInt(n)} bytes`,
  };

  let { ctx, form }: { ctx: ClusterContext; form: SwitchForm } = $props();

  const apiBase = untrack(() => ctx.apiBase);
  let result = $state<CapacitySwitchResult | null>(null);
  let running = $state(false);
  let inline = $state('');
  let error = $state<unknown>(null);
  let note = $state('');
  let loadingPolicy = $state(false);
  let loadNote = $state('');
  let loadProblem = $state('');
  let stored = $state<Record<string, string | null> | null>(null);
  let controller: AbortController | undefined;
  let loadController: AbortController | undefined;

  const built = $derived(buildSwitchRequest(form));
  const problem = $derived(built.ok ? '' : built.problem);
  const canLoad = $derived(form.base.trim() !== '');

  async function loadPolicy() {
    if (!canLoad || loadingPolicy) return;
    loadController?.abort();
    const c = new AbortController();
    loadController = c;
    loadingPolicy = true;
    loadNote = '';
    loadProblem = '';
    const name = form.base.trim();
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
    const b = buildSwitchRequest(form);
    if (!b.ok || running) return;
    controller?.abort();
    const c = new AbortController();
    controller = c;
    running = true;
    inline = '';
    error = null;
    note = '';
    try {
      const r = await api.post<CapacitySwitchResult>(`${apiBase}/capacity/switch`, b.request, c.signal);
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

  const policySort = new TableSort({ sort: 'bytes', dir: 'desc' });
  const POLICY_KEYS = ['policy', 'indices', 'bytes'] as const;
  const asOf = $derived(result ? formatDateTime(result.taken_at) : '');
</script>

<form
  class="form"
  aria-label={TEXT.formLabel}
  data-testid="cap-sw-form"
  onsubmit={(e) => {
    e.preventDefault();
    void calculate();
  }}
>
  <fieldset class="box">
    <legend>{TEXT.selection} <Hint text={TEXT.selectionHint} label={TEXT.selection} /></legend>
    <CapacityNameRow label={TEXT.names} bind:kind={form.names.kind} bind:value={form.names.value} testid="cap-sw-names" kinds={MATCH_KINDS} />
    <CapacityNameRow label={TEXT.dataStream} bind:kind={form.dataStream.kind} bind:value={form.dataStream.value} testid="cap-sw-ds" kinds={MATCH_KINDS} />
    <CapacityNameRow label={TEXT.current} bind:kind={form.currentPolicy.kind} bind:value={form.currentPolicy.value} testid="cap-sw-current" kinds={MATCH_KINDS} />
    <label class="check"><input type="checkbox" bind:checked={form.hidden} data-testid="cap-sw-hidden" /> {TEXT.hidden}</label>
  </fieldset>

  <fieldset class="box">
    <legend>{TEXT.newPolicy}</legend>
    <div class="modes" role="radiogroup" aria-label={TEXT.newPolicy}>
      <label class="check"><input type="radio" name="cap-sw-mode" value="stored" bind:group={form.mode} data-testid="cap-sw-mode-stored" /> {TEXT.stored}</label>
      <label class="check"><input type="radio" name="cap-sw-mode" value="adhoc" bind:group={form.mode} data-testid="cap-sw-mode-adhoc" /> {TEXT.adhoc}</label>
    </div>
    {#if form.mode === 'stored'}
      <label class="field">
        <span>{TEXT.storedName}</span>
        <input type="text" bind:value={form.storedPolicy} placeholder={TEXT.storedPlaceholder} autocomplete="off" spellcheck="false" data-testid="cap-sw-stored" />
      </label>
    {:else}
      <div class="loadrow">
        <label class="field">
          <span>{TEXT.base}</span>
          <input type="text" bind:value={form.base} placeholder={TEXT.basePlaceholder} autocomplete="off" spellcheck="false" data-testid="cap-sw-base" />
        </label>
        <button type="button" onclick={() => void loadPolicy()} disabled={!canLoad || loadingPolicy} data-testid="cap-sw-load">
          {loadingPolicy ? TEXT.loading : TEXT.load}
        </button>
        <Hint text={TEXT.loadHint} label={TEXT.load} />
        {#if loadProblem}<span class="inline-error" role="alert" data-testid="cap-sw-load-error">{loadProblem}</span>{/if}
        {#if loadNote}<span class="muted" role="status" data-testid="cap-sw-loaded">{loadNote}</span>{/if}
      </div>
      <CapacityPhaseInputs {form} {stored} prefix="cap-sw" />
    {/if}
    {#if form.mode === 'stored'}
      <label class="field fm">
        <span>Force merge factor</span>
        <input type="text" inputmode="decimal" bind:value={form.forcemerge} placeholder="1 = none" data-testid="cap-sw-forcemerge-stored" autocomplete="off" />
      </label>
    {/if}
  </fieldset>

  <div class="actions">
    <button type="submit" class="primary" disabled={running || !built.ok} data-testid="cap-sw-calc">
      {running ? TEXT.calculating : TEXT.calculate}
    </button>
    {#if running}
      <button type="button" onclick={cancel} data-testid="cap-sw-cancel">{TEXT.cancel}</button>
      <ElapsedProgress text={TEXT.running} label="Progress of the policy switch estimate" />
    {:else if problem}
      <span class="muted" data-testid="cap-sw-reason">{problem}</span>
    {:else if note}
      <span class="muted" role="status">{note}</span>
    {/if}
  </div>
  {#if inline}
    <p class="inline-error" role="alert" data-testid="cap-sw-server-error">{inline}</p>
  {/if}
</form>

{#if error}
  <ErrorView {error} onretry={() => void calculate()} />
{/if}

{#if result}
  {@const r = result}
  <section class="result" aria-label="Result" data-testid="cap-sw-result">
    <p class="muted asof">{TEXT.asOf(asOf)}</p>
    <p class="line" data-testid="cap-sw-newpolicy">{TEXT.newLine(r.new_policy === '(ad hoc)' ? TEXT.adhocName : r.new_policy)}</p>

    <div class="cards" data-testid="cap-sw-cards">
      <div class="card" data-testid="cap-sw-card-selected">
        <div class="k">{TEXT.cards.selected}</div>
        <div class="v">{formatInt(r.selected)}</div>
      </div>
      <div class="card" data-testid="cap-sw-card-data">
        <div class="k">{TEXT.cards.data}</div>
        <div class="v" title={TEXT.exact(r.bytes)}>{formatBytes(r.bytes)}</div>
      </div>
      <div class="card" data-testid="cap-sw-card-unmanaged">
        <div class="k">{TEXT.cards.unmanaged}</div>
        <div class="v">{formatInt(r.unmanaged)}</div>
        <div class="s" title={TEXT.exact(r.unmanaged_bytes)}>{formatBytes(r.unmanaged_bytes)}, {TEXT.unmanagedNote}</div>
      </div>
      <div class="card" title={TEXT.keptTitle} data-testid="cap-sw-card-kept">
        <div class="k">{TEXT.cards.kept}</div>
        <div class="v">{formatInt(r.kept_count)}</div>
        <div class="s" title={TEXT.exact(r.kept_bytes)}>{formatBytes(r.kept_bytes)}</div>
      </div>
      <div class="card" title={TEXT.skippedTitle} data-testid="cap-sw-card-skipped">
        <div class="k">{TEXT.cards.skipped}</div>
        <div class="v">{formatInt(r.skipped)}</div>
      </div>
    </div>

    {#if r.by_policy.length > 0}
      <h2>{TEXT.policiesTitle}</h2>
      <div class="wrap">
        <table data-resize-exempt="at most four columns" data-testid="cap-sw-policies">
          <thead>
            <tr>{#each TEXT.cols as c, i (c)}<SortTh label={c} {...policySort.col(POLICY_KEYS[i]!, i > 0 ? 'number' : 'text')} />{/each}</tr>
          </thead>
          <tbody>
            {#each policySort.apply(r.by_policy, (s, k) => (k === 'policy' ? s.policy : k === 'indices' ? s.indices : s.bytes), (s) => s.policy) as s (s.policy)}
              <tr>
                <td>{s.policy === '(none)' ? TEXT.noPolicy : s.policy}</td>
                <td class="num">{formatInt(s.indices)}</td>
                <td class="num" title={TEXT.exact(s.bytes)}>{formatBytes(s.bytes)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}

    <h2>Tiers</h2>
    <CapacityTierTable tiers={r.tiers} dailyIngest={r.daily_ingest_bytes} prefix="cap-sw" />

    {#if r.warnings.length > 0}
      <h2>{TEXT.warningsTitle}</h2>
      <ul class="warnings" data-testid="cap-sw-warnings">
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
  .box {
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 8px 12px 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .box legend {
    font-size: 13px;
    color: var(--text-muted);
    padding: 0 6px;
  }
  .modes {
    display: flex;
    gap: 16px;
  }
  .loadrow {
    display: flex;
    align-items: flex-end;
    gap: 8px;
    flex-wrap: wrap;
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
  .field input {
    width: 260px;
  }
  .field.fm input {
    width: 130px;
  }
  .check {
    display: flex;
    gap: 6px;
    align-items: center;
    font-size: 13px;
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
    margin: 2px 0 8px;
    font-size: 13px;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(190px, 1fr));
    gap: 10px;
  }
  .card {
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    padding: 8px 12px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .k,
  .s {
    font-size: 12px;
    color: var(--text-muted);
  }
  .v {
    font-size: 20px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  h2 {
    font-size: 15px;
    margin: 18px 0 6px;
  }
  .wrap {
    overflow-x: auto;
  }
  table {
    border-collapse: collapse;
    width: 100%;
    max-width: 600px;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 5px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  table :global(th) {
    color: var(--text-muted);
    font-weight: 600;
    font-size: 12px;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .warnings {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
    color: var(--warn-text);
  }
</style>
