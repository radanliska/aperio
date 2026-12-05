<script lang="ts">
  import Loading from './Loading.svelte';
  import { tick } from 'svelte';
  import { clusters } from '../lib/clusters.svelte';
  import { debug } from '../lib/debug.svelte';
  import { navigate } from '../lib/router.svelte';
  import { DEFAULT_TAB, findTab } from '../lib/tabs';
  import { filterClusters, stepIndex, switchTarget } from '../lib/switcher';

  const FILTER_FROM = 8;

  let { currentId, currentTab, label }: { currentId: string; currentTab: string | undefined; label: string } = $props();

  let open = $state(false);
  let text = $state('');
  let active = $state(-1);
  let root: HTMLDivElement | undefined = $state();
  let filterInput: HTMLInputElement | undefined = $state();
  let loadFailed = $state(false);

  const all = $derived(clusters.data?.clusters ?? []);
  const shown = $derived(filterClusters(all, text));

  async function toggle() {
    if (open) return close();
    open = true;
    text = '';
    active = -1;
    loadFailed = false;
    if (!clusters.data) {
      try {
        await clusters.ensureLoaded();
      } catch {
        loadFailed = true;
      }
    }
    await tick();
    active = Math.max(0, shown.findIndex((c) => c.id === currentId));
    // Safari does not focus a button on click: without a focused element inside, Escape and the arrows would never reach this widget.
    (filterInput ?? (root?.querySelector('button.trigger') as HTMLElement | null))?.focus();
  }

  function close() {
    open = false;
  }

  function pick(id: string) {
    close();
    if (id === currentId) return;
    navigate(switchTarget(id, currentTab, findTab, DEFAULT_TAB, !!debug.status?.enabled));
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      close();
      (root?.querySelector('button.trigger') as HTMLElement | null)?.focus();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      active = stepIndex(active, shown.length, e.key);
    } else if (e.key === 'Enter' && open && active >= 0 && shown[active] !== undefined) {
      e.preventDefault();
      pick(shown[active]!.id);
    }
  }

  function outside(e: MouseEvent) {
    if (open && root && !root.contains(e.target as Node)) close();
  }
</script>

<svelte:window onclick={outside} />

<div class="switcher" bind:this={root} {onkeydown} role="presentation">
  <button type="button" class="trigger" aria-haspopup="listbox" aria-expanded={open} title="Switch cluster" onclick={() => void toggle()} data-testid="cluster-switcher">
    <span class="name">{label}</span><span class="caret" aria-hidden="true">&#9662;</span>
  </button>
  {#if open}
    <div class="menu" data-testid="cluster-menu">
      {#if all.length >= FILTER_FROM}
        <input bind:this={filterInput} type="search" placeholder="Filter clusters" aria-label="Filter clusters" bind:value={text} oninput={() => (active = 0)} />
      {/if}
      {#if loadFailed}
        <p class="note" role="alert">The cluster list could not be loaded.</p>
      {:else if shown.length === 0}
        {#if clusters.data}<p class="note">No cluster matches.</p>{:else}<div class="note"><Loading text="Loading clusters…" /></div>{/if}
      {:else}
        <ul role="listbox" aria-label="Clusters">
          {#each shown as c, i (c.id)}
            <li role="option" aria-selected={c.id === currentId} class:active={i === active} class:current={c.id === currentId}>
              <button type="button" tabindex="-1" onclick={() => pick(c.id)} onmousemove={() => (active = i)} data-testid="cluster-option" data-id={c.id}>{c.name}</button>
            </li>
          {/each}
        </ul>
      {/if}
      <a class="all" href="#/connect" onclick={close} data-testid="cluster-all">All clusters</a>
    </div>
  {/if}
</div>

<style>
  .switcher {
    position: relative;
    min-width: 0;
  }
  .trigger {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-width: 100%;
    padding: 2px 6px;
    border: 1px solid transparent;
    background: none;
    color: var(--text);
    font-weight: 600;
    font: inherit;
    font-weight: 600;
    cursor: pointer;
    text-align: left;
  }
  .trigger:hover,
  .trigger[aria-expanded='true'] {
    border-color: var(--border);
    background: var(--surface-2);
  }
  .trigger:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .name {
    overflow-wrap: anywhere;
  }
  .caret {
    color: var(--text-muted);
    font-size: 12px;
  }
  .menu {
    position: absolute;
    z-index: 30;
    top: calc(100% + 4px);
    left: 0;
    width: 260px;
    max-width: calc(100vw - 16px);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    box-shadow: 0 6px 20px rgb(0 0 0 / 0.2);
    padding: 6px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  input {
    width: 100%;
    box-sizing: border-box;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 50vh;
    overflow-y: auto;
  }
  li button {
    all: unset;
    box-sizing: border-box;
    display: block;
    width: 100%;
    padding: 6px 8px;
    border-radius: 4px;
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  li.active button {
    background: var(--surface-2);
    outline: 1px solid var(--border);
  }
  li.current button {
    font-weight: 700;
    color: var(--accent);
  }
  .note {
    margin: 0;
    padding: 6px 8px;
    color: var(--text-muted);
  }
  .all {
    padding: 6px 8px;
    border-top: 1px solid var(--border);
    color: var(--accent);
    text-decoration: none;
  }
  .all:hover,
  .all:focus-visible {
    text-decoration: underline;
  }
</style>
