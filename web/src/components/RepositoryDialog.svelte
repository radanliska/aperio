<script lang="ts">
  // Create or edit a repository: a form per type (fs, s3) or the raw JSON (any other type, or "Edit
  // as JSON"), then a review of the exact request, then Send. Focus on Cancel in the review.
  import { untrack } from 'svelte';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { aliasErrorText } from '../lib/aliases';
  import {
    S3_STORAGE_CLASSES,
    draftFromRepository,
    emptyRepoDraft,
    hasMasked,
    jsonFitsForm,
    parseRepoJson,
    repoFormBody,
    repoFormProblems,
    repoPutRequest,
    repositoryNameProblem,
    type RepoDraft,
    type RepoKind,
  } from '../lib/snapshots';
  import type { RepositoryRow } from '../api-types/RepositoryRow';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import EsRequestView from './EsRequestView.svelte';
  import Hint from './Hint.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    createTitle: 'Create repository',
    editTitle: (name: string) => `Edit repository ${name}`,
    review: 'Review request',
    reviewTitle: 'Review the request',
    create: 'Create repository',
    save: 'Save repository',
    sending: 'Sending…',
    name: 'Repository name',
    nameHint: 'The name snapshots refer to. It cannot be changed later; register a new repository under another name instead.',
    type: 'Type',
    types: { fs: 'Shared file system (fs)', s3: 'Amazon S3 (s3)', other: 'Other type (raw JSON)' } as Record<RepoKind, string>,
    typeHint:
      'fs needs path.repo set on every node and the same directory mounted on all of them. s3 needs the S3 client credentials in the Elasticsearch keystore. Other types (gcs, azure, url, ...) are entered as JSON.',
    location: 'Location',
    locationHint: 'A directory below path.repo on every node, for example /usr/share/elasticsearch/backups/my-repo.',
    compress: 'Compress snapshot metadata',
    compressHint: 'Compresses the index metadata files in the repository. The data files are never compressed. On by default.',
    chunkSize: 'Chunk size',
    chunkHint: 'Large files are split into chunks of at most this size, for example 1gb. Empty keeps Elasticsearch\'s default.',
    maxSnapshot: 'Max snapshot speed per node',
    maxRestore: 'Max restore speed per node',
    speedHint: 'Throttles the repository per node, for example 40mb (megabytes per second). Empty keeps the default; 0 means unlimited.',
    bucket: 'Bucket',
    basePath: 'Base path',
    basePathHint: 'A path inside the bucket. Several repositories can share a bucket when their base paths differ.',
    client: 'Client name',
    clientHint: 'The name of the S3 client whose credentials are in the keystore (default: "default").',
    storageClass: 'Storage class',
    storageDefault: 'Default (standard)',
    json: 'Edit as JSON',
    jsonHint: 'The whole request body: {"type": ..., "settings": {...}}. Going back to the form is possible when the form has a field for every setting.',
    jsonLabel: 'Repository request body',
    jsonLocked: 'Some settings have no field in the form, so this repository can only be edited as JSON.',
    jsonTemplate: '{\n  "type": "url",\n  "settings": {\n    "url": "https://example.com/backups"\n  }\n}',
    verify: 'Verify the repository on every node after saving',
    verifyHint: 'Elasticsearch writes a small test file from every node and reads it back. Switch it off only for a repository that is not reachable yet.',
    masked: 'Settings that show ******** hold a secret that Elasticsearch does not show. Replace each with its real value or remove it, because the mask itself cannot be saved.',
    back: 'Back to the form',
    required: 'required',
    problems: {
      name: { empty: 'Enter a name.', too_long: 'The name is longer than 255 bytes.', leading: 'The name must not start with an underscore.', chars: 'The name must not contain spaces, commas, wildcards, or any of \\ / ? " < > | #.' },
      location: 'Enter the location.',
      bucket: 'Enter the bucket.',
      size: 'Use a size such as 10mb or 1gb.',
      json: { syntax: 'The JSON is not valid yet.', not_object: 'The body must be a JSON object.', no_type: 'The body needs a "type" such as "fs".', no_settings: 'The body needs a "settings" object.' },
    },
    editWarning: 'Saving replaces all settings of the repository with the ones shown.',
  };

  interface Props {
    apiBase: string;
    /** The repository to edit; omit to create one. */
    existing?: RepositoryRow | undefined;
    onsent: (name: string) => void;
    oncancel: () => void;
  }

  let { apiBase, existing, onsent, oncancel }: Props = $props();

  // Only the repository the dialog was opened for counts; it does not change while the dialog is open.
  const initial = untrack(() => existing);
  const editing = initial !== undefined;
  let draft = $state<RepoDraft>(initial ? draftFromRepository(initial) : emptyRepoDraft());
  let step = $state<'form' | 'review'>('form');
  let jsonOk = $state(true);
  let tried = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);

  const nameProblem = $derived(editing ? null : repositoryNameProblem(draft.name));
  const formProblems = $derived(draft.kind === 'other' || draft.jsonMode ? {} : repoFormProblems(draft.kind, draft.fs, draft.s3));
  const parsed = $derived(draft.jsonMode || draft.kind === 'other' ? parseRepoJson(draft.json) : null);
  const masked = $derived(draft.jsonMode || draft.kind === 'other' ? hasMasked(draft.json) : false);
  const canLeaveJson = $derived(draft.kind !== 'other' && jsonFitsForm(draft.kind, draft.json));

  const body = $derived.by((): Record<string, unknown> | null => {
    if (parsed) {
      if (!parsed.ok) return null;
      return draft.verify ? parsed.body : { ...parsed.body, verify: false };
    }
    if (draft.kind === 'other') return null;
    return repoFormBody(draft.kind, draft.fs, draft.s3, draft.verify);
  });

  const blocked = $derived(
    nameProblem !== null || Object.keys(formProblems).length > 0 || (parsed !== null && (!parsed.ok || !jsonOk)) || masked || body === null,
  );

  function setKind(kind: RepoKind) {
    draft.kind = kind;
    if (kind === 'other') {
      draft.jsonMode = true;
      if (draft.json.trim() === '' || jsonFitsForm('fs', draft.json) || jsonFitsForm('s3', draft.json)) draft.json = TEXT.jsonTemplate;
    } else {
      draft.jsonMode = false;
    }
  }

  function toggleJson(on: boolean) {
    if (draft.kind === 'other') return;
    if (on) {
      draft.json = JSON.stringify(repoFormBody(draft.kind, draft.fs, draft.s3, true), null, 2);
      draft.jsonMode = true;
    } else if (canLeaveJson) {
      const p = parseRepoJson(draft.json);
      if (p.ok) {
        const settings = p.body['settings'] as Record<string, unknown>;
        const fresh = draftFromRepository({ name: draft.name, type: draft.kind, summary: '', settings } as RepositoryRow);
        draft.fs = fresh.fs;
        draft.s3 = fresh.s3;
      }
      draft.jsonMode = false;
    }
  }

  // Review leads to the write: a known refusal turns both steps off.
  const gate = $derived(access.gate('repositories.write', undefined, 'dialog'));

  function toReview() {
    tried = true;
    if (!blocked) step = 'review';
  }

  async function send() {
    if (!body) return;
    busy = true;
    error = null;
    try {
      await api.put(`${apiBase}/repositories/${encodeURIComponent(draft.name)}`, body);
      onsent(draft.name);
    } catch (e) {
      error = aliasErrorText(e);
    } finally {
      busy = false;
    }
  }

  const problem = (code: string | undefined, table: Record<string, string>) => (code ? table[code] ?? '' : '');
