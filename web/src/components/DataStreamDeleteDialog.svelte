<script lang="ts">
  // "Delete" of a data stream: one literal name, and the stream's name typed to confirm. The text
  // says plainly that every backing index and all its documents are deleted.
  import { untrack } from 'svelte';
  import type { DataStreamDeleteResponse } from '../api-types/DataStreamDeleteResponse';
  import { access } from '../lib/access.svelte';
  import { ApiError, api } from '../lib/api';
  import { formatBytes, formatInt } from '../lib/format';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';

  const TEXT = {
    title: (stream: string) => `Delete the data stream ${stream}?`,
    warning: 'This deletes the data stream and ALL of its backing indices with every document in them. It cannot be undone.',
    counts: (indices: number, docs: number | null, size: number | null) =>
      `${formatInt(indices)} backing ${indices === 1 ? 'index' : 'indices'}${docs === null ? '' : `, ${formatInt(docs)} documents`}${size === null ? '' : `, ${formatBytes(size)}`} will be deleted.`,
    phraseLabel: 'Type the name of the data stream to confirm:',
    confirm: 'Delete data stream',
    deleting: 'Deleting…',
    cancel: 'Cancel',
  };

  interface Props {
    apiBase: string;
    stream: string;
    /** Facts of the stream for the warning (from the row or the detail); null when unknown. */
    indices: number;
    docs: number | null;
    sizeBytes: number | null;
    onclose: () => void;
    /** Called after the stream was deleted. */
    ondone: () => void;
  }

  let { apiBase, stream, indices, docs, sizeBytes, onclose, ondone }: Props = $props();

  const gate = $derived(access.gate('datastreams.delete', undefined, 'dialog'));
  const url = untrack(() => `${apiBase}/data-streams/${encodeURIComponent(stream)}`);
  let busy = $state(false);
  let error = $state<string | null>(null);

  async function submit() {
    busy = true;
    error = null;
    try {
      await api.delete<DataStreamDeleteResponse>(url);
      ondone();
      onclose();
    } catch (e) {
      error = e instanceof ApiError ? e.message : e instanceof Error ? e.message : 'The request failed.';
    } finally {
      busy = false;
    }
  }
</script>

<ConfirmDialog
  title={TEXT.title(stream)}
  tone="danger"
  confirmLabel={busy ? TEXT.deleting : TEXT.confirm}
  phrase={stream}
  phraseMatches={(typed) => typed.trim() === stream}
  phraseLabel={TEXT.phraseLabel}
  enterConfirms={false}
  {busy}
  {error}
  confirmDisabled={gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  cancelLabel={TEXT.cancel}
  onconfirm={() => void submit()}
  oncancel={onclose}
>
  {#snippet reason()}<AccessReason action="datastreams.delete" suffix="dialog" align="end" />{/snippet}
  <div data-testid="ds-delete-dialog">
    <p data-testid="ds-delete-warning">{TEXT.warning}</p>
    <p data-testid="ds-delete-counts">{TEXT.counts(indices, docs, sizeBytes)}</p>
  </div>
</ConfirmDialog>
