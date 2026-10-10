<script lang="ts">
  // Deleting snapshots always names them: the dialog lists every snapshot that will go, focus starts
  // on Cancel, and the server insists on the same list (it refuses a wildcard or an empty list).
  import type { SnapshotDeleteResult } from '../api-types/SnapshotDeleteResult';
  import { aliasErrorText } from '../lib/aliases';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { formatInt } from '../lib/format';
  import { deleteBody, deleteRequest } from '../lib/snapshots';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import EsRequestView from './EsRequestView.svelte';

  const TEXT = {
    title: (n: number) => (n === 1 ? 'Delete this snapshot?' : `Delete these ${formatInt(n)} snapshots?`),
    intro: (n: number, repo: string) => `${n === 1 ? 'This snapshot' : `These ${formatInt(n)} snapshots`} will be deleted from the repository ${repo}.`,
    listLabel: 'Snapshots to delete',
    effect:
      'This cannot be undone. Snapshots are incremental: only the data that no other snapshot uses is freed, and the other snapshots are not affected. A snapshot that is still running is aborted.',
    confirm: (n: number) => (n === 1 ? 'Delete snapshot' : `Delete ${formatInt(n)} snapshots`),
    deleting: 'Deleting…',
  };

  interface Props {
    apiBase: string;
    repo: string;
    names: string[];
    onsent: (result: SnapshotDeleteResult) => void;
    oncancel: () => void;
  }

  let { apiBase, repo, names, onsent, oncancel }: Props = $props();

  const gate = $derived(access.gate('snapshots.delete', undefined, 'dialog'));

  let busy = $state(false);
  let error = $state<string | null>(null);

  async function send() {
    busy = true;
    error = null;
    try {
      onsent(await api.post<SnapshotDeleteResult>(`${apiBase}/repositories/${encodeURIComponent(repo)}/snapshots/_delete`, deleteBody(names)));
    } catch (e) {
      error = aliasErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<ConfirmDialog title={TEXT.title(names.length)} tone="danger" confirmLabel={busy ? TEXT.deleting : TEXT.confirm(names.length)} {busy} {error} confirmDisabled={gate.disabled} confirmDescribedby={gate.describedby} confirmTitle={gate.reason} onconfirm={() => void send()} {oncancel}>
  {#snippet reason()}<AccessReason action="snapshots.delete" suffix="dialog" align="end" />{/snippet}
  <p class="intro" data-testid="delete-intro">{TEXT.intro(names.length, repo)}</p>
  <ul class="names" aria-label={TEXT.listLabel} data-testid="delete-names">
    {#each names as n (n)}<li class="mono">{n}</li>{/each}
  </ul>
  <p class="effect">{TEXT.effect}</p>
  <EsRequestView request={deleteRequest(repo, names)} testid="delete-request" />
</ConfirmDialog>

<style>
  .intro,
  .effect {
    margin: 0;
  }
  .effect {
    color: var(--text-muted);
    font-size: 13px;
  }
  .names {
    margin: 0;
    padding: 6px 10px 6px 28px;
    max-height: 11rem;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface-2);
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }
</style>
