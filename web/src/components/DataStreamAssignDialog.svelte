<script lang="ts">
  import Loading from './Loading.svelte';
  // "Assign indices" of a data stream: pick existing indices (server-side search, no hidden index
  // and none that already backs a stream), review exactly which will be added, then report what
  // happened to each of them. Only adding is offered: removing backing indices and editing the
  // index template are not part of this dialog.
  import { untrack } from 'svelte';
  import type { DataStreamAssignResponse } from '../api-types/DataStreamAssignResponse';
  import type { IndexRow } from '../api-types/IndexRow';
  import type { Window } from '../api-types/Window';
  import { access } from '../lib/access.svelte';
  import { ApiError, api } from '../lib/api';
  import { CANDIDATE_PAGE, MAX_ASSIGN, assignBody, candidateParams, summarizeAssign, toggled } from '../lib/dsassign';
  import { formatBytes, formatInt } from '../lib/format';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import HealthDot from './HealthDot.svelte';

  const TEXT = {
    title: (stream: string) => `Assign indices to ${stream}`,
    intro: 'Existing indices become backing indices of this data stream. Each index must have a @timestamp field that fits the stream; Elasticsearch decides and refuses the rest.',
    search: 'Filter indices',
    searchPlaceholder: 'Filter by name (text, or a pattern with *)',
    loading: 'Searching…',
    none: 'No index can be added that matches the filter. Hidden indices and indices that already back a data stream are not offered.',
    count: (shown: number, matched: number) => `${formatInt(shown)} of ${formatInt(matched)} matching`,
    more: 'Show more',
    selected: (n: number) => `${formatInt(n)} selected (at most ${MAX_ASSIGN})`,
    noneSelected: 'No index selected',
    capReached: `At most ${MAX_ASSIGN} indices can be added at once.`,
    remove: (n: string) => `Remove ${n} from the selection`,
    pick: (n: string) => `Add ${n}`,
    policyOption: (policy: string) => `Also apply the stream's ILM policy (${policy}) to the added indices`,
    policyNone: "Apply the stream's ILM policy to the added indices",
    policyNoneWhy: 'This data stream has no ILM policy of its own, so there is nothing to apply.',
    policyNote:
      "The policy of a data stream normally lives in its index template. This option writes the policy to the indices you add now (index.lifecycle.name); it does not change the template, and indices the stream creates later by rollover still take the policy from the template. Changing the template affects only new backing indices.",
    review: 'Review',
    reviewTitle: (stream: string) => `Add these indices to ${stream}?`,
    reviewIntro: (n: number) => `${n === 1 ? 'This index' : `These ${formatInt(n)} indices`} will be added as backing ${n === 1 ? 'index' : 'indices'}. Nothing else changes.`,
    reviewPolicy: (policy: string) => `The ILM policy ${policy} will be written to each of them (index.lifecycle.name). An index that already has a policy switches to this one.`,
    reviewNoPolicy: 'Their settings are not changed.',
    reviewPartial: 'Each index is added by its own request. If one is refused, the others are still added, and the result lists what happened to each.',
    add: (n: number) => `Add ${formatInt(n)} ${n === 1 ? 'index' : 'indices'}`,
    adding: 'Adding…',
    back: 'Back',
    cancel: 'Cancel',
    close: 'Close',
    resultTitle: (stream: string) => `Assigned indices of ${stream}`,
    notAdded: 'Not added',
    addedHeading: 'Added',
    noPolicy: 'Added, but the policy was not applied',
    status: (s: number) => (s > 0 ? ` (${s})` : ''),
  };

  type Step = 'pick' | 'review' | 'done';

  interface Props {
    apiBase: string;
    stream: string;
    /** The ILM policy of the stream, read from its row; null when it has none. */
    policy: string | null;
    onclose: () => void;
    /** Called after the write was sent (also when some indices failed), so the screen can reload. */
    ondone: () => void;
  }

  let { apiBase, stream, policy, onclose, ondone }: Props = $props();

  const gate = $derived(access.gate('datastreams.assign', undefined, 'dialog'));

  let step = $state<Step>('pick');
  let query = $state('');
  let limit = $state(CANDIDATE_PAGE);
  let rows = $state.raw<IndexRow[]>([]);
  let matched = $state<number | null>(null);
  let searching = $state(false);
  let searchError = $state<string | null>(null);
  let selected = $state<string[]>([]);
  let capNote = $state(false);
  let applyPolicy = $state(untrack(() => policy !== null)); // on by default when the stream has a policy
  let busy = $state(false);
  let error = $state<string | null>(null);
  let response = $state.raw<DataStreamAssignResponse | null>(null);

  const base = untrack(() => `${apiBase}/data-streams/${encodeURIComponent(stream)}`);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let controller: AbortController | undefined;

  // Server-side search: a short pause after typing, an older request is cancelled by a newer one.
  $effect(() => {
    const q = query;
    const n = limit;
    clearTimeout(timer);
    controller?.abort();
    searching = true;
    timer = setTimeout(
      () => {
        const c = new AbortController();
        controller = c;
        api
          .get<Window<IndexRow>>(`${base}/candidates`, candidateParams(q, n), c.signal)
          .then((w) => {
            if (c.signal.aborted) return;
            rows = w.rows;
            matched = w.matched;
            searchError = null;
            searching = false;
          })
          .catch((e: unknown) => {
            if (c.signal.aborted) return;
            searchError = e instanceof Error ? e.message : 'The search failed.';
            searching = false;
          });
      },
      q === '' && n === CANDIDATE_PAGE ? 0 : 200,
    );
    return () => {
      clearTimeout(timer);
      controller?.abort();
    };
  });

  function toggle(name: string) {
    const next = toggled(selected, name);
    capNote = next === null;
    if (next) selected = next;
  }

  const summary = $derived(response ? summarizeAssign(response) : null);

  async function submit() {
    busy = true;
    error = null;
    try {
      response = await api.post<DataStreamAssignResponse>(`${base}/assign`, assignBody(selected, applyPolicy && policy !== null));
      step = 'done';
      ondone();
    } catch (e) {
      error = e instanceof ApiError ? e.message : e instanceof Error ? e.message : 'The request failed.';
    } finally {
      busy = false;
    }
  }
