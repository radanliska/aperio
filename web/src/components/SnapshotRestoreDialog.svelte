<script lang="ts">
  import Loading from './Loading.svelte';
  // Restore a snapshot: which indices, how they are renamed, the options, a live preview from the
  // server (source -> target, and a warning for every index that already exists open, which
  // Elasticsearch refuses to restore over), then a review of the exact request, then Send. Focus is
  // on Cancel in the review.
  import { untrack } from 'svelte';
  import type { RestorePreview } from '../api-types/RestorePreview';
  import { aliasErrorText } from '../lib/aliases';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { formatInt } from '../lib/format';
  import { TableSort } from '../lib/tablesort.svelte';
  import {
    emptyRestoreDraft,
    parseMetadata,
    previewParams,
    renameIncomplete,
    restoreBody,
    restoreRequest,
    summarizePreview,
    type RestoreDraft,
  } from '../lib/snapshots';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import EsRequestView from './EsRequestView.svelte';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    title: (snapshot: string) => `Restore ${snapshot}`,
    reviewTitle: 'Review the request',
    review: 'Review request',
    restore: 'Restore',
    sending: 'Sending…',
    indices: 'Indices to restore',
    indicesHint:
      'Index names or patterns of the snapshot, separated by commas or lines: logs-*, -logs-2026.01.*. A name starting with - removes matches. Leave empty to restore every index of the snapshot.',
    indicesPlaceholder: 'all indices of the snapshot',
    renamePattern: 'Rename pattern',
    renamePatternHint:
      'A regular expression matched against each index name, for example (.+). With the replacement it gives the new name, so restored indices can sit next to the existing ones. Both fields go together.',
    renameReplacement: 'Rename replacement',
    renameReplacementHint: 'The new name; $1 stands for the first group of the pattern. With (.+) and restored-$1 the index logs-1 becomes restored-logs-1.',
    globalState: 'Restore the cluster state',
    globalStateHint:
      'Also restores the persistent cluster settings, templates, ILM policies and similar data stored in the snapshot, replacing what the cluster has. Off by default.',
    aliases: 'Restore aliases',
    aliasesHint: 'Brings back the aliases of the restored indices. Turn it off when the aliases already point somewhere else.',
    partial: 'Allow a partial restore',
    partialHint: 'Lets Elasticsearch restore indices whose snapshot is PARTIAL, that is, some shards were not saved. Those shards come back empty.',
    ignoreUnavailable: 'Ignore indices that are not in the snapshot',
    ignoreUnavailableHint: 'Without it, a name in the list that the snapshot does not hold makes the restore fail.',
    indexSettings: 'Index settings to override (JSON object, optional)',
    indexSettingsHint: 'Settings applied to every restored index instead of the saved ones, for example {"index.number_of_replicas": 0}.',
    indexSettingsLabel: 'Index settings to override',
    ignoreSettings: 'Settings not to restore',
    ignoreSettingsHint: 'Setting keys of the snapshot to leave out, separated by commas, for example index.refresh_interval.',
    previewTitle: 'What will be restored',
    previewLoading: 'Looking at the snapshot…',
    previewFailed: (m: string) => `The preview failed: ${m}`,
    summary: (matched: number, total: number) => `${formatInt(matched)} of ${formatInt(total)} ${total === 1 ? 'index' : 'indices'} of the snapshot selected.`,
    none: 'No index of the snapshot matches. Nothing would be restored.',
    conflicts: (n: number) =>
      `${formatInt(n)} ${n === 1 ? 'index already exists' : 'indices already exist'} and ${n === 1 ? 'is' : 'are'} open. Elasticsearch refuses to restore over an open index: close or delete it, or rename the restored index.`,
    replacing: (n: number) => `${formatInt(n)} closed ${n === 1 ? 'index exists and will be replaced' : 'indices exist and will be replaced'}.`,
    truncated: (shown: number, matched: number) => `The table shows the first ${formatInt(shown)} of ${formatInt(matched)}.`,
    table: 'Indices to restore',
    columns: { source: 'In the snapshot', target: 'Restored as', state: 'In the cluster' },
    warning: 'Already exists, open',
    warningShort: 'exists, open',
    replaced: 'Exists, closed: replaced',
    free: 'new',
    unknown: 'unknown',
    renameIncomplete: 'Give both the rename pattern and the replacement, or neither.',
    badJson: 'The index settings must be a valid JSON object.',
    back: 'Back to the form',
    reviewIntro: 'The restore starts in the background; follow it on the Running tab.',
    reviewConflicts: (n: number) => `${formatInt(n)} of the selected ${n === 1 ? 'index' : 'indices'} would collide with an open index, so Elasticsearch will refuse the request.`,
    reviewNone: 'No index is selected, so Elasticsearch will answer with an error.',
  };

  interface Props {
    apiBase: string;
    repo: string;
    snapshot: string;
    onsent: (snapshot: string) => void;
    oncancel: () => void;
  }

  let { apiBase, repo, snapshot, onsent, oncancel }: Props = $props();

  let draft = $state<RestoreDraft>(emptyRestoreDraft());
  let step = $state<'form' | 'review'>('form');
  let settingsOk = $state(true);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let preview = $state.raw<RestorePreview | null>(null);
  let previewError = $state('');
  let previewing = $state(true);

  const incomplete = $derived(renameIncomplete(draft));
  const settingsBad = $derived(!settingsOk || !parseMetadata(draft.index_settings).ok);
  const blocked = $derived(incomplete || settingsBad);
  const body = $derived(restoreBody(draft));
  const summary = $derived(preview ? summarizePreview(preview) : null);

  // The preview follows what is typed, 300 ms after the last keystroke; an older request is dropped.
  $effect(() => {
    const params = previewParams(draft);
    const ac = new AbortController();
    const timer = setTimeout(async () => {
      untrack(() => (previewing = true));
      try {
        const p = await api.get<RestorePreview>(
          `${apiBase}/repositories/${encodeURIComponent(repo)}/snapshots/${encodeURIComponent(snapshot)}/restore-preview`,
          params,
          ac.signal,
        );
        if (ac.signal.aborted) return;
        preview = p;
        previewError = '';
      } catch (e) {
        if (ac.signal.aborted) return;
        previewError = aliasErrorText(e);
      } finally {
        if (!ac.signal.aborted) previewing = false;
      }
    }, 300);
    return () => {
      clearTimeout(timer);
      ac.abort();
    };
  });

  // Review leads to the write: a known refusal turns both steps off.
  const gate = $derived(access.gate('snapshots.restore', undefined, 'dialog'));

  async function send() {
    busy = true;
    error = null;
    try {
      await api.post(`${apiBase}/repositories/${encodeURIComponent(repo)}/snapshots/${encodeURIComponent(snapshot)}/restore`, body);
      onsent(snapshot);
    } catch (e) {
      error = aliasErrorText(e);
    } finally {
      busy = false;
    }
  }

  const ts = new TableSort({ sort: 'source', dir: 'asc' });
  const STATE_RANK = { warn: 0, replace: 1, free: 2, unknown: 3 } as const;
  const rowValue = (r: { source: string; target: string | null; exists: boolean; open: boolean }, k: string): string | number =>
    k === 'source' ? r.source : k === 'target' ? (r.target ?? '') : STATE_RANK[cellState(r)];

  function cellState(r: { exists: boolean; open: boolean; target: string | null }): 'warn' | 'replace' | 'free' | 'unknown' {
    if (r.target === null) return 'unknown';
    return r.open ? 'warn' : r.exists ? 'replace' : 'free';
  }
