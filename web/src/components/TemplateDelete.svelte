<script lang="ts">
  import Loading from './Loading.svelte';
  // The confirmation for deleting a template. A component template that is still used by composable
  // templates is listed here with a warning: Elasticsearch refuses the delete while it is used, and its
  // reason is shown word for word if the request is sent anyway.
  import { untrack } from 'svelte';
  import type { TemplateDetail } from '../api-types/TemplateDetail';
  import type { TemplateRow } from '../api-types/TemplateRow';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { esRequest, templateErrorText, templatePath, type TemplateKind } from '../lib/templates';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';

  const TEXT = {
    title: (kind: TemplateKind, name: string) => `Delete ${kind === 'component' ? 'component' : 'composable'} template ${name}`,
    send: 'Delete template',
    sending: 'Deleting…',
    intro: (name: string) => `${name} will be deleted from the cluster. Indices that were created from it keep their settings and mappings.`,
    introComponent: (name: string) =>
      `${name} will be deleted from the cluster. Indices that were created with it keep their settings and mappings.`,
    request: 'The request that will be sent',
    loadingUsers: 'Looking for the templates that use it…',
    usedTitle: (n: number) => `Used by ${n} composable ${n === 1 ? 'template' : 'templates'}`,
    usedWarning:
      'Elasticsearch refuses to delete a component template while a composable template lists it in composed_of. Remove it from those templates first, or send the request anyway to see the reason.',
    unused: 'No composable template uses it.',
    usersFailed: 'The templates that use it could not be read, so this list may be incomplete.',
  };

  interface Props {
    apiBase: string;
    kind: TemplateKind;
    row: TemplateRow;
    ondeleted: (name: string) => void;
    oncancel: () => void;
  }

  let { apiBase, kind, row, ondeleted, oncancel }: Props = $props();

  const gate = $derived(access.gate('templates.write', undefined, 'dialog'));

  let busy = $state(false);
  let error = $state<string | null>(null);
  let loading = $state(untrack(() => kind === 'component'));
  let failed = $state(false);
  let users = $state<string[]>([]);

  $effect(() => {
    if (kind !== 'component') return;
    const ctl = new AbortController();
    api
      .get<TemplateDetail>(templatePath(apiBase, kind, row.name), undefined, ctl.signal)
      .then((d) => {
        users = d.used_by;
      })
      .catch(() => {
        if (ctl.signal.aborted) return;
        // The row has the first names; the dialog can still warn.
        users = row.used_by;
        failed = true;
      })
      .finally(() => {
        if (!ctl.signal.aborted) loading = false;
      });
    return () => ctl.abort();
  });

  async function send() {
    busy = true;
    error = null;
    try {
      await api.delete(templatePath(apiBase, kind, row.name));
      ondeleted(row.name);
    } catch (e) {
      error = templateErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<ConfirmDialog
  title={TEXT.title(kind, row.name)}
  tone="danger"
  confirmLabel={busy ? TEXT.sending : TEXT.send}
  confirmDisabled={loading || gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  {busy}
  {error}
  onconfirm={() => void send()}
  {oncancel}
>
  {#snippet reason()}<AccessReason action="templates.write" suffix="dialog" align="end" />{/snippet}
  <p class="p" data-testid="tpl-delete-intro">{kind === 'component' ? TEXT.introComponent(row.name) : TEXT.intro(row.name)}</p>
  {#if kind === 'component'}
    {#if loading}
      <div class="muted"><Loading text={TEXT.loadingUsers} /></div>
    {:else if users.length > 0}
      <div class="used" data-testid="tpl-delete-used">
        <strong>{TEXT.usedTitle(users.length)}</strong>
        <ul>
          {#each users as u (u)}<li class="mono">{u}</li>{/each}
        </ul>
        <p class="warn" role="alert">{TEXT.usedWarning}</p>
      </div>
    {:else}
      <p class="muted" data-testid="tpl-delete-unused">{TEXT.unused}</p>
    {/if}
    {#if failed}<p class="muted">{TEXT.usersFailed}</p>{/if}
  {/if}
  <p class="req">{TEXT.request}</p>
  <p class="mono code">{esRequest('DELETE', kind, row.name, false)}</p>
</ConfirmDialog>

<style>
  .p,
  .muted,
  .req {
    margin: 0;
  }
  .muted,
  .req {
    color: var(--text-muted);
    font-size: 13px;
  }
  .used {
    padding: 8px 10px;
    border: 1px solid var(--warn);
    border-radius: 4px;
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
  }
  .used ul {
    margin: 6px 0;
    padding-left: 22px;
    max-height: 9rem;
    overflow: auto;
  }
  .warn {
    margin: 0;
    font-size: 13px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .code {
    margin: 0;
    overflow-wrap: anywhere;
  }
</style>
