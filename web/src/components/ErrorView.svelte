<script lang="ts">
  import { ApiError } from '../lib/api';
  import { classifyRequest, needLines } from '../lib/access';
  import DiagnosisBlock from './DiagnosisBlock.svelte';

  const TEXT = {
    refusedTitle: 'Insufficient permissions',
    refused: 'Your account may not do this: Elasticsearch refused {method} {path} ({status}).',
    refusedNoPath: 'Your account may not do this: Elasticsearch refused the request ({status}).',
    said: 'It said:',
    elsewhere: 'The rest of the application keeps working.',
  } as const;

  interface Props {
    error: unknown;
    onretry?: () => void;
    /** Compact inline variant (banners) instead of a centered block. */
    compact?: boolean;
  }

  let { error, onretry, compact = false }: Props = $props();

  /** A refused action of a valid account: what was refused, Elasticsearch's words, what grants it. */
  const refusal = $derived.by(() => {
    if (!(error instanceof ApiError) || error.kind !== 'forbidden') return null;
    const path = error.path ? `/${error.path.replace(/^\/*api\/c\/[^/]+\//, '')}` : '';
    const c = error.path ? classifyRequest(error.method ?? 'GET', error.path) : null;
    const what = path
      ? TEXT.refused.replace('{method}', error.method ?? 'GET').replace('{path}', path).replace('{status}', String(error.status))
      : TEXT.refusedNoPath.replace('{status}', String(error.status));
    return {
      what,
      said: error.es?.reason ?? error.message,
      needs: c ? needLines(c.action) : null,
    };
  });

  /** The connection doctor's reading of the failure; the privilege refusal above already says what it would. */
  const diagnosis = $derived(error instanceof ApiError && error.diagnosis && error.diagnosis.primary.code !== 'forbidden_privilege' ? error.diagnosis : null);

  const info = $derived.by(() => {
    if (error instanceof ApiError) {
      if (error.kind === 'forbidden') {
        return {
          title: 'Insufficient permissions',
          detail: error.message,
          privilege: error.es?.privilege ?? null,
          retry: false,
        };
      }
      if (error.kind === 'network') {
        return { title: 'Cannot reach the server', detail: error.message, privilege: null, retry: true };
      }
      if (error.kind === 'cluster_unauthenticated') {
        return { title: 'The cluster needs credentials', detail: error.message, privilege: null, retry: true };
      }
      if (error.kind === 'invalid_credentials') {
        return { title: 'Wrong username or password', detail: error.message, privilege: null, retry: false };
      }
      if (error.kind === 'unauthorized') {
        return {
          title: error.es ? 'Elasticsearch rejected your credentials' : 'Signed out',
          detail: error.message,
          privilege: null,
          retry: false,
        };
      }
      const title =
        error.serverKind === 'unavailable' || error.status >= 500
          ? 'The server or Elasticsearch reported a problem'
          : 'Request failed';
      return { title, detail: error.message, privilege: null, retry: true };
    }
    const detail = error instanceof Error ? error.message : 'Unexpected error.';
    return { title: 'Something went wrong', detail, privilege: null, retry: true };
  });
</script>

{#if refusal}
  <div class="error refusal" class:compact role="alert" data-testid="refusal-panel">
    <div class="text">
      <strong>{TEXT.refusedTitle}</strong>
      <span class="detail">{refusal.what}</span>
      <span class="detail" data-testid="refusal-reason">{TEXT.said} <q>{refusal.said}</q></span>
      {#if refusal.needs}
        <span class="detail needs" data-testid="refusal-needs">
          {#each refusal.needs as line (line)}<span class="line">{line}</span>{/each}
        </span>
      {/if}
      {#if info.privilege}
        <span class="priv">Missing privilege: <code>{info.privilege}</code></span>
      {/if}
      <span class="detail">{TEXT.elsewhere}</span>
      {#if diagnosis}<DiagnosisBlock {diagnosis} />{/if}
    </div>
  </div>
{:else}
<div class="error" class:compact role="alert">
  <div class="text">
    <strong>{info.title}</strong>
    <span class="detail">{info.detail}</span>
    {#if info.privilege}
      <span class="priv">Missing privilege: <code>{info.privilege}</code></span>
    {/if}
    {#if diagnosis}<DiagnosisBlock {diagnosis} />{/if}
  </div>
  {#if onretry && info.retry}
    <button type="button" onclick={onretry}>Retry</button>
  {/if}
</div>
{/if}

<style>
  .error {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 16px;
    padding: 24px;
    color: var(--text);
  }
  .error.compact {
    justify-content: space-between;
    padding: 6px 16px;
    background: color-mix(in srgb, var(--error) 14%, var(--surface));
    border-bottom: 1px solid var(--error);
  }
  .text {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .error.compact .text {
    flex-direction: row;
    flex-wrap: wrap;
    gap: 4px 12px;
    align-items: baseline;
  }
  .error.compact .text :global(.diagnosis) {
    flex-basis: 100%;
  }
  strong {
    color: var(--error);
  }
  .detail {
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }
  .refusal strong {
    color: var(--warn-text);
  }
  .refusal.compact {
    background: color-mix(in srgb, var(--warn) 14%, var(--surface));
    border-bottom-color: var(--warn);
  }
  .detail q {
    font-family: var(--mono);
    font-size: 12px;
  }
  .needs {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .priv code {
    font-family: var(--mono);
  }
</style>
