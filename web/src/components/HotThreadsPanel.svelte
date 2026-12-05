<script lang="ts">
  import Loading from './Loading.svelte';
  import { untrack } from 'svelte';
  import type { HotThreadsResponse } from '../api-types/HotThreadsResponse';
  import type { IndexingPressureResponse } from '../api-types/IndexingPressureResponse';
  import { api } from '../lib/api';
  import { nodeNames } from '../lib/opsinsight';
  import ErrorView from './ErrorView.svelte';
  import Hint from './Hint.svelte';

  const TEXT = {
    node: 'Node',
    pick: 'Choose a node',
    get: 'Get hot threads',
    getting: 'Getting…',
    copy: 'Copy',
    copied: 'Copied.',
    copyFailed: 'Copy failed. Select the text and copy it by hand.',
    hint: 'Hot threads shows what the busiest threads of a node are doing right now. It samples the node for a second, so it is requested only when you click, never refreshed automatically.',
    hintLabel: 'About hot threads',
    truncated: 'The text was cut at about 200 KB.',
    output: 'Hot threads output',
    idle: 'Choose a node and click "Get hot threads".',
  };

  let { apiBase, initialNode }: { apiBase: string; initialNode: string } = $props();

  let node = $state(untrack(() => initialNode));
  let names = $state.raw<string[]>([]);
  let result = $state.raw<HotThreadsResponse | null>(null);
  let error = $state<unknown>(null);
  let busy = $state(false);
  let copied = $state('');
  let controller: AbortController | null = null;

  $effect(() => {
    if (initialNode) node = initialNode;
  });

  // Node names come from the indexing pressure answer, which lists every node once and is cheap.
  $effect(() => {
    const c = new AbortController();
    untrack(() => {
      api
        .get<IndexingPressureResponse>(`${apiBase}/indexing-pressure`, undefined, c.signal)
        .then((r) => (names = nodeNames(r.rows)))
        .catch(() => undefined);
    });
    return () => c.abort();
  });

  async function get(): Promise<void> {
    const n = node.trim();
    if (!n) return;
    controller?.abort();
    const mine = new AbortController();
    controller = mine;
    busy = true;
    copied = '';
    try {
      const r = await api.get<HotThreadsResponse>(`${apiBase}/hot-threads`, { node: n }, mine.signal);
      if (controller !== mine) return;
      result = r;
      error = null;
    } catch (e) {
      if (mine.signal.aborted) return;
      error = e;
    } finally {
      if (controller === mine) busy = false;
    }
  }

  async function copy(): Promise<void> {
    try {
      await navigator.clipboard.writeText(result?.text ?? '');
      copied = TEXT.copied;
    } catch {
      copied = TEXT.copyFailed;
    }
  }

  $effect(() => () => controller?.abort());
</script>

<div class="panel" data-testid="threads-panel">
  <form
    class="toolbar"
    onsubmit={(e) => {
      e.preventDefault();
      void get();
    }}
  >
    <label>
      {TEXT.node}
      <input list="ops-node-names" bind:value={node} placeholder={TEXT.pick} data-testid="threads-node" />
    </label>
    <datalist id="ops-node-names">
      {#each names as n (n)}<option value={n}></option>{/each}
    </datalist>
    <button type="submit" disabled={busy || node.trim() === ''} data-testid="threads-get">{busy ? TEXT.getting : TEXT.get}</button>
    <Hint text={TEXT.hint} label={TEXT.hintLabel} />
    {#if result}<button type="button" onclick={() => void copy()} data-testid="threads-copy">{TEXT.copy}</button>{/if}
    {#if copied}<span role="status">{copied}</span>{/if}
  </form>

  {#if error}
    <ErrorView {error} onretry={() => void get()} />
  {:else if result}
    {#if result.truncated}<p class="note" role="status">{TEXT.truncated}</p>{/if}
    <div class="out" role="textbox" aria-multiline="true" aria-readonly="true" tabindex="0" aria-label={TEXT.output} data-testid="threads-text"><pre>{result.text}</pre></div>
  {:else}
    <div class="state"><Loading text={TEXT.idle} /></div>
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .out {
    margin: 0 16px 12px;
    padding: 10px;
    max-height: 65vh;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    font-family: var(--mono);
    font-size: 12px;
  }
  .out pre {
    margin: 0;
    font: inherit;
    white-space: pre;
  }
  .out:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  @media (max-width: 700px) {
    .out {
      margin: 0 8px 8px;
    }
  }
</style>
