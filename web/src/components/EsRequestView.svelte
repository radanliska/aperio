<script lang="ts">
  // The exact request a write sends to Elasticsearch: method and path, then the body (read-only).
  // Used by the review step of every repository and snapshot write.
  import type { EsRequest } from '../lib/snapshots';
  import JsonEditor from './JsonEditor.svelte';

  const TEXT = {
    bodyLabel: 'The request body that will be sent',
    noBody: 'This request has no body.',
  };

  let { request, testid }: { request: EsRequest; testid: string } = $props();
</script>

<p class="req mono" data-testid="{testid}-line">{request.method} {request.path}</p>
{#if request.body}
  <JsonEditor value={request.body} readOnly ariaLabel={TEXT.bodyLabel} height="12rem" {testid} />
{:else}
  <p class="nobody">{TEXT.noBody}</p>
{/if}

<style>
  .req {
    margin: 0;
    font-size: 12.5px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
  }
  .nobody {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
  }
</style>