</script>

{#key step}
  {#if step === 'form'}
    <ConfirmDialog
      title={editing ? TEXT.editTitle(draft.name) : TEXT.createTitle}
      confirmLabel={TEXT.review}
      confirmDisabled={gate.disabled}
      confirmDescribedby={gate.describedby}
      confirmTitle={gate.reason}
      focus="none"
      onconfirm={toReview}
      {oncancel}
    >
      {#snippet reason()}<AccessReason action="repositories.write" suffix="dialog" align="end" />{/snippet}
      <div class="form" data-testid="repo-form">
        <label class="field">
          <span>{TEXT.name} <Hint text={TEXT.nameHint} label={TEXT.name} /></span>
          <input type="text" bind:value={draft.name} disabled={editing} autocomplete="off" spellcheck="false" aria-invalid={tried && nameProblem !== null} data-testid="repo-name" />
          {#if tried && nameProblem}<span class="bad" role="alert">{problem(nameProblem, TEXT.problems.name)}</span>{/if}
        </label>

        <label class="field">
          <span>{TEXT.type} <Hint text={TEXT.typeHint} label={TEXT.type} /></span>
          <select value={draft.kind} onchange={(e) => setKind(e.currentTarget.value as RepoKind)} data-testid="repo-type">
            {#each ['fs', 's3', 'other'] as k (k)}
              <option value={k}>{TEXT.types[k as RepoKind]}</option>
            {/each}
          </select>
        </label>

        {#if draft.jsonMode || draft.kind === 'other'}
          <div class="field">
            <JsonEditor bind:value={draft.json} bind:valid={jsonOk} required mode="json" ariaLabel={TEXT.jsonLabel} height="12rem" testid="repo-json" />
            {#if tried && parsed && !parsed.ok}<span class="bad" role="alert">{TEXT.problems.json[parsed.problem]}</span>{/if}
            {#if masked}<span class="bad" role="alert" data-testid="repo-masked">{TEXT.masked}</span>{/if}
          </div>
        {:else if draft.kind === 'fs'}
          <label class="field">
            <span>{TEXT.location} <Hint text={TEXT.locationHint} label={TEXT.location} /></span>
            <input type="text" bind:value={draft.fs.location} placeholder="/usr/share/elasticsearch/backups/my-repo" autocomplete="off" spellcheck="false" aria-invalid={tried && !!formProblems['location']} data-testid="repo-fs-location" />
            {#if tried && formProblems['location']}<span class="bad" role="alert">{TEXT.problems.location}</span>{/if}
          </label>
          <label class="check"><input type="checkbox" bind:checked={draft.fs.compress} data-testid="repo-fs-compress" /> <span>{TEXT.compress}</span> <Hint text={TEXT.compressHint} label={TEXT.compress} /></label>
          <div class="grid">
            <label class="field">
              <span>{TEXT.chunkSize} <Hint text={TEXT.chunkHint} label={TEXT.chunkSize} /></span>
              <input type="text" bind:value={draft.fs.chunk_size} placeholder="1gb" autocomplete="off" aria-invalid={!!formProblems['chunk_size']} data-testid="repo-fs-chunk" />
              {#if formProblems['chunk_size']}<span class="bad" role="alert">{TEXT.problems.size}</span>{/if}
            </label>
            <label class="field">
              <span>{TEXT.maxSnapshot} <Hint text={TEXT.speedHint} label={TEXT.maxSnapshot} /></span>
              <input type="text" bind:value={draft.fs.max_snapshot_bytes_per_sec} placeholder="40mb" autocomplete="off" aria-invalid={!!formProblems['max_snapshot_bytes_per_sec']} data-testid="repo-fs-max-snapshot" />
              {#if formProblems['max_snapshot_bytes_per_sec']}<span class="bad" role="alert">{TEXT.problems.size}</span>{/if}
            </label>
            <label class="field">
              <span>{TEXT.maxRestore} <Hint text={TEXT.speedHint} label={TEXT.maxRestore} /></span>
              <input type="text" bind:value={draft.fs.max_restore_bytes_per_sec} placeholder="40mb" autocomplete="off" aria-invalid={!!formProblems['max_restore_bytes_per_sec']} data-testid="repo-fs-max-restore" />
              {#if formProblems['max_restore_bytes_per_sec']}<span class="bad" role="alert">{TEXT.problems.size}</span>{/if}
            </label>
          </div>
        {:else}
          <label class="field">
            <span>{TEXT.bucket}</span>
            <input type="text" bind:value={draft.s3.bucket} autocomplete="off" spellcheck="false" aria-invalid={tried && !!formProblems['bucket']} data-testid="repo-s3-bucket" />
            {#if tried && formProblems['bucket']}<span class="bad" role="alert">{TEXT.problems.bucket}</span>{/if}
          </label>
          <div class="grid">
            <label class="field">
              <span>{TEXT.basePath} <Hint text={TEXT.basePathHint} label={TEXT.basePath} /></span>
              <input type="text" bind:value={draft.s3.base_path} autocomplete="off" spellcheck="false" data-testid="repo-s3-base-path" />
            </label>
            <label class="field">
              <span>{TEXT.client} <Hint text={TEXT.clientHint} label={TEXT.client} /></span>
              <input type="text" bind:value={draft.s3.client} placeholder="default" autocomplete="off" spellcheck="false" data-testid="repo-s3-client" />
            </label>
            <label class="field">
              <span>{TEXT.storageClass}</span>
              <select bind:value={draft.s3.storage_class} data-testid="repo-s3-storage-class">
                <option value="">{TEXT.storageDefault}</option>
                {#each S3_STORAGE_CLASSES as c (c)}<option value={c}>{c}</option>{/each}
              </select>
            </label>
          </div>
          <label class="check"><input type="checkbox" bind:checked={draft.s3.compress} data-testid="repo-s3-compress" /> <span>{TEXT.compress}</span> <Hint text={TEXT.compressHint} label={TEXT.compress} /></label>
        {/if}

        {#if draft.kind !== 'other'}
          <label class="check">
            <input type="checkbox" checked={draft.jsonMode} disabled={draft.jsonMode && !canLeaveJson} onchange={(e) => toggleJson(e.currentTarget.checked)} data-testid="repo-json-toggle" />
            <span>{TEXT.json}</span>
            <Hint text={TEXT.jsonHint} label={TEXT.json} />
          </label>
          {#if draft.jsonMode && !canLeaveJson}<p class="note">{TEXT.jsonLocked}</p>{/if}
        {/if}

        <label class="check">
          <input type="checkbox" bind:checked={draft.verify} data-testid="repo-verify-option" />
          <span>{TEXT.verify}</span>
          <Hint text={TEXT.verifyHint} label={TEXT.verify} />
        </label>
      </div>
    </ConfirmDialog>
  {:else if body}
    <ConfirmDialog
      title={TEXT.reviewTitle}
      tone="warn"
      confirmLabel={busy ? TEXT.sending : editing ? TEXT.save : TEXT.create}
      {busy}
      {error}
      confirmDisabled={gate.disabled}
      confirmDescribedby={gate.describedby}
      confirmTitle={gate.reason}
      onconfirm={() => void send()}
      {oncancel}
    >
      {#snippet reason()}<AccessReason action="repositories.write" suffix="dialog" align="end" />{/snippet}
      <EsRequestView request={repoPutRequest(draft.name, body)} testid="repo-review-json" />
      {#if editing}<p class="note">{TEXT.editWarning}</p>{/if}
      <button type="button" class="link" onclick={() => (step = 'form')} data-testid="repo-back">{TEXT.back}</button>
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
  .field > span:first-child {
    font-size: 13px;
    color: var(--text-muted);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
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
  }
  .note {
    margin: 0;
    font-size: 13px;
    color: var(--text-muted);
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
