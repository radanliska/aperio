<script lang="ts">
  import Loading from './Loading.svelte';
  // A text field with a server-side search over index names, or alias names with `kind="alias"`
  // (ARIA combobox, list popup). The value
  // is whatever is typed; picking a suggestion fills it in. At most 12 suggestions are asked for,
  // after a short pause, and an older request is cancelled by a newer one.
  import { onDestroy } from 'svelte';
  import type { AliasWindow } from '../api-types/AliasWindow';
  import type { IndexRow } from '../api-types/IndexRow';
  import type { Window } from '../api-types/Window';
  import { api } from '../lib/api';

  const TEXT = {
    loading: 'Searching…',
    none: 'Nothing matches',
    failed: 'The search failed',
    count: (n: number) => `${n} ${n === 1 ? 'name' : 'names'} found`,
  };

  const LIMIT = 12;
  const DELAY_MS = 200;

  interface Props {
    /** The typed (or picked) index name. Bindable. */
    value?: string;
    /** `{apiBase}/indices` (or `/aliases`) is searched. */
    apiBase: string;
    kind?: 'index' | 'alias';
    label: string;
    placeholder?: string;
    /** Prefix of the `data-testid` attributes. */
    testid: string;
    invalid?: boolean;
    describedby?: string;
    /** Names to offer and no request is made (a fixed list). */
    fixed?: readonly string[];
  }

  let { value = $bindable(''), apiBase, kind = 'index', label, placeholder = '', testid, invalid = false, describedby, fixed }: Props = $props();

  const uid = `ic-${Math.random().toString(36).slice(2, 9)}`;
  let open = $state(false);
  let items = $state.raw<string[]>([]);
  let status = $state<'idle' | 'loading' | 'ready' | 'error'>('idle');
  let active = $state(-1);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let controller: AbortController | undefined;

  function search(text: string) {
    clearTimeout(timer);
    controller?.abort();
    if (fixed) {
      const needle = text.trim().toLowerCase();
      items = fixed.filter((n) => n.toLowerCase().includes(needle)).slice(0, LIMIT);
      status = 'ready';
      active = -1;
      return;
    }
    status = 'loading';
    timer = setTimeout(async () => {
      const c = new AbortController();
      controller = c;
      try {
        const q = text.trim() || undefined;
        const names =
          kind === 'alias'
            ? (await api.get<AliasWindow>(`${apiBase}/aliases`, { q, limit: LIMIT * 2, sort: 'alias' }, c.signal)).rows.map(
                (r) => r.alias,
              )
            : (await api.get<Window<IndexRow>>(`${apiBase}/indices`, { q, limit: LIMIT, sort: 'name' }, c.signal)).rows.map(
                (r) => r.name,
              );
        if (c.signal.aborted) return;
        // An alias on several indices is listed once.
        items = [...new Set(names)].slice(0, LIMIT);
        status = 'ready';
        active = -1;
      } catch {
        if (!c.signal.aborted) status = 'error';
      }
    }, DELAY_MS);
  }

  function onInput(e: Event & { currentTarget: HTMLInputElement }) {
    value = e.currentTarget.value;
    open = true;
    search(value);
  }

  function pick(name: string) {
    value = name;
    open = false;
    active = -1;
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (!open) {
        open = true;
        search(value);
        return;
      }
      active = Math.min(items.length - 1, active + 1);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      active = Math.max(-1, active - 1);
    } else if (e.key === 'Enter' && open && active >= 0 && items[active] !== undefined) {
      e.preventDefault();
      pick(items[active]!);
    } else if (e.key === 'Escape' && open) {
      // Closes the list only; a second Escape closes the dialog around it.
      e.preventDefault();
      e.stopPropagation();
      open = false;
    }
  }

  function onBlur() {
    // A click on an option fires after blur: it uses mousedown, so closing here is safe.
    open = false;
  }

  onDestroy(() => {
    clearTimeout(timer);
    controller?.abort();
  });

  const listId = `${uid}-list`;
  const status_ = $derived(status === 'ready' ? TEXT.count(items.length) : status === 'loading' ? TEXT.loading : '');
</script>

<div class="combo">
  <input
    type="text"
    role="combobox"
    aria-label={label}
    aria-autocomplete="list"
    aria-expanded={open}
    aria-controls={listId}
    aria-activedescendant={open && active >= 0 ? `${uid}-o${active}` : undefined}
    aria-invalid={invalid || undefined}
    aria-describedby={describedby}
    autocomplete="off"
    spellcheck="false"
    {placeholder}
    {value}
    oninput={onInput}
    onblur={onBlur}
    onkeydown={onKeydown}
    data-testid="{testid}-input"
  />
  <span class="sr" role="status">{open ? status_ : ''}</span>
  {#if open}
    <ul id={listId} role="listbox" aria-label={label} data-testid="{testid}-list">
      {#each items as name, i (name)}
        <li
          id="{uid}-o{i}"
          role="option"
          aria-selected={i === active}
          class:active={i === active}
          onmousedown={(e) => {
            e.preventDefault();
            pick(name);
          }}
          data-testid="{testid}-option"
        >
          {name}
        </li>
      {/each}
      {#if status === 'ready' && items.length === 0}
        <li class="note" role="presentation">{TEXT.none}</li>
      {:else if status === 'loading' && items.length === 0}
        <li class="note" role="presentation"><Loading text={TEXT.loading} /></li>
      {:else if status === 'error'}
        <li class="note" role="presentation">{TEXT.failed}</li>
      {/if}
    </ul>
  {/if}
</div>

<style>
  .combo {
    position: relative;
    display: block;
  }
  input {
    width: 100%;
    font-family: var(--mono);
    font-size: 13px;
  }
  ul {
    position: absolute;
    z-index: 60;
    left: 0;
    right: 0;
    top: calc(100% + 2px);
    margin: 0;
    padding: 4px 0;
    list-style: none;
    max-height: 240px;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    box-shadow: 0 6px 18px rgba(0, 0, 0, 0.22);
  }
  li {
    padding: 4px 10px;
    font-family: var(--mono);
    font-size: 12.5px;
    cursor: pointer;
    overflow-wrap: anywhere;
  }
  li.active,
  li:hover {
    background: var(--row-hover);
  }
  li.active {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .note {
    cursor: default;
    color: var(--text-muted);
    font-family: inherit;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
