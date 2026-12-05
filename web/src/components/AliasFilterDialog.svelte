<script lang="ts">
  import Loading from './Loading.svelte';
  // The filter of one alias, read-only. It is fetched when the dialog opens (the list only says
  // whether a filter exists).
  import type { IndexAliases } from '../api-types/IndexAliases';
  import { api } from '../lib/api';
  import { aliasErrorText } from '../lib/aliases';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    title: (alias: string, index: string) => `Filter of ${alias} on ${index}`,
    close: 'Close',
    loading: 'Loading the filter…',
    none: 'This alias has no filter.',
    label: 'The alias filter as JSON',
    failed: (message: string) => `The filter could not be read: ${message}`,
  };

  interface Props {
    apiBase: string;
    alias: string;
    index: string;
    onclose: () => void;
  }

  let { apiBase, alias, index, onclose }: Props = $props();

  let text = $state<string | null>(null);
  let error = $state<string | null>(null);

  $effect(() => {
    const c = new AbortController();
    api
      .get<IndexAliases>(`${apiBase}/indices/${encodeURIComponent(index)}/aliases`, { alias }, c.signal)
      .then((r) => {
        const info = r.aliases.find((a) => a.alias === alias);
        text = info?.filter ? JSON.stringify(info.filter, null, 2) : '';
      })
      .catch((e: unknown) => {
        if (!c.signal.aborted) error = TEXT.failed(aliasErrorText(e));
      });
    return () => c.abort();
  });
</script>

<ConfirmDialog
  title={TEXT.title(alias, index)}
  confirmLabel={TEXT.close}
  cancelLabel={TEXT.close}
  hideConfirm
  {error}
  onconfirm={onclose}
  oncancel={onclose}
>
  {#if text === null && error === null}
    <div><Loading text={TEXT.loading} /></div>
  {:else if text === ''}
    <p data-testid="alias-filter-none">{TEXT.none}</p>
  {:else if text !== null}
    <JsonEditor value={text} readOnly ariaLabel={TEXT.label} height="14rem" testid="alias-filter-view" />
  {/if}
</ConfirmDialog>
