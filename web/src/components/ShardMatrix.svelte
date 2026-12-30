<script lang="ts" module>
  /** The page survives tab switches within one cluster view (per cluster id). */
  const memory = new Map<string, { offset: number }>();
</script>

<script lang="ts">
  import { entityHref } from '../lib/entityLinks';
  import { onMount, untrack } from 'svelte';
  import type { OverviewIndex } from '../api-types/OverviewIndex';
  import type { OverviewNode } from '../api-types/OverviewNode';
  import type { ShardRow } from '../api-types/ShardRow';
  import type { IndexAction } from '../api-types/IndexAction';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt, formatPercent, percentLevel, roleLabel } from '../lib/format';
  import type { PanelInfo } from '../lib/gridInfo';
  import { OPS } from '../lib/ops';
  import {
    HEAD_H,
    NODE_W,
    ARROW_W,
    ROW_H,
    STATE_LABEL,
    cellAt,
    compactInt,
    hiddenShardsNote,
    describeCell,
    layoutSquares,
    moveCursor,
    pageCount,
    pageGeometry,
    pageNumber,
    pageTarget,
    pagerKey,
    rowNode,
    showUnassignedRow,
    shardWords,
    shortIndexName,
    squareCapacity,
    summaryLine,
    visibleRows,
    type Cursor,
    type PagerAction,
    type ShardCell,
  } from '../lib/overview';
  import { LoadWatch, loadingText } from '../lib/loadwatch.svelte';
  import ProgressBar from './ProgressBar.svelte';
  import { OverviewStore, fetchOverview } from '../lib/overviewStore.svelte';
  import { clusterHash } from '../lib/route';
  import { ShardsCache } from '../lib/shards';
  import { storage } from '../lib/storage';
  import { emptyRoleSelection } from '../lib/nodeRoleFilter';
  import { loadKnownZones } from '../lib/nodeZones';
  import ZoneFilter from './ZoneFilter.svelte';
  import { copyOverviewFilter } from '../lib/windows';
  import AllocationControl from './AllocationControl.svelte';
  import ErrorView from './ErrorView.svelte';
  import GridLegend from './GridLegend.svelte';
  import IndexFilterBar from './IndexFilterBar.svelte';
  import NodeRoleFilter from './NodeRoleFilter.svelte';
  import OpFlow from './OpFlow.svelte';
  import ShardPanel from './ShardPanel.svelte';

  let { ctx }: { ctx: ClusterContext } = $props();

  const view = untrack(() => ctx.indexView);
  const nodeView = untrack(() => ctx.nodeView);
  // The node-type selection belongs to this view alone (the Nodes tab has its own) and starts
  // empty each time the shard matrix is shown (`NodeRoleFilter` clears it when the view goes away).
  const roles = $state(emptyRoleSelection());
  // The zone selection is this view's own as well (`ZoneFilter` clears it when the view goes away).
  const zoneSel = $state<{ zone: string[] }>({ zone: [] });
  let knownZones = $state<string[]>([]);
  $effect(() => {
    const ac = new AbortController();
    void loadKnownZones(untrack(() => ctx.apiBase), ac.signal).then((z) => {
      if (!ac.signal.aborted) knownZones = z;
    });
    return () => ac.abort();
  });
  const ZONES_HINT =
    'Show only the nodes in these zones (the "zone" node attribute) as rows. With several zones, nodes in any of them are kept. Combines with the roles and the name filter. Shards on the hidden nodes are not drawn; the note next to the pager says how many there are on this page.';
  const ROLES_HINT =
    'Show only the nodes that have these roles as rows. With several roles, OR keeps nodes that have any of them and AND only nodes that have all of them. Shards on the hidden nodes are not drawn; the note next to the pager says how many there are on this page. Unassigned shards always stay.';
  const apiBase = untrack(() => ctx.apiBase);
  const cache = new ShardsCache(apiBase);
  const watch = new LoadWatch(apiBase);
  const store = new OverviewStore(
    fetchOverview(apiBase),
    copyOverviewFilter(view, nodeView, roles, zoneSel.zone),
    untrack(() => memory.get(ctx.id)?.offset ?? 0),
    pageGeometry(typeof window === 'undefined' ? 1200 : window.innerWidth).size,
  );

  // ---- state --------------------------------------------------------------------------------
  let scroller = $state<HTMLDivElement>();
  let cw = $state(0);
  let ch = $state(0);
  let scrollTop = $state(0);
  let wrapEl = $state<HTMLDivElement>();
  /** Keyboard cursor (matrix row, page column); the ring follows it. */
  let cursor = $state.raw<Cursor | null>(null);
  /** The shard last clicked (or Enter on the cursor): the side panel shows its index. */
  let selected = $state.raw<{ index: string; node: string | null; num: number; primary: boolean } | null>(null);
  let panelOpen = $state(false);
  let hover = $state.raw<{ x: number; y: number; row: number; col: number; k: number } | null>(null);
  let tipShards = $state.raw<{ index: string; rows: ShardRow[] } | null>(null);
  let menuCol = $state<number | null>(null);
  let opPhase = $state<'idle' | 'confirm' | 'running' | 'done' | 'error'>('idle');
  let flow = $state<OpFlow>();
  let announced = $state('');

  const KEY_LEGEND = 'ap.matrixLegend';
  let legendOpen = $state(
    storage.getJson<boolean>(KEY_LEGEND, typeof window !== 'undefined' && window.innerWidth >= 1000 && window.innerHeight >= 780),
  );
  function toggleLegend() {
    legendOpen = !legendOpen;
    storage.setJson(KEY_LEGEND, legendOpen);
  }

  // ---- derived geometry and data -----------------------------------------------------------------
  const geometry = $derived(pageGeometry(cw));
  const model = $derived(store.model);
  /** 1 when the "Unassigned" row (model row 0) is hidden: the layout starts at the first node row. */
  const rowOff = $derived(
    model && !showUnassignedRow(ctx.summary?.counts.unassigned, model.unassignedCount) ? 1 : 0,
  );
  const rowCount = $derived(model ? model.rows.length - rowOff : 0);
  const colW = $derived(geometry.colW);
  /** Width of the matrix: node column, the columns of a full page, the right arrow strip. */
  const totalW = $derived(NODE_W + store.size * colW + ARROW_W);
  const totalH = $derived(HEAD_H + rowCount * ROW_H);
  const range = $derived(visibleRows(scrollTop, ch, rowCount));
  const rowIdx = $derived(Array.from({ length: range.last - range.first }, (_, i) => range.first + i + rowOff));
  const capacity = $derived(squareCapacity(colW));
  const matched = $derived(model?.matched ?? 0);
  const pages = $derived(pageCount(matched, store.size));
  const page = $derived(pageNumber(store.offset, store.size));
  const atFirst = $derived(store.offset <= 0);
  const atLast = $derived(!model || store.offset + store.size >= matched);
  const shownCount = $derived(model?.indices.length ?? 0);
  const summary = $derived(model ? summaryLine(model.offset, shownCount, model.matched, model.total) : loadingText('Loading the shard matrix', watch.elapsedSec, watch.progress));
  const hasMatrix = $derived(model !== null && model.indices.length > 0);
  const half = $derived(Math.floor(store.size / 2));

  // ---- paging -------------------------------------------------------------------------------------
  function go(action: PagerAction) {
    if (!model) return;
    const target = pageTarget(action, store.offset, model.matched, store.size);
    if (target === store.offset) return;
    closeMenu();
    cursor = null;
    hover = null;
    store.goto(target);
  }

  // The first load happens at once with the width of the window; the measured width then corrects it.
  $effect(() => {
    const g = geometry;
    if (cw <= 0) return;
    untrack(() => store.setSize(g.size));
  });

  // The filter and sort are shared with the Indices tab (`ctx.indexView`); typing is debounced.
  // The node name filter comes from `ctx.nodeView` (shared with the Nodes tab); the role filter is this view's own.
  let appliedKey = untrack(() => JSON.stringify(copyOverviewFilter(view, nodeView, roles, zoneSel.zone)));
  let appliedQ = untrack(() => `${view.q.trim()}|${nodeView.q.trim()}`);
  $effect(() => {
    const f = copyOverviewFilter(view, nodeView, roles, zoneSel.zone);
    const key = JSON.stringify(f);
    if (key === appliedKey) return;
    const textKey = `${f.q.trim()}|${(f.node ?? '').trim()}`;
    const qChanged = textKey !== appliedQ;
    const timer = setTimeout(
      () => {
        appliedKey = key;
        appliedQ = textKey;
        store.setQuery(f);
        cursor = null;
        hover = null;
        closeMenu();
        scroller?.scrollTo({ top: 0, left: 0 });
      },
      qChanged ? 250 : 0,
    );
    return () => clearTimeout(timer);
  });

  // Shard lists of the cache belong to one snapshot version.
  let lastVersion: number | null = null;
  $effect(() => {
    const v = model?.version ?? null;
    untrack(() => {
      if (v !== lastVersion) {
        lastVersion = v;
        cache.invalidate();
      }
    });
  });

  // A short announcement when the page changes (never on a refresh of the same page).
  let lastAnnounce = '';
  $effect(() => {
    const m = model;
    if (!m) return;
    const text = `Page ${pageNumber(m.offset, store.size)} of ${pageCount(m.matched, store.size)}. ${summaryLine(m.offset, m.indices.length, m.matched, m.total)}.`;
    const key = `${m.offset}|${store.size}|${m.matched}`;
    untrack(() => {
      if (key !== lastAnnounce) {
        lastAnnounce = key;
        announced = text;
      }
    });
  });

  // ---- keyboard -----------------------------------------------------------------------------------
  function ensureRowVisible(row: number) {
    const el = scroller;
    if (!el) return;
    const top = (row - rowOff) * ROW_H;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (top + ROW_H > el.scrollTop + el.clientHeight - HEAD_H) el.scrollTop = top + ROW_H - (el.clientHeight - HEAD_H);
  }

  function openForCursor() {
    const m = model;
    if (!m || !cursor) return;
    const index = m.indices[cursor.col];
    if (!index) return;
    const cell = cellAt(m, cursor.row, cursor.col);
    const first = cell?.shards[0];
    selected = { index: index.name, node: rowNode(m, cursor.row)?.name ?? null, num: first?.num ?? -1, primary: first?.primary ?? false };
    panelOpen = true;
  }

  function onKeyDown(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const t = e.target as HTMLElement;
    if (t.closest('[data-nokeys]')) return; // the actions menu and the header controls handle their own keys
    const m = model;
    if (e.key === 'Escape') {
      if (menuCol !== null) closeMenu();
      else if (panelOpen) panelOpen = false;
      else if (cursor) cursor = null;
      else return;
      e.preventDefault();
      return;
    }
    if ((e.key === 'Enter' || e.key === ' ') && m) {
      if (t instanceof HTMLButtonElement && t.hasAttribute('data-sq')) return; // a focused square acts itself
      if (cursor) openForCursor();
      else cursor = { row: rowOff, col: 0 };
      e.preventDefault();
      return;
    }
    const arrow = e.key.startsWith('Arrow') ? e.key : null;
    if (arrow && m && (!e.shiftKey ? arrow === 'ArrowUp' || arrow === 'ArrowDown' : arrow === 'ArrowLeft' || arrow === 'ArrowRight')) {
      const moved = moveCursor(
        cursor && { ...cursor, row: Math.max(0, cursor.row - rowOff) },
        arrow,
        e.shiftKey,
        m.rows.length - rowOff,
        Math.max(1, m.indices.length),
      );
      const next = moved && { ...moved, row: moved.row + rowOff };
      if (next) {
        cursor = next;
        ensureRowVisible(next.row);
        e.preventDefault();
      }
      return;
    }
    const action = pagerKey(e.key);
    if (action) {
      go(action);
      e.preventDefault();
    }
  }

  // ---- pointer: tooltip and selection --------------------------------------------------------------
  function sqInfo(el: Element | null): { row: number; col: number; k: number } | null {
    const sq = el?.closest<HTMLElement>('[data-sq]');
    if (!sq) return null;
    return { row: Number(sq.dataset['row']), col: Number(sq.dataset['col']), k: Number(sq.dataset['k']) };
  }

  function onPointerOver(e: PointerEvent) {
    const info = sqInfo(e.target as Element);
    if (!info) {
      if (hover) hover = null;
      return;
    }
    const rect = wrapEl?.getBoundingClientRect();
    if (!rect) return;
    hover = { ...info, x: e.clientX - rect.left, y: e.clientY - rect.top };
  }

  function onClick(e: MouseEvent) {
    const m = model;
    if (!m) return;
    const t = e.target as Element;
    const info = sqInfo(t);
    if (info) {
      const index = m.indices[info.col];
      const cell = cellAt(m, info.row, info.col);
      if (!index || !cell) return;
      const s = cell.shards[info.k];
      selected = { index: index.name, node: rowNode(m, info.row)?.name ?? null, num: s?.num ?? -1, primary: s?.primary ?? false };
      cursor = { row: info.row, col: info.col };
      panelOpen = true;
      scroller?.focus({ preventScroll: true });
      return;
    }
    const cellEl = t.closest<HTMLElement>('[data-cell]');
    if (cellEl) {
      cursor = { row: Number(cellEl.dataset['row']), col: Number(cellEl.dataset['col']) };
      scroller?.focus({ preventScroll: true });
    }
  }

  // The shard list of the hovered index (for the unassigned reason), loaded after a short dwell.
  const tipIndex = $derived.by(() => {
    const m = model;
    if (!hover || !m) return null;
    const s = m.rows[hover.row] ? cellAt(m, hover.row, hover.col)?.shards[hover.k] : undefined;
    return s && s.state === 3 ? (m.indices[hover.col]?.name ?? null) : null;
  });
  $effect(() => {
    const index = tipIndex;
    if (index === null) return;
    if (untrack(() => tipShards?.index === index)) return;
    const timer = setTimeout(() => {
      cache
        .get(index)
        .then((r) => {
          if (untrack(() => tipIndex) === index) tipShards = { index, rows: r.shards };
        })
        .catch(() => {});
    }, 140);
    return () => clearTimeout(timer);
  });

  interface Tip {
    title: string;
    lines: string[];
  }

  const tip = $derived.by((): Tip | null => {
    const m = model;
    const h = hover;
    if (!m || !h) return null;
    const index = m.indices[h.col];
    const cell = cellAt(m, h.row, h.col);
    if (!index || !cell) return null;
    const node = rowNode(m, h.row);
    const lines: string[] = [];
    const s = cell.shards[h.k];
    if (!s) {
      // the "+N" chip
      lines.push(`${cell.shards.length} shards of this index ${node ? `on ${node.name}` : 'without a node'}`);
      lines.push(cell.shards.map((x) => `${x.num}${x.primary ? 'P' : 'R'}`).join(' '));
      return { title: index.name, lines };
    }
    lines.push(`Shard ${s.num}: ${s.primary ? 'primary' : 'replica'}, ${STATE_LABEL[s.state]}`);
    lines.push(`Docs: ${formatInt(s.docs)}, size: ${formatBytes(s.store)}`);
    lines.push(`Node: ${node ? node.name : s.state === 3 ? 'none (unassigned)' : 'unknown node'}`);
    if (s.relTo !== null) lines.push(`Relocating to: ${m.nodes[s.relTo]?.name ?? EM_DASH}`);
    if (s.state === 3) {
      const found =
        tipShards && tipShards.index === index.name
          ? tipShards.rows.find((r) => r.shard === s.num && r.primary === s.primary && r.node === null)
          : undefined;
      lines.push(`Reason: ${found ? (found.unassigned_reason ?? EM_DASH) : 'loading…'}`);
    }
    return { title: index.name, lines };
  });

  const tipStyle = $derived.by(() => {
    if (!hover) return '';
    const flip = hover.x > cw - 300;
    return `left:${flip ? hover.x - 14 : hover.x + 14}px;top:${hover.y + 16}px;${flip ? 'transform:translateX(-100%)' : ''}`;
  });

  // ---- selection and the side panel -------------------------------------------------------------------
  const panelInfo = $derived.by((): PanelInfo | null => {
    const s = selected;
    const m = model;
    if (!s || !m) return null;
    const idx = m.indices.find((i) => i.name === s.index);
    // the index may be on another page now: the panel still shows it
    return { kind: 'index', name: s.index, health: idx?.health ?? null, status: idx?.status ?? 'open', node: s.node };
  });

  const selectedCol = $derived(model && selected ? model.indices.findIndex((i) => i.name === selected!.index) : -1);
  const selectedRow = $derived.by(() => {
    if (!model || !selected) return -1;
    if (selected.node === null) return 0;
    const p = model.nodes.findIndex((n) => n.name === selected!.node);
    return p < 0 ? -1 : p + 1;
  });

  function isSelectedShard(row: number, col: number, s: ShardCell): boolean {
    const sel = selected;
    return sel !== null && row === selectedRow && col === selectedCol && s.num === sel.num && s.primary === sel.primary;
  }

  // ---- header cards and the index actions menu -------------------------------------------------------------
  /** The name of the index whose menu is open: a refresh that reorders the page must not move the menu to another index. */
  let menuName: string | null = null;

  function closeMenu() {
    menuCol = null;
    menuName = null;
  }

  function toggleMenu(col: number) {
    if (menuCol === col) {
      closeMenu();
      return;
    }
    menuCol = col;
    menuName = model?.indices[col]?.name ?? null;
  }

  $effect(() => {
    const col = menuCol;
    const name = model && col !== null ? (model.indices[col]?.name ?? null) : null;
    if (col !== null && name !== untrack(() => menuName)) untrack(closeMenu);
  });

  function runAction(action: IndexAction, name: string) {
    closeMenu();
    flow?.start(action, { mode: 'names', names: new Set([name]) });
  }

  /** Which operations apply to an index: a closed index can be opened or deleted only. */
  function actionEnabled(a: IndexAction, closed: boolean): boolean {
    if (closed) return a === 'open' || a === 'delete';
    return a !== 'open';
  }

  function healthShape(i: OverviewIndex): 'circle' | 'triangle' | 'square' | 'none' {
    return i.health === 'green' ? 'circle' : i.health === 'yellow' ? 'triangle' : i.health === 'red' ? 'square' : 'none';
  }

  function shardsText(i: OverviewIndex): string {
    return `${i.pri} ${i.pri === 1 ? 'shard' : 'shards'}, ${i.rep} ${i.rep === 1 ? 'replica' : 'replicas'}`;
  }

  function onMenuKeyDown(e: KeyboardEvent, col: number) {
    const menu = e.currentTarget as HTMLElement;
    const items = [...menu.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])')];
    const at = items.indexOf(document.activeElement as HTMLElement);
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closeMenu();
      scroller?.querySelector<HTMLElement>(`[data-kebab="${col}"]`)?.focus();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (items.length > 0) items[(at + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length]?.focus();
    } else if (e.key === 'Tab') {
      closeMenu();
    }
  }

  // Focus the first action when the menu opens.
  $effect(() => {
    if (menuCol === null) return;
    untrack(() => {
      queueMicrotask(() => scroller?.querySelector<HTMLElement>('.menu [role="menuitem"]:not([disabled])')?.focus());
    });
  });

  function nodeBars(n: OverviewNode): Array<{ key: string; label: string; pct: number | null }> {
    return [
      { key: 'heap', label: 'H', pct: n.heap_pct },
      { key: 'disk', label: 'D', pct: n.disk_pct },
      { key: 'cpu', label: 'C', pct: n.cpu_pct },
    ];
  }

  const MAX_ROLES = 3;

  const unassignedHere = $derived(model?.unassignedCount ?? 0);
  const unassignedTotal = $derived(ctx.summary?.counts.unassigned ?? 0);

  // ---- lifecycle ----------------------------------------------------------------------------------------
  // The elapsed time and the server's stage are shown only while the first page is awaited.
  $effect(() => {
    const waiting = model === null && !store.error;
    untrack(() => (waiting ? watch.start() : watch.stop()));
  });
  onMount(() => () => watch.stop());

  onMount(() => {
    const el = scroller!;
    const onScroll = () => {
      scrollTop = el.scrollTop;
      if (hover) hover = null;
    };
    el.addEventListener('scroll', onScroll, { passive: true });
    const onWindowPointer = (e: PointerEvent) => {
      if (menuCol !== null && !(e.target as Element).closest('.menu, [data-kebab]')) closeMenu();
    };
    window.addEventListener('pointerdown', onWindowPointer);
    cw = el.clientWidth;
    ch = el.clientHeight;
    const ro = new ResizeObserver(() => {
      cw = el.clientWidth;
      ch = el.clientHeight;
    });
    ro.observe(el);
    store.refresh();
    // Snapshot changes (timer or SSE) refetch the current page in place.
    const stop = ctx.onInvalidate((changed) => {
      if (changed.some((c) => c === 'indices' || c === 'nodes' || c === 'grid')) store.refresh();
    });
    (window as unknown as { __apOverview?: unknown }).__apOverview = {
      stats: store.stats,
      state: () => ({
        size: store.size,
        offset: store.offset,
        modelOffset: store.model?.offset ?? null,
        loading: store.loading,
        matched: store.model?.matched ?? null,
        rows: store.model?.rows.length ?? 0,
        renderedRows: el.querySelectorAll('.row').length,
        squares: el.querySelectorAll('[data-sq]').length,
        colW,
      }),
    };
    return () => {
      memory.set(ctx.id, { offset: store.offset });
      el.removeEventListener('scroll', onScroll);
      window.removeEventListener('pointerdown', onWindowPointer);
      ro.disconnect();
      stop();
      store.destroy();
      delete (window as unknown as { __apOverview?: unknown }).__apOverview;
    };
  });

  const tableHref = $derived(clusterHash(ctx.id, 'indices'));

  function onMoved() {
    void ctx.refreshNow();
  }