</script>

{#key step}
  {#if step === 'form'}
    <ConfirmDialog title={TEXT.title(snapshot)} confirmLabel={TEXT.review} confirmDisabled={blocked || gate.disabled} confirmDescribedby={gate.describedby} confirmTitle={gate.reason} focus="none" onconfirm={() => (step = 'review')} {oncancel}>
      {#snippet reason()}<AccessReason action="snapshots.restore" suffix="dialog" align="end" />{/snippet}
      <div class="form" data-testid="restore-form">
        <label class="field">
          <span>{TEXT.indices} <Hint text={TEXT.indicesHint} label={TEXT.indices} /></span>
          <input type="text" bind:value={draft.indices} placeholder={TEXT.indicesPlaceholder} autocomplete="off" spellcheck="false" data-testid="restore-indices" />
        </label>
        <div class="grid">
          <label class="field">
            <span>{TEXT.renamePattern} <Hint text={TEXT.renamePatternHint} label={TEXT.renamePattern} /></span>
            <input type="text" bind:value={draft.rename_pattern} placeholder="(.+)" autocomplete="off" spellcheck="false" aria-invalid={incomplete} data-testid="restore-rename-pattern" />
          </label>
          <label class="field">
            <span>{TEXT.renameReplacement} <Hint text={TEXT.renameReplacementHint} label={TEXT.renameReplacement} /></span>
            <input type="text" bind:value={draft.rename_replacement} placeholder="restored-$1" autocomplete="off" spellcheck="false" aria-invalid={incomplete} data-testid="restore-rename-replacement" />
          </label>
        </div>
        {#if incomplete}<span class="bad" role="alert">{TEXT.renameIncomplete}</span>{/if}

        <label class="check"><input type="checkbox" bind:checked={draft.include_global_state} data-testid="restore-global" /> <span>{TEXT.globalState}</span> <Hint text={TEXT.globalStateHint} label={TEXT.globalState} /></label>
        <label class="check"><input type="checkbox" bind:checked={draft.include_aliases} data-testid="restore-aliases" /> <span>{TEXT.aliases}</span> <Hint text={TEXT.aliasesHint} label={TEXT.aliases} /></label>
        <label class="check"><input type="checkbox" bind:checked={draft.partial} data-testid="restore-partial" /> <span>{TEXT.partial}</span> <Hint text={TEXT.partialHint} label={TEXT.partial} /></label>
        <label class="check"><input type="checkbox" bind:checked={draft.ignore_unavailable} data-testid="restore-ignore" /> <span>{TEXT.ignoreUnavailable}</span> <Hint text={TEXT.ignoreUnavailableHint} label={TEXT.ignoreUnavailable} /></label>

        <div class="field">
          <span class="lbl">{TEXT.indexSettings} <Hint text={TEXT.indexSettingsHint} label={TEXT.indexSettings} /></span>
          <JsonEditor bind:value={draft.index_settings} bind:valid={settingsOk} ariaLabel={TEXT.indexSettingsLabel} height="5rem" testid="restore-settings" />
          {#if settingsBad}<span class="bad" role="alert">{TEXT.badJson}</span>{/if}
        </div>
        <label class="field">
          <span>{TEXT.ignoreSettings} <Hint text={TEXT.ignoreSettingsHint} label={TEXT.ignoreSettings} /></span>
          <input type="text" bind:value={draft.ignore_index_settings} placeholder="index.refresh_interval" autocomplete="off" spellcheck="false" data-testid="restore-ignore-settings" />
        </label>

        <section class="preview" aria-label={TEXT.previewTitle} data-testid="restore-preview">
          <h3>{TEXT.previewTitle}</h3>
          {#if previewError}
            <p class="bad" role="alert" data-testid="restore-preview-error">{TEXT.previewFailed(previewError)}</p>
          {:else if preview === null}
            <p class="muted"><Loading text={TEXT.previewLoading} /></p>
          {:else if summary}
            <p class="sum" role="status" aria-busy={previewing} data-testid="restore-summary">{TEXT.summary(summary.matched, preview.snapshot_indices)}</p>
            {#if preview.rename_error}<p class="warnline" data-testid="restore-rename-error">{preview.rename_error}</p>{/if}
            {#if summary.matched === 0}
              <p class="warnline">{TEXT.none}</p>
            {/if}
            {#if summary.conflicts > 0}
              <p class="warnline" role="alert" data-testid="restore-conflicts">&#9888; {TEXT.conflicts(summary.conflicts)}</p>
            {/if}
            {#if summary.replacing > 0}<p class="muted">{TEXT.replacing(summary.replacing)}</p>{/if}
            {#if summary.matched > 0}
              <div class="tablewrap">
                <table data-resize-exempt="dialog, drawer, popup or nested table" aria-label={TEXT.table} data-testid="restore-table">
                  <thead>
                    <tr>
                      <SortTh label={TEXT.columns.source} {...ts.col('source')} />
                      <SortTh label={TEXT.columns.target} {...ts.col('target')} />
                      <SortTh label={TEXT.columns.state} {...ts.col('state')} />
                    </tr>
                  </thead>
                  <tbody>
                    {#each ts.apply(preview.rows, rowValue, (r) => r.source) as r (r.source)}
                      {@const s = cellState(r)}
                      <tr class:warn={s === 'warn'} data-testid="restore-row" data-state={s}>
                        <td class="mono">{r.source}</td>
                        <td class="mono">&rarr; {r.target ?? TEXT.unknown}</td>
                        <td>
                          {#if s === 'warn'}<span class="mark" title={TEXT.warning} data-testid="restore-warning">&#9888; {TEXT.warningShort}</span>
                          {:else if s === 'replace'}<span class="muted">{TEXT.replaced}</span>
                          {:else if s === 'free'}<span class="muted">{TEXT.free}</span>
                          {:else}<span class="muted">{TEXT.unknown}</span>{/if}
                        </td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              </div>
              {#if summary.truncated}<p class="muted">{TEXT.truncated(summary.shown, summary.matched)}</p>{/if}
            {/if}
          {/if}
        </section>
      </div>
    </ConfirmDialog>
  {:else}
    <ConfirmDialog title={TEXT.reviewTitle} tone="warn" confirmLabel={busy ? TEXT.sending : TEXT.restore} {busy} {error} confirmDisabled={gate.disabled} confirmDescribedby={gate.describedby} confirmTitle={gate.reason} onconfirm={() => void send()} {oncancel}>
      {#snippet reason()}<AccessReason action="snapshots.restore" suffix="dialog" align="end" />{/snippet}
      <p class="intro">{TEXT.reviewIntro}</p>
      {#if summary && summary.conflicts > 0}<p class="warnline" role="alert" data-testid="restore-review-conflicts">&#9888; {TEXT.reviewConflicts(summary.conflicts)}</p>{/if}
      {#if summary && summary.matched === 0}<p class="warnline">{TEXT.reviewNone}</p>{/if}
      <EsRequestView request={restoreRequest(repo, snapshot, body)} testid="restore-review" />
      <button type="button" class="link" onclick={() => (step = 'form')} data-testid="restore-back">{TEXT.back}</button>
    </ConfirmDialog>
  {/if}
{/key}

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field > span:first-child,
  .lbl {
    font-size: 13px;
    color: var(--text-muted);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 10px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .bad {
    color: var(--error);
    font-size: 12.5px;
    margin: 0;
  }
  .intro {
    margin: 0;
  }
  .preview {
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 8px 10px;
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .preview h3 {
    margin: 0;
    font-size: 14px;
  }
  .sum {
    margin: 0;
  }
  .muted {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .warnline {
    margin: 0;
    padding: 6px 8px;
    border: 1px solid var(--warn);
    border-radius: 4px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .tablewrap {
    max-height: 12rem;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface);
  }
  table {
    width: 100%;
    border-collapse: collapse;
    font-size: 12.5px;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 3px 8px;
    border-bottom: 1px solid var(--row-border);
    vertical-align: top;
  }
  table :global(th) {
    position: sticky;
    top: 0;
    background: var(--surface-2);
    color: var(--text-muted);
    font-weight: 600;
  }
  tr.warn td {
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
  }
  .mono {
    font-family: var(--mono);
    overflow-wrap: anywhere;
  }
  .mark {
    color: var(--warn-text);
    font-weight: 600;
    white-space: nowrap;
  }
  .link {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
    align-self: flex-start;
  }
  .link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  input[type='text'] {
    font-family: var(--mono);
  }
</style>
