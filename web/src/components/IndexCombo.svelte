<script lang="ts">
  import Loading from './Loading.svelte';
  import { onDestroy } from 'svelte';
  import { api } from '../lib/api';

  const TEXT = {
    none: 'No index: built-in components only',
    empty: 'No index matches',
    loading: 'Searching…',
    clear: 'Clear the index',
    more: (p: { count: number }) => `Showing the first ${p.count}; type more to narrow the list.`,
  };

  /**
   * An index name box with server-side suggestions (`GET indices?q=`). The typed text IS the
   * value: a name that is not in the list can still be used. Arrow keys move through the list,
   * Enter picks, Escape closes.
   */
  let {
    value = $bindable(),
    apiBase,
    label,
    placeholder,
    testid,
  }: { value: string; apiBase: string; label: string; placeholder: string; testid: string } = $props();

  const LIMIT = 12;
  const listId = `idx-${Math.random().toString(36).slice(2, 9)}`;
  let open = $state(false);
  let options = $state<string[]>([]);
  let matched = $state(0);
  let loading = $state(false);
  let active = $state(-1);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let controller: AbortController | undefined;

  function search(q: string, delay: number) {
    clearTimeout(timer);
    timer = setTimeout(async () => {
      controller?.abort();
      const mine = (controller = new AbortController());
      loading = true;
      try {
        const res = await api.get<{ rows: { name: string }[]; matched: number }>(
          `${apiBase}/indices`,
          { q: q.trim(), limit: LIMIT, sort: 'name' },
          mine.signal,
        );
        if (mine.signal.aborted) return;
        options = res.rows.map((r) => r.name);
        matched = res.matched;
        active = -1;
      } catch {
        if (!mine.signal.aborted) options = [];
      } finally {
        if (!mine.signal.aborted) loading = false;
      }
    }, delay);
  }
  onDestroy(() => {
    clearTimeout(timer);
    controller?.abort();
  });

  function pick(name: string) {
    value = name;
    open = false;
    active = -1;
  }
  function onInput() {
    open = true;
    search(value, 200);
  }
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!open) {
        open = true;
        search(value, 0);
        return;
      }
      const n = options.length;
      if (n > 0) active = e.key === 'ArrowDown' ? (active + 1) % n : (active - 1 + n) % n;
    } else if (e.key === 'Enter' && open && active >= 0 && options[active] !== undefined) {
      e.preventDefault();
      e.stopPropagation();
      pick(options[active]!);
    } else if (e.key === 'Escape' && open) {
      e.preventDefault();
      e.stopPropagation();
      open = false;
    }
  }
</script>

<div class="combo">
  <input
    type="text"
    role="combobox"
    aria-label={label}
    aria-expanded={open}
    aria-controls={listId}
    aria-autocomplete="list"
    aria-activedescendant={active >= 0 ? `${listId}-${active}` : undefined}
    {placeholder}
    autocomplete="off"
    spellcheck="false"
    bind:value
    oninput={onInput}
    onfocus={() => {
      open = true;
      search(value, 0);
    }}
    onblur={() => (open = false)}
    onkeydown={onKeydown}
    data-testid={testid}
  />
  {#if value !== ''}
    <button type="button" class="clear" aria-label={TEXT.clear} onclick={() => (value = '')} data-testid={`${testid}-clear`}
      >×</button
    >
  {/if}
  {#if open}
    <ul id={listId} class="options" role="listbox" aria-label={label}>
      {#each options as name, i (name)}
        <li
          id={`${listId}-${i}`}
          role="option"
          aria-selected={i === active}
          class:active={i === active}
          data-testid={`${testid}-option`}
          onmousedown={(e) => {
            e.preventDefault();
            pick(name);
          }}
        >
          {name}
        </li>
      {/each}
      {#if loading && options.length === 0}
        <li class="note" role="presentation"><Loading text={TEXT.loading} /></li>
      {:else if options.length === 0}
        <li class="note" role="presentation">{TEXT.empty}</li>
      {:else if matched > options.length}
        <li class="note" role="presentation">{TEXT.more({ count: options.length })}</li>
      {/if}
    </ul>
  {/if}
</div>

<style>
  .combo {
    position: relative;
    display: flex;
  }
  input {
    flex: 1;
    min-width: 0;
    font-family: var(--mono);
    padding: 5px 24px 5px 8px;
  }
  .clear {
    position: absolute;
    right: 2px;
    top: 50%;
    transform: translateY(-50%);
    border: 0;
    background: transparent;
    color: var(--text-muted);
    cursor: pointer;
    font-size: 16px;
    padding: 0 6px;
  }
  .options {
    position: absolute;
    z-index: 30;
    top: calc(100% + 2px);
    left: 0;
    right: 0;
    max-height: 280px;
    overflow: auto;
    margin: 0;
    padding: 2px 0;
    list-style: none;
    border: 1px solid var(--border);
    border-radius: 4px;
    background: var(--surface);
    box-shadow: 0 4px 14px rgba(0, 0, 0, 0.18);
  }
  li {
    padding: 4px 8px;
    font-family: var(--mono);
    font-size: 13px;
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  li.active,
  li[role='option']:hover {
    background: var(--accent-soft);
  }
  .note {
    color: var(--text-muted);
    font-family: var(--font);
    cursor: default;
  }
</style>
