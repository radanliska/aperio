<script lang="ts">
  import { tick } from 'svelte';
  import { debug } from '../lib/debug.svelte';
  import { CMD_DEBUG_OFF, CMD_DEBUG_ON, debugCommands, filterEntries, switcherEntries } from '../lib/nav';
  import { DIAGNOSTICS_HASH, clusterHash } from '../lib/route';
  import { navigate } from '../lib/router.svelte';
  import { visibleTabs } from '../lib/tabs';

  const TEXT = {
    title: 'Go to a screen',
    placeholder: 'Type a screen, group, or command',
    empty: (q: string) => `Nothing matches "${q}".`,
    soonTag: 'soon',
    hint: 'Up and Down to choose, Enter to open, Escape to close',
  } as const;

  /** Without a `cluster` (outside a cluster view) the palette lists the commands only. */
  let { cluster, open = $bindable(false) }: { cluster?: string; open: boolean } = $props();

  const all = $derived([
    ...(cluster ? switcherEntries(visibleTabs(debug.enabled)) : []),
    ...debugCommands(debug.status),
  ]);
  let query = $state('');
  let selected = $state(0);
  let input = $state<HTMLInputElement>();
  let opener: HTMLElement | null = null;

  const results = $derived(filterEntries(all, query));
  const active = $derived(Math.min(selected, Math.max(0, results.length - 1)));

  $effect(() => {
    void query;
    selected = 0;
  });

  $effect(() => {
    if (!open) return;
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    query = '';
    void tick().then(() => input?.focus());
  });

  function close() {
    open = false;
    const o = opener;
    opener = null;
    void tick().then(() => o?.focus());
  }

  function choose(id: string | undefined) {
    if (!id) return;
    close();
    if (id === CMD_DEBUG_ON) {
      void debug.setEnabled(true).then((ok) => {
        if (ok) navigate(cluster ? clusterHash(cluster, 'diagnostics') : DIAGNOSTICS_HASH);
      });
    } else if (id === CMD_DEBUG_OFF) void debug.setEnabled(false);
    else if (cluster) navigate(clusterHash(cluster, id));
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const n = results.length;
      if (n) selected = (active + (e.key === 'ArrowDown' ? 1 : n - 1)) % n;
    } else if (e.key === 'Enter') {
      e.preventDefault();
      choose(results[active]?.id);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    } else if (e.key === 'Tab') {
      e.preventDefault(); // the input is the only focusable element: keep the focus inside
    }
  }

  $effect(() => {
    const onGlobal = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        if (open) close();
        else open = true;
      }
    };
    window.addEventListener('keydown', onGlobal);
    return () => window.removeEventListener('keydown', onGlobal);
  });

  $effect(() => {
    if (!open || !input) return;
    document.getElementById(`switch-opt-${active}`)?.scrollIntoView?.({ block: 'nearest' });
  });
</script>

{#if open}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="backdrop" onmousedown={(e) => e.target === e.currentTarget && close()} data-testid="switcher-backdrop">
    <div class="dialog" role="dialog" aria-modal="true" aria-label={TEXT.title} data-testid="switcher">
      <input
        bind:this={input}
        bind:value={query}
        type="text"
        role="combobox"
        aria-expanded="true"
        aria-controls="switch-list"
        aria-autocomplete="list"
        aria-activedescendant={results.length ? `switch-opt-${active}` : undefined}
        aria-label={TEXT.title}
        placeholder={TEXT.placeholder}
        autocomplete="off"
        spellcheck="false"
        data-testid="switcher-input"
        onkeydown={onKey}
      />
      <ul id="switch-list" role="listbox" aria-label={TEXT.title}>
        {#each results as r, i (r.id)}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <li
            id="switch-opt-{i}"
            role="option"
            aria-selected={i === active}
            class:sel={i === active}
            data-testid="switcher-option"
            data-id={r.id}
            onmousedown={(e) => e.preventDefault()}
            onclick={() => choose(r.id)}
            onmousemove={() => (selected = i)}
          >
            <span class="lbl">{r.label}{#if r.soon}<span class="tag">{TEXT.soonTag}</span>{/if}</span>
            <span class="grp">{r.group}</span>
          </li>
        {/each}
      </ul>
      {#if results.length === 0}
        <p class="none" role="status">{TEXT.empty(query.trim())}</p>
      {/if}
      <p class="help">{TEXT.hint}</p>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 100;
    display: flex;
    justify-content: center;
    align-items: flex-start;
    padding-top: 15vh;
    background: rgba(0, 0, 0, 0.4);
  }
  .dialog {
    width: min(480px, calc(100vw - 16px));
    max-height: 70vh;
    display: flex;
    flex-direction: column;
    background: var(--surface);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: 0 12px 36px rgba(0, 0, 0, 0.35);
    overflow: hidden;
  }
  input {
    margin: 10px;
    padding: 8px 10px;
    font: inherit;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  input:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -1px;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0 6px 6px;
    overflow-y: auto;
  }
  li {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    padding: 7px 10px;
    border-radius: 4px;
    cursor: pointer;
  }
  li.sel {
    background: var(--accent-soft);
  }
  .grp,
  .none,
  .help {
    color: var(--text-muted);
    font-size: 13px;
  }
  .none,
  .help {
    margin: 0;
    padding: 8px 14px;
  }
  .help {
    border-top: 1px solid var(--border);
    font-size: 12px;
  }
  .tag {
    margin-left: 8px;
    font-size: 11px;
    color: var(--text-muted);
    border: 1px solid var(--border);
    border-radius: 8px;
    padding: 0 6px;
  }
</style>
