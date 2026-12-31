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
  import {
    MAX_WIDTH,
    MIN_WIDTH,
    baseMin,
    buildTemplate,
    clampWidth,
    innerMinWidth,
    loadWidths,
    resetAllWidths,
    saveWidths,
    stepWidth,
    type TemplateInput,
    type Widths,
  } from '../lib/columnWidths';

  interface Props {
    list: WindowedList<Row, Q>;
    /** Names this table for its stored column widths: stable, unique, includes whatever changes the column array. */
    tableId: string;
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

  let { list, tableId, columns, sort, dir, onsort, cell, label, minWidth = 900, selection, emptyText = 'Nothing to show.', onrange }: Props = $props();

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

  // Widths the user chose for this table (stored per table id) and the column being dragged right now.
  let user = $state<Widths>({});
  let live = $state<{ key: string; px: number } | null>(null);
  $effect.pre(() => {
    const id = tableId;
    untrack(() => {
      user = loadWidths(id);
      live = null;
    });
  });

  function measureHeaders() {
    if (!headerEl) return;
    const cells = Array.from(headerEl.querySelectorAll<HTMLElement>(':scope > [role="columnheader"]:not(.check)'));
    const next = { ...untrack(() => grow) };
    let changed = false;
    columns.forEach((c, i) => {
      const el = cells[i];
      if (!el || user[c.key] !== undefined || el.scrollWidth <= el.clientWidth) return;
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
    const baseTotal = columns.reduce((sum, c) => sum + (user[c.key] ?? baseMin(c)), lead);
    const capped = baseTotal <= scroller.clientWidth;
    const room = (c: Column) => scroller!.clientWidth - columns.reduce((sum, o) => (o === c ? sum : sum + (user[o.key] ?? Math.max(baseMin(o), next[o.key] ?? 0))), lead);
    for (const row of Array.from(scroller.querySelectorAll<HTMLElement>('.body > .row'))) {
      const cells = row.children;
      columns.forEach((c, i) => {
        if (!fits(c) || user[c.key] !== undefined) return;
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
  const input = $derived<TemplateInput>({ columns, lead: selection ? 36 : 0, user, grow, live });
  const template = $derived(buildTemplate(input));
  const innerMin = $derived(innerMinWidth(minWidth, input));
  const customized = $derived(columns.some((c) => user[c.key] !== undefined));

  // Column resizing. A drag writes `live` once per animation frame (rows only read `--cols`, so nothing else is touched);
  // the width is stored when the pointer is released or a key is pressed.
  let widths = $state<Record<string, number>>({});
  let resizing = $state(false);
  let drag: { key: string; startX: number; startW: number; handle: HTMLElement; id: number } | null = null;
  let latestX = 0;
  let frame = 0;

  function drawnWidth(handle: HTMLElement): number {
    const cell = handle.parentElement;
    return cell ? Math.round(cell.getBoundingClientRect().width) : MIN_WIDTH;
  }
  function measureNow(e: Event, c: Column): number {
    const w = drawnWidth(e.currentTarget as HTMLElement);
    widths[c.key] = w;
    return w;
  }
  function shownWidth(c: Column): number {
    return live?.key === c.key ? live.px : (user[c.key] ?? widths[c.key] ?? baseMin(c));
  }
  function remeasure() {
    void tick().then(() => {
      measureHeaders();
      measureCells();
    });
  }
  function persist(next: Widths) {
    user = next;
    saveWidths(tableId, next);
  }
  function dragStart(e: PointerEvent, c: Column) {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const handle = e.currentTarget as HTMLElement;
    const startW = measureNow(e, c);
    try {
      handle.setPointerCapture(e.pointerId);
    } catch {
      // a synthetic pointer without capture support: the drag still works while the pointer stays over the handle
    }
    drag = { key: c.key, startX: e.clientX, startW, handle, id: e.pointerId };
    latestX = e.clientX;
    resizing = true;
  }
  function dragMove(e: PointerEvent) {
    if (!drag) return;
    latestX = e.clientX;
    if (frame) return;
    frame = requestAnimationFrame(() => {
      frame = 0;
      if (drag) live = { key: drag.key, px: clampWidth(drag.startW + latestX - drag.startX) };
    });
  }
  function endDrag(commit: boolean) {
    const d = drag;
    if (!d) return;
    drag = null;
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    // The last pointer position counts even if its frame did not run yet.
    if (commit && latestX !== d.startX) live = { key: d.key, px: clampWidth(d.startW + latestX - d.startX) };
    if (commit && live) persist({ ...user, [live.key]: live.px });
    live = null;
    resizing = false;
    try {
      if (d.handle.hasPointerCapture(d.id)) d.handle.releasePointerCapture(d.id);
    } catch {
      // already released
    }
  }
  function resizeKey(e: KeyboardEvent, c: Column) {
    if (drag && e.key === 'Escape') {
      e.preventDefault();
      endDrag(false);
      return;
    }
    if (e.key === 'Home') {
      e.preventDefault();
      resetOne(c);
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
      e.preventDefault();
      const w = measureNow(e, c);
      const px = stepWidth(user[c.key] ?? w, e.key === 'ArrowLeft' ? -1 : 1, e.shiftKey);
      persist({ ...user, [c.key]: px });
      widths[c.key] = px;
    }
  }
  function resetOne(c: Column) {
    if (user[c.key] === undefined) return;
    const { [c.key]: _gone, ...rest } = user;
    persist(rest);
    remeasure();
  }
  function resetAll() {
    user = {};
    resetAllWidths(tableId);
    remeasure();
  }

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

<div class="table-wrap" class:resizing>
  {#if customized}
    <div class="widthbar" role="status">
      <span>Column widths changed.</span>
      <button type="button" class="linkbtn" data-testid="col-reset-all" onclick={resetAll}>Reset column widths</button>
    </div>
  {/if}
  <div class="scroller" bind:this={scroller} style:--cols={template}>
    <div class="inner" role="table" aria-label={label} aria-rowcount={count + 1} style:min-width="{innerMin}px">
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
            <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
            <div
              class="resize"
              role="separator"
              aria-orientation="vertical"
              tabindex="0"
              aria-valuemin={MIN_WIDTH}
              aria-valuemax={MAX_WIDTH}
              aria-valuenow={shownWidth(c)}
              aria-valuetext="{c.label} column, {shownWidth(c)} pixels wide; arrow keys resize, Home resets"
              aria-roledescription="column resize handle"
              data-testid="col-resize-{c.key}"
              onpointerdown={(e) => dragStart(e, c)}
              onpointermove={dragMove}
              onpointerup={() => endDrag(true)}
              onpointercancel={() => endDrag(false)}
              onlostpointercapture={() => endDrag(false)}
              onkeydown={(e) => resizeKey(e, c)}
              ondblclick={() => resetOne(c)}
              onclick={(e) => e.stopPropagation()}
              onfocus={(e) => measureNow(e, c)}
            ></div>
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
  .header .cell:not(.check) {
    position: relative;
  }
  .resize {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    width: 10px;
    cursor: col-resize;
    touch-action: none;
    z-index: 1;
  }
  @media (pointer: coarse) {
    .resize {
      width: 20px;
    }
  }
  .resize::after {
    content: '';
    position: absolute;
    top: 6px;
    bottom: 6px;
    right: 3px;
    width: 2px;
    background: var(--border);
  }
  .resize:hover::after,
  .resize:focus-visible::after,
  .resizing .resize::after {
    background: var(--accent);
  }
  .resize:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .resizing {
    user-select: none;
    cursor: col-resize;
  }
  .widthbar {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 26px;
    flex: none;
    padding: 0 10px;
    font-size: 12px;
    color: var(--text-muted);
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
  }
  .linkbtn {
    all: unset;
    cursor: pointer;
    color: var(--accent);
    text-decoration: underline;
  }
  .linkbtn:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    border-radius: 2px;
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
