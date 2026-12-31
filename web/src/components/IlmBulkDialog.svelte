<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import Loading from './Loading.svelte';
  // The bulk ILM policy change, in steps: choose (assign or change a policy, or remove it), the
  // impact preview (which indices, current policy to new policy, what it does to each tier, what is
  // skipped and why, the data streams whose templates stay as they are), an explicit confirmation
  // (typed count for a wide change), the streamed run with per-index results, and the optional
  // update of the templates of the data streams involved.
  import { untrack } from 'svelte';
  import type { IlmBulkPreview } from '../api-types/IlmBulkPreview';
  import type { IlmBulkTarget } from '../api-types/IlmBulkTarget';
  import type { IlmPolicyWindow } from '../api-types/IlmPolicyWindow';
  import type { IlmTemplatePlan } from '../api-types/IlmTemplatePlan';
  import { access } from '../lib/access.svelte';
  import { ApiError, api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { formatBytes, formatInt } from '../lib/format';
  import {
    applyRequest,
    impactSentences,
    previewHeadline,
    previewRequest,
    signedBytes,
    sortSample,
    sortSources,
    sortTiers,
    targetLabel,
    visibleTiers,
    widePhrase,
    type BulkMode,
    type SampleKey,
    type SourceKey,
    type TierKey,
  } from '../lib/ilmbulk';
  import { policyNameProblem } from '../lib/ilm';
  import { describeOpError, runOp, type OpErrorInfo, type OpOutcome, type OpProgress } from '../lib/ops';
  import { clusterHash } from '../lib/route';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import IndexCombobox from './IndexCombobox.svelte';
  import IlmTemplateReview from './IlmTemplateReview.svelte';
  import OpRunDialog from './OpRunDialog.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    title: (what: string) => `Change the ILM policy of ${what}`,
    modeSet: 'Assign or change the policy',
    modeRemove: 'Remove the policy',
    policy: 'New policy',
    policyPlaceholder: 'Search the policies',
    noteSet: 'Each index gets the policy through index.lifecycle.name and starts at the beginning of the new policy, while its age keeps counting.',
    noteRemove: 'The lifecycle stops. The data stays where it is and is never moved, shrunk, or deleted by ILM again.',
    preview: 'Preview the impact',
    analyzing: 'Analyzing…',
    cancel: 'Cancel',
    back: 'Back',
    close: 'Close',
    loading: 'Reading the indices and policies…',
    previewTitle: 'Review the impact before anything is changed',
    sourcesTitle: 'Current policy to new policy',
    toNew: (p: string | null) => (p === null ? 'no policy' : p),
    tiersTitle: 'What the new policy does to each tier (at the age of the indices today)',
    tierNote: 'Estimated with the same model as the Capacity planner (switch policy): ILM never moves data back to an earlier tier.',
    staysTitle: 'Where the data stays for good',
    skippedTitle: 'Left out of the change',
    sampleTitle: (shown: number, total: number) => (shown < total ? `The ${shown} biggest of the ${formatInt(total)} indices` : 'The indices'),
    newPolicyTitle: (p: string) => `Phases of ${p}`,
    streamsTitle: 'Data streams and their templates',
    streamsNote: 'The change affects the existing backing indices. The index template of each stream still hands its old policy to the next backing indices. You can update the template as well (optional):',
    changeTemplate: 'Update the template…',
    openTemplate: 'Open the template',
    planning: 'Checking the template…',
    noTemplate: 'No template',
    templateDone: (t: string) => `Template ${t} was changed.`,
    streamsMore: (n: number) => `and ${n} more data streams`,
    wideTitle: 'A wide change',
    wideText: (n: number, limit: number) => `This changes ${formatInt(n)} indices (more than ${limit}). Type the number of indices to confirm.`,
    phraseLabel: 'Type the number of indices to confirm:',
    nothing: 'Nothing would be changed.',
    applySet: (n: number) => `Assign the policy to ${formatInt(n)} ${n === 1 ? 'index' : 'indices'}`,
    applyRemove: (n: number) => `Remove the policy from ${formatInt(n)} ${n === 1 ? 'index' : 'indices'}`,
    applying: 'Starting…',
    columns: {
      index: 'Index', policy: 'Policy', phase: 'Phase', size: 'Size', stream: 'Data stream',
      indices: 'Indices', bytes: 'Size', tier: 'Tier', before: 'Before', after: 'After', delta: 'Change',
    },
    reasonCounts: (n: number, bytes: number) => `${formatInt(n)} ${n === 1 ? 'index' : 'indices'}, ${formatBytes(bytes)}`,
    examples: 'for example',
  };

  type Step = 'choose' | 'preview' | 'run';

  interface Props {
    ctx: ClusterContext;
    target: IlmBulkTarget;
    /** For titles: the number of rows a filter matches. */
    count?: number | undefined;
    initialMode?: BulkMode;
    initialPolicy?: string;
    onclose: () => void;
    /** Called after the run (also when some indices failed) so the screen can reload. */
    ondone: () => void;
  }

  let { ctx, target, count, initialMode = 'set', initialPolicy = '', onclose, ondone }: Props = $props();

  const apiBase = untrack(() => ctx.apiBase);
  const gate = $derived(access.gate('ilm.bulk', undefined, 'dialog'));

  let step = $state<Step>('choose');
  let mode = $state<BulkMode>(untrack(() => initialMode));
  let policy = $state(untrack(() => initialPolicy));
  let names = $state.raw<string[] | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let pv = $state.raw<IlmBulkPreview | null>(null);
  let typed = $state('');
  let progress = $state<OpProgress>({ done: 0, total: 0, failed: 0 });
  let outcome = $state.raw<OpOutcome | null>(null);
  let runError = $state.raw<OpErrorInfo | null>(null);
  let phase = $state<'running' | 'done' | 'error'>('running');
  let controller: AbortController | undefined;

  // Sort state of the three small tables of the preview.
  let sampleSort = $state<{ sort: SampleKey | ''; dir: 'asc' | 'desc' }>({ sort: '', dir: 'asc' });
  let sourceSort = $state<{ sort: SourceKey | ''; dir: 'asc' | 'desc' }>({ sort: '', dir: 'asc' });
  let tierSort = $state<{ sort: TierKey | ''; dir: 'asc' | 'desc' }>({ sort: '', dir: 'asc' });

  // Templates.
  let plans = $state<Record<string, IlmTemplatePlan | 'loading' | { error: string }>>({});
  let reviewing = $state.raw<IlmTemplatePlan | null>(null);
  let changedTemplates = $state<string[]>([]);

  $effect(() => {
    const c = new AbortController();
    api
      .get<IlmPolicyWindow>(`${apiBase}/ilm/policies`, { limit: 500, sort: 'name' }, c.signal)
      .then((w) => (names = w.rows.map((r) => r.name)))
      .catch(() => {
        if (!c.signal.aborted) names = [];
      });
    return () => c.abort();
  });

  const typedPolicy = $derived(policy.trim());
  const invalid = $derived(typedPolicy !== '' && policyNameProblem(typedPolicy) !== null);
  const unknown = $derived(names !== null && typedPolicy !== '' && !invalid && !names.includes(typedPolicy));
  const chooseDisabled = $derived(mode === 'set' && (typedPolicy === '' || invalid || unknown));
  const what = $derived(targetLabel(target, count));
  const confirmed = $derived(pv !== null && (!pv.wide || typed.trim() === widePhrase(pv)));

  function text(e: unknown): string {
    return e instanceof ApiError ? e.message : e instanceof Error ? e.message : 'The request failed.';
  }

  async function runPreview() {
    busy = true;
    error = null;
    try {
      pv = await api.post<IlmBulkPreview>(`${apiBase}/ilm/bulk/preview`, previewRequest(target, mode, typedPolicy));
      typed = '';
      step = 'preview';
    } catch (e) {
      error = text(e);
    } finally {
      busy = false;
    }
  }

  async function apply() {
    if (!pv) return;
    const body = applyRequest(target, mode, typedPolicy, pv, confirmed);
    step = 'run';
    phase = 'running';
    progress = { done: 0, total: pv.to_change, failed: 0 };
    outcome = null;
    runError = null;
    controller = new AbortController();
    const mine = controller;
    try {
      outcome = await runOp(apiBase, body, (p) => (progress = p), mine.signal, 'ilm/bulk/apply');
      phase = 'done';
      ondone();
      void ctx.refreshNow();
    } catch (e) {
      runError = describeOpError(e);
      phase = 'error';
    } finally {
      if (controller === mine) controller = undefined;
    }
  }

  async function planTemplate(stream: string) {
    plans[stream] = 'loading';
    try {
      plans[stream] = await api.post<IlmTemplatePlan>(`${apiBase}/ilm/bulk/template-plan`, { data_stream: stream, policy: typedPolicy });
    } catch (e) {
      plans[stream] = { error: text(e) };
    }
  }

  function planOf(stream: string): IlmTemplatePlan | null {
    const p = plans[stream];
    return p && p !== 'loading' && !('error' in p) ? p : null;
  }

  const def = { label: 'Change ILM policy', verb: 'Change the ILM policy of', past: 'changed' };
  const dangerous = $derived(pv !== null && (pv.mode === 'remove' || pv.wide || impactSentences(pv.tiers).some((s) => s.includes('would be deleted'))));
