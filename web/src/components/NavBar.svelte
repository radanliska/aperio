<script lang="ts">
  import { tick } from 'svelte';
  import { activeGroup, activeTabId, buildNav, defaultIndex } from '../lib/nav';
  import { clusterHash } from '../lib/route';
  import { debug } from '../lib/debug.svelte';
  import { tabs, visibleTabs } from '../lib/tabs';
  import QuickSwitcher from './QuickSwitcher.svelte';

  const TEXT = {
    navLabel: 'Cluster sections',
    soonTitle: 'Coming soon',
    soonTag: 'soon',
    switcherButton: (key: string) => `Go to… ${key}`,
    switcherTitle: (key: string) => `Go to any screen (${key})`,
    unseenTitle: (n: number) => `${n} new events`,
    groupCurrent: (group: string, entry: string) => `${group}, current screen: ${entry}`,
  } as const;

  let { cluster, tab, unseen }: { cluster: string; tab: string; unseen: number } = $props();

  const nav = $derived(buildNav(visibleTabs(debug.enabled)));
  const activeId = $derived(activeTabId(tabs, tab));
  const activeGrp = $derived(activeGroup(tabs, tab));
  const shortcut = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/i.test(navigator.platform) ? 'Cmd+K' : 'Ctrl+K';

  let openGroup = $state<string | null>(null);
  let alignEnd = $state(false);
  let switcherOpen = $state(false);
  const buttons: Record<string, HTMLButtonElement | undefined> = {};
  const menus: Record<string, HTMLElement | undefined> = {};

  const items = (id: string) => Array.from(menus[id]?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? []);

  /** `moveFocus` is false for a mouse click: the focus stays on the button, so no entry looks hovered. */
  async function open(id: string, focus: 'first' | 'last' = 'first', moveFocus = true) {
    openGroup = id;
    alignEnd = false;
    await tick();
    const m = menus[id];
    if (m && m.getBoundingClientRect().right > window.innerWidth - 4) alignEnd = true;
    if (!moveFocus) {
      // Safari does not focus a button on click: do it, so Escape and the arrow keys work the same everywhere.
      buttons[id]?.focus();
      return;
    }
    const list = items(id);
    const group = nav.find((n) => n.kind === 'group' && n.id === id);
    const first = group && group.kind === 'group' ? defaultIndex(group.tabs) : 0;
    (focus === 'first' ? list[first] : list[list.length - 1])?.focus();
  }

  function close(returnFocus: boolean) {
    const id = openGroup;
    openGroup = null;
    if (returnFocus && id) buttons[id]?.focus();
  }

  function onButtonKey(e: KeyboardEvent, id: string) {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      void open(id, 'first');
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      void open(id, 'last');
    } else if (e.key === 'Escape' && openGroup === id) {
      e.preventDefault();
      close(false);
    }
  }

  function onMenuKey(e: KeyboardEvent, id: string) {
    const list = items(id);
    const at = list.indexOf(document.activeElement as HTMLElement);
    const go = (i: number) => {
      e.preventDefault();
      list[(i + list.length) % list.length]?.focus();
    };
    if (e.key === 'ArrowDown') go(at + 1);
    else if (e.key === 'ArrowUp') go(at - 1);
    else if (e.key === 'Home') go(0);
    else if (e.key === 'End') go(list.length - 1);
    else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close(true);
    } else if (e.key === 'Tab') close(false);
  }

  // Closes on a route change and on a click or focus outside of the open group.
  $effect(() => {
    void tab;
    openGroup = null;
  });
  $effect(() => {
    if (openGroup === null) return;
    const onDown = (e: Event) => {
      const t = e.target as Node;
      if (!menus[openGroup!]?.contains(t) && !buttons[openGroup!]?.contains(t)) openGroup = null;
    };
    window.addEventListener('pointerdown', onDown, true);
    return () => window.removeEventListener('pointerdown', onDown, true);
  });
</script>

