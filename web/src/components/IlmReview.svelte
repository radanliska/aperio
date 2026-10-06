<script lang="ts">
  // The review step every ILM write goes through (policy save and delete, retry, move, remove, assign,
  // start and stop): what will happen in words, then the exact Elasticsearch request (method, path, and
  // body, read-only), with focus on Cancel and an explicit Send button. An error from Elasticsearch is
  // shown here word for word and the dialog stays open.
  import { access } from '../lib/access.svelte';
  import { ilmWriteAction } from '../lib/accessSelection';
  import { api } from '../lib/api';
  import { ilmErrorText, isRiskyWrite, sendBody, type IlmWrite } from '../lib/ilm';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    title: 'Review the request',
    sending: 'Sending…',
    send: {
      start: 'Start ILM',
      stop: 'Stop ILM',
      put_policy: 'Save policy',
      delete_policy: 'Delete policy',
      retry: 'Retry step',
      move: 'Move to step',
      remove: 'Remove policy',
      assign: 'Assign policy',
    },
    what: {
      start: () => 'Index lifecycle management will be started: indices will move through their phases again.',
      stop: () =>
        'Index lifecycle management will be stopped for the whole cluster. While it is stopped, no index moves to its next phase or runs a lifecycle action (rollover, shrink, delete, and so on) on any index of this cluster, until ILM is started again. Running actions finish first, so the mode shows STOPPING for a while.',
      put_policy: (name: string) => `The policy ${name} will be created, or replaced if it exists. Indices that use it follow the new version from their next phase.`,
      delete_policy: (name: string) => `The policy ${name} will be deleted.`,
      retry: (name: string) => `The failed step of ${name} will be run again.`,
      move: (name: string, detail: string) =>
        `The index ${name} will be moved to the step ${detail}. Steps in between are skipped and the actions of the phase it leaves are not finished.`,
      remove: (name: string) =>
        `The policy will be removed from ${name}. The index stays as it is and is no longer managed: nothing moves it to its next phase or deletes it.`,
      assign: (name: string, detail: string) => `The policy ${detail} will be assigned to ${name}. The index starts at the beginning of the policy.`,
    },
    inUse: (indices: number, streams: number, templates: number) => {
      const parts: string[] = [];
      if (indices > 0) parts.push(`${indices} ${indices === 1 ? 'index' : 'indices'}`);
      if (streams > 0) parts.push(`${streams} ${streams === 1 ? 'data stream' : 'data streams'}`);
      if (templates > 0) parts.push(`${templates} ${templates === 1 ? 'template' : 'templates'}`);
      return `This policy is in use by ${parts.join(', ')}. Elasticsearch refuses to delete a policy that is in use and will say which ones; remove it from them first.`;
    },
    requestLabel: 'The request that will be sent to Elasticsearch',
    jsonLabel: 'The request body that will be sent',
    noBody: 'No body.',
  };

  interface Props {
    apiBase: string;
    write: IlmWrite;
    /** For a policy delete: how many indices, data streams, and templates use it. */
    inUse?: { indices: number; dataStreams: number; templates: number };
    /** Called after Elasticsearch acknowledged the write. */
    onsent: () => void;
    oncancel: () => void;
  }

  let { apiBase, write, inUse, onsent, oncancel }: Props = $props();

  let busy = $state(false);
  let error = $state<string | null>(null);
  // The write that is about to be sent: a known refusal (for this index, for an index action) turns Send off.
  const target = $derived(ilmWriteAction(write));
  const gate = $derived(access.gate(target.action, target.scope, 'review'));
  $effect(() => {
    if (target.scope !== undefined) void access.checkIndices([target.scope]);
  });
  const risky = $derived(isRiskyWrite(write));
  const json = $derived(write.body === undefined ? '' : JSON.stringify(write.body, null, 2));
  const used = $derived(inUse !== undefined && inUse.indices + inUse.dataStreams + inUse.templates > 0);
  const sentence = $derived(
    write.kind === 'move' || write.kind === 'assign'
      ? TEXT.what[write.kind](write.subject, write.detail ?? '')
      : write.kind === 'start' || write.kind === 'stop'
        ? TEXT.what[write.kind]()
        : TEXT.what[write.kind](write.subject),
  );

  async function send() {
    busy = true;
    error = null;
    try {
      const path = `${apiBase}/${write.apiPath}`;
      // The review shows the Elasticsearch call; this server's route for an assignment is a POST.
      if (write.kind === 'put_policy') await api.put(path, sendBody(write));
      else if (write.kind === 'delete_policy') await api.delete(path);
      else await api.post(path, sendBody(write) ?? {});
      onsent();
    } catch (e) {
      error = ilmErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<ConfirmDialog
  title={TEXT.title}
  tone={risky ? 'danger' : 'warn'}
  confirmLabel={busy ? TEXT.sending : TEXT.send[write.kind]}
  {busy}
  {error}
  wide={json !== ''}
  confirmDisabled={gate.disabled}
  confirmDescribedby={gate.describedby}
  confirmTitle={gate.reason}
  onconfirm={() => void send()}
  {oncancel}
>
  {#snippet reason()}<AccessReason action={target.action} scope={target.scope} suffix="review" align="end" />{/snippet}
  <p class="what" data-testid="ilm-review-what">{sentence}</p>
  {#if write.kind === 'delete_policy' && used && inUse}
    <p class="warn" data-testid="ilm-review-inuse">{TEXT.inUse(inUse.indices, inUse.dataStreams, inUse.templates)}</p>
  {/if}
  <p class="req mono" aria-label={TEXT.requestLabel} data-testid="ilm-review-request">{write.method} {write.esPath}</p>
  {#if json !== ''}
    <JsonEditor value={json} readOnly ariaLabel={TEXT.jsonLabel} height="14rem" testid="ilm-review-json" />
  {:else}
    <p class="nobody">{TEXT.noBody}</p>
  {/if}
</ConfirmDialog>

<style>
  .what {
    margin: 0;
  }
  .warn {
    margin: 0;
    padding: 8px 10px;
    border: 1px solid var(--warn);
    border-radius: 4px;
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
  }
  .req {
    margin: 0;
    font-size: 13px;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .nobody {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
  .mono {
    font-family: var(--mono);
  }
</style>
