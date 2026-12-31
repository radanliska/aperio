<script lang="ts">
  import Loading from './Loading.svelte';
  // "Roll over" of a data stream: shows the current write index and generation, offers optional
  // conditions and a dry run (a preview that changes nothing), asks for confirmation, and then
  // reports the old index, the new index, and the conditions.
  import { untrack } from 'svelte';
  import type { DataStreamDetail } from '../api-types/DataStreamDetail';
  import type { DataStreamRolloverResponse } from '../api-types/DataStreamRolloverResponse';
  import { access } from '../lib/access.svelte';
  import { ApiError, api } from '../lib/api';
  import { emptyRolloverForm, rolloverBody, rolloverHeadline, rolloverProblem, writeIndexOf } from '../lib/dsactions';
  import { formatInt } from '../lib/format';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';

  const TEXT = {
    title: (stream: string) => `Roll over ${stream}?`,
    intro:
      'A rollover creates a new backing index and makes it the write index. New documents go to the new index; the current write index keeps its documents and stops taking writes. This cannot be undone.',
    loading: 'Reading the data stream…',
    writeIndex: 'Current write index',
    generation: 'Generation',
    conditionsTitle: 'Only roll over if at least one condition is met (optional)',
    maxAge: 'Max age',
    maxAgePlaceholder: 'for example 7d',
    maxDocs: 'Max documents',
    maxDocsPlaceholder: 'for example 1000000',
    maxShardSize: 'Max primary shard size',
    maxShardSizePlaceholder: 'for example 50gb',
    conditionsNote: 'Without a condition the stream rolls over at once.',
    preview: 'Preview (dry run)',
    previewing: 'Asking…',
    previewNote: 'A dry run asks Elasticsearch what would happen and changes nothing.',
    confirm: 'Roll over',
    rolling: 'Rolling over…',
    cancel: 'Cancel',
    close: 'Close',
    resultTitle: (stream: string) => `Rollover of ${stream}`,
    oldIndex: 'Old write index',
    newIndex: 'New write index',
    conditions: 'Conditions',
    met: 'met',
    notMet: 'not met',
  };

  interface Props {
    apiBase: string;
    stream: string;
    onclose: () => void;
    /** Called after a real rollover was sent, so the screen can reload. */
    ondone: () => void;
  }

  let { apiBase, stream, onclose, ondone }: Props = $props();

  const gate = $derived(access.gate('datastreams.rollover', undefined, 'dialog'));
  const base = untrack(() => `${apiBase}/data-streams/${encodeURIComponent(stream)}`);

  let detail = $state.raw<DataStreamDetail | null>(null);
  let loadError = $state<string | null>(null);
  let form = $state(emptyRolloverForm());
  let busy = $state(false);
  let previewing = $state(false);
  let error = $state<string | null>(null);
  let preview = $state.raw<DataStreamRolloverResponse | null>(null);
  let result = $state.raw<DataStreamRolloverResponse | null>(null);

  const problem = $derived(rolloverProblem(form));
  const writeIndex = $derived(detail ? writeIndexOf(detail.backing) : null);

  $effect(() => {
    const c = new AbortController();
    api
      .get<DataStreamDetail>(base, undefined, c.signal)
      .then((d) => (detail = d))
      .catch((e: unknown) => {
        if (!c.signal.aborted) loadError = text(e);
      });
    return () => c.abort();
  });

  function text(e: unknown): string {
    return e instanceof ApiError ? e.message : e instanceof Error ? e.message : 'The request failed.';
  }

  // A changed condition makes an earlier preview stale.
  $effect(() => {
    void form.maxAge, form.maxDocs, form.maxShardSize;
    untrack(() => (preview = null));
  });

  async function runPreview() {
    previewing = true;
    error = null;
    try {
      preview = await api.post<DataStreamRolloverResponse>(`${base}/rollover`, rolloverBody(true, form));
    } catch (e) {
      error = text(e);
    } finally {
      previewing = false;
    }
  }

  async function submit() {
    busy = true;
    error = null;
    try {
      result = await api.post<DataStreamRolloverResponse>(`${base}/rollover`, rolloverBody(false, form));
      ondone();
    } catch (e) {
      error = text(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if result}
  <ConfirmDialog title={TEXT.resultTitle(stream)} tone={result.rolled_over ? 'normal' : 'warn'} wide hideConfirm confirmLabel={TEXT.close} cancelLabel={TEXT.close} onconfirm={onclose} oncancel={onclose}>
    <div class="form" data-testid="ds-rollover-result" data-rolled={result.rolled_over}>
      <p role="status" data-testid="ds-rollover-headline">{rolloverHeadline(result)}</p>
      <dl class="facts">
        <div><dt>{TEXT.oldIndex}</dt><dd class="mono" data-testid="ds-rollover-old">{result.old_index ?? '—'}</dd></div>
        <div><dt>{TEXT.newIndex}</dt><dd class="mono" data-testid="ds-rollover-new">{result.new_index ?? '—'}</dd></div>
      </dl>
      {#if result.conditions.length > 0}
        <h3>{TEXT.conditions}</h3>
        <ul class="names" data-testid="ds-rollover-conditions">
          {#each result.conditions as c (c.condition)}<li><span class="mono">{c.condition}</span>: {c.met ? TEXT.met : TEXT.notMet}</li>{/each}
        </ul>
      {/if}
    </div>
  </ConfirmDialog>
{:else}
  <ConfirmDialog
    title={TEXT.title(stream)}
    tone="warn"
    wide
    focus="auto"
    confirmLabel={busy ? TEXT.rolling : TEXT.confirm}
    {busy}
    {error}
    confirmDisabled={detail === null || problem !== null || gate.disabled}
    confirmDescribedby={gate.describedby}
    confirmTitle={gate.reason}
    cancelLabel={TEXT.cancel}
    onconfirm={() => void submit()}
    oncancel={onclose}
  >
    {#snippet reason()}<AccessReason action="datastreams.rollover" suffix="dialog" align="end" />{/snippet}
    <div class="form" data-testid="ds-rollover-dialog">
      <p>{TEXT.intro}</p>
      {#if loadError}
        <p class="problem" role="alert">{loadError}</p>
      {:else if detail === null}
        <div class="muted"><Loading text={TEXT.loading} /></div>
      {:else}
        <dl class="facts">
          <div><dt>{TEXT.writeIndex}</dt><dd class="mono" data-testid="ds-rollover-write-index">{writeIndex ?? '—'}</dd></div>
          <div><dt>{TEXT.generation}</dt><dd data-testid="ds-rollover-generation">{formatInt(detail.generation)}</dd></div>
        </dl>
      {/if}
      <details class="cond">
        <summary>{TEXT.conditionsTitle}</summary>
        <div class="grid">
          <label>{TEXT.maxAge}<input type="text" bind:value={form.maxAge} placeholder={TEXT.maxAgePlaceholder} autocomplete="off" spellcheck="false" data-testid="ds-rollover-max-age" /></label>
          <label>{TEXT.maxDocs}<input type="text" bind:value={form.maxDocs} placeholder={TEXT.maxDocsPlaceholder} autocomplete="off" inputmode="numeric" data-testid="ds-rollover-max-docs" /></label>
          <label>{TEXT.maxShardSize}<input type="text" bind:value={form.maxShardSize} placeholder={TEXT.maxShardSizePlaceholder} autocomplete="off" spellcheck="false" data-testid="ds-rollover-max-size" /></label>
        </div>
        <p class="muted small">{TEXT.conditionsNote}</p>
      </details>
      {#if problem}<p class="problem" role="alert" data-testid="ds-rollover-problem">{problem}</p>{/if}
      <div class="prev">
        <button type="button" onclick={() => void runPreview()} disabled={previewing || busy || detail === null || problem !== null || gate.disabled} data-testid="ds-rollover-preview">{previewing ? TEXT.previewing : TEXT.preview}</button>
        <span class="muted small">{TEXT.previewNote}</span>
      </div>
      {#if preview}
        <div class="preview" data-testid="ds-rollover-preview-result">
          <p role="status">{rolloverHeadline(preview)}</p>
          <dl class="facts">
            <div><dt>{TEXT.oldIndex}</dt><dd class="mono">{preview.old_index ?? '—'}</dd></div>
            <div><dt>{TEXT.newIndex}</dt><dd class="mono">{preview.new_index ?? '—'}</dd></div>
          </dl>
          {#if preview.conditions.length > 0}
            <ul class="names">
              {#each preview.conditions as c (c.condition)}<li><span class="mono">{c.condition}</span>: {c.met ? TEXT.met : TEXT.notMet}</li>{/each}
            </ul>
          {/if}
        </div>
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
  .form p {
    margin: 0;
  }
  .facts {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0;
  }
  .facts div {
    display: flex;
    gap: 8px;
    align-items: baseline;
  }
  .facts dt {
    color: var(--text-muted);
    font-size: 12px;
    min-width: 140px;
  }
  .facts dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .muted {
    color: var(--text-muted);
  }
  .small {
    font-size: 12.5px;
  }
  .problem {
    color: var(--error);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 8px 12px;
    margin-top: 8px;
  }
  .grid label {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 12.5px;
  }
  .prev {
    display: flex;
    gap: 10px;
    align-items: center;
    flex-wrap: wrap;
  }
  .preview {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 8px 10px;
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .names {
    margin: 0;
    padding-left: 18px;
  }
  h3 {
    font-size: 13px;
    margin: 4px 0 0;
  }
</style>