</script>

<div class="matrix g-tokens" data-testid="shard-matrix" data-page-size={store.size} data-offset={store.offset} data-matched={matched}>
  <div class="toolbar">
    <IndexFilterBar {view} nodes={nodeView} flow />
    <NodeRoleFilter selection={roles} hint={ROLES_HINT}>
      {#if knownZones.length > 0}
        <ZoneFilter selection={zoneSel} zones={knownZones} hint={ZONES_HINT} />
      {/if}
    </NodeRoleFilter>
    <span class="spacer"></span>
    <AllocationControl {ctx} />
    <a class="table-link" href={tableHref} data-testid="open-as-table">Open as table</a>
  </div>

  <div class="pagebar">
    <button type="button" class="pg" onclick={() => go('first')} disabled={atFirst || !model} data-testid="page-first" aria-label="First page of indices">
      <span aria-hidden="true">&laquo;</span> First
    </button>
    <p class="summary" id="matrix-summary" data-testid="matrix-summary">
      {summary}<span class="pageof" data-testid="matrix-page"> &middot; page {formatInt(page)} of {formatInt(pages)}</span>
    </p>
    <button type="button" class="pg" onclick={() => go('last')} disabled={atLast || !model} data-testid="page-last" aria-label="Last page of indices">
      Last <span aria-hidden="true">&raquo;</span>
    </button>
    {#if model && model.hiddenNodeShards > 0}
      <span class="hidden-note" data-testid="hidden-node-shards" role="status">{hiddenShardsNote(model.hiddenNodeShards)}</span>
    {/if}
    <span class="spacer"></span>
    <span class="hint" title="Click the matrix first. Left and Right arrow keys, Page Up and Page Down change the page; Home and End jump to the first and last page. Up and Down arrows (or Shift with Left and Right) move the cursor, Enter opens the shard panel.">{store.size} indices per page, fitted to the window width &middot; keyboard: arrows page, Enter opens</span>
    <button type="button" class="link" onclick={toggleLegend} aria-expanded={legendOpen}>
      {legendOpen ? 'Hide legend' : 'Show legend'}
    </button>
  </div>
  {#if legendOpen}
    <div class="legendbar"><GridLegend variant="matrix" /></div>
  {/if}

  {#if store.error}
    <ErrorView error={store.error} onretry={() => store.refresh()} compact />
  {/if}

  <div class="main">
    <div class="wrap" bind:this={wrapEl}>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <div
        class="scroller"
        bind:this={scroller}
        tabindex="0"
        role="application"
        aria-roledescription="shard matrix"
        aria-label="Shard matrix: nodes down the side, indices across"
        aria-describedby="matrix-summary"
        data-testid="matrix-scroller"
        onkeydown={onKeyDown}
        onpointerover={onPointerOver}
        onpointerleave={() => (hover = null)}
        onclick={onClick}
      >
        {#if hasMatrix && model}
          <div class="canvas" style:width="{totalW}px" style:height="{totalH}px">
            <div class="head" style:width="{totalW}px" style:height="{HEAD_H}px" data-testid="matrix-head">
              <div class="corner" style:width="{NODE_W}px">
                <div class="corner-text">
                  <strong>{formatInt(model.nodes.length)} {model.nodes.length === 1 ? 'node' : 'nodes'}</strong>
                  <span>down, indices across</span>
                </div>
                <button
                  type="button"
                  class="arrow"
                  data-nokeys
                  aria-label="Previous page of indices"
                  title="Previous page (Left arrow)"
                  disabled={atFirst}
                  onclick={() => go('prev')}
                  data-testid="page-prev"><span aria-hidden="true">&#8249;</span></button
                >
              </div>
              {#each model.indices as index, i (index.name)}
                <div
                  class="icard"
                  class:closed={index.closed}
                  class:menu-open={menuCol === i}
                  style:left="{NODE_W + i * colW}px"
                  style:width="{colW}px"
                  data-testid="index-card"
                  data-index={index.name}
                >
                  <div class="nm">
                    <span class="fl" aria-hidden="true"></span>
                    <button
                      type="button"
                      class="kebab"
                      data-nokeys
                      data-kebab={i}
                      data-testid="index-menu-button"
                      aria-label="Actions for index {index.name}"
                      aria-haspopup="menu"
                      aria-expanded={menuCol === i}
                      onclick={() => toggleMenu(i)}><span aria-hidden="true">&#8942;</span></button
                    >
                    <a class="iname" href={entityHref(ctx.id, 'index', index.name)} title={index.name} aria-label={index.name} data-nokeys>{shortIndexName(index.name, colW)}</a>
                  </div>
                  {#if index.closed}
                    <div class="istat"><span class="hmark none" aria-hidden="true"></span><span class="badge-closed" data-testid="closed-badge">closed</span></div>
                  {:else}
                    <div class="istat" title="{index.health ?? 'unknown'}, {formatInt(index.docs)} documents">
                      <span class="hmark {healthShape(index)}" aria-hidden="true"></span><span class="sr">health {index.health ?? 'unknown'}, </span>{compactInt(index.docs)} docs
                    </div>
                    <div class="istat" title="Total store size, replicas included">{formatBytes(index.store_bytes)}</div>
                  {/if}
                  <div class="istat dim" title="Primary shards and replicas per primary">{shardsText(index)}</div>
                  {#if menuCol === i}
                    <div
                      class="menu"
                      class:right={i >= half}
                      role="menu"
                      tabindex="-1"
                      aria-label="Actions for index {index.name}"
                      data-nokeys
                      data-testid="index-menu"
                      onkeydown={(e) => onMenuKeyDown(e, i)}
                    >
                      {#each OPS as o (o.action)}
                        <button
                          type="button"
                          role="menuitem"
                          class="mi"
                          class:danger={o.action === 'delete' || o.action === 'close'}
                          disabled={!actionEnabled(o.action, index.closed)}
                          data-action={o.action}
                          onclick={() => runAction(o.action, index.name)}>{o.label}</button
                        >
                      {/each}
                      <a role="menuitem" class="mi" href={entityHref(ctx.id, 'index', index.name)} data-testid="menu-details" onclick={closeMenu}>Details</a>
                    </div>
                  {/if}
                </div>
              {/each}
              <div class="arrow-strip" style:left="{NODE_W + store.size * colW}px" style:width="{ARROW_W}px">
                <button
                  type="button"
                  class="arrow"
                  data-nokeys
                  aria-label="Next page of indices"
                  title="Next page (Right arrow)"
                  disabled={atLast}
                  onclick={() => go('next')}
                  data-testid="page-next"><span aria-hidden="true">&#8250;</span></button
                >
              </div>
            </div>

            <div class="body" style:width="{totalW}px" style:height="{rowCount * ROW_H}px">
              {#each rowIdx as r (r)}
                {@const node = rowNode(model, r)}
                <div
                  class="row"
                  class:alt={r % 2 === 0}
                  class:unassigned={r === 0}
                  style:top="{(r - rowOff) * ROW_H}px"
                  style:height="{ROW_H}px"
                  style:width="{totalW}px"
                  style:background-size="{store.size * colW}px 100%"
                  style:background-position="{NODE_W}px 0"
                  style:--colw="{colW}px"
                  data-testid={r === 0 ? 'unassigned-row' : 'node-row'}
                  data-node={node?.name ?? ''}
                >
                  <div class="nodecard" style:width="{NODE_W}px">
                    {#if node}
                      <div class="nmain">
                        <div class="n1">
                          {#if node.master}<span class="star" title="Elected master node" role="img" aria-label="elected master">&#9733;</span>{/if}
                          <a class="nname" href={entityHref(ctx.id, 'node', node.name)} title={node.name} data-nokeys>{node.name}</a>
                        </div>
                        <div class="n2">
                          <span class="ip" title={node.ip}>{node.ip}</span>
                          {#each [...node.roles].slice(0, MAX_ROLES) as letter (letter)}
                            <span class="role" title={roleLabel(letter)}>{letter}</span>
                          {/each}
                          {#if node.roles.length > MAX_ROLES}
                            <span class="role more" title={[...node.roles].map(roleLabel).join(', ')}>+{node.roles.length - MAX_ROLES}</span>
                          {/if}
                        </div>
                      </div>
                      <div class="bars" aria-hidden="true">
                        {#each nodeBars(node) as b (b.key)}
                          <div class="bar" title="{b.key}: {formatPercent(b.pct)}">
                            <span class="bl">{b.label}</span>
                            <span class="track"
                              ><i
                                class={b.pct === null ? '' : percentLevel(b.pct)}
                                style:width="{b.pct === null ? 0 : Math.min(100, Math.max(0, b.pct))}%"
                              ></i></span
                            >
                          </div>
                        {/each}
                      </div>
                      <span class="sr">heap {formatPercent(node.heap_pct)}, disk {formatPercent(node.disk_pct)}, cpu {formatPercent(node.cpu_pct)}</span>
                    {:else}
                      <div class="nmain">
                        <div class="n1"><span class="unsw" aria-hidden="true"></span><strong class="nname plain">Unassigned</strong></div>
                        <div class="n2">
                          <span class="ip">{unassignedHere === 0 ? `none on this page (${formatInt(unassignedTotal)} in the cluster)` : `${formatInt(unassignedHere)} ${unassignedHere === 1 ? 'shard' : 'shards'} on this page`}</span>
                        </div>
                      </div>
                    {/if}
                  </div>
                  {#each model.rows[r] ?? [] as cell (cell.col)}
                    {@const lay = layoutSquares(cell.shards.length, capacity)}
                    <div
                      class="cell"
                      style:left="{NODE_W + cell.col * colW}px"
                      style:width="{colW}px"
                      data-cell
                      data-row={r}
                      data-col={cell.col}
                    >
                      {#each cell.shards.slice(0, lay.shown) as s, k (`${s.num}-${s.primary}-${k}`)}
                        <button
                          type="button"
                          class="sq s{s.state}"
                          class:p={s.primary}
                          class:sel={isSelectedShard(r, cell.col, s)}
                          tabindex="-1"
                          data-sq
                          data-row={r}
                          data-col={cell.col}
                          data-k={k}
                          data-state={STATE_LABEL[s.state]}
                          data-primary={s.primary}
                          aria-label={shardWords(s)}>{s.num}</button
                        >
                      {/each}
                      {#if lay.hidden > 0}
                        <button
                          type="button"
                          class="sq more"
                          tabindex="-1"
                          data-sq
                          data-row={r}
                          data-col={cell.col}
                          data-k={lay.shown}
                          aria-label="{lay.hidden} more shards">+{lay.hidden}</button
                        >
                      {/if}
                    </div>
                  {/each}
                </div>
              {/each}
              {#if cursor && cursor.col < model.indices.length}
                <div
                  class="cursor"
                  style:top="{(cursor.row - rowOff) * ROW_H}px"
                  style:left="{NODE_W + cursor.col * colW}px"
                  style:width="{colW}px"
                  style:height="{ROW_H}px"
                  data-testid="matrix-cursor"
                ></div>
              {/if}
            </div>
          </div>
        {:else}
          <div class="empty" data-testid="matrix-empty">
            {#if model === null}
              {#if store.error}
                The shard matrix could not be loaded.
              {:else}
                <span role="status" data-testid="matrix-loading">
                  <!-- The build cannot know how long a source takes: indeterminate, never a percentage. -->
                  <ProgressBar value={null} indeterminate variant="mark-lg" label="Progress of loading the shard matrix" text={loadingText('Loading the shard matrix', watch.elapsedSec, watch.progress)} />
                </span>
              {/if}
            {:else}
              {summary}
              {#if matched === 0 && model.total > 0}
                <button type="button" class="link" onclick={() => { view.q = ''; view.health = []; view.status = []; }}>Reset filters</button>
              {/if}
            {/if}
          </div>
        {/if}
      </div>

      {#if tip}
        <div class="tip" role="tooltip" style={tipStyle} data-testid="matrix-tooltip">
          <strong class="mono">{tip.title}</strong>
          {#each tip.lines as l (l)}<div>{l}</div>{/each}
        </div>
      {/if}

      {#if store.loading && model}
        <div class="busy" aria-hidden="true"></div>
      {/if}

      {#if panelOpen && panelInfo}
        <div class="panelwrap">
          <ShardPanel
            {ctx}
            {cache}
            info={panelInfo}
            version={model?.version ?? null}
            onclose={() => {
              panelOpen = false;
              scroller?.focus({ preventScroll: true });
            }}
            onzoom={() => {}}
            onmoved={onMoved}
          />
        </div>
      {/if}
    </div>
  </div>

  <div class="sr" aria-live="polite" role="status" data-testid="matrix-announce">
    {announced}
    {cursor && model ? describeCell(model, cursor.row, cursor.col) : ''}
  </div>
</div>

<OpFlow bind:this={flow} {ctx} bind:phase={opPhase} />

<style>
  .matrix {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 16px 4px;
    flex-wrap: wrap;
  }
  .spacer {
    flex: 1;
  }
  .table-link {
    white-space: nowrap;
  }
  .pagebar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 2px 16px 6px;
    flex-wrap: wrap;
  }
  .pg {
    padding: 2px 10px;
  }
  .summary {
    margin: 0;
    font-size: 13px;
    font-weight: 600;
  }
  .pageof {
    font-weight: 400;
    color: var(--text-muted);
  }
  .hidden-note {
    font-size: 12px;
    color: var(--text-muted);
    font-style: italic;
  }
  .hint {
    font-size: 12px;
    color: var(--text-muted);
  }
  .link {
    font-size: 12px;
    white-space: nowrap;
  }
  .legendbar {
    padding: 0 16px 6px;
  }
  .main {
    flex: 1;
    min-height: 260px;
    display: flex;
    border-top: 1px solid var(--border);
  }
  .wrap {
    position: relative;
    flex: 1;
    min-width: 0;
    background: var(--g-bg);
  }
  .scroller {
    position: absolute;
    inset: 0;
    overflow: auto;
    overscroll-behavior: contain;
    outline-offset: -2px;
  }
  .canvas {
    position: relative;
  }
  .empty {
    padding: 48px 16px;
    text-align: center;
    color: var(--text-muted);
  }

  /* ---- header ---- */
  .head {
    position: sticky;
    top: 0;
    z-index: 5;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .corner {
    position: sticky;
    left: 0;
    z-index: 6;
    height: 100%;
    display: flex;
    align-items: stretch;
    justify-content: space-between;
    background: var(--surface);
    border-right: 1px solid var(--border);
  }
  .corner-text {
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    padding: 0 10px 10px;
    font-size: 12px;
    color: var(--text-muted);
  }
  .corner-text strong {
    color: var(--text);
    font-size: 13px;
  }
  .arrow-strip {
    position: absolute;
    top: 0;
    height: 100%;
    display: flex;
    align-items: stretch;
  }
  .arrow {
    width: 36px;
    margin: 18px 2px;
    padding: 0;
    font-size: 30px;
    line-height: 1;
    border-radius: 6px;
  }
  .arrow:not(:disabled) {
    border-color: var(--accent);
    color: var(--accent);
  }
  .icard {
    position: absolute;
    top: 0;
    height: 100%;
    padding: 6px 6px 4px 7px;
    border-right: 1px solid var(--g-line);
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }
  .icard.closed {
    background: repeating-linear-gradient(135deg, transparent 0 6px, color-mix(in srgb, var(--text-muted) 12%, transparent) 6px 8px);
  }
  .icard.menu-open {
    background: var(--accent-soft);
  }
  /* the name wraps over two lines; the menu button floats to the right of the first one */
  .nm {
    height: 30px;
    overflow: hidden;
    line-height: 15px;
  }
  .iname {
    font-family: var(--mono);
    font-size: 11px;
    font-weight: 600;
    color: var(--text);
    text-decoration: none;
    word-break: break-all;
  }
  .iname:hover {
    text-decoration: underline;
  }
  .fl {
    float: right;
    width: 26px;
    height: 15px;
  }
  .kebab {
    position: absolute;
    top: 4px;
    right: 4px;
    width: 22px;
    height: 22px;
    padding: 0;
    border: 1px solid transparent;
    background: transparent;
    font-size: 16px;
    line-height: 1;
    border-radius: 4px;
    color: var(--text-muted);
  }
  .kebab:hover,
  .kebab[aria-expanded='true'] {
    border-color: var(--border);
    color: var(--text);
  }
  .hmark {
    display: inline-block;
    flex: none;
    width: 10px;
    height: 10px;
    margin-right: 5px;
    vertical-align: -1px;
  }
  .hmark.circle {
    border-radius: 50%;
    background: var(--ok);
  }
  .hmark.square {
    background: var(--error);
  }
  .hmark.triangle {
    width: 0;
    height: 0;
    border-left: 5.5px solid transparent;
    border-right: 5.5px solid transparent;
    border-bottom: 10px solid var(--warn);
    vertical-align: 0;
  }
  .hmark.none {
    width: 10px;
    height: 10px;
    border: 1.5px dashed var(--text-muted);
    border-radius: 2px;
    box-sizing: border-box;
  }
  .istat {
    font-size: 11.5px;
    line-height: 1.3;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    font-variant-numeric: tabular-nums;
  }
  .istat.dim {
    color: var(--text-muted);
    font-size: 11px;
  }
  .badge-closed {
    display: inline-block;
    padding: 0 6px;
    border: 1px solid var(--text-muted);
    border-radius: 3px;
    font-size: 10.5px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
  }
  .menu {
    position: absolute;
    top: 30px;
    left: 4px;
    z-index: 20;
    min-width: 150px;
    display: flex;
    flex-direction: column;
    padding: 4px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.28);
  }
  .menu.right {
    left: auto;
    right: 4px;
  }
  .mi {
    display: block;
    width: 100%;
    padding: 4px 10px;
    border: 0;
    border-radius: 4px;
    background: transparent;
    text-align: left;
    font: inherit;
    font-size: 13px;
    color: var(--text);
    text-decoration: none;
    cursor: pointer;
  }
  .mi:hover:not(:disabled),
  .mi:focus-visible {
    background: var(--accent-soft);
    outline: none;
  }
  .mi:disabled {
    color: var(--text-muted);
    opacity: 0.55;
    cursor: default;
  }
  .mi.danger:not(:disabled) {
    color: var(--error);
  }

  /* ---- body ---- */
  .body {
    position: relative;
  }
  .row {
    position: absolute;
    left: 0;
    border-bottom: 1px solid var(--g-line);
    /* the vertical column lines; the size and position are set per row (the page width) */
    background-image: repeating-linear-gradient(90deg, transparent 0 calc(var(--colw) - 1px), var(--g-line) calc(var(--colw) - 1px) var(--colw));
    background-repeat: no-repeat;
  }
  .row.alt {
    background-color: color-mix(in srgb, var(--g-empty) 55%, transparent);
  }
  .row.unassigned {
    background-color: var(--g-pseudo);
  }
  .row:hover {
    background-color: var(--row-hover);
  }
  .nodecard {
    position: sticky;
    left: 0;
    z-index: 2;
    height: 100%;
    padding: 0 10px;
    display: flex;
    align-items: center;
    gap: 8px;
    background: var(--surface);
    border-right: 1px solid var(--border);
    box-sizing: border-box;
  }
  .row.unassigned .nodecard {
    background: linear-gradient(var(--g-pseudo), var(--g-pseudo)), var(--surface);
  }
  .nmain {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .n1,
  .n2 {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }
  .star {
    color: var(--warn);
    font-size: 13px;
    line-height: 1;
  }
  .nname {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 600;
    font-size: 13px;
    color: var(--text);
    text-decoration: none;
  }
  .nname:not(.plain):hover {
    text-decoration: underline;
  }
  .ip {
    font-family: var(--mono);
    font-size: 11px;
    color: var(--text-muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    margin-right: 2px;
  }
  .role {
    flex: none;
    min-width: 14px;
    padding: 0 3px;
    border: 1px solid var(--border);
    border-radius: 3px;
    background: var(--surface-2);
    font-family: var(--mono);
    font-size: 10px;
    line-height: 13px;
    text-align: center;
    color: var(--text-muted);
  }
  .unsw {
    flex: none;
    width: 12px;
    height: 12px;
    border: 1px solid var(--g-unassigned);
    border-radius: 2px;
    background: repeating-linear-gradient(135deg, var(--g-unassigned) 0 3px, var(--g-hatch-on-strong) 3px 5px);
  }
  .bars {
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 3px;
    width: 60px;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 3px;
  }
  .bl {
    width: 8px;
    font-size: 8.5px;
    line-height: 1;
    color: var(--text-muted);
  }
  .track {
    flex: 1;
    height: 5px;
    border-radius: 2px;
    background: var(--bar-bg);
    overflow: hidden;
  }
  .track i {
    display: block;
    height: 100%;
    background: var(--g-started);
  }
  .track i.warn {
    background: var(--warn);
  }
  .track i.crit {
    background: var(--g-unassigned);
  }
  .cell {
    position: absolute;
    top: 0;
    height: 100%;
    padding: 4px;
    display: flex;
    flex-wrap: wrap;
    align-content: flex-start;
    gap: 2px;
    overflow: hidden;
  }
  .cursor {
    position: absolute;
    z-index: 1;
    box-sizing: border-box;
    border: 2px solid var(--accent);
    background: color-mix(in srgb, var(--accent) 8%, transparent);
    pointer-events: none;
  }

  /* ---- shard squares: state by color, primary = solid with a bold border, replica = light with a thin border ---- */
  .sq {
    position: relative;
    box-sizing: border-box;
    flex: none;
    width: 19px;
    height: 18px;
    margin: 0;
    padding: 0;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border: 1px solid var(--g-started);
    border-radius: 3px;
    background: var(--g-started-light);
    color: var(--g-ink-light);
    font: 600 10.5px/1 var(--font);
    font-variant-numeric: tabular-nums;
    cursor: pointer;
  }
  .sq.p {
    border-width: 2px;
    border-color: color-mix(in srgb, var(--g-started) 55%, var(--g-ink-light));
    background: var(--g-started);
    color: var(--g-ink-strong);
    font-weight: 800;
  }
  .sq.s1 {
    border-color: var(--g-relocating);
    background: var(--g-relocating-light);
  }
  .sq.s1.p {
    border-color: color-mix(in srgb, var(--g-relocating) 55%, var(--g-ink-light));
    background: var(--g-relocating);
  }
  .sq.s2 {
    border-color: var(--g-initializing);
    background: var(--g-initializing-light);
  }
  .sq.s2.p {
    border-color: color-mix(in srgb, var(--g-initializing) 55%, var(--g-ink-light));
    background: var(--g-initializing);
  }
  /* unassigned: diagonal stripes, thin enough to keep the number readable */
  .sq.s3 {
    border-color: var(--g-unassigned);
    background-color: var(--g-unassigned-light);
    background-image: repeating-linear-gradient(135deg, transparent 0 3px, var(--g-hatch-on-light) 3px 4px);
  }
  .sq.s3.p {
    border-color: color-mix(in srgb, var(--g-unassigned) 55%, var(--g-ink-light));
    background-color: var(--g-unassigned);
    background-image: repeating-linear-gradient(135deg, transparent 0 3px, var(--g-hatch-on-strong) 3px 4px);
    color: var(--g-ink-strong);
  }
  /* state glyphs in the top right corner: a triangle for relocating, a ring for initializing */
  .sq.s1::after {
    content: '';
    position: absolute;
    top: -1px;
    right: -1px;
    border-top: 6px solid var(--g-ink-light);
    border-left: 6px solid transparent;
  }
  .sq.s1.p::after {
    border-top-color: var(--g-ink-strong);
  }
  .sq.s2::after {
    content: '';
    position: absolute;
    top: 1px;
    right: 1px;
    width: 4px;
    height: 4px;
    box-sizing: border-box;
    border: 1px solid var(--g-ink-light);
    border-radius: 50%;
  }
  .sq.s2.p::after {
    border-color: var(--g-ink-strong);
  }
  .sq.more {
    width: auto;
    min-width: 19px;
    padding: 0 4px;
    border: 1px dashed var(--text-muted);
    background: var(--surface);
    color: var(--text);
    font-weight: 700;
  }
  .sq.sel {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
    z-index: 1;
  }
  .sq:hover {
    filter: brightness(1.12);
  }

  .tip {
    position: absolute;
    z-index: 10;
    max-width: 320px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 6px 20px rgba(0, 0, 0, 0.25);
    font-size: 12.5px;
    pointer-events: none;
  }
  .tip strong {
    display: block;
    margin-bottom: 2px;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12px;
  }
  .panelwrap {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    z-index: 8;
    display: flex;
    box-shadow: -8px 0 24px rgba(0, 0, 0, 0.2);
  }
  .busy {
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
    height: 2px;
    z-index: 9;
    background: linear-gradient(90deg, transparent, var(--accent), transparent);
    background-size: 40% 100%;
    background-repeat: no-repeat;
    animation: slide 1s linear infinite;
    pointer-events: none;
  }
  @keyframes slide {
    from {
      background-position: -40% 0;
    }
    to {
      background-position: 140% 0;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .busy {
      animation: none;
      background: var(--accent);
      opacity: 0.4;
    }
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
