<script lang="ts">
  import { resizableTable } from '../lib/resizableTable';
  import Loading from './Loading.svelte';
  import type { RepositoryCleanup } from '../api-types/RepositoryCleanup';
  import type { RepositoryRow } from '../api-types/RepositoryRow';
  import type { RepositoryVerify } from '../api-types/RepositoryVerify';
  import { aliasErrorText } from '../lib/aliases';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { formatBytes, formatInt } from '../lib/format';
  import { repoDeleteRequest } from '../lib/snapshots';
  import { TableSort } from '../lib/tablesort.svelte';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import ErrorView from './ErrorView.svelte';
  import EsRequestView from './EsRequestView.svelte';
  import Hint from './Hint.svelte';
  import RepositoryDialog from './RepositoryDialog.svelte';
  import SortTh from './SortTh.svelte';

  const TEXT = {
    introLabel: 'About repositories and snapshots',
    create: 'Create repository',
    refresh: 'Refresh',
    count: (n: number) => `${formatInt(n)} ${n === 1 ? 'repository' : 'repositories'}`,
    loading: 'Loading the repositories…',
    empty: 'No repository is registered in this cluster yet. Create one to start taking snapshots.',
    table: 'Repositories',
    columns: { name: 'Name', type: 'Type', location: 'Location', actions: 'Actions' },
    noLocation: '–',
    snapshots: 'Snapshots',
    snapshotsTitle: (name: string) => `Show the snapshots in ${name}`,
    verify: 'Verify',
    verifying: 'Verifying…',
    verifyTitle: (name: string) => `Check that every node can use ${name}`,
    cleanup: 'Clean up',
    cleanupTitle: (name: string) => `Remove data in ${name} that no snapshot uses`,
    edit: 'Edit',
    editTitle: (name: string) => `Edit the settings of ${name}`,
    remove: 'Delete',
    removeTitle: (name: string) => `Remove the registration of ${name}`,
    verified: (name: string, nodes: string[]) =>
      nodes.length === 0 ? `${name} was verified, but no node was named.` : `${name} verified by ${nodes.length} ${nodes.length === 1 ? 'node' : 'nodes'}: ${nodes.join(', ')}.`,
    cleanedUp: (name: string, bytes: number, blobs: number) => `Clean-up of ${name} finished: ${formatBytes(bytes)} reclaimed in ${formatInt(blobs)} ${blobs === 1 ? 'file' : 'files'}.`,
    saved: (name: string) => `Repository ${name} was saved.`,
    removed: (name: string) => `Repository ${name} was removed from the cluster. Its data was not touched.`,
    dismiss: 'Dismiss',
    cleanupTitleDialog: (name: string) => `Clean up ${name}?`,
    cleanupBody: (name: string) =>
      `Elasticsearch scans ${name} and deletes the data files that no snapshot refers to any more. This can take a while on a big repository, and no snapshot may be taken or deleted in it meanwhile.`,
    cleanupConfirm: 'Clean up',
    cleaning: 'Cleaning up…',
    deleteTitle: (name: string) => `Delete repository ${name}?`,
    deleteBody: (name: string) =>
      `Only the registration of ${name} is removed from this cluster. The snapshots and all other data stay in the repository, untouched, and registering it again with the same settings brings them back. Until then they cannot be listed or restored here.`,
    deleteConfirm: 'Delete repository',
    deleting: 'Deleting…',
    secretsNote: 'Settings that may hold a secret (password, key, token, credentials) are never shown; they appear as ********.',
  };

  interface Props {
    apiBase: string;
    repos: RepositoryRow[] | null;
    error: unknown;
    intro: string;
    reload: () => Promise<void>;
    onopen: (name: string) => void;
  }

  let { apiBase, repos, error, intro, reload, onopen }: Props = $props();

  type Dialog =
    | { kind: 'create' }
    | { kind: 'edit'; row: RepositoryRow }
    | { kind: 'cleanup'; name: string }
    | { kind: 'delete'; name: string };

  // Create, verify, clean up, edit and delete need the same privilege: one sentence next to "Create repository".
  const gate = $derived(access.gate('repositories.write'));
  const dialogGate = $derived(access.gate('repositories.write', undefined, 'dialog'));

  let dialog = $state.raw<Dialog | null>(null);
  const ts = new TableSort({ sort: 'name', dir: 'asc' });
  const rowValue = (r: RepositoryRow, k: string): string => (k === 'name' ? r.name : k === 'type' ? r.type : r.summary);
  let notice = $state('');
  let problem = $state('');
  let busy = $state(false);
  let verifying = $state('');
  let dialogError = $state<string | null>(null);

  const path = (name: string) => `${apiBase}/repositories/${encodeURIComponent(name)}`;

  async function verify(name: string) {
    verifying = name;
    problem = '';
    notice = '';
    try {
      const r = await api.post<RepositoryVerify>(`${path(name)}/verify`, {});
      notice = TEXT.verified(name, r.nodes.map((n) => n.name));
    } catch (e) {
      problem = aliasErrorText(e);
    } finally {
      verifying = '';
    }
  }

  async function cleanup(name: string) {
    busy = true;
    dialogError = null;
    try {
      const r = await api.post<RepositoryCleanup>(`${path(name)}/cleanup`, {});
      notice = TEXT.cleanedUp(name, r.deleted_bytes, r.deleted_blobs);
      problem = '';
      dialog = null;
      await reload();
    } catch (e) {
      dialogError = aliasErrorText(e);
    } finally {
      busy = false;
    }
  }

  async function remove(name: string) {
    busy = true;
    dialogError = null;
    try {
      await api.delete(path(name));
      notice = TEXT.removed(name);
      problem = '';
      dialog = null;
      await reload();
    } catch (e) {
      dialogError = aliasErrorText(e);
    } finally {
      busy = false;
    }
  }

  function open(d: Dialog) {
    dialogError = null;
    dialog = d;
  }
