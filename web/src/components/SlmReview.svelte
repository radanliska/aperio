<script lang="ts">
  // The review step every SLM write goes through (policy save and delete, execute now, start, stop, and the
  // retention run): what will happen in words, then the exact Elasticsearch request (method, path, and body,
  // read-only), with an explicit Send button. An error from Elasticsearch is shown here word for word and the
  // dialog stays open.
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import { isRiskySlmWrite, slmErrorText, slmWriteAction, type SlmWrite } from '../lib/slm';
  import AccessReason from './AccessReason.svelte';
  import ConfirmDialog from './ConfirmDialog.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    title: 'Review the request',
    sending: 'Sending…',
    send: {
      put_policy: 'Save policy',
      delete_policy: 'Delete policy',
      execute: 'Run now',
      start: 'Start SLM',
      stop: 'Stop SLM',
      retention: 'Run retention now',
    },
    what: {
      put_policy: (name: string) =>
        `The policy ${name} will be created, or replaced if it exists. Its next run follows the new schedule. Fields the form leaves empty are removed from the stored policy.`,
      delete_policy: (name: string) =>
        `The policy ${name} will be deleted. It stops taking snapshots; the snapshots it already took stay in the repository until you delete them (or another retention rule does).`,
      execute: (name: string) => `The policy ${name} will take a snapshot now, with its own settings, in addition to its schedule. The snapshot name comes from the policy's name pattern.`,
      start: () => 'Snapshot lifecycle management will be started: policies run on their schedules and retention runs again.',
      stop: () =>
        'Snapshot lifecycle management will be stopped for the whole cluster. While it is stopped, no policy takes a snapshot on its schedule and no retention rule deletes old snapshots, until SLM is started again. A snapshot that is running finishes first, so the mode shows STOPPING for a while.',
      retention: () =>
        'The retention rule of every policy runs now: snapshots older than their policy keeps them (or beyond its maximum count) are DELETED from their repositories. This is what the nightly retention run does, started early. Deleted snapshots cannot be restored.',
    },
    requestLabel: 'The request that will be sent to Elasticsearch',
    jsonLabel: 'The request body that will be sent',
    noBody: 'No body.',
  };

  interface Props {
    apiBase: string;
    write: SlmWrite;
    /** Called with the answer of Elasticsearch after it acknowledged the write. */
    onsent: (answer: unknown) => void;
    oncancel: () => void;
  }

  let { apiBase, write, onsent, oncancel }: Props = $props();

  let busy = $state(false);
  let error = $state<string | null>(null);
  const action = $derived(slmWriteAction(write));
  const gate = $derived(access.gate(action, undefined, 'review'));
  const risky = $derived(isRiskySlmWrite(write));
  const json = $derived(write.body === undefined ? '' : JSON.stringify(write.body, null, 2));
  const sentence = $derived(
    write.kind === 'start' || write.kind === 'stop' || write.kind === 'retention' ? TEXT.what[write.kind]() : TEXT.what[write.kind](write.subject),
  );

  async function send() {
    busy = true;
    error = null;
    try {
      const path = `${apiBase}/${write.apiPath}`;
      let answer: unknown;
      if (write.kind === 'put_policy') answer = await api.put(path, write.body);
      else if (write.kind === 'delete_policy') answer = await api.delete(path);
      else answer = await api.post(path, {});
      onsent(answer);
    } catch (e) {
      error = slmErrorText(e);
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
  {#snippet reason()}<AccessReason {action} suffix="review" align="end" />{/snippet}
  <p class="what" data-testid="slm-review-what">{sentence}</p>
  <p class="req mono" aria-label={TEXT.requestLabel} data-testid="slm-review-request">{write.method} {write.esPath}</p>
  {#if json !== ''}
    <JsonEditor value={json} readOnly ariaLabel={TEXT.jsonLabel} height="14rem" testid="slm-review-json" />
  {:else}
    <p class="nobody">{TEXT.noBody}</p>
  {/if}
</ConfirmDialog>

<style>
  .what {
    margin: 0;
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