</script>

{#if step === 'choose'}
  <ConfirmDialog
    title={TEXT.title(what)}
    tone="warn"
    wide
    focus="none"
    confirmLabel={busy ? TEXT.analyzing : TEXT.preview}
    {busy}
    {error}
    confirmDisabled={chooseDisabled}
    cancelLabel={TEXT.cancel}
    onconfirm={() => void runPreview()}
    oncancel={onclose}
  >
    <div class="form" data-testid="ilm-bulk-choose">
      <fieldset class="modes">
        <label><input type="radio" name="ilm-bulk-mode" value="set" bind:group={mode} data-testid="ilm-bulk-mode-set" />{TEXT.modeSet}</label>
        <label><input type="radio" name="ilm-bulk-mode" value="remove" bind:group={mode} data-testid="ilm-bulk-mode-remove" />{TEXT.modeRemove}</label>
      </fieldset>
      {#if mode === 'set'}
        {#if names === null}
          <div class="muted"><Loading text={TEXT.loading} /></div>
        {:else}
          <IndexCombobox bind:value={policy} {apiBase} fixed={names} label={TEXT.policy} placeholder={TEXT.policyPlaceholder} testid="ilm-bulk-policy" {invalid} />
        {/if}
        {#if invalid}<p class="problem" role="alert">This is not a valid policy name.</p>{/if}
        {#if unknown}<p class="problem" role="alert" data-testid="ilm-bulk-unknown">There is no policy with this name. Pick one from the list.</p>{/if}
        <p class="muted">{TEXT.noteSet}</p>
      {:else}
        <p class="muted">{TEXT.noteRemove}</p>
      {/if}
    </div>
  </ConfirmDialog>
{:else if step === 'preview' && pv}
  <ConfirmDialog
    title={TEXT.previewTitle}
    tone={dangerous ? 'danger' : 'warn'}
    wide
    focus="auto"
    confirmLabel={busy ? TEXT.applying : pv.mode === 'remove' ? TEXT.applyRemove(pv.to_change) : TEXT.applySet(pv.to_change)}
    phrase={pv.wide ? widePhrase(pv) : null}
    phraseLabel={TEXT.phraseLabel}
    enterConfirms={false}
    {busy}
    confirmDisabled={pv.to_change === 0 || gate.disabled}
    confirmDescribedby={gate.describedby}
    confirmTitle={gate.reason}
    cancelLabel={TEXT.back}
    onconfirm={() => void apply()}
    oncancel={() => ((step = 'choose'), (error = null))}
  >
    {#snippet reason()}<AccessReason action="ilm.bulk" suffix="dialog" align="end" />{/snippet}
    <div class="form preview" data-testid="ilm-bulk-preview">
      <p class="headline" data-testid="ilm-bulk-headline">{pv.to_change === 0 ? TEXT.nothing : previewHeadline(pv)}</p>
      <p class="muted" data-testid="ilm-bulk-matched">{formatInt(pv.matched)} {pv.matched === 1 ? 'index' : 'indices'} matched, {formatInt(pv.to_change)} to change.</p>
      {#if pv.wide}<p class="warn" role="alert" data-testid="ilm-bulk-wide"><strong>{TEXT.wideTitle}.</strong> {TEXT.wideText(pv.to_change, pv.wide_threshold)}</p>{/if}

      {#if pv.warnings.length > 0}
        <ul class="warnings" data-testid="ilm-bulk-warnings">
          {#each pv.warnings as w (w)}<li>{w}</li>{/each}
        </ul>
      {/if}

      {#if pv.by_policy.length > 0}
        <h3>{TEXT.sourcesTitle}</h3>
        <div class="wrap">
          <table data-resize-exempt="dialog, drawer, popup or nested table" data-testid="ilm-bulk-sources">
            <thead>
              <tr>
                <SortTh label={TEXT.columns.policy} key="policy" sort={sourceSort.sort} dir={sourceSort.dir} onsort={(n) => (sourceSort = n as typeof sourceSort)} />
                <SortTh label={TEXT.columns.indices} key="indices" kind="number" sort={sourceSort.sort} dir={sourceSort.dir} onsort={(n) => (sourceSort = n as typeof sourceSort)} />
                <SortTh label={TEXT.columns.bytes} key="bytes" kind="number" sort={sourceSort.sort} dir={sourceSort.dir} onsort={(n) => (sourceSort = n as typeof sourceSort)} />
              </tr>
            </thead>
            <tbody>
              {#each sortSources(pv.by_policy, sourceSort.sort, sourceSort.dir) as s (s.policy)}
                <tr>
                  <td class="mono">{s.policy} <span aria-hidden="true">&rarr;</span> {pv.mode === 'remove' ? TEXT.toNew(null) : (pv.new_policy ?? '')}</td>
                  <td class="num">{formatInt(s.indices)}</td>
                  <td class="num">{formatBytes(s.bytes)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}

      {#if pv.mode === 'set' && pv.tiers.length > 0}
        <h3>{TEXT.tiersTitle}</h3>
        <ul class="sentences" data-testid="ilm-bulk-impact">
          {#each impactSentences(pv.tiers) as s (s)}<li>{s}</li>{/each}
        </ul>
        <div class="wrap">
          <table data-resize-exempt="dialog, drawer, popup or nested table" data-testid="ilm-bulk-tiers">
            <thead>
              <tr>
                <SortTh label={TEXT.columns.tier} key="tier" sort={tierSort.sort} dir={tierSort.dir} onsort={(n) => (tierSort = n as typeof tierSort)} />
                <SortTh label={TEXT.columns.before} key="before" kind="number" sort={tierSort.sort} dir={tierSort.dir} onsort={(n) => (tierSort = n as typeof tierSort)} />
                <SortTh label={TEXT.columns.after} key="after" kind="number" sort={tierSort.sort} dir={tierSort.dir} onsort={(n) => (tierSort = n as typeof tierSort)} />
                <SortTh label={TEXT.columns.delta} key="delta" kind="number" sort={tierSort.sort} dir={tierSort.dir} onsort={(n) => (tierSort = n as typeof tierSort)} />
              </tr>
            </thead>
            <tbody>
              {#each sortTiers(visibleTiers(pv.tiers), tierSort.sort, tierSort.dir) as t (t.tier)}
                <tr data-tier={t.tier}>
                  <td>{t.tier === 'delete' ? 'deleted' : t.tier}</td>
                  <td class="num">{formatInt(t.indices_before)} ({formatBytes(t.bytes_before)})</td>
                  <td class="num">{formatInt(t.indices_after)} ({formatBytes(t.bytes_after)})</td>
                  <td class="num">{signedBytes(t.delta)}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
        <p class="muted small">{TEXT.tierNote}</p>
        {#if pv.new_policy && pv.new_policy_phases.length > 0}
          <p class="muted small" data-testid="ilm-bulk-phases">{TEXT.newPolicyTitle(pv.new_policy)}: {pv.new_policy_phases.map((p) => `${p.name}${p.min_age && p.min_age !== '0ms' ? ` ${p.min_age}` : ''} (${p.actions.join(', ') || 'no actions'})`).join(' → ')}</p>
        {/if}
      {/if}

      {#if pv.mode === 'remove' && pv.stays.length > 0}
        <h3>{TEXT.staysTitle}</h3>
        <ul class="sentences" data-testid="ilm-bulk-stays">
          {#each pv.stays as s (s.tier)}<li>{s.tier}: {TEXT.reasonCounts(s.indices, s.bytes)}</li>{/each}
        </ul>
      {/if}

      {#if pv.skipped.length > 0}
        <h3>{TEXT.skippedTitle}</h3>
        <ul class="sentences" data-testid="ilm-bulk-skipped">
          {#each pv.skipped as s (s.reason)}
            <li>
              <strong>{s.reason}</strong>: {TEXT.reasonCounts(s.indices, s.bytes)}<span class="muted">, {TEXT.examples} <span class="mono">{s.examples.join(', ')}</span></span>
            </li>
          {/each}
        </ul>
      {/if}

      {#if pv.sample.length > 0}
        <h3>{TEXT.sampleTitle(pv.sample.length, pv.to_change)}</h3>
        <div class="wrap">
          <table data-resize-exempt="dialog, drawer, popup or nested table" data-testid="ilm-bulk-sample">
            <thead>
              <tr>
                <SortTh label={TEXT.columns.index} key="index" sort={sampleSort.sort} dir={sampleSort.dir} onsort={(n) => (sampleSort = n as typeof sampleSort)} />
                <SortTh label={TEXT.columns.policy} key="policy" sort={sampleSort.sort} dir={sampleSort.dir} onsort={(n) => (sampleSort = n as typeof sampleSort)} />
                <SortTh label={TEXT.columns.phase} key="phase" sort={sampleSort.sort} dir={sampleSort.dir} onsort={(n) => (sampleSort = n as typeof sampleSort)} />
                <SortTh label={TEXT.columns.size} key="size" kind="number" sort={sampleSort.sort} dir={sampleSort.dir} onsort={(n) => (sampleSort = n as typeof sampleSort)} />
                <SortTh label={TEXT.columns.stream} key="stream" sort={sampleSort.sort} dir={sampleSort.dir} onsort={(n) => (sampleSort = n as typeof sampleSort)} />
              </tr>
            </thead>
            <tbody>
              {#each sortSample(pv.sample, sampleSort.sort, sampleSort.dir) as r (r.index)}
                <tr>
                  <td class="mono">{r.index}</td>
                  <td class="mono">{r.policy ?? '—'}</td>
                  <td>{r.phase ?? '—'}</td>
                  <td class="num">{formatBytes(r.size_bytes)}</td>
                  <td class="mono">{r.data_stream ?? '—'}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}

      {#if pv.streams.length > 0}
        <h3>{TEXT.streamsTitle}</h3>
        <p class="muted" data-testid="ilm-bulk-streams-note">{TEXT.streamsNote}</p>
        <ul class="streams" data-testid="ilm-bulk-streams">
          {#each pv.streams as s (s.name)}
            {@const p = plans[s.name]}
            <li>
              <span class="mono">{s.name}</span>
              <span class="muted">{formatInt(s.indices)} {s.indices === 1 ? 'index' : 'indices'}; template {s.template ?? TEXT.noTemplate}</span>
              {#if s.template}
                <a href={entityHref(ctx.id, 'template', s.template)} target="_blank" rel="noopener" data-testid="ilm-bulk-open-template">{TEXT.openTemplate}</a>
              {/if}
              {#if pv.mode === 'set'}
                <button type="button" disabled={p === 'loading'} onclick={() => void planTemplate(s.name).then(() => { const pl = planOf(s.name); if (pl) reviewing = pl; })} data-testid="ilm-bulk-change-template">{p === 'loading' ? TEXT.planning : TEXT.changeTemplate}</button>
              {/if}
              {#if p && p !== 'loading' && 'error' in p}<span class="problem" role="alert">{p.error}</span>{/if}
              {#if p && p !== 'loading' && !('error' in p) && p.unsupported}<span class="problem" role="alert">{p.unsupported}</span>{/if}
            </li>
          {/each}
        </ul>
        {#if pv.streams_total > pv.streams.length}<p class="muted">{TEXT.streamsMore(pv.streams_total - pv.streams.length)}</p>{/if}
        {#each changedTemplates as t (t)}<p class="ok" role="status" data-testid="ilm-bulk-template-done">{TEXT.templateDone(t)}</p>{/each}
      {/if}
    </div>
  </ConfirmDialog>
  {#if reviewing}
    <IlmTemplateReview
      {apiBase}
      plan={reviewing}
      policy={typedPolicy}
      onsaved={(t) => {
        changedTemplates = [...changedTemplates, t];
        reviewing = null;
      }}
      oncancel={() => (reviewing = null)}
    />
  {/if}
{:else if step === 'run'}
  <OpRunDialog
    {def}
    countText={`${formatInt(pv?.to_change ?? 0)} ${pv?.to_change === 1 ? 'index' : 'indices'}`}
    {phase}
    {progress}
    {outcome}
    error={runError}
    oncancel={() => controller?.abort()}
    {onclose}
  />
{/if}

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .form p,
  h3 {
    margin: 0;
  }
  h3 {
    font-size: 13.5px;
    margin-top: 6px;
  }
  .headline {
    font-weight: 600;
    font-size: 15px;
  }
  .modes {
    display: flex;
    flex-direction: column;
    gap: 6px;
    border: none;
    padding: 0;
    margin: 0;
  }
  .modes label {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .muted {
    color: var(--text-muted);
    font-size: 13px;
  }
  .small {
    font-size: 12.5px;
  }
  .problem {
    color: var(--error);
    font-size: 13px;
  }
  .warn {
    color: var(--warn-text);
  }
  .ok {
    color: var(--text);
  }
  .warnings {
    margin: 0;
    padding-left: 18px;
    color: var(--warn-text);
    font-size: 13px;
  }
  .sentences,
  .streams {
    margin: 0;
    padding-left: 18px;
    font-size: 13px;
  }
  .streams li {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 10px;
    align-items: center;
    padding: 2px 0;
  }
  .wrap {
    overflow: auto;
    max-height: 220px;
  }
  table {
    border-collapse: collapse;
    width: 100%;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 3px 8px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
    font-size: 12.5px;
  }
  table :global(th) {
    color: var(--text-muted);
    font-weight: 600;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
</style>
