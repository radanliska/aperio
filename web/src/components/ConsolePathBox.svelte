<script lang="ts">
  import { onDestroy } from 'svelte';
  import Loading from './Loading.svelte';
  import { loadCatalog, type Catalog } from '../lib/consolecatalog';
  import { normalizeMethod, type ConsoleMethod } from '../lib/console';
  import { fetchEntities, type EntityName } from '../lib/consoleentities';
  import {
    applyEntity,
    applyLiteral,
    suggestMethod,
    suggestPath,
    methodFor,
    type PathSuggestion,
  } from '../lib/consolepath';

  const TEXT = {
    listLabel: 'Suggestions for the request path',
    loading: 'Loading names…',
    empty: 'No suggestion',
    version8: '8 only',
    badgeLabel: (methods: string[]) => `Needs method ${methods.join(' or ')}; accepting switches the method`,
  };

  /**
   * The path box of the console with method, endpoint, and name completion. The typed text IS the
   * value: nothing has to come from the list. Arrow keys move through the list, Enter or Tab
   * accept the highlighted entry (Enter sends the request when no entry is highlighted), Escape
   * closes it. Names come from the cached lists of the app, debounced and bounded (see
   * `consoleentities.ts`).
   */
  let {
    value = $bindable(),
    method = $bindable(),
    apiBase,
    label,
    placeholder,
    onkeydown,
    onchange,
    testid,
  }: {
    value: string;
    method: ConsoleMethod;
    apiBase: string;
    label: string;
    placeholder: string;
    onkeydown: (e: KeyboardEvent) => void;
    onchange: () => void;
    testid: string;
  } = $props();

  interface Row {
    id: string;
    label: string;
    detail: string;
    /** Methods of an endpoint that is not for the selected method (shown as a badge). */
    badge?: string[];
    apply: () => void;
  }

  const listId = `cpb-${Math.random().toString(36).slice(2, 9)}`;
  const NAME_DELAY_MS = 200;
  let open = $state(false);
  let catalog = $state.raw<Catalog | null>(null);
  let rows = $state.raw<Row[]>([]);
  let names = $state.raw<EntityName[]>([]);
  let namesFor = $state('');
  let loadingNames = $state(false);
  let active = $state(-1);
  let input = $state<HTMLInputElement>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let token = 0;

  /** A leading method word (`GET /_cat`) is understood; the rest is the path being completed. */
  const parts = $derived.by(() => {
    const m = /^([A-Za-z]+)\s+/.exec(value);
    const word = m ? normalizeMethod(m[1]!) : null;
    return word && m ? { word, offset: m[0].length } : { word: null, offset: 0 };
  });
  const rest = $derived(value.slice(parts.offset));
  const suggestion = $derived<PathSuggestion | null>(
    catalog && open ? suggestPath(catalog, rest, parts.word ?? method) : null,
  );
  const methodHint = $derived(open && parts.word === null ? suggestMethod(value) : null);

  $effect(() => {
    // The literal and method rows follow the text at once; the names arrive after the pause.
    const s = suggestion;
    const mh = methodHint;
    const list: Row[] = [];
    if (mh) {
      for (const m of mh.methods) {
        list.push({
          id: `m-${m}`,
          label: m,
          detail: 'method',
          apply: () => {
            method = m;
            value = '/';
          },
        });
      }
    }
    if (s) {
      for (const o of s.options) {
        list.push({
          id: `s-${o.label}`,
          label: o.label,
          detail: [o.detail, o.version].filter(Boolean).join(' \u00b7 '),
          badge: o.foreign ? o.methods : undefined,
          apply: () => {
            value = value.slice(0, parts.offset) + applyLiteral(rest, s, o);
            const current = parts.word ?? method;
            method = (o.foreign ? methodFor(o.methods, current) : current) as ConsoleMethod;
          },
        });
      }
      const lower = s.entityPrefix.toLowerCase();
      for (const n of namesFor === key(s) ? names : []) {
        if (!n.name.toLowerCase().includes(lower)) continue;
        list.push({
          id: `n-${n.what}-${n.name}`,
          label: n.name,
          detail: n.what,
          apply: () => {
            value = value.slice(0, parts.offset) + applyEntity(rest, s, n.name);
            if (parts.word) method = parts.word;
          },
        });
      }
    }
    rows = list;
    active = -1;
  });

  function key(s: PathSuggestion): string {
    return `${s.entities.join(',')}|${s.repository ?? ''}|${s.entityPrefix}`;
  }

  // Names are fetched after a pause; a newer text cancels an older one.
  $effect(() => {
    const s = suggestion;
    clearTimeout(timer);
    if (!s || s.entities.length === 0) {
      names = [];
      namesFor = '';
      loadingNames = false;
      return;
    }
    const mine = ++token;
    const k = key(s);
    loadingNames = true;
    timer = setTimeout(async () => {
      try {
        const lists = await Promise.all(
          s.entities.map((kind) => fetchEntities(apiBase, kind, kind === 'snapshot' ? (s.repository ?? '') : '', s.entityPrefix)),
        );
        if (mine !== token) return;
        const seen = new Set<string>();
        const merged: EntityName[] = [];
        for (const n of lists.flat()) {
          const id = `${n.what}\u0000${n.name}`;
          if (seen.has(id)) continue;
          seen.add(id);
          merged.push(n);
        }
        names = merged;
        namesFor = k;
      } catch {
        // an aborted or failed lookup leaves the literal suggestions alone
      } finally {
        if (mine === token) loadingNames = false;
      }
    }, NAME_DELAY_MS);
    return () => clearTimeout(timer);
  });

  onDestroy(() => {
    clearTimeout(timer);
    token++;
  });

  async function ensureCatalog() {
    if (catalog) return;
    try {
      catalog = await loadCatalog();
    } catch {
      // without the catalog the box is a plain text box
    }
  }

  function pick(r: Row) {
    r.apply();
    active = -1;
    // Keep going: the next segment is suggested right away.
    open = true;
    input?.focus();
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!open) {
        open = true;
        void ensureCatalog();
        return;
      }
      const n = rows.length;
      if (n > 0) active = e.key === 'ArrowDown' ? (active + 1) % n : (active - 1 + n) % n;
      return;
    }
    if (open && active >= 0 && rows[active] && (e.key === 'Enter' || e.key === 'Tab') && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      e.preventDefault();
      e.stopPropagation();
      pick(rows[active]!);
      return;
    }
    if (e.key === 'Escape' && open) {
      e.preventDefault();
      e.stopPropagation();
      open = false;
      return;
    }
    onkeydown(e);
  }

  function handleInput() {
    open = true;
    void ensureCatalog();
  }
