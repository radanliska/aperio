<script lang="ts">
  // The column chooser of the Data explorer: a button with a panel of checkboxes, at most 30 mapping
  // columns at once (the server's limit). The id (and the index of a multi-index target) is always shown.
  import type { DocColumn } from '../api-types/DocColumn';
  import { MAX_DOC_COLUMNS, colsParam, isPseudoColumn, toggleColumn } from '../lib/docs';

  const TEXT = {
    button: 'Columns',
    filter: 'Filter the columns',
    group: 'Columns of the table',
    full: (n: number) => `${n} columns is the most the table shows at once. Hide one to show another.`,
    pinned: 'Always shown',
    reset: 'Show the default columns',
    none: 'No column matches.',
  };

  interface Props {
    columns: readonly DocColumn[];
    visible: readonly string[];
    defaults: readonly string[];
    onchange: (next: string[]) => void;
  }

  let { columns, visible, defaults, onchange }: Props = $props();

  let open = $state(false);
  let filter = $state('');
  let root = $state<HTMLDivElement>();
  let button = $state<HTMLButtonElement>();
  const uid = `dcc-${Math.random().toString(36).slice(2, 9)}`;

  const chosen = $derived(colsParam(visible).length);
  const full = $derived(chosen >= MAX_DOC_COLUMNS);
  const shown = $derived(columns.filter((c) => filter.trim() === '' || c.name.toLowerCase().includes(filter.trim().toLowerCase())));

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape' && open) {
      e.stopPropagation();
      open = false;
      button?.focus();
    }
  }

  function onOutside(e: MouseEvent) {
    if (open && root && !root.contains(e.target as Node)) open = false;
  }
</script>

<svelte:window onclick={onOutside} />

<div class="chooser" bind:this={root} onkeydown={onKeydown} role="presentation">
  <button type="button" bind:this={button} aria-expanded={open} aria-controls={uid} onclick={() => (open = !open)} data-testid="doc-columns-button">
    {TEXT.button} ({chosen} of {colsParam(columns.map((c) => c.name)).length})
  </button>
  {#if open}
    <div class="panel" id={uid} role="group" aria-label={TEXT.group} data-testid="doc-columns-panel">
      <input type="search" bind:value={filter} aria-label={TEXT.filter} placeholder={TEXT.filter} autocomplete="off" spellcheck="false" />
      {#if full}<p class="note" role="status">{TEXT.full(MAX_DOC_COLUMNS)}</p>{/if}
      <ul>
        {#each shown as c (c.name)}
          {@const pinned = isPseudoColumn(c.name)}
          {@const on = pinned || visible.includes(c.name)}
          <li>
            <label>
              <input
                type="checkbox"
                checked={on}
                disabled={pinned || (!on && full)}
                onchange={() => onchange(toggleColumn(visible, c.name))}
                data-col={c.name}
              />
              <span class="name">{c.name}</span>
              <span class="type">{pinned ? TEXT.pinned : c.type}</span>
            </label>
          </li>
        {:else}
          <li class="none">{TEXT.none}</li>
        {/each}
      </ul>
      <button type="button" class="link" onclick={() => onchange([...defaults])}>{TEXT.reset}</button>
    </div>
  {/if}
</div>

<style>
  .chooser {
    position: relative;
  }
  .panel {
    position: absolute;
    z-index: 20;
    top: calc(100% + 4px);
    left: 0;
    width: min(340px, calc(100vw - 32px));
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: min(50vh, 320px);
    overflow: auto;
  }
  label {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 2px 0;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .type {
    color: var(--text-muted);
    font-size: 12px;
  }
  .note,
  .none {
    margin: 0;
    color: var(--text-muted);
    font-size: 12.5px;
  }
</style>
