<script lang="ts">
  // The review step of Create index: exactly the method, path, and body that will be sent to
  // Elasticsearch (read-only), with focus on Back. Sending is one PUT; an error from Elasticsearch
  // is shown as it came and the step stays open.
  import { onMount } from 'svelte';
  import type { CreateIndexAck } from '../api-types/CreateIndexAck';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import AccessReason from './AccessReason.svelte';
  import ErrorView from './ErrorView.svelte';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    title: 'Review the request',
    intro: 'This request will be sent to Elasticsearch exactly as shown. If the index already exists or Elasticsearch refuses anything in it, you see its answer here and nothing is created.',
    request: 'Request',
    jsonLabel: 'The request body that will be sent',
    emptyBody: 'The body is empty: the index is created with defaults and whatever templates apply.',
    back: 'Back to the form',
    create: 'Create index',
    creating: 'Creating…',
  };

  interface Props {
    apiBase: string;
    name: string;
    /** The request path for Elasticsearch, for example `/my-index`. */
    path: string;
    /** The pretty body that is shown and sent. */
    body: string;
    onsent: (ack: CreateIndexAck) => void;
    onback: () => void;
  }

  let { apiBase, name, path, body, onsent, onback }: Props = $props();

  let busy = $state(false);
  let error = $state<unknown>(null);
  let backButton = $state<HTMLButtonElement>();
  const gate = $derived(access.gate('index.create', name));
  const empty = $derived(body.trim() === '{}');

  // The safe choice has focus; Enter does not create an index by accident.
  onMount(() => backButton?.focus());

  async function send() {
    busy = true;
    error = null;
    try {
      const ack = await api.put<CreateIndexAck>(`${apiBase}/indices/${encodeURIComponent(name)}`, JSON.parse(body));
      onsent(ack);
    } catch (e) {
      error = e;
    } finally {
      busy = false;
    }
  }
</script>

<section class="review" aria-labelledby="create-review-title" data-testid="create-review">
  <h3 id="create-review-title">{TEXT.title}</h3>
  <p class="intro">{TEXT.intro}</p>
  <p class="req"><span class="lbl">{TEXT.request}</span> <code data-testid="create-review-request">PUT {path}</code></p>
  <JsonEditor value={body} readOnly ariaLabel={TEXT.jsonLabel} height="16rem" testid="create-review-json" />
  {#if empty}
    <p class="note" data-testid="create-review-empty">{TEXT.emptyBody}</p>
  {/if}
  {#if error}
    <div data-testid="create-review-error">
      <ErrorView {error} compact />
    </div>
  {/if}
  <div class="buttons">
    <button type="button" bind:this={backButton} onclick={onback} disabled={busy} data-testid="create-review-back">{TEXT.back}</button>
    <button
      type="button"
      class="primary"
      onclick={send}
      disabled={busy || gate.disabled}
      aria-describedby={gate.describedby}
      title={gate.reason}
      data-testid="create-review-send">{busy ? TEXT.creating : TEXT.create}</button
    >
    {#if gate.disabled}<AccessReason action="index.create" scope={name} />{/if}
  </div>
</section>

<style>
  .review {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  h3 {
    margin: 0;
    font-size: 16px;
  }
  .intro,
  .note {
    margin: 0;
    color: var(--text-muted);
  }
  .req {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .lbl {
    color: var(--text-muted);
    font-size: 12.5px;
    margin-right: 6px;
  }
  code {
    font-family: var(--mono);
    font-size: 13px;
  }
  .buttons {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
</style>
