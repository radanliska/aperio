<script lang="ts">
  import type { IndexMappings } from '../api-types/IndexMappings';
  import { formatBytes, formatInt } from '../lib/format';
  import {
    buildMappingTree,
    searchMapping,
    visibleRows,
    type MapNode,
    type VisibleRow,
  } from '../lib/mapping';
  import VList from './VList.svelte';

  let { name, data }: { name: string; data: IndexMappings } = $props();

  const tree = $derived(buildMappingTree(data.mappings));
  let search = $state('');
  let applied = $state('');
  let choices = $state.raw<Map<string, boolean>>(new Map());
  let copyNote = $state('');
  let timer: ReturnType<typeof setTimeout> | undefined;

  // Search is debounced and, for big mappings, never runs on every keystroke.
  $effect(() => {
    const s = search;
    clearTimeout(timer);
    timer = setTimeout(() => {
      applied = s;
      choices = new Map();
    }, s === '' ? 0 : 200);
    return () => clearTimeout(timer);
  });

  const filter = $derived(applied.trim() === '' ? undefined : searchMapping(data.mappings, applied));
  const rows = $derived(visibleRows(tree, choices, filter));
  const noMatch = $derived(filter !== undefined && filter.matches.size === 0);

  function toggle(row: VisibleRow) {
    const next = new Map(choices);
    next.set(row.node.id, !row.expanded);
    choices = next;
  }

  function collapseAll() {
    choices = new Map();
  }

  async function copy(text: string, what: string) {
    try {
      await navigator.clipboard.writeText(text);
      copyNote = `Copied ${what}.`;
    } catch {
      copyNote = 'Copying is blocked by the browser.';
    }
    setTimeout(() => (copyNote = ''), 3000);
  }

  const copyAll = () => copy(JSON.stringify(data.mappings, null, 2), `the mappings of ${name} as JSON`);
  const copyField = (n: MapNode) =>
    copy(JSON.stringify({ [n.path]: n.raw }, null, 2), `the definition of ${n.path}`);
</script>

{#if data.truncated}
  <div class="trunc" role="status">
    <strong>The mappings are too large to show.</strong>
    <p>
      This index has {formatInt(data.field_count)} fields and its mappings are {formatBytes(data.size_bytes)} as JSON.
      The server leaves mappings larger than 8 MB out of the answer so the browser stays responsive. Fetch them directly
      with the Elasticsearch API: <code>GET /{name}/_mapping</code>.
    </p>
  </div>
{:else}
  <div class="toolbar">
    <label class="search">
      <span class="sr">Search fields</span>
      <input type="search" placeholder="Search field names and types" bind:value={search} autocomplete="off" spellcheck="false" />
    </label>
    <button type="button" onclick={collapseAll} disabled={choices.size === 0 && !filter}>Collapse all</button>
    <button type="button" onclick={() => void copyAll()}>Copy JSON</button>
    {#if copyNote}<span class="muted" role="status">{copyNote}</span>{/if}
    <span class="count" role="status">
      {formatInt(data.field_count)} fields, {formatBytes(data.size_bytes)}
      {#if filter}
        &middot; {formatInt(filter.matches.size)}{filter.capped ? '+' : ''} matching
      {/if}
    </span>
  </div>

  {#if tree.options.length > 0}
    <div class="options" aria-label="Mapping options">
      {#each tree.options as o (o.key)}
        <span class="opt"><code>{o.key}</code>: {o.value}</span>
      {/each}
    </div>
  {/if}

  {#if data.mappings === null || tree.roots.length === 0}
    <p class="empty">This index has no mapped fields.</p>
  {:else if noMatch}
    <p class="empty">No field matches &ldquo;{applied}&rdquo;.</p>
  {:else}
    <div class="head" role="presentation"><span>Field</span><span>Type</span><span>Attributes</span><span></span></div>
    <VList items={rows} rowHeight={26} label="Mapping fields" resetKey={applied}>
      {#snippet row(r: VisibleRow)}
        <div class="line" class:match={r.matched} style:--depth={r.node.depth}>
          <div class="field">
            <span class="indent"></span>
            {#if r.expandable}
              <button
                type="button"
                class="caret"
                aria-expanded={r.expanded}
                aria-label="{r.expanded ? 'Collapse' : 'Expand'} {r.node.path}"
                onclick={() => toggle(r)}>{r.expanded ? '▾' : '▸'}</button
              >
            {:else}
              <span class="caret none"></span>
            {/if}
            <code class="fname" class:multi={r.node.kind === 'multi'} title={r.node.path}>{r.node.name}</code>
            {#if r.node.childCount > 0 && !r.expanded}<span class="muted small">{formatInt(r.node.childCount)}</span>{/if}
          </div>
          <div><span class="type k-{r.node.kind}">{r.node.type}</span></div>
          <div class="attrs" title={r.node.attrs}>{r.node.attrs}</div>
          <div class="acts"><button type="button" class="link" onclick={() => void copyField(r.node)} aria-label="Copy definition of {r.node.path}">copy</button></div>
        </div>
      {/snippet}
    </VList>
  {/if}
{/if}

<style>
  .toolbar {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    align-items: center;
    padding: 8px 16px;
  }
  .search input {
    width: 300px;
    max-width: 100%;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .muted {
    color: var(--text-muted);
  }
  .small {
    font-size: 11px;
  }
  .options {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 14px;
    padding: 0 16px 8px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  code {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .head,
  .line {
    display: grid;
    grid-template-columns: minmax(260px, 1.4fr) 130px minmax(160px, 2fr) 50px;
    align-items: center;
    column-gap: 8px;
    padding: 0 16px;
  }
  .head {
    height: 30px;
    background: var(--surface-2);
    border-top: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
    font-size: 12px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
  }
  .line {
    height: 100%;
    background: var(--surface);
    border-bottom: 1px solid var(--row-border);
  }
  .line:hover {
    background: var(--row-hover);
  }
  .line.match {
    background: var(--accent-soft);
  }
  .field {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }
  .indent {
    flex: none;
    width: calc(var(--depth) * 18px);
  }
  .caret {
    all: unset;
    flex: none;
    width: 18px;
    text-align: center;
    cursor: pointer;
    color: var(--text-muted);
  }
  .caret.none {
    cursor: default;
  }
  .caret:not(.none):hover {
    color: var(--accent);
  }
  .caret:focus-visible {
    outline: 2px solid var(--accent);
    border-radius: 2px;
  }
  .fname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .fname.multi {
    font-style: italic;
  }
  .type {
    font-family: var(--mono);
    font-size: 12px;
    padding: 0 6px;
    border-radius: 3px;
    background: var(--accent-soft);
  }
  .type.k-object {
    background: var(--surface-2);
  }
  .type.k-runtime {
    background: color-mix(in srgb, var(--warn) 25%, var(--surface));
  }
  .attrs {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .acts {
    text-align: right;
    visibility: hidden;
  }
  .line:hover .acts,
  .acts:focus-within {
    visibility: visible;
  }
  .empty {
    text-align: center;
    color: var(--text-muted);
    padding: 32px 16px;
  }
  .trunc {
    margin: 16px;
    padding: 12px 16px;
    border: 1px solid var(--warn);
    border-radius: 6px;
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
  }
  .trunc p {
    margin: 6px 0 0;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
