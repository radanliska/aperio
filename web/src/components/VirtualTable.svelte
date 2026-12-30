<script lang="ts" module>
  import type { SortKind } from '../lib/sorting';

  export interface Column {
    key: string;
    label: string;
    /** Server sort field. A column without one must say why with `exempt` (an action column, a button). */
    sort?: string;
    /** Why this column cannot be sorted; the header then carries `data-sort-exempt`. */
    exempt?: string;
    /** How the column starts when first sorted: text ascending, numbers descending. Right-aligned columns are numbers by default. */
    kind?: SortKind;
    /** CSS grid track, e.g. `90px` or `minmax(240px, 1fr)`. */
    width: string;
    align?: 'right';
    /**
     * The column grows to the widest value on screen, so a value is never cut with an ellipsis. On by default for
     * right-aligned (numeric) columns; set it for a column of chips or of short text that must stay whole. A column of
     * names or identifiers leaves it off and keeps the ellipsis with the full value in a `title`.
     */
    fit?: boolean;
    /** A "?" help icon after the header label (it is a sibling of the sort button, so sorting is untouched). */
    help?: { text: string; label: string };
  }

  export interface TableSelection<Row> {
    isSelected: (row: Row) => boolean;
    /** True when individual rows cannot be toggled (select-all-matching mode). */
    disabled: boolean;
    headerState: 'none' | 'some' | 'all';
    onToggle: (row: Row, index: number, shiftKey: boolean) => void;
    /** Receives the exact visible index range (without overscan). */
    onToggleAll: (firstIndex: number, lastIndex: number) => void;
  }

  export const ROW_HEIGHT = 28;
  export const HEADER_HEIGHT = 32;
</script>