<nav class="tabs" aria-label={TEXT.navLabel} data-testid="nav">
  {#each nav as item (item.kind === 'tab' ? item.tab.id : item.id)}
    {#if item.kind === 'tab'}
      {@const t = item.tab}
      <a
        href={clusterHash(cluster, t.id)}
        class="entry"
        class:active={t.id === activeId}
        class:soon={t.soon}
        aria-current={t.id === activeId ? 'page' : undefined}
        title={t.soon ? TEXT.soonTitle : undefined}
        >{t.label}{#if t.id === 'events' && unseen > 0}<span class="unseen" data-testid="events-badge" title={TEXT.unseenTitle(unseen)}
            >{unseen > 99 ? '99+' : unseen}</span
          >{/if}</a
      >
    {:else}
      {@const current = item.tabs.find((x) => x.id === activeId)}
      <div class="group">
        <button
          type="button"
          class="entry"
          class:active={activeGrp === item.id}
          aria-haspopup="menu"
          aria-expanded={openGroup === item.id}
          aria-controls="nav-menu-{item.id}"
          aria-label={activeGrp === item.id && current ? TEXT.groupCurrent(item.label, current.label) : undefined}
          data-testid="nav-group-{item.id}"
          bind:this={buttons[item.id]}
          onclick={(e) => (openGroup === item.id ? close(false) : void open(item.id, 'first', e.detail === 0))}
          onkeydown={(e) => onButtonKey(e, item.id)}
        >
          {item.label}{#if activeGrp === item.id && current}<span class="cur" data-testid="nav-current">{current.label}</span>{/if}<span
            class="caret"
            aria-hidden="true">&#9662;</span
          >
        </button>
        {#if openGroup === item.id}
          <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
          <div
            id="nav-menu-{item.id}"
            class="menu"
            class:end={alignEnd}
            role="menu"
            tabindex="-1"
            aria-label={item.label}
            bind:this={menus[item.id]}
            onkeydown={(e) => onMenuKey(e, item.id)}
          >
            {#each item.tabs as t (t.id)}
              <a
                role="menuitem"
                tabindex="-1"
                href={clusterHash(cluster, t.id)}
                class:active={t.id === activeId}
                class:soon={t.soon}
                aria-current={t.id === activeId ? 'page' : undefined}
                data-testid="nav-item-{t.id}"
                title={t.soon ? TEXT.soonTitle : undefined}
                onclick={() => (openGroup = null)}
                >{t.label}{#if t.soon}<span class="tag">{TEXT.soonTag}</span>{/if}</a
              >
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  {/each}
  <button
    type="button"
    class="switch"
    data-testid="switcher-open"
    title={TEXT.switcherTitle(shortcut)}
    aria-haspopup="dialog"
    onclick={() => (switcherOpen = true)}>{TEXT.switcherButton(shortcut)}</button
  >
</nav>

<QuickSwitcher {cluster} bind:open={switcherOpen} />

<style>
  .tabs {
    display: flex;
    flex-wrap: wrap;
    align-items: stretch;
    gap: 2px;
    padding: 0 12px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .group {
    position: relative;
    display: flex;
  }
  .entry {
    padding: 8px 14px;
    color: var(--text-muted);
    text-decoration: none;
    border: 0;
    border-bottom: 2px solid transparent;
    background: none;
    font: inherit;
    white-space: nowrap;
    cursor: pointer;
  }
  .entry:hover,
  .entry[aria-expanded='true'] {
    color: var(--text);
  }
  .entry.soon {
    opacity: 0.6;
  }
  .entry.active {
    color: var(--text);
    border-bottom-color: var(--accent);
    font-weight: 600;
  }
  .entry:focus-visible,
  .switch:focus-visible,
  .menu a:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .cur {
    margin-left: 6px;
    padding: 0 6px;
    border-radius: 9px;
    background: var(--accent-soft);
    color: var(--text);
    font-size: 12px;
    font-weight: 500;
  }
  .caret {
    margin-left: 5px;
    font-size: 10px;
  }
  .menu {
    position: absolute;
    z-index: 40;
    top: 100%;
    left: 0;
    min-width: 180px;
    max-width: calc(100vw - 8px);
    padding: 4px;
    display: flex;
    flex-direction: column;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    box-shadow: 0 6px 18px rgba(0, 0, 0, 0.2);
  }
  .menu.end {
    left: auto;
    right: 0;
  }
  .menu a {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    padding: 7px 10px;
    border-radius: 4px;
    color: var(--text);
    text-decoration: none;
    white-space: nowrap;
  }
  /* Only the pointer or a keyboard-visible focus highlights an entry (a focus that the code moves after
     a mouse click must not look like a hover). */
  .menu a:hover,
  .menu a:focus-visible {
    background: var(--row-hover);
  }
  .menu a.active {
    font-weight: 600;
    background: var(--accent-soft);
  }
  .menu a.soon {
    color: var(--text-muted);
  }
  .tag {
    font-size: 11px;
    color: var(--text-muted);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 0 6px;
  }
  .switch {
    margin: 4px 0 4px auto;
    padding: 2px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--bg);
    color: var(--text-muted);
    font: inherit;
    font-size: 13px;
    cursor: pointer;
    white-space: nowrap;
  }
  .switch:hover {
    color: var(--text);
    border-color: var(--accent);
  }
  .unseen {
    margin-left: 6px;
    padding: 0 6px;
    border-radius: 9px;
    background: var(--accent);
    color: var(--on-accent);
    font-size: 11px;
    font-weight: 700;
    line-height: 17px;
    display: inline-block;
    vertical-align: 1px;
  }
  @media (max-width: 600px) {
    .tabs {
      padding: 0 4px;
    }
    .entry {
      padding: 8px 8px;
    }
  }
</style>
