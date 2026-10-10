<script lang="ts">
  // Create a snapshot: name (a date-math name is fine), index patterns, options with hints, then a
  // review of the exact request, then Send. The snapshot starts in the background.
  import { aliasErrorText } from '../lib/aliases';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import {
    createBody,
    emptyCreateDraft,
    parseMetadata,
    snapshotCreateRequest,
    snapshotNameProblem,
    type CreateDraft,
  } from '../lib/snapshots';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import EsRequestView from './EsRequestView.svelte';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    title: (repo: string) => `Create a snapshot in ${repo}`,
    reviewTitle: 'Review the request',
    review: 'Review request',
    create: 'Create snapshot',
    sending: 'Sending…',
    name: 'Snapshot name',
    nameHint:
      'Lowercase, without spaces or commas. A date-math name is resolved by Elasticsearch when the snapshot starts: <nightly-{now/d}> becomes nightly-2026.11.05.',
    namePlaceholder: 'nightly-1  or  <nightly-{now/d}>',
    nameExample: 'Example: <nightly-{now/d}> gives a new name every day.',
    indices: 'Indices',
    indicesHint:
      'Index names or patterns, separated by commas or lines: logs-*, -logs-2026.01.*, my-index. A name starting with - removes matches. Leave empty to include every index (and data stream) of the cluster.',
    indicesPlaceholder: 'all indices',
    ignoreUnavailable: 'Ignore missing indices',
    ignoreUnavailableHint: 'Without it, a name that matches no index makes the snapshot fail. With it, missing and closed indices are skipped.',
    globalState: 'Include the cluster state',
    globalStateHint:
      'Adds the persistent cluster settings, templates, ILM policies and similar cluster-wide data. Restoring it later can overwrite what the target cluster has. On by default in Elasticsearch.',
    partial: 'Allow a partial snapshot',
    partialHint:
      'Without it the snapshot fails when a primary shard is not available. With it the snapshot is taken from the shards that are, and its state is PARTIAL.',
    metadata: 'Metadata (JSON object, optional)',
    metadataHint: 'Free-form notes kept with the snapshot, for example who took it and why. Shown in the snapshot details.',
    metadataLabel: 'Snapshot metadata',
    back: 'Back to the form',
    intro: 'The snapshot is taken in the background. Follow it on the Running tab; it appears in the list at once with the state IN PROGRESS.',
    problems: {
      empty: 'Enter a name.',
      too_long: 'The name is longer than 255 bytes.',
      leading: 'The name must not start with an underscore.',
      uppercase: 'The name must be lowercase.',
      chars: 'The name must not contain spaces, commas, wildcards, or any of \\ / ? " < > | #.',
      metadata: 'The metadata must be a valid JSON object.',
    },
  };

  interface Props {
    apiBase: string;
    repo: string;
    onsent: (name: string) => void;
    oncancel: () => void;
  }

  let { apiBase, repo, onsent, oncancel }: Props = $props();

  let draft = $state<CreateDraft>(emptyCreateDraft());
  let step = $state<'form' | 'review'>('form');
  let metaOk = $state(true);
  let tried = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);

  const nameProblem = $derived(snapshotNameProblem(draft.name, true));
  const metaProblem = $derived(!metaOk || !parseMetadata(draft.metadata).ok);
  const blocked = $derived(nameProblem !== null || metaProblem);
  const body = $derived(createBody(draft));

  // Review leads to the write: a known refusal turns both steps off.
  const gate = $derived(access.gate('snapshots.create', undefined, 'dialog'));

  function toReview() {
    tried = true;
    if (!blocked) step = 'review';
  }

  async function send() {
    busy = true;
    error = null;
    try {
      await api.put(`${apiBase}/repositories/${encodeURIComponent(repo)}/snapshots/${encodeURIComponent(draft.name)}`, body);
      onsent(draft.name);
    } catch (e) {
      error = aliasErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

{#key step}
  {#if step === 'form'}
    <ConfirmDialog title={TEXT.title(repo)} confirmLabel={TEXT.review} confirmDisabled={gate.disabled} confirmDescribedby={gate.describedby} confirmTitle={gate.reason} focus="none" onconfirm={toReview} {oncancel}>
      {#snippet reason()}<AccessReason action="snapshots.create" suffix="dialog" align="end" />{/snippet}
      <div class="form" data-testid="snap-create-form">
        <label class="field">
          <span>{TEXT.name} <Hint text={TEXT.nameHint} label={TEXT.name} /></span>
          <input type="text" bind:value={draft.name} placeholder={TEXT.namePlaceholder} autocomplete="off" spellcheck="false" aria-invalid={tried && nameProblem !== null} data-testid="snap-create-name" />
          <span class="example">{TEXT.nameExample}</span>
          {#if tried && nameProblem}<span class="bad" role="alert">{TEXT.problems[nameProblem]}</span>{/if}
        </label>
        <label class="field">
          <span>{TEXT.indices} <Hint text={TEXT.indicesHint} label={TEXT.indices} /></span>
          <input type="text" bind:value={draft.indices} placeholder={TEXT.indicesPlaceholder} autocomplete="off" spellcheck="false" data-testid="snap-create-indices" />
        </label>
        <label class="check"><input type="checkbox" bind:checked={draft.include_global_state} data-testid="snap-create-global" /> <span>{TEXT.globalState}</span> <Hint text={TEXT.globalStateHint} label={TEXT.globalState} /></label>
        <label class="check"><input type="checkbox" bind:checked={draft.partial} data-testid="snap-create-partial" /> <span>{TEXT.partial}</span> <Hint text={TEXT.partialHint} label={TEXT.partial} /></label>
        <label class="check"><input type="checkbox" bind:checked={draft.ignore_unavailable} data-testid="snap-create-ignore" /> <span>{TEXT.ignoreUnavailable}</span> <Hint text={TEXT.ignoreUnavailableHint} label={TEXT.ignoreUnavailable} /></label>
        <div class="field">
          <span class="lbl">{TEXT.metadata} <Hint text={TEXT.metadataHint} label={TEXT.metadata} /></span>
          <JsonEditor bind:value={draft.metadata} bind:valid={metaOk} ariaLabel={TEXT.metadataLabel} height="5rem" testid="snap-create-metadata" />
          {#if tried && metaProblem}<span class="bad" role="alert">{TEXT.problems.metadata}</span>{/if}
        </div>
      </div>
    </ConfirmDialog>
  {:else}
    <ConfirmDialog title={TEXT.reviewTitle} tone="warn" confirmLabel={busy ? TEXT.sending : TEXT.create} {busy} {error} confirmDisabled={gate.disabled} confirmDescribedby={gate.describedby} confirmTitle={gate.reason} onconfirm={() => void send()} {oncancel}>
      {#snippet reason()}<AccessReason action="snapshots.create" suffix="dialog" align="end" />{/snippet}
      <p class="intro">{TEXT.intro}</p>
      <EsRequestView request={snapshotCreateRequest(repo, draft.name, body)} testid="snap-create-review" />
      <button type="button" class="link" onclick={() => (step = 'form')} data-testid="snap-create-back">{TEXT.back}</button>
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
  .example {
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .bad {
    color: var(--error);
    font-size: 12.5px;
  }
  .intro {
    margin: 0;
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