</script>

<div class="combo">
  <input
    bind:this={input}
    type="text"
    role="combobox"
    aria-label={label}
    aria-expanded={open && (rows.length > 0 || loadingNames)}
    aria-controls={listId}
    aria-autocomplete="list"
    aria-activedescendant={active >= 0 ? `${listId}-${active}` : undefined}
    {placeholder}
    autocomplete="off"
    autocapitalize="off"
    spellcheck="false"
    bind:value
    oninput={handleInput}
    onfocus={() => void ensureCatalog()}
    onblur={() => (open = false)}
    onkeydown={handleKeydown}
    {onchange}
    data-testid={testid}
  />
  {#if open && (rows.length > 0 || loadingNames)}
    <ul id={listId} class="options" role="listbox" aria-label={TEXT.listLabel} data-testid="{testid}-list">
      {#each rows as r, i (r.id)}
        <li
          id={`${listId}-${i}`}
          role="option"
          aria-selected={i === active}
          class:active={i === active}
          data-testid="{testid}-option"
          onmousedown={(e) => {
            e.preventDefault();
            pick(r);
          }}
        >
          <span class="name">{r.label}</span>
          {#if r.badge}
            <span class="badge" role="img" aria-label={TEXT.badgeLabel(r.badge)}>{r.badge.join(' ')}</span>
          {/if}
          <span class="what">{r.detail}</span>
        </li>
      {/each}
      {#if loadingNames}
        <li class="note" role="presentation"><Loading text={TEXT.loading} /></li>
      {/if}
    </ul>
  {/if}
</div>

<style>
  .combo {
    position: relative;
    display: flex;
    flex: 1;
    min-width: 0;
  }
  input {
    flex: 1;
    min-width: 0;
    font-family: var(--mono);
    padding: 5px 8px;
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
    display: flex;
    gap: 10px;
    align-items: baseline;
    padding: 3px 8px;
    font-family: var(--mono);
    font-size: 13px;
    cursor: pointer;
  }
  .name {
    flex: 0 0 auto;
    max-width: 100%;
    overflow-wrap: anywhere;
  }
  .badge {
    flex: 0 0 auto;
    padding: 0 5px;
    border: 1px solid var(--border);
    border-radius: 3px;
    background: var(--surface);
    color: var(--text);
    font-size: 11px;
  }
  .what {
    margin-left: auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-muted);
    font-family: var(--font);
    font-size: 12px;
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
  @media (max-width: 480px) {
    .what {
      display: none;
    }
  }
</style>