</script>

<div class="panel" data-testid="repo-panel">
  <div class="toolbar">
    <button
      type="button"
      class="primary"
      disabled={gate.disabled}
      aria-describedby={gate.describedby}
      title={gate.reason}
      onclick={() => open({ kind: 'create' })}
      data-testid="repo-create">{TEXT.create}</button
    >
    <AccessReason action="repositories.write" />
    <button type="button" onclick={() => void reload()}>{TEXT.refresh}</button>
    <Hint text={intro} label={TEXT.introLabel} />
    {#if repos}<span class="count" role="status" data-testid="repo-count">{TEXT.count(repos.length)}</span>{/if}
  </div>

  {#if notice}
    <div class="notice" role="status" data-testid="repo-notice">
      <span>{notice}</span>
      <button type="button" class="link" onclick={() => (notice = '')}>{TEXT.dismiss}</button>
    </div>
  {/if}
  {#if problem}
    <div class="problem" role="alert" data-testid="repo-problem">{problem}</div>
  {/if}

  <div class="body">
    {#if error}
      <ErrorView {error} onretry={() => void reload()} />
    {:else if repos === null}
      <div class="state"><Loading text={TEXT.loading} /></div>
    {:else if repos.length === 0}
      <p class="state" data-testid="repo-empty">{TEXT.empty}</p>
    {:else}
      <div class="scroll">
        <table use:resizableTable={{ id: 'repositories' }} aria-label={TEXT.table} data-testid="repo-table">
          <thead>
            <tr>
              <SortTh label={TEXT.columns.name} {...ts.col('name')} />
              <SortTh label={TEXT.columns.type} {...ts.col('type')} />
              <SortTh label={TEXT.columns.location} {...ts.col('location')} />
              <SortTh label={TEXT.columns.actions} exempt="Buttons that act on one repository, not data" />
            </tr>
          </thead>
          <tbody>
            {#each ts.apply(repos, rowValue, (r) => r.name) as r (r.name)}
              <tr data-testid="repo-row" data-name={r.name}>
                <td class="mono strong"><button type="button" class="namelink" title={TEXT.snapshotsTitle(r.name)} onclick={() => onopen(r.name)} data-testid="repo-name">{r.name}</button></td>
                <td><span class="type">{r.type}</span></td>
                <td class="mono" title={r.summary}>{r.summary || TEXT.noLocation}</td>
                <td>
                  <span class="acts">
                    <button type="button" class="mini" title={TEXT.snapshotsTitle(r.name)} onclick={() => onopen(r.name)} data-testid="repo-open">{TEXT.snapshots}</button>
                    <button type="button" class="mini" title={gate.reason ?? TEXT.verifyTitle(r.name)} disabled={gate.disabled || verifying !== ''} aria-describedby={gate.describedby} onclick={() => void verify(r.name)} data-testid="repo-verify">{verifying === r.name ? TEXT.verifying : TEXT.verify}</button>
                    <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.cleanupTitle(r.name)} onclick={() => open({ kind: 'cleanup', name: r.name })} data-testid="repo-cleanup">{TEXT.cleanup}</button>
                    <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.editTitle(r.name)} onclick={() => open({ kind: 'edit', row: r })} data-testid="repo-edit">{TEXT.edit}</button>
                    <button type="button" class="mini danger" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.removeTitle(r.name)} onclick={() => open({ kind: 'delete', name: r.name })} data-testid="repo-delete">{TEXT.remove}</button>
                  </span>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <p class="foot">{TEXT.secretsNote}</p>
    {/if}
  </div>
</div>

{#if dialog?.kind === 'create'}
  <RepositoryDialog
    {apiBase}
    onsent={(name) => {
      dialog = null;
      notice = TEXT.saved(name);
      void reload();
    }}
    oncancel={() => (dialog = null)}
  />
{:else if dialog?.kind === 'edit'}
  <RepositoryDialog
    {apiBase}
    existing={dialog.row}
    onsent={(name) => {
      dialog = null;
      notice = TEXT.saved(name);
      void reload();
    }}
    oncancel={() => (dialog = null)}
  />
{:else if dialog?.kind === 'cleanup'}
  {@const name = dialog.name}
  <ConfirmDialog title={TEXT.cleanupTitleDialog(name)} tone="warn" confirmLabel={busy ? TEXT.cleaning : TEXT.cleanupConfirm} {busy} error={dialogError} confirmDisabled={dialogGate.disabled} confirmDescribedby={dialogGate.describedby} confirmTitle={dialogGate.reason} onconfirm={() => void cleanup(name)} oncancel={() => (dialog = null)}>
    {#snippet reason()}<AccessReason action="repositories.write" suffix="dialog" align="end" />{/snippet}
    <p class="text">{TEXT.cleanupBody(name)}</p>
  </ConfirmDialog>
{:else if dialog?.kind === 'delete'}
  {@const name = dialog.name}
  <ConfirmDialog title={TEXT.deleteTitle(name)} tone="danger" confirmLabel={busy ? TEXT.deleting : TEXT.deleteConfirm} {busy} error={dialogError} confirmDisabled={dialogGate.disabled} confirmDescribedby={dialogGate.describedby} confirmTitle={dialogGate.reason} onconfirm={() => void remove(name)} oncancel={() => (dialog = null)}>
    {#snippet reason()}<AccessReason action="repositories.write" suffix="dialog" align="end" />{/snippet}
    <p class="text" data-testid="repo-delete-text">{TEXT.deleteBody(name)}</p>
    <EsRequestView request={repoDeleteRequest(name)} testid="repo-delete-request" />
  </ConfirmDialog>
{/if}

<style>
  .panel {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  .primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
  }
  .notice,
  .problem {
    padding: 6px 16px;
    display: flex;
    gap: 12px;
    align-items: center;
  }
  .notice {
    background: color-mix(in srgb, var(--ok) 14%, var(--surface));
    border-top: 1px solid var(--ok);
    border-bottom: 1px solid var(--ok);
  }
  .problem {
    background: color-mix(in srgb, var(--error) 12%, var(--surface));
    border-top: 1px solid var(--error);
    border-bottom: 1px solid var(--error);
    overflow-wrap: anywhere;
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: var(--surface);
    border-top: 1px solid var(--border);
  }
  .scroll {
    overflow-x: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    min-width: 640px;
  }
  table :global(th),
  td {
    text-align: left;
    padding: 6px 16px;
    border-bottom: 1px solid var(--row-border);
    vertical-align: middle;
  }
  table :global(th) {
    font-weight: 600;
    color: var(--text-muted);
    font-size: 13px;
    background: var(--surface-2);
  }
  td.mono {
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .strong {
    font-weight: 600;
  }
  td.strong {
    white-space: nowrap;
  }
  @media (max-width: 700px) {
    table {
      min-width: 0;
    }
    table :global(th),
    td {
      padding: 6px 8px;
    }
    .toolbar,
    .foot {
      padding-left: 8px;
      padding-right: 8px;
    }
  }
  .type {
    font-family: var(--mono);
    font-size: 12px;
    padding: 1px 8px;
    border: 1px solid var(--border);
    border-radius: 10px;
  }
  .acts {
    display: inline-flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  .mini {
    padding: 0 8px;
    font-size: 12px;
    line-height: 20px;
  }
  .mini.danger {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  .state {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
  .foot {
    margin: 0;
    padding: 8px 16px;
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .text {
    margin: 0;
  }
  .namelink {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    font: inherit;
    overflow-wrap: anywhere;
  }
  .namelink:hover {
    text-decoration: underline;
  }
  .namelink:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .link {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  .link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
</style>
