<script lang="ts">
  // The review step every template write goes through: the request (method and path), then exactly
  // the JSON that will be sent (read-only), with focus on Cancel. An error from Elasticsearch is shown
  // here word for word and the dialog stays open.
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { esRequest, formatBody, templateErrorText, templatePath, type TemplateKind } from '../lib/templates';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    title: (kind: TemplateKind, create: boolean) =>
      `${create ? 'Create' : 'Replace'} the ${kind === 'component' ? 'component' : 'composable'} template`,
    send: 'Send request',
    sending: 'Sending…',
    introCreate: (name: string) =>
      `${name} will be created. If a template with this name already exists, Elasticsearch refuses and nothing is changed.`,
    introReplace: (name: string) =>
      `${name} will be replaced by the body below: whatever it contained before and is not in the body is gone. Indices that already exist are not changed.`,
    jsonLabel: 'The request body that will be sent',
  };

  interface Props {
    apiBase: string;
    kind: TemplateKind;
    name: string;
    body: Record<string, unknown>;
    /** A new name: Elasticsearch must refuse an existing one. */
    create: boolean;
    onsaved: (name: string) => void;
    oncancel: () => void;
  }

  let { apiBase, kind, name, body, create, onsaved, oncancel }: Props = $props();

  const gate = $derived(access.gate('templates.write', undefined, 'dialog'));

  let busy = $state(false);
  let error = $state<string | null>(null);
  const json = $derived(formatBody(body));

  async function send() {
    busy = true;
    error = null;
    try {
      await api.put(`${templatePath(apiBase, kind, name)}${create ? '?create=true' : ''}`, body);
      onsaved(name);
    } catch (e) {
      error = templateErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<ConfirmDialog
  title={TEXT.title(kind, create)}
  tone="warn"
  confirmLabel={busy ? TEXT.sending : TEXT.send}
  confirmDisabled={gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  {busy}
  {error}
  onconfirm={() => void send()}
  {oncancel}
>
  {#snippet reason()}<AccessReason action="templates.write" suffix="dialog" align="end" />{/snippet}
  <p class="intro" data-testid="tpl-review-intro">{create ? TEXT.introCreate(name) : TEXT.introReplace(name)}</p>
  <p class="req mono" data-testid="tpl-review-request">{esRequest('PUT', kind, name, create)}</p>
  <JsonEditor value={json} readOnly ariaLabel={TEXT.jsonLabel} height="14rem" testid="tpl-review-json" />
</ConfirmDialog>

<style>
  .intro {
    margin: 0;
  }
  .req {
    margin: 0;
    font-size: 12.5px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
  }
</style>