</script>

{#if step === 'pick'}
  <ConfirmDialog
    title={TEXT.title(stream)}
    tone="warn"
    wide
    focus="none"
    confirmLabel={TEXT.review}
    confirmDisabled={selected.length === 0 || gate.disabled}
    confirmDescribedby={gate.describedby}
    confirmTitle={gate.reason}
    onconfirm={() => ((step = 'review'), (error = null))}
    oncancel={onclose}
    cancelLabel={TEXT.cancel}
  >
    {#snippet reason()}<AccessReason action="datastreams.assign" suffix="dialog" align="end" />{/snippet}
    <div class="form" data-testid="ds-assign-dialog">
      <p class="note">{TEXT.intro}</p>
      <label class="field">
        <span class="sr">{TEXT.search}</span>
        <input type="search" placeholder={TEXT.searchPlaceholder} bind:value={query} autocomplete="off" spellcheck="false" data-testid="ds-assign-search" />
      </label>
      <div class="list" role="group" aria-label={TEXT.search} data-testid="ds-assign-list">
        {#if searchError}
          <p class="problem" role="alert">{searchError}</p>
        {:else if matched === null}
          <div class="muted"><Loading text={TEXT.loading} /></div>
        {:else if rows.length === 0}
          <p class="muted" role="status" data-testid="ds-assign-none">{searching ? TEXT.loading : TEXT.none}</p>
        {:else}
          {#each rows as r (r.name)}
            <label class="cand" class:on={selected.includes(r.name)}>
              <input type="checkbox" checked={selected.includes(r.name)} onchange={() => toggle(r.name)} aria-label={TEXT.pick(r.name)} data-testid="ds-assign-candidate" />
              <span class="mono name" title={r.name}>{r.name}</span>
              <HealthDot status={r.health} />
              <span class="muted num">{formatBytes(r.store_bytes)}</span>
            </label>
          {/each}
        {/if}
      </div>
      <div class="foot">
        {#if matched !== null}<span class="muted" data-testid="ds-assign-count">{TEXT.count(rows.length, matched)}</span>{/if}
        {#if matched !== null && rows.length < matched && limit < MAX_ASSIGN}
          <button type="button" class="link" onclick={() => (limit = Math.min(limit + CANDIDATE_PAGE, MAX_ASSIGN))} data-testid="ds-assign-more">{TEXT.more}</button>
        {/if}
      </div>
      <div class="sel" data-testid="ds-assign-selected">
        <strong>{selected.length === 0 ? TEXT.noneSelected : TEXT.selected(selected.length)}</strong>
        {#if capNote}<span class="problem" role="alert">{TEXT.capReached}</span>{/if}
        <div class="chips">
          {#each selected as n (n)}
            <span class="chip"><span class="mono">{n}</span><button type="button" aria-label={TEXT.remove(n)} onclick={() => toggle(n)}>&times;</button></span>
          {/each}
        </div>
      </div>
      <label class="opt" class:off={policy === null}>
        <input type="checkbox" bind:checked={applyPolicy} disabled={policy === null} data-testid="ds-assign-policy" />
        <span>{policy === null ? TEXT.policyNone : TEXT.policyOption(policy)}</span>
      </label>
      {#if policy === null}<p class="muted" data-testid="ds-assign-policy-why">{TEXT.policyNoneWhy}</p>{/if}
      <p class="muted small" data-testid="ds-assign-policy-note">{TEXT.policyNote}</p>
    </div>
  </ConfirmDialog>
{:else if step === 'review'}
  <ConfirmDialog
    title={TEXT.reviewTitle(stream)}
    tone="warn"
    wide
    confirmLabel={busy ? TEXT.adding : TEXT.add(selected.length)}
    {busy}
    {error}
    confirmDisabled={gate.disabled}
    confirmDescribedby={gate.describedby}
    confirmTitle={gate.reason}
    cancelLabel={TEXT.back}
    onconfirm={() => void submit()}
    oncancel={() => ((step = 'pick'), (error = null))}
  >
    {#snippet reason()}<AccessReason action="datastreams.assign" suffix="dialog" align="end" />{/snippet}
    <div class="form" data-testid="ds-assign-review">
      <p>{TEXT.reviewIntro(selected.length)}</p>
      <ul class="names" data-testid="ds-assign-review-list">
        {#each selected as n (n)}<li class="mono">{n}</li>{/each}
      </ul>
      <p>{applyPolicy && policy !== null ? TEXT.reviewPolicy(policy) : TEXT.reviewNoPolicy}</p>
      <p class="muted small">{TEXT.reviewPartial}</p>
    </div>
  </ConfirmDialog>
{:else if summary && response}
  <ConfirmDialog
    title={TEXT.resultTitle(stream)}
    tone={summary.tone === 'ok' ? 'normal' : 'warn'}
    wide
    hideConfirm
    confirmLabel={TEXT.close}
    cancelLabel={TEXT.close}
    onconfirm={onclose}
    oncancel={onclose}
  >
    <div class="form" data-testid="ds-assign-result" data-tone={summary.tone}>
      <p class:problem={summary.tone !== 'ok'} role="status" data-testid="ds-assign-headline">{summary.headline}</p>
      {#if summary.failed.length > 0}
        <h3>{TEXT.notAdded}</h3>
        <ul class="names" data-testid="ds-assign-failed">
          {#each summary.failed as f (f.index)}
            <li><span class="mono">{f.index}</span>: {f.reason}{TEXT.status(f.status)}</li>
          {/each}
        </ul>
      {/if}
      {#if summary.policyFailed.length > 0}
        <h3>{TEXT.noPolicy}</h3>
        <ul class="names" data-testid="ds-assign-policy-failed">
          {#each summary.policyFailed as f (f.index)}
            <li><span class="mono">{f.index}</span>: {f.reason}{TEXT.status(f.status)}</li>
          {/each}
        </ul>
      {/if}
      {#if summary.added.length > 0}
        <h3>{TEXT.addedHeading}</h3>
        <ul class="names" data-testid="ds-assign-added">
          {#each summary.added as n (n)}<li class="mono">{n}</li>{/each}
        </ul>
      {/if}
    </div>
  </ConfirmDialog>
{/if}

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  p {
    margin: 0;
  }
  h3 {
    font-size: 13px;
    margin: 4px 0 0;
  }
  .note,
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
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .field input {
    width: 100%;
  }
  .list {
    border: 1px solid var(--border);
    border-radius: 6px;
    max-height: 240px;
    overflow: auto;
    background: var(--surface);
  }
  .list > p {
    padding: 12px;
  }
  .cand {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) auto auto;
    gap: 10px;
    align-items: center;
    padding: 4px 10px;
    cursor: pointer;
    border-bottom: 1px solid var(--row-border);
  }
  .cand:hover,
  .cand.on {
    background: var(--accent-soft);
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .num {
    font-variant-numeric: tabular-nums;
    min-width: 64px;
    text-align: right;
  }
  .foot {
    display: flex;
    gap: 12px;
    align-items: center;
  }
  .link {
    border: none;
    background: none;
    padding: 0;
    color: var(--accent);
    text-decoration: underline;
    cursor: pointer;
  }
  .sel {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    max-height: 84px;
    overflow: auto;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 0 4px 0 8px;
    background: var(--accent-soft);
  }
  .chip button {
    border: none;
    background: none;
    padding: 0 4px;
    cursor: pointer;
    color: var(--text-muted);
  }
  .opt {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .opt.off {
    color: var(--text-muted);
  }
  .names {
    margin: 0;
    padding-left: 18px;
    max-height: 200px;
    overflow: auto;
  }
</style>
