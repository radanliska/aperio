<script lang="ts">
  import { untrack } from 'svelte';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { clusterHash } from '../lib/route';
  import SearchIndexStatsPanel from './SearchIndexStatsPanel.svelte';
  import SearchInspectorPanel from './SearchInspectorPanel.svelte';
  import SearchShapesPanel from './SearchShapesPanel.svelte';
  import SearchSlowlogPanel from './SearchSlowlogPanel.svelte';

  const TEXT = {
    nav: 'Search analysis sections',
    shapes: 'Live shapes',
    indices: 'Index search stats',
    inspector: 'Inspector',
    slowlog: 'Slow log',
  };

  type Sub = 'shapes' | 'indices' | 'inspector' | 'slowlog';

  let { ctx, arg }: { ctx: ClusterContext; arg?: string; sub?: string } = $props();

  const section = $derived<Sub>(arg === 'indices' ? 'indices' : arg === 'inspector' ? 'inspector' : arg === 'slowlog' ? 'slowlog' : 'shapes');
  const apiBase = untrack(() => ctx.apiBase);

  const links: ReadonlyArray<{ id: Sub; arg?: string; label: string }> = [
    { id: 'shapes', label: TEXT.shapes },
    { id: 'indices', arg: 'indices', label: TEXT.indices },
    { id: 'inspector', arg: 'inspector', label: TEXT.inspector },
    { id: 'slowlog', arg: 'slowlog', label: TEXT.slowlog },
  ];
</script>

<div class="view sa" data-testid="searchanalysis-view">
  <nav class="sub" aria-label={TEXT.nav}>
    {#each links as l (l.id)}
      <a
        href={clusterHash(ctx.id, 'searchanalysis', l.arg)}
        class:active={section === l.id}
        aria-current={section === l.id ? 'page' : undefined}
        data-testid="sa-sub-{l.id}">{l.label}</a
      >
    {/each}
  </nav>
  <div class="content">
    {#if section === 'indices'}
      <SearchIndexStatsPanel {ctx} {apiBase} />
    {:else if section === 'inspector'}
      <SearchInspectorPanel {apiBase} />
    {:else if section === 'slowlog'}
      <SearchSlowlogPanel {ctx} {apiBase} />
    {:else}
      <SearchShapesPanel {ctx} {apiBase} />
    {/if}
  </div>
</div>

<style>
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .content {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: auto;
  }
  .sub {
    display: flex;
    gap: 4px;
    padding: 6px 16px 0;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
    flex-wrap: wrap;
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
    outline-offset: 2px;
  }

  /* Shared by the panels of this screen. */
  :global(.sa .toolbar) {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 16px;
    flex-wrap: wrap;
  }
  :global(.sa .toolbar label) {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--text-muted);
  }
  :global(.sa .grow) {
    margin-left: auto;
    color: var(--text-muted);
  }
  :global(.sa .note) {
    margin: 0;
    padding: 4px 16px;
    color: var(--text-muted);
    font-size: 13px;
    overflow-wrap: anywhere;
  }
  :global(.sa .state) {
    text-align: center;
    color: var(--text-muted);
    padding: 40px 16px;
  }
  :global(.sa .sec) {
    margin: 12px 16px 4px;
    font-size: 15px;
  }
  :global(.sa .scroll) {
    overflow-x: auto;
    background: var(--surface);
    border-top: 1px solid var(--border);
  }
  :global(.sa table) {
    width: 100%;
    border-collapse: collapse;
    min-width: 720px;
  }
  :global(.sa th),
  :global(.sa td) {
    text-align: left;
    padding: 5px 12px;
    border-bottom: 1px solid var(--row-border);
    vertical-align: top;
  }
  :global(.sa th) {
    font-weight: 600;
    color: var(--text-muted);
    font-size: 13px;
    background: var(--surface-2);
    white-space: nowrap;
  }
  :global(.sa td.num),
  :global(.sa th.num) {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  :global(.sa .mono) {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  :global(.sa .wrap) {
    overflow-wrap: anywhere;
  }
  :global(.sa .linkbtn) {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  :global(.sa .linkbtn:focus-visible),
  :global(.sa .segbtn:focus-visible),
  :global(.sa summary:focus-visible) {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  :global(.sa .seg) {
    display: inline-flex;
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
    flex-wrap: wrap;
  }
  :global(.sa .segbtn) {
    border: 0;
    border-radius: 0;
    padding: 3px 14px;
    background: var(--surface);
  }
  :global(.sa .segbtn + .segbtn) {
    border-left: 1px solid var(--border);
  }
  :global(.sa .segbtn[aria-pressed='true']) {
    background: var(--accent-soft);
    color: var(--text);
    font-weight: 600;
    box-shadow: inset 0 -2px 0 var(--accent);
  }
  :global(.sa .findings) {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  :global(.sa .findings li) {
    padding: 3px 10px;
    border-left: 4px solid var(--border);
    border-radius: 3px;
    overflow-wrap: anywhere;
  }
  :global(.sa .findings li.crit) {
    border-left-color: var(--error);
    background: color-mix(in srgb, var(--error) 10%, var(--surface));
  }
  :global(.sa .findings li.warn) {
    border-left-color: var(--warn);
    background: color-mix(in srgb, var(--warn) 12%, var(--surface));
  }
  :global(.sa .findings li.info) {
    border-left-color: var(--accent);
  }
  :global(.sa .findings .where) {
    display: block;
    font-family: var(--mono);
    font-size: 12px;
    color: var(--text-muted);
  }
  :global(.sa .tag) {
    display: inline-block;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: 8px;
    font-size: 12px;
    color: var(--text-muted);
  }
  :global(.sa pre.example) {
    margin: 0;
    padding: 8px 10px;
    max-height: 22rem;
    overflow: auto;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 6px;
    font-family: var(--mono);
    font-size: 12px;
  }
  @media (max-width: 700px) {
    :global(.sa .toolbar),
    :global(.sa .note) {
      padding-left: 8px;
      padding-right: 8px;
    }
    :global(.sa .sec) {
      margin-left: 8px;
    }
  }
</style>
