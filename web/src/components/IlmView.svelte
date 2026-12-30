<script lang="ts">
  // The ILM screen: the global status bar (with Start and Stop), and two sub-tabs, Policies and Indices.
  // `#/c/<id>/ilm` is Policies, `#/c/<id>/ilm/indices` is Indices, `.../indices:<name>` opens one index.
  import { untrack } from 'svelte';
  import type { IlmStatus } from '../api-types/IlmStatus';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { ilmErrorText, ilmHash, parseIlmArg, startWrite, stopWrite, type IlmWrite } from '../lib/ilm';
  import IlmIndices from './IlmIndices.svelte';
  import IlmPolicies from './IlmPolicies.svelte';
  import IlmReview from './IlmReview.svelte';
  import IlmStatusBar from './IlmStatusBar.svelte';

  const TEXT = {
    sections: 'ILM sections',
    policies: 'Policies',
    indices: 'Indices',
    policiesTitle: 'Lifecycle policies',
    indicesTitle: 'Lifecycle state of indices',
    started: 'Elasticsearch acknowledged the request. The status above follows it.',
  };

  /** While the mode is STOPPING it is asked again this often (ms). */
  const STOPPING_POLL_MS = 2000;

  let { ctx, arg }: { ctx: ClusterContext; arg?: string } = $props();

  const apiBase = untrack(() => ctx.apiBase);
  const route = $derived(parseIlmArg(arg));
  let mode = $state<string | null>(null);
  let problem = $state('');
  let write = $state<IlmWrite | null>(null);

  async function loadMode() {
    try {
      const s = await api.get<IlmStatus>(`${apiBase}/ilm/status`);
      mode = s.operation_mode;
      problem = '';
    } catch (e) {
      problem = ilmErrorText(e);
    }
  }

  $effect(() => {
    untrack(() => void loadMode());
  });

  // Follows the refresh interval, and every two seconds while ILM is stopping.
  $effect(() => {
    const ms = mode === 'STOPPING' ? STOPPING_POLL_MS : ctx.refreshMs;
    if (ms <= 0) return;
    const id = setInterval(() => {
      if (!document.hidden) void loadMode();
    }, ms);
    return () => clearInterval(id);
  });

  $effect(() => {
    return ctx.onInvalidate(() => void loadMode());
  });

  function sent() {
    write = null;
    void loadMode();
  }
</script>

<div class="view" data-testid="ilm-view">
  <IlmStatusBar {mode} {problem} onstart={() => (write = startWrite())} onstop={() => (write = stopWrite())} />

  <nav class="sub" aria-label={TEXT.sections}>
    <a
      href={ilmHash(ctx.id, 'policies')}
      class:active={route.tab === 'policies'}
      aria-current={route.tab === 'policies' ? 'page' : undefined}
      data-testid="ilm-sub-policies">{TEXT.policies}</a
    >
    <a
      href={ilmHash(ctx.id, 'indices')}
      class:active={route.tab === 'indices'}
      aria-current={route.tab === 'indices' ? 'page' : undefined}
      data-testid="ilm-sub-indices">{TEXT.indices}</a
    >
  </nav>

  {#if route.tab === 'indices'}
    {#key `${route.index ?? ''}|${route.policy ?? ''}|${route.unmanaged ? 1 : 0}`}
      <IlmIndices {ctx} focus={route.index} policy={route.policy} unmanaged={route.unmanaged ?? false} />
    {/key}
  {:else}
    <IlmPolicies {ctx} openPolicy={route.view} />
  {/if}
</div>

{#if write}
  <IlmReview {apiBase} {write} onsent={sent} oncancel={() => (write = null)} />
{/if}

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .sub {
    display: flex;
    gap: 4px;
    padding: 6px 16px 0;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .sub a {
    padding: 5px 14px;
    border: 1px solid transparent;
    border-bottom: none;
    border-radius: 6px 6px 0 0;
    color: var(--text-muted);
    text-decoration: none;
    margin-bottom: -1px;
  }
  .sub a:hover {
    color: var(--text);
  }
  .sub a.active {
    color: var(--text);
    font-weight: 600;
    background: var(--bg);
    border-color: var(--border);
    border-bottom: 1px solid var(--bg);
  }
  .sub a:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
</style>