<script lang="ts" generics="Row, Q">
  import Loading from './Loading.svelte';
  import { nextSortState, type SortDir, type SortState } from '../lib/sorting';
  import { createVirtualizer } from '@tanstack/svelte-virtual';
  import type { Snippet } from 'svelte';
  import { tick, untrack } from 'svelte';
  import type { WindowedList } from '../lib/windowed.svelte';
  import ErrorView from './ErrorView.svelte';
  import { fitRequest, mergeGrow } from '../lib/columnFit';
  import Hint from './Hint.svelte';

  interface Props {
    list: WindowedList<Row, Q>;
    columns: Column[];
    sort: string;
    dir: SortDir;
    /** Called with the sort a click on a header asks for (the same column flips, a new one starts as its kind says). */
    onsort: (next: SortState) => void;
    cell: Snippet<[Row, Column]>;
    label: string;
    minWidth?: number;
    selection?: TableSelection<Row>;
    emptyText?: string;
    /** Called with the first and last row index on screen (without overscan) whenever they change. */
    onrange?: (first: number, last: number) => void;
  }

  let { list, columns, sort, dir, onsort, cell, label, minWidth = 900, selection, emptyText = 'Nothing to show.', onrange }: Props = $props();

  let scroller = $state<HTMLDivElement>();

  const virtualizer = createVirtualizer<HTMLDivElement, HTMLDivElement>({
    count: 0,
    getScrollElement: () => scroller ?? null,
    estimateSize: () => ROW_HEIGHT,
    overscan: 8,
    scrollMargin: HEADER_HEIGHT,
  });

  const items = $derived($virtualizer.getVirtualItems());
  const totalSize = $derived($virtualizer.getTotalSize());
  const count = $derived(list.count);

  // Keep the virtualizer in sync with the list size (and bind it to the scroll element once it exists).
  $effect(() => {
    const n = count;
    void scroller;
    untrack(() => $virtualizer.setOptions({ count: n }));
  });

  // Fetch what is on screen.
  $effect(() => {
    const first = items[0];
    const last = items[items.length - 1];
    void list.matched;
    if (first && last) untrack(() => list.ensureRange(first.index, last.index));
  });

  // Tell the owner which rows are on screen (it may load more for them, like the planned reasons).
  $effect(() => {
    const r = $virtualizer.range;
    void list.matched;
    void list.rev;
    if (r) untrack(() => onrange?.(r.startIndex, r.endIndex));
  });

  // A new query starts at the top.
  $effect(() => {
    void list.resetCount;
    untrack(() => scroller?.scrollTo({ top: 0 }));
  });

  // Header words stay whole: a column whose header (label, sort arrow room, help icon) does not fit in its track is
  // widened to what the header needs, measured once the header is drawn. The table then scrolls sideways instead of
  // cutting a header with an ellipsis.
  let headerEl = $state<HTMLDivElement>();
  let grow = $state<Record<string, number>>({});

  // A different set of columns (a screen with views) starts from the base widths again.
  let columnSet = '';
  $effect.pre(() => {
    const set = columns.map((c) => c.key).join('|');
    if (set === columnSet) return;
    columnSet = set;
    untrack(() => (grow = {}));
  });

  function widened(c: Column): string {
    const need = grow[c.key];
    if (need === undefined) return c.width;
    const fixed = /^(\d+(?:\.\d+)?)px$/.exec(c.width);
    if (fixed) return `${Math.max(Number(fixed[1]), need)}px`;
    const range = /^minmax\(\s*(\d+(?:\.\d+)?)px\s*,(.*)\)$/.exec(c.width);
    if (range) return `minmax(${Math.max(Number(range[1]), need)}px,${range[2]})`;
    return c.width;
  }
  function baseMin(c: Column): number {
    const m = /^(?:minmax\(\s*)?(\d+(?:\.\d+)?)px/.exec(c.width);
    return m ? Number(m[1]) : 0;
  }

  function measureHeaders() {
    if (!headerEl) return;
    const cells = Array.from(headerEl.querySelectorAll<HTMLElement>(':scope > [role="columnheader"]:not(.check)'));
    const next = { ...untrack(() => grow) };
    let changed = false;
    columns.forEach((c, i) => {
      const el = cells[i];
      if (!el || el.scrollWidth <= el.clientWidth) return;
      const need = Math.ceil(el.scrollWidth) + 1;
      if (need > (next[c.key] ?? 0)) {
        next[c.key] = need;
        changed = true;
      }
    });
    if (changed) grow = next;
  }
  // Values stay whole too: a column that is `fit` (numbers by default) is widened to the widest value that is drawn,
  // including a chip or a text inside the cell that is cut by its own ellipsis. Rows are measured once their data is in.
  function fits(c: Column): boolean {
    return c.fit ?? c.align === 'right';
  }
  // Widening one column changes the room of the others (the flexible tracks share what is left), so measure again after
  // a change, a few times at most.
  function measureCells(round = 0) {
    if (!scroller) return;
    // The headers first: the room a value may take is what the headers leave.
    measureHeaders();
    const offset = selection ? 1 : 0;
    const next = { ...untrack(() => grow) };
    let changed = false;
    // A table that fits the window with the base widths keeps fitting it: a value may take the room that is left, no
    // more, so the table does not start to scroll sideways for one long chip. A table that already scrolls grows freely.
    const lead = selection ? 36 : 0;
    const baseTotal = columns.reduce((sum, c) => sum + baseMin(c), lead);
    const capped = baseTotal <= scroller.clientWidth;
    const room = (c: Column) => scroller!.clientWidth - columns.reduce((sum, o) => (o === c ? sum : sum + Math.max(baseMin(o), next[o.key] ?? 0)), lead);
    for (const row of Array.from(scroller.querySelectorAll<HTMLElement>('.body > .row'))) {
      const cells = row.children;
      columns.forEach((c, i) => {
        if (!fits(c)) return;
        const el = cells[offset + i] as HTMLElement | undefined;
        if (!el || el.classList.contains('skeleton')) return;
        let extra = el.scrollWidth - el.clientWidth;
        for (const d of Array.from(el.querySelectorAll<HTMLElement>('*'))) {
          if (d.scrollWidth > d.clientWidth && getComputedStyle(d).overflowX !== 'visible') extra = Math.max(extra, d.scrollWidth - d.clientWidth);
        }
        let need = fitRequest(el.clientWidth, extra);
        if (need === null) return;
        if (capped) need = Math.min(need, Math.floor(room(c)));
        const grown = mergeGrow(next[c.key], need, baseMin(c));
        if (grown !== null) {
          next[c.key] = grown;
          changed = true;
        }
      });
    }
    if (changed) {
      grow = next;
      if (round < 4) void tick().then(() => measureCells(round + 1));
    }
  }
  $effect(() => {
    // Re-measure when other rows scroll in or their data arrives.
    for (const it of items) void list.getRow(it.index);
    void columns;
    void scroller;
    untrack(() => {
      void tick().then(() => measureCells());
      void document.fonts?.ready.then(() => measureCells());
    });
  });

  $effect(() => {
    void columns;
    void headerEl;
    void scroller;
    untrack(() => {
      void tick().then(measureHeaders);
      void document.fonts?.ready.then(measureHeaders);
    });
  });
  // The header may not fit the width of its track after a resize either: measure again when the scroller changes size.
  $effect(() => {
    if (!scroller || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => {
      measureHeaders();
      measureCells();
    });
    ro.observe(scroller);
    return () => ro.disconnect();
  });
  const extraWidth = $derived(columns.reduce((sum, c) => sum + Math.max(0, (grow[c.key] ?? 0) - baseMin(c)), 0));

  const template = $derived(
    `${selection ? '36px ' : ''}${columns.map(widened).join(' ')}`,
  );

  const firstLoaded = $derived(list.matched !== null);

  function ariaSort(c: Column): 'ascending' | 'descending' | 'none' | undefined {
    if (!c.sort) return undefined;
    return c.sort === sort ? (dir === 'asc' ? 'ascending' : 'descending') : 'none';
  }

  let headerCheckbox = $state<HTMLInputElement>();
  $effect(() => {
    if (headerCheckbox) headerCheckbox.indeterminate = selection?.headerState === 'some';
  });

  function rowClick(e: MouseEvent, row: Row, index: number) {
    if (!selection) return;
    const input = e.currentTarget as HTMLInputElement;
    selection.onToggle(row, index, e.shiftKey);
    // The store may refuse (cap); keep the DOM in sync with the truth.
    input.checked = selection.isSelected(row);
  }
</script>

<div class="table-wrap">
  <div class="scroller" bind:this={scroller} style:--cols={template}>
    <div class="inner" role="table" aria-label={label} aria-rowcount={count + 1} style:min-width="{minWidth + extraWidth}px">
      <div class="header row-grid" bind:this={headerEl} role="row" style:height="{HEADER_HEIGHT}px">
        {#if selection}
          <div class="cell check" role="columnheader" data-sort-exempt="The selection checkboxes, not data">
            <input
              type="checkbox"
              bind:this={headerCheckbox}
              aria-label="Select visible rows, or clear the selection"
              checked={selection.headerState === 'all'}
              onclick={() => {
                const r = $virtualizer.range;
                selection.onToggleAll(r?.startIndex ?? 0, r?.endIndex ?? 0);
              }}
            />
          </div>
        {/if}
        {#each columns as c (c.key)}
          <div class="cell" class:right={c.align === 'right'} role="columnheader" aria-sort={ariaSort(c)} data-sort-exempt={c.sort ? undefined : c.exempt} title={c.sort ? undefined : c.exempt}>
            {#if c.sort}
              <button type="button" class="sortbtn" data-sort-key={c.sort} onclick={() => onsort(nextSortState({ sort, dir }, c.sort!, c.kind ?? (c.align === 'right' ? 'number' : 'text')))}>
                {c.label}
                <span class="arrow" aria-hidden="true">{c.sort === sort ? (dir === 'asc' ? '▲' : '▼') : ''}</span>
              </button>
            {:else}
              {c.label}
            {/if}
            {#if c.help}<span class="colhint"><Hint text={c.help.text} label={c.help.label} /></span>{/if}
          </div>
        {/each}
      </div>

      <div class="body" role="rowgroup" style:height="{totalSize}px">
        {#each items as item (item.key)}
          {@const row = list.getRow(item.index)}
          <div
            class="row row-grid"
            class:odd={item.index % 2 === 1}
            role="row"
            aria-rowindex={item.index + 2}
            style:height="{ROW_HEIGHT}px"
            style:transform="translateY({item.start - HEADER_HEIGHT}px)"
          >
            {#if selection}
              <div class="cell check" role="cell">
                {#if row !== undefined}
                  <input
                    type="checkbox"
                    aria-label="Select row {item.index + 1}"
                    checked={selection.isSelected(row)}
                    disabled={selection.disabled}
                    onclick={(e) => rowClick(e, row, item.index)}
                  />
                {/if}
              </div>
            {/if}
            {#if row !== undefined}
              {#each columns as c (c.key)}
                <div class="cell" class:right={c.align === 'right'} role="cell">{@render cell(row, c)}</div>
              {/each}
            {:else}
              <div class="cell skeleton" role="cell" style:grid-column="{selection ? 2 : 1} / -1">&hellip;</div>
            {/if}
          </div>
        {/each}
      </div>
    </div>

  </div>

  {#if list.error}
    <div class="overlay"><ErrorView error={list.error} onretry={() => list.retry()} /></div>
  {:else if firstLoaded && count === 0}
    <p class="overlay empty">{emptyText}</p>
  {:else if !firstLoaded}
    <div class="overlay empty"><Loading text="Loading…" /></div>
  {/if}
</div>

<style>
  .table-wrap {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: var(--surface);
    border-top: 1px solid var(--border);
    position: relative;
  }
  .scroller {
    flex: 1;
    min-height: 0;
    overflow: auto;
    position: relative;
  }
  .inner {
    position: relative;
  }
  .row-grid {
    display: grid;
    grid-template-columns: var(--cols);
    align-items: center;
    width: 100%;
  }
  .header {
    position: sticky;
    top: 0;
    z-index: 2;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
    font-weight: 600;
    font-size: 12px;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
  }
  .body {
    position: relative;
  }
  .row {
    position: absolute;
    top: 0;
    left: 0;
    border-bottom: 1px solid var(--row-border);
  }
  .row.odd {
    background: var(--row-alt);
  }
  .row:hover {
    background: var(--row-hover);
  }
  .cell {
    padding: 0 10px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .cell.right {
    text-align: right;
  }
  .cell.check {
    padding: 0;
    display: flex;
    justify-content: center;
  }
  .skeleton {
    color: var(--text-muted);
  }
  .sortbtn {
    all: unset;
    position: relative;
    cursor: pointer;
    display: inline-flex;
    gap: 4px;
    align-items: center;
    text-transform: inherit;
    letter-spacing: inherit;
    font-weight: inherit;
    padding: 2px 0;
  }
  .sortbtn:hover {
    color: var(--text);
  }
  .sortbtn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    border-radius: 2px;
  }
  .colhint {
    margin-left: 18px;
    text-transform: none;
    letter-spacing: normal;
    font-weight: 400;
  }
  .arrow {
    position: absolute;
    left: 100%;
    margin-left: 4px;
    font-size: 9px;
    color: var(--accent);
  }
  .overlay {
    position: absolute;
    top: 48px;
    left: 0;
    right: 0;
    margin: 0;
    text-align: center;
    pointer-events: none;
  }
  .overlay :global(button) {
    pointer-events: auto;
  }
  .overlay:not(.empty) {
    background: var(--surface);
    border-bottom: 1px solid var(--border);
    box-shadow: 0 4px 12px rgb(0 0 0 / 12%);
  }
  .empty {
    color: var(--text-muted);
  }
</style>
