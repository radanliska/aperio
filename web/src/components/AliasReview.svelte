<script lang="ts">
  // The review step every alias write goes through: the actions in words, then exactly the JSON that
  // will be sent (read-only), with focus on Cancel. Sending is one atomic `POST _aliases`; an error
  // from Elasticsearch is shown here word for word and the dialog stays open.
  import type { AliasAction } from '../api-types/AliasAction';
  import { aliasScopes } from '../lib/access';
  import { api } from '../lib/api';
  import { actionsBody, actionsJson, aliasErrorText, hasRemove, summarize, type ActionSummary } from '../lib/aliases';
  import { checkIndicesSoon, gateAny } from '../lib/indexCheck';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    title: 'Review the request',
    send: 'Send request',
    sending: 'Sending…',
    intro: (n: number) =>
      n === 1
        ? 'One action will be sent to Elasticsearch as it is shown below.'
        : `${n} actions will be sent to Elasticsearch in one request. They apply together or not at all, in this order.`,
    jsonLabel: 'The request body that will be sent',
    request: 'POST /_aliases',
    add: (s: ActionSummary) =>
      `Add ${list('alias', 'aliases', s.aliases)} to ${list('index', 'indices', s.indices)}${extras(s)}`,
    remove: (s: ActionSummary) =>
      `Remove ${list('alias', 'aliases', s.aliases)} from ${list('index', 'indices', s.indices)}`,
    withFilter: 'with a filter',
    withRouting: (r: string) => `routing ${r}`,
    asWrite: 'as the write index',
    notWrite: 'not the write index',
    hidden: 'hidden',
    removeWarning: 'Removing an alias takes it away from the index at once. Applications that use the alias lose access through it.',
  };

  function list(one: string, many: string, names: string[]): string {
    return names.length === 1 ? `${one} ${names[0]}` : `${many} ${names.join(', ')}`;
  }

  function extras(s: ActionSummary): string {
    const parts: string[] = [];
    if (s.filter) parts.push(TEXT.withFilter);
    if (s.routing) parts.push(TEXT.withRouting(s.routing));
    if (s.write === true) parts.push(TEXT.asWrite);
    if (s.write === false) parts.push(TEXT.notWrite);
    if (s.hidden) parts.push(TEXT.hidden);
    return parts.length ? ` (${parts.join(', ')})` : '';
  }

  interface Props {
    apiBase: string;
    actions: AliasAction[];
    /** Called with the acknowledgement of Elasticsearch after a successful send. */
    onsent: () => void;
    oncancel: () => void;
  }

  let { apiBase, actions, onsent, oncancel }: Props = $props();

  let busy = $state(false);
  let error = $state<string | null>(null);
  const removing = $derived(hasRemove(actions));
  const summaries = $derived(actions.map(summarize));
  const json = $derived(actionsJson(actions));
  // One atomic request: a known refusal for any index it names would refuse all of it.
  const touched = $derived(aliasScopes(actionsBody(actions)));
  const gate = $derived(gateAny('aliases.write', touched, 'review'));
  $effect(() => checkIndicesSoon(touched));

  async function send() {
    busy = true;
    error = null;
    try {
      await api.post(`${apiBase}/aliases`, actionsBody(actions));
      onsent();
    } catch (e) {
      error = aliasErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<ConfirmDialog
  title={TEXT.title}
  tone={removing ? 'danger' : 'warn'}
  confirmLabel={busy ? TEXT.sending : TEXT.send}
  {busy}
  {error}
  confirmDisabled={gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  onconfirm={() => void send()}
  {oncancel}
>
  {#snippet reason()}{#if gate.disabled}<AccessReason action="aliases.write" scope={gate.scope} suffix="review" align="end" />{/if}{/snippet}
  <p class="intro" data-testid="alias-review-intro">{TEXT.intro(actions.length)}</p>
  <ol class="steps" data-testid="alias-review-steps">
    {#each summaries as s, i (i)}
      <li data-testid="alias-review-step" class:remove={s.kind === 'remove'}>{s.kind === 'add' ? TEXT.add(s) : TEXT.remove(s)}</li>
    {/each}
  </ol>
  {#if removing}<p class="warn">{TEXT.removeWarning}</p>{/if}
  <p class="req mono">{TEXT.request}</p>
  <JsonEditor value={json} readOnly ariaLabel={TEXT.jsonLabel} height="12rem" testid="alias-review-json" />
</ConfirmDialog>

<style>
  .intro {
    margin: 0;
  }
  .steps {
    margin: 0;
    padding-left: 22px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-family: var(--mono);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  .steps .remove {
    color: var(--error);
  }
  .warn {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .req {
    margin: 0;
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .mono {
    font-family: var(--mono);
  }
</style>
