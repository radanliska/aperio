<script lang="ts" module>
  /** Zoom of the grid survives tab switches within one cluster view (per cluster id). */
  const memory = new Map<string, { t: number }>();

  interface DebugStats {
    draws: number;
    lastMs: number;
    maxMs: number;
    samples: number[];
  }
</script>

<script lang="ts">
  import Loading from './Loading.svelte';
  import { onMount, untrack } from 'svelte';
  import type { ShardRow } from '../api-types/ShardRow';
  import { ApiError } from '../lib/api';
  import { followRefresh } from '../lib/autorefresh';
  import { WAIT_NOTE } from '../lib/rates';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import {
    COL_CHUNK,
    STATE_NAMES,
    anchoredScroll,
    cellAt,
    displayedCol,
    filterKey,
    formatMetric,
    valueAt,
    displayedRow,
    levelFor,
    tForCellH,
    tileAt,
    tileHealth,
    unitCol,
    unitRow,
    visibleRange,
    zoomFromWheel,
    type CellInfo,
    type Chunk,
    type Dims,
    type GridFilter,
    type GridMetric,
    type Level,
    type TileInfo,
    showUnassignedColumn,
  } from '../lib/grid';
  import { drawGrid, readPalette, type Marker, type Palette, type RowInfo } from '../lib/gridDraw';
  import type { PanelInfo } from '../lib/gridInfo';
  import { GridStore } from '../lib/gridStore.svelte';
  import { emptyRoleSelection, hasRoleSelection } from '../lib/nodeRoleFilter';
  import { loadKnownZones } from '../lib/nodeZones';
  import ZoneFilter from './ZoneFilter.svelte';
  import { clusterHash } from '../lib/route';
  import { ShardsCache, shardsOnNode } from '../lib/shards';
  import { storage } from '../lib/storage';
  import AllocationControl from './AllocationControl.svelte';
  import ErrorView from './ErrorView.svelte';
  import GridLegend from './GridLegend.svelte';
  import Hint from './Hint.svelte';
  import IndexFilterBar from './IndexFilterBar.svelte';
  import NodeRoleFilter from './NodeRoleFilter.svelte';
  import ShardPanel from './ShardPanel.svelte';
  import { isDark, watchTheme } from '../lib/themeDom';

  let { ctx }: { ctx: ClusterContext } = $props();

  /** Width of the row label gutter and height of the column header gutter (CSS pixels). */
  const LW = 240;
  const HH = 104;

  const view = untrack(() => ctx.indexView);
  // The node-type selection belongs to this view alone and starts empty each time the density
  // map is shown (`NodeRoleFilter` clears it when the view goes away).
  const roles = $state(emptyRoleSelection());
  let showEmptyRows = $state(false);
  // What the cells are colored by. Starts as the shard state every time the density map is shown.
  let metric = $state<GridMetric>('state');
  const METRICS: ReadonlyArray<{ id: GridMetric; label: string }> = [
    { id: 'state', label: 'State' },
    { id: 'size', label: 'Size' },
    { id: 'rate', label: 'Indexing rate' },
  ];
  const METRIC_HINT =
    'State (default): shard state, and the number of shards when zoomed out. Size: the stored data of the shard copies in a cell or tile. Indexing rate: documents indexed per second, summed over the indices of a cell or tile, from the same sampled counters as the Rates screen (approximate). The counters belong to whole indices, so an index rate is spread evenly over its assigned shard copies; there is no primary or replica split. Unassigned shards keep their state style. Colors use a fixed logarithmic scale (see the legend); hover a cell or tile for its exact number.';
  // The zone selection is this view's own too (`ZoneFilter` clears it when the view goes away). The
  // zone values come from the nodes list, once.
  const zoneSel = $state<{ zone: string[] }>({ zone: [] });
  let knownZones = $state<string[]>([]);
  $effect(() => {
    const ac = new AbortController();
    void loadKnownZones(untrack(() => ctx.apiBase), ac.signal).then((z) => {
      if (!ac.signal.aborted) knownZones = z;
    });
    return () => ac.abort();
  });
  /** A role or a zone narrows the node columns. */
  const roleActive = $derived(hasRoleSelection(roles) || zoneSel.zone.length > 0);
  const snapshotFilter = (): GridFilter => ({
    sort: view.sort,
    dir: view.dir,
    q: view.q,
    health: [...view.health],
    status: [...view.status],
    shardState: [...view.shardState],
    role: [...roles.role],
    roleMode: roles.roleMode,
    zone: [...zoneSel.zone],
    showEmptyRows,
    metric,
  });
  const ROLES_HINT =
    'Show only the nodes that have these roles as columns; the column for unassigned shards stays while there are unassigned shards. With several roles, OR keeps nodes that have any of them and AND only nodes that have all of them. Counts and colors only cover the shown columns.';
  const ZONES_HINT =
    'Show only the nodes in these zones (the "zone" node attribute) as columns; the column for unassigned shards stays while there are unassigned shards. With several zones, nodes in any of them are kept. Combines with the roles.';
  const EMPTY_ROWS_HINT =
    'With a node-type or zone filter, indices that have no shard on the shown nodes (and none unassigned) are hidden by default. Turn this on to keep every index as a row.';

  // ---- state ----------------------------------------------------------------------------
  let scroller = $state<HTMLDivElement>();
  let spacer = $state<HTMLDivElement>();
  let canvas = $state<HTMLCanvasElement>();
  let cw = $state(0);
  let ch = $state(0);
  let t = $state(untrack(() => memory.get(ctx.id)?.t ?? 0));
  /** Bumped whenever the store received data; derived UI reads it. */
  let rev = $state(0);
  let sel = $state.raw<Marker | null>(null);
  let panelOpen = $state(false);
  let panel = $state.raw<PanelInfo | null>(null);
  let hoverPos = $state.raw<{ x: number; y: number; r: number; d: number; zone: 'cell' | 'row' | 'col' } | null>(null);
  let tipShards = $state.raw<{ index: string; rows: ShardRow[] } | null>(null);
  let wrapW = $state(0);
  // The legend is open on roomy windows by default; the choice is remembered.
  const KEY_LEGEND = 'ap.gridLegend';
  let legendOpen = $state(
    storage.getJson<boolean>(KEY_LEGEND, typeof window !== 'undefined' && window.innerWidth >= 1000 && window.innerHeight >= 780),
  );
  function toggleLegend() {
    legendOpen = !legendOpen;
    storage.setJson(KEY_LEGEND, legendOpen);
  }

  let lastVersion: number | null = null;
  const cache = new ShardsCache(untrack(() => ctx.apiBase));
  const store = new GridStore(untrack(() => ctx.apiBase), snapshotFilter(), onStoreChange);

  function onStoreChange() {
    if (store.version !== lastVersion) {
      lastVersion = store.version;
      cache.invalidate();
    }
    rev++;
    scheduleDraw();
  }

  const dims = $derived<Dims>({
    matched: store.matched ?? 0,
    cols: Math.max(1, store.nodeCols),
    viewW: Math.max(60, cw - LW),
    viewH: Math.max(60, ch - HH),
  });
  const level = $derived<Level>(levelFor(t, dims));
  const totalCols = $derived(Math.max(1, store.nodeCols));
  const nodeCount = $derived(Math.max(0, totalCols - 1));
  /** The column for unassigned shards is drawn only while the cluster has unassigned shards. */
  const showUnassigned = $derived(showUnassignedColumn(ctx.summary?.counts.unassigned));
  /** Average shard copies per (open index, node) pair: the middle of the density ramp. */
  const refDensity = $derived.by(() => {
    const c = ctx.summary?.counts;
    if (!c) return 0.03;
    return Math.max(1e-4, c.shards / Math.max(1, c.indices - c.closed_indices) / Math.max(1, c.nodes));
  });
  const loading = $derived(store.matched === null || store.pending > 0);
  /** The line under the summary while a size or rate layer is chosen. */
  const metricNote = $derived.by(() => {
    if (metric === 'rate') {
      if (store.rateReady === null) return '';
      if (!store.rateReady) return `Indexing rate: ${WAIT_NOTE} The default colors are shown until then.`;
      const w = store.rateWindowS;
      return `Indexing rate (docs/s), averaged over ${w === null ? 'the last samples' : `about ${Math.round(w)} s`}; an approximation from sampled counters.`;
    }
    if (metric === 'size') return 'Stored data of the shard copies in each cell or tile.';
    return '';
  });

  // ---- drawing --------------------------------------------------------------------------
  let raf = 0;
  let palette: Palette | null = null;
  let paletteDark: boolean | null = null;
  let lastViewKey = '';
  const debug: DebugStats = { draws: 0, lastMs: 0, maxMs: 0, samples: [] };

  function scheduleDraw() {
    if (raf !== 0) return;
    raf = requestAnimationFrame(draw);
  }

  function currentPalette(): Palette | null {
    if (!scroller) return null;
    const dark = isDark();
    if (!palette || paletteDark !== dark) {
      palette = readPalette(scroller);
      paletteDark = dark;
    }
    return palette;
  }

  function rowInfo(r: number): RowInfo | undefined {
    const L = level;
    const chunk = store.rowChunk(L, r, Math.floor(visibleRange(L, scroller?.scrollLeft ?? 0, 0, dims.viewW, dims.viewH).d0 / COL_CHUNK));
    if (!chunk) return undefined;
    const rel = r - chunk.rowStart;
    if (rel < 0 || rel >= chunk.rowCount) return undefined;
    if (chunk.kind === 'slice') {
      const row = chunk.rows[rel];
      if (!row) return undefined;
      const health = row.health === 'green' || row.health === 'yellow' || row.health === 'red' ? row.health : null;
      return { label: row.name, health, closed: row.status === 'close' };
    }
    const b = chunk.buckets[rel];
    if (!b) return undefined;
    return {
      label: b.count > 1 ? `${b.first} … ${b.last}` : b.first,
      health: b.red > 0 ? 'red' : b.yellow > 0 ? 'yellow' : 'green',
      closed: b.closed === b.count,
    };
  }

  function scaleText(L: Level): string {
    const rows = L.K === 1 ? 'each row = 1 index' : `each row = ${formatInt(L.K)} indices`;
    const cols = L.M === 1 ? '1 node per column' : `${formatInt(L.M)} nodes per column`;
    return `${rows}\n${cols}`;
  }

  /** Tooltip of the scale label: what aggregation means. */
  function scaleHelp(L: Level): string {
    if (L.K === 1 && L.M === 1) return 'Zoomed in: each row is one index and each column one node.';
    return (
      `Zoomed out: to fit thousands of indices on screen, ${L.K > 1 ? `each row stands for ${formatInt(L.K)} consecutive indices (an aggregate of their shards)` : 'each row is one index'}` +
      `${L.M > 1 ? ` and each column for ${formatInt(L.M)} nodes` : ''}. Tile color shows how many shards are there and whether some are not started. Zoom in (Ctrl or Cmd with the wheel) to see single indices and shard numbers.`
    );
  }

  function draw() {
    raf = 0;
    const el = scroller;
    const cv = canvas;
    if (!el || !cv || cw <= 0 || ch <= 0) return;
    const P = currentPalette();
    if (!P) return;
    const dpr = window.devicePixelRatio || 1;
    const pw = Math.round(cw * dpr);
    const ph = Math.round(ch * dpr);
    if (cv.width !== pw || cv.height !== ph) {
      cv.width = pw;
      cv.height = ph;
    }
    const g = cv.getContext('2d', { alpha: false });
    if (!g) return;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);

    const L = level;
    const sl = el.scrollLeft;
    const st = el.scrollTop;
    const range = visibleRange(L, sl, st, dims.viewW, dims.viewH);
    const viewKey = `${L.key}|${range.r0}|${range.r1}|${range.d0}|${range.d1}`;
    if (viewKey !== lastViewKey) {
      lastViewKey = viewKey;
      store.setView(L, range);
    }
    const stats = drawGrid(g, {
      w: cw,
      h: ch,
      lw: LW,
      hh: HH,
      level: L,
      scrollLeft: sl,
      scrollTop: st,
      range,
      chunks: store.drawables(L),
      totalCols,
      showUnassigned,
      rowInfo,
      colName: (d) => store.colName(L.M, d),
      selected: sel,
      hover: hoverMark,
      hoverRowOnly,
      hoverColOnly,
      palette: P,
      loading: store.matched === null,
      empty: store.matched === 0,
      scaleText: scaleText(L),
      refDensity,
    });
    debug.draws++;
    debug.lastMs = stats.ms;
    debug.maxMs = Math.max(debug.maxMs, stats.ms);
    if (debug.samples.length < 5000) debug.samples.push(stats.ms);
  }

  // Non-reactive copies for the draw loop.
  let hoverMark: Marker | null = null;
  let hoverRowOnly: number | null = null;
  let hoverColOnly: number | null = null;

  // ---- layout and zoom -------------------------------------------------------------------
  function applySpacer(L: Level) {
    if (!spacer) return;
    spacer.style.width = `${Math.ceil(L.worldW) + LW}px`;
    spacer.style.height = `${Math.ceil(L.worldH) + HH}px`;
  }

  // Size the scroll extent whenever the geometry changes (zoom, resize, a different row count).
  $effect(() => {
    const L = level;
    void spacer;
    untrack(() => {
      applySpacer(L);
      scheduleDraw();
    });
  });

  // The draw loop is not reactive: repaint when the unassigned column appears or goes away.
  $effect(() => {
    void showUnassigned;
    untrack(scheduleDraw);
  });

  function setZoom(next: number, ax: number, ay: number) {
    const el = scroller;
    if (!el) return;
    const before = level;
    t = Math.min(1, Math.max(0, next));
    const after = level;
    memory.set(ctx.id, { t });
    applySpacer(after);
    const s = anchoredScroll(before, after, el.scrollLeft, el.scrollTop, ax, ay, dims.viewW, dims.viewH);
    el.scrollLeft = s.left;
    el.scrollTop = s.top;
    scheduleDraw();
  }

  const centerX = () => dims.viewW / 2;
  const centerY = () => dims.viewH / 2;

  function zoomBy(delta: number) {
    setZoom(t + delta, centerX(), centerY());
  }

  /** Zoom to cells of about 22 px with the row in the middle of the screen ("Zoom to this range"). */
  function zoomToRow(unit: number) {
    const el = scroller;
    if (!el) return;
    const nextT = Math.max(t, tForCellH(22, dims));
    t = nextT;
    memory.set(ctx.id, { t });
    const after = level;
    applySpacer(after);
    el.scrollTop = Math.max(0, Math.min(after.worldH - dims.viewH, unit * after.cellH - dims.viewH / 2));
    scheduleDraw();
  }

  function onWheel(e: WheelEvent) {
    if (!(e.ctrlKey || e.metaKey)) return; // plain wheel scrolls (native)
    e.preventDefault();
    const el = scroller;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const ax = Math.max(0, e.clientX - rect.left - LW);
    const ay = Math.max(0, e.clientY - rect.top - HH);
    setZoom(zoomFromWheel(t, e.deltaY, e.deltaMode, e.ctrlKey), ax, ay);
  }

  // ---- pointer: drag to pan, click to select, pinch to zoom, hover tooltip -------------------
  let drag = $state.raw<{ x: number; y: number; sl: number; st: number; moved: boolean; id: number } | null>(null);
  const touches = new Map<number, { x: number; y: number }>();
  let pinch: { dist: number; t0: number } | null = null;
  let hoverRaf = 0;
  let pendingHover: { x: number; y: number } | null = null;

  interface Hit {
    r: number;
    d: number;
    zone: 'cell' | 'row' | 'col';
  }

  function hitTest(x: number, y: number): Hit | null {
    const el = scroller;
    if (!el) return null;
    const L = level;
    if (L.rows === 0) return null;
    const inX = x >= LW;
    const inY = y >= HH;
    if (!inX && !inY) return null;
    if (inX && x > cw) return null;
    if (inY && y > ch) return null;
    const r = inY ? Math.floor((y - HH + el.scrollTop) / L.rowH) : -1;
    const d = inX ? Math.floor((x - LW + el.scrollLeft) / L.colW) : -1;
    if (inY && (r < 0 || r >= L.rows)) return null;
    if (inX && (d < 0 || d >= L.cols)) return null;
    return { r, d, zone: inX && inY ? 'cell' : inY ? 'row' : 'col' };
  }

  function markerFor(hit: Hit): Marker {
    const L = level;
    return {
      row: hit.r >= 0 ? unitRow(L, hit.r) : 0,
      col: hit.d >= 0 ? unitCol(L, hit.d, totalCols) : 0,
    };
  }

  function updateHover(x: number, y: number) {
    const hit = hitTest(x, y);
    if (!hit) {
      clearHover();
      return;
    }
    hoverMark = hit.zone === 'cell' ? markerFor(hit) : null;
    hoverRowOnly = hit.zone === 'row' ? markerFor(hit).row : null;
    hoverColOnly = hit.zone === 'col' ? markerFor(hit).col : null;
    hoverPos = { x, y, r: hit.r, d: hit.d, zone: hit.zone };
    scheduleDraw();
  }

  function clearHover() {
    if (hoverPos === null && hoverMark === null && hoverRowOnly === null && hoverColOnly === null) return;
    hoverMark = null;
    hoverRowOnly = null;
    hoverColOnly = null;
    hoverPos = null;
    scheduleDraw();
  }

  function localPoint(e: PointerEvent): { x: number; y: number } {
    const rect = scroller!.getBoundingClientRect();
    return { x: e.clientX - rect.left, y: e.clientY - rect.top };
  }

  function onPointerDown(e: PointerEvent) {
    const el = scroller;
    if (!el) return;
    if (e.pointerType === 'touch') {
      touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (touches.size === 2) {
        const [a, b] = [...touches.values()] as [{ x: number; y: number }, { x: number; y: number }];
        pinch = { dist: Math.hypot(a.x - b.x, a.y - b.y), t0: t };
      }
      return;
    }
    if (e.button !== 0) return;
    // the native scrollbars belong to the scroller; leave them alone
    const p = localPoint(e);
    if (p.x > el.clientWidth || p.y > el.clientHeight) return;
    drag = { x: e.clientX, y: e.clientY, sl: el.scrollLeft, st: el.scrollTop, moved: false, id: e.pointerId };
    el.setPointerCapture(e.pointerId);
    el.focus({ preventScroll: true });
  }

  function onPointerMove(e: PointerEvent) {
    const el = scroller;
    if (!el) return;
    if (e.pointerType === 'touch') {
      if (touches.has(e.pointerId)) touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
      if (pinch && touches.size === 2) {
        const [a, b] = [...touches.values()] as [{ x: number; y: number }, { x: number; y: number }];
        const dist = Math.hypot(a.x - b.x, a.y - b.y);
        if (pinch.dist > 0 && dist > 0) {
          const rect = el.getBoundingClientRect();
          const cx = (a.x + b.x) / 2 - rect.left - LW;
          const cy = (a.y + b.y) / 2 - rect.top - HH;
          setZoom(pinch.t0 + Math.log2(dist / pinch.dist) * 0.25, Math.max(0, cx), Math.max(0, cy));
        }
      }
      return;
    }
    if (drag && drag.id === e.pointerId) {
      const dx = e.clientX - drag.x;
      const dy = e.clientY - drag.y;
      if (!drag.moved && Math.hypot(dx, dy) > 4) {
        drag.moved = true;
        el.classList.add('panning');
        clearHover();
      }
      if (drag.moved) {
        el.scrollLeft = drag.sl - dx;
        el.scrollTop = drag.st - dy;
      }
      return;
    }
    const p = localPoint(e);
    pendingHover = p;
    if (hoverRaf === 0) {
      hoverRaf = requestAnimationFrame(() => {
        hoverRaf = 0;
        if (pendingHover) updateHover(pendingHover.x, pendingHover.y);
      });
    }
  }

  function onPointerUp(e: PointerEvent) {
    const el = scroller;
    if (!el) return;
    if (e.pointerType === 'touch') {
      touches.delete(e.pointerId);
      if (touches.size < 2) pinch = null;
      return;
    }
    if (!drag || drag.id !== e.pointerId) return;
    const wasMoved = drag.moved;
    drag = null;
    el.classList.remove('panning');
    if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);
    if (!wasMoved) {
      const p = localPoint(e);
      const hit = hitTest(p.x, p.y);
      if (hit) selectHit(hit);
    }
  }

  function onDoubleClick(e: MouseEvent) {
    if (level.mode !== 'aggregate') return;
    const el = scroller;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const hit = hitTest(e.clientX - rect.left, e.clientY - rect.top);
    if (!hit) return;
    setZoom(t + 0.25, Math.max(0, e.clientX - rect.left - LW), Math.max(0, e.clientY - rect.top - HH));
  }

  function selectHit(hit: Hit) {
    const m = markerFor(hit);
    if (hit.zone === 'row') m.col = sel?.col ?? 0;
    if (hit.zone === 'col') m.row = sel?.row ?? 0;
    sel = m;
    panelOpen = true;
    scheduleDraw();
  }

  // ---- keyboard ---------------------------------------------------------------------------
  function ensureVisible(r: number, d: number) {
    const el = scroller;
    if (!el) return;
    const L = level;
    const x = d * L.colW;
    const y = r * L.rowH;
    if (x < el.scrollLeft) el.scrollLeft = x;
    else if (x + L.colW > el.scrollLeft + dims.viewW) el.scrollLeft = x + L.colW - dims.viewW;
    if (y < el.scrollTop) el.scrollTop = y;
    else if (y + L.rowH > el.scrollTop + dims.viewH) el.scrollTop = y + L.rowH - dims.viewH;
  }

  function moveSelection(dr: number, dc: number) {
    const el = scroller;
    if (!el) return;
    const L = level;
    if (L.rows === 0) return;
    let r: number;
    let d: number;
    if (sel) {
      r = displayedRow(L, sel.row);
      d = displayedCol(L, sel.col, totalCols);
    } else {
      const range = visibleRange(L, el.scrollLeft, el.scrollTop, dims.viewW, dims.viewH);
      r = range.r0;
      d = range.d0;
      dr = 0;
      dc = 0;
    }
    r = Math.min(L.rows - 1, Math.max(0, r + dr));
    d = Math.min(L.cols - 1, Math.max(0, d + dc));
    sel = { row: unitRow(L, r), col: unitCol(L, d, totalCols) };
    ensureVisible(r, d);
    scheduleDraw();
  }

  function onKeyDown(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const page = Math.max(1, Math.floor(dims.viewH / Math.max(1, level.rowH)) - 1);
    let handled = true;
    switch (e.key) {
      case 'ArrowUp':
        moveSelection(-1, 0);
        break;
      case 'ArrowDown':
        moveSelection(1, 0);
        break;
      case 'ArrowLeft':
        moveSelection(0, -1);
        break;
      case 'ArrowRight':
        moveSelection(0, 1);
        break;
      case 'PageUp':
        moveSelection(-page, 0);
        break;
      case 'PageDown':
        moveSelection(page, 0);
        break;
      case 'Home':
        moveSelection(e.shiftKey ? -1e9 : 0, e.shiftKey ? 0 : -1e9);
        break;
      case 'End':
        moveSelection(e.shiftKey ? 1e9 : 0, e.shiftKey ? 0 : 1e9);
        break;
      case 'Enter':
      case ' ':
        if (sel) panelOpen = true;
        else moveSelection(0, 0);
        break;
      case 'Escape':
        if (panelOpen) panelOpen = false;
        else if (sel) {
          sel = null;
          scheduleDraw();
        } else handled = false;
        break;
      case '+':
      case '=':
        zoomBy(0.1);
        break;
      case '-':
      case '_':
        zoomBy(-0.1);
        break;
      case '0':
        setZoom(0, 0, 0);
        break;
      default:
        handled = false;
    }
    if (handled) e.preventDefault();
  }

  // ---- derived UI ------------------------------------------------------------------------------
  interface Described {
    title: string;
    lines: string[];
    index: string | null;
    node: string | null | undefined;
    nodeBucket: number;
  }

  function stateText(c: CellInfo): string {
    return `${STATE_NAMES[c.state]}${c.primary ? ', includes a primary' : ', replicas only'}`;
  }

  /** The size or rate number of a hovered cell or tile, as text; null for the default layer. */
  function metricLine(chunk: Chunk | undefined, r: number, d: number): string | null {
    if (!chunk || chunk.metric === 'state') return null;
    if (chunk.metric === 'rate' && !chunk.rateReady) return `Indexing rate: ${WAIT_NOTE.toLowerCase()}`;
    const v = valueAt(chunk, r, d);
    if (v === null) return null;
    return chunk.metric === 'rate' ? `Indexing rate: ${formatMetric(v, 'rate')}` : `Stored data: ${formatMetric(v, 'size')}`;
  }

  function describe(r: number, d: number, zone: 'cell' | 'row' | 'col'): Described | null {
    void rev;
    const L = level;
    const info = r >= 0 ? rowInfo(r) : undefined;
    const node = d >= 0 ? store.colName(L.M, d) : undefined;
    const nodeText =
      node === undefined ? null : node === null ? 'unassigned (no node)' : L.M > 1 ? `${node} and the next ${L.M - 1} nodes` : node;
    if (zone === 'col') {
      return { title: node === null ? 'Unassigned shards' : (node ?? ''), lines: node === null ? ['Shards without a node'] : [], index: null, node, nodeBucket: L.M };
    }
    if (!info) return null;
    const lines: string[] = [];
    if (L.mode === 'slice') {
      const chunk = store.chunkAt(L, r, d);
      let cell: CellInfo | null = null;
      if (zone === 'cell' && chunk && chunk.kind === 'slice') cell = cellAt(chunk, r, d);
      if (zone === 'cell') lines.push(`Node: ${nodeText ?? EM_DASH}`);
      if (zone === 'cell') {
        lines.push(
          cell ? `${formatInt(cell.count)} shard ${cell.count === 1 ? 'copy' : 'copies'}: ${stateText(cell)}` : 'No shards of this index here',
        );
        const extra = cell ? metricLine(chunk, r, d) : null;
        if (extra) lines.push(extra);
      } else {
        lines.push(info.closed ? 'Closed index' : `Health: ${info.health ?? EM_DASH}`);
      }
      return { title: info.label, lines, index: info.closed ? null : info.label, node: zone === 'cell' ? node : undefined, nodeBucket: L.M };
    }
    // aggregate
    const chunk = store.chunkAt(L, r, d);
    const rc = store.rowChunk(L, r, 0);
    lines.push(`${formatInt(L.K)} indices${rc && rc.kind === 'agg' ? ` (${formatInt(rc.buckets[r - rc.rowStart]?.count ?? 0)} here)` : ''}`);
    if (rc && rc.kind === 'agg') {
      const b = rc.buckets[r - rc.rowStart];
      if (b && (b.red > 0 || b.yellow > 0 || b.closed > 0)) {
        lines.push(`${formatInt(b.red)} red, ${formatInt(b.yellow)} yellow, ${formatInt(b.closed)} closed`);
      }
    }
    if (zone === 'cell') {
      lines.push(`Node: ${nodeText ?? EM_DASH}`);
      let tile: TileInfo | null = null;
      if (chunk && chunk.kind === 'agg') tile = tileAt(chunk, r, d);
      if (tile) {
        lines.push(`${formatInt(tile.total)} shard copies: ${formatInt(tile.started)} started`);
        if (tile.relocating + tile.initializing + tile.unassigned > 0) {
          lines.push(
            `${formatInt(tile.relocating)} relocating, ${formatInt(tile.initializing)} initializing, ${formatInt(tile.unassigned)} unassigned${tile.unassignedPrimaries > 0 ? ` (${formatInt(tile.unassignedPrimaries)} primary)` : ''}`,
          );
        }
        lines.push(`Health: ${tileHealth(tile)}`);
        const extra = metricLine(chunk, r, d);
        if (extra) lines.push(extra);
      } else {
        lines.push('No shards here');
      }
    }
    return { title: info.label, lines, index: null, node: undefined, nodeBucket: L.M };
  }

  const tip = $derived.by(() => {
    if (!hoverPos || drag) return null;
    return describe(hoverPos.r, hoverPos.d, hoverPos.zone);
  });

  // Shard list of the hovered index, loaded after a short dwell and cached.
  $effect(() => {
    const index = tip?.index ?? null;
    void store.version;
    if (index === null) return;
    if (untrack(() => tipShards?.index === index)) return;
    const timer = setTimeout(() => {
      cache
        .get(index)
        .then((r) => {
          if (untrack(() => tip?.index) === index) tipShards = { index, rows: r.shards };
        })
        .catch(() => {});
    }, 140);
    return () => clearTimeout(timer);
  });

  const tipRows = $derived.by(() => {
    if (!tip || tip.index === null || !tipShards || tipShards.index !== tip.index) return null;
    const rows = tip.node === undefined || tip.nodeBucket > 1 ? tipShards.rows : shardsOnNode(tipShards.rows, tip.node);
    return rows;
  });

  /** "#1 started, 4.87 GB, 7,649,002 docs" for the tooltip. */
  function shardLine(s: ShardRow): string {
    const bits = [`#${s.shard} ${s.state.toLowerCase()}`];
    if (s.store_bytes !== null) bits.push(formatBytes(s.store_bytes));
    if (s.docs !== null) bits.push(`${formatInt(s.docs)} docs`);
    if (s.node === null && s.unassigned_reason) bits.push(s.unassigned_reason);
    if (s.relocating_to) bits.push(`to ${s.relocating_to}`);
    return bits.join(', ');
  }

  const tipStyle = $derived.by(() => {
    if (!hoverPos) return '';
    const flip = hoverPos.x > wrapW - 360;
    const left = flip ? hoverPos.x - 16 : hoverPos.x + 16;
    return `left:${left}px;top:${hoverPos.y + 14}px;${flip ? 'transform:translateX(-100%)' : ''}`;
  });

  function infoFor(m: Marker): PanelInfo | null {
    void rev;
    const L = level;
    const r = displayedRow(L, m.row);
    const d = displayedCol(L, m.col, totalCols);
    const info = rowInfo(r);
    if (!info) return null;
    const node = store.colName(L.M, d);
    if (L.mode === 'slice') {
      const chunk = store.rowChunk(L, r, 0);
      const row = chunk && chunk.kind === 'slice' ? chunk.rows[r - chunk.rowStart] : undefined;
      if (!row) return null;
      return { kind: 'index', name: row.name, health: row.health, status: row.status, node };
    }
    const rc = store.rowChunk(L, r, 0);
    const b = rc && rc.kind === 'agg' ? rc.buckets[r - rc.rowStart] : undefined;
    if (!b) return null;
    const cc = store.chunkAt(L, r, d);
    const tile = cc && cc.kind === 'agg' ? tileAt(cc, r, d) : null;
    return { kind: 'bucket', ...b, row: unitRow(L, r), nodeBucket: L.M, node, tile };
  }

  // The panel keeps showing the last known info while the data of a new selection loads.
  $effect(() => {
    const m = sel;
    const open = panelOpen;
    void rev;
    void level;
    if (!open || !m) {
      panel = null;
      return;
    }
    const next = untrack(() => infoFor(m));
    if (next) panel = next;
  });

  const announce = $derived.by(() => {
    if (!sel) return '';
    const L = level;
    const r = displayedRow(L, sel.row);
    const d = displayedCol(L, sel.col, totalCols);
    const x = describe(r, d, 'cell');
    return x ? `${x.title}. ${x.lines.join('. ')}` : '';
  });

  const summaryText = $derived.by(() => {
    void rev;
    const s = ctx.summary;
    if (store.matched === null) return '';
    const L = level;
    const parts: string[] = [];
    const filtered = store.matched !== store.total;
    if (roleActive && !showEmptyRows) {
      parts.push(
        `${formatInt(store.matched)} indices with shards on the selected nodes${filtered ? ` (of ${formatInt(store.total)})` : ''}, by ${formatInt(nodeCount)} ${nodeCount === 1 ? 'node' : 'nodes'}${showUnassigned ? ' plus a column for unassigned shards' : ''}.`,
      );
    } else {
      parts.push(
        `${formatInt(store.matched)}${filtered ? ` of ${formatInt(store.total)}` : ''} indices by ${formatInt(nodeCount)} ${roleActive ? 'selected ' : ''}${nodeCount === 1 ? 'node' : 'nodes'}${showUnassigned ? ' plus a column for unassigned shards' : ''}.`,
      );
    }
    if (L.mode === 'aggregate') {
      parts.push(
        `Zoomed out: each row stands for ${formatInt(L.K)} indices${L.M > 1 ? ` and each column for ${formatInt(L.M)} nodes` : ''}. Zoom in to see single indices.`,
      );
    } else {
      parts.push(`Zoomed in: each row is one index${L.M > 1 ? `, each column ${formatInt(L.M)} nodes` : ' and each column one node'}.`);
    }
    if (s) {
      const c = s.counts;
      const bits: string[] = [];
      if (c.unassigned > 0) bits.push(`${formatInt(c.unassigned)} unassigned`);
      if (c.initializing > 0) bits.push(`${formatInt(c.initializing)} initializing`);
      if (c.relocating > 0) bits.push(`${formatInt(c.relocating)} relocating`);
      parts.push(bits.length > 0 ? `Shards: ${bits.join(', ')}.` : 'All shards are started.');
    }
    return parts.join(' ');
  });

  const zoomPct = $derived(Math.round(t * 100));

  // ---- lifecycle ---------------------------------------------------------------------------------
  onMount(() => {
    const el = scroller!;
    el.addEventListener('wheel', onWheel, { passive: false });
    const ro = new ResizeObserver(() => {
      cw = el.clientWidth;
      ch = el.clientHeight;
      
      scheduleDraw();
    });
    ro.observe(el);
    cw = el.clientWidth;
    ch = el.clientHeight;
    const stopTheme = watchTheme(() => {
      palette = null;
      scheduleDraw();
    });
    const stop = ctx.onInvalidate((changed) => {
      if (changed.includes('grid')) store.refresh();
    });
    (window as unknown as { __apGrid?: unknown }).__apGrid = {
      stats: debug,
      state: () => ({
        mode: level.mode,
        K: level.K,
        M: level.M,
        t,
        rows: level.rows,
        cols: level.cols,
        matched: store.matched,
        metric,
        rateReady: store.rateReady,
        heldTiles: store.heldTiles,
        heldCells: store.heldCells,
        heldChunks: store.heldChunks,
        complete: store.complete,
      }),
    };
    return () => {
      el.removeEventListener('wheel', onWheel);
      ro.disconnect();
      stopTheme();
      stop();
      cancelAnimationFrame(raf);
      cancelAnimationFrame(hoverRaf);
      store.destroy();
      delete (window as unknown as { __apGrid?: unknown }).__apGrid;
    };
  });

  // The filter and sort are shared with the Indices tab (`ctx.indexView`). Text typing is debounced.
  let appliedQ = untrack(() => view.q.trim());
  // Rows and columns do not move when only the color layer changes, so the scroll position stays.
  let appliedRows = untrack(() => filterKey({ ...snapshotFilter(), metric: 'state' }));
  $effect(() => {
    const f = snapshotFilter();
    const qChanged = f.q.trim() !== appliedQ;
    const timer = setTimeout(
      () => {
        appliedQ = f.q.trim();
        store.setFilter(f);
        lastViewKey = '';
        const rows = filterKey({ ...f, metric: 'state' });
        if (rows === appliedRows) return;
        appliedRows = rows;
        sel = null;
        panelOpen = false;
        hoverPos = null;
        scroller?.scrollTo({ left: 0, top: 0 });
      },
      qChanged ? 250 : 0,
    );
    return () => clearTimeout(timer);
  });

  // The rate layer changes with time, not with the snapshot: it asks for fresh counters on every
  // refresh tick (the grid itself never calls Elasticsearch; the feed is the Rates sample).
  $effect(() => {
    if (metric !== 'rate') return;
    return followRefresh(ctx.refreshMs, (h) => ctx.onInvalidate(h), () => store.refresh(), 2000);
  });

  // Redraw when the selection or the data changed.
  $effect(() => {
    void sel;
    void rev;
    untrack(scheduleDraw);
  });

  const error = $derived(store.error);
  const tableHref = $derived(clusterHash(ctx.id, 'indices'));

  function onMoved() {
    void ctx.refreshNow();
  }
</script>

<div class="gridview" data-testid="grid-view" data-mode={level.mode} data-k={level.K} data-m={level.M}>
  <div class="toolbar">
    <IndexFilterBar {view} />
    <div class="zoom" role="group" aria-label="Zoom">
      <button type="button" onclick={() => zoomBy(-0.12)} aria-label="Zoom out" title="Zoom out (-)" data-testid="zoom-out">&minus;</button>
      <input
        type="range"
        min="0"
        max="1000"
        step="1"
        value={Math.round(t * 1000)}
        oninput={(e) => setZoom(Number(e.currentTarget.value) / 1000, centerX(), centerY())}
        aria-label="Zoom level"
        aria-valuetext="{zoomPct} percent, {level.mode === 'aggregate' ? 'aggregated' : 'single indices'}"
        data-testid="zoom-slider"
      />
      <button type="button" onclick={() => zoomBy(0.12)} aria-label="Zoom in" title="Zoom in (+)" data-testid="zoom-in">+</button>
      <button type="button" onclick={() => setZoom(0, 0, 0)} title="Fit everything (0)" data-testid="zoom-fit">Fit</button>
    </div>
    <span class="scale" title={scaleHelp(level)} data-testid="grid-scale">
      {scaleText(level).replace('\n', ', ')} <span aria-hidden="true" class="qm">?</span>
    </span>
    <label class="colorby">
      <span class="muted">Color by</span>
      <select bind:value={metric} data-testid="grid-metric" aria-label="Color the grid by">
        {#each METRICS as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
      </select>
    </label>
    <Hint text={METRIC_HINT} label="About the color layers" />
    <span class="spacer"></span>
    <AllocationControl {ctx} />
    <a class="table-link" href={tableHref} data-testid="open-as-table">Open as table</a>
  </div>
  <div class="toolbar rolebar">
    <NodeRoleFilter selection={roles} hint={ROLES_HINT}>
      {#if knownZones.length > 0}
        <ZoneFilter selection={zoneSel} zones={knownZones} hint={ZONES_HINT} />
      {/if}
      <label class="switch" class:off={!roleActive}>
        <input type="checkbox" bind:checked={showEmptyRows} disabled={!roleActive} data-testid="show-empty-rows" />
        Show empty rows
      </label>
      <Hint text={EMPTY_ROWS_HINT} label="About empty rows" align="end" />
    </NodeRoleFilter>
  </div>

  <div class="legendbar">
    <button type="button" class="link" onclick={toggleLegend} aria-expanded={legendOpen}>
      {legendOpen ? 'Hide legend' : 'Show legend'}
    </button>
    {#if legendOpen}<GridLegend {metric} rateReady={store.rateReady} unassigned={showUnassigned} />{/if}
  </div>

  <p class="summary" id="grid-summary" data-testid="grid-summary">
    {summaryText}
    <span class="hint">Scroll or drag to pan, Ctrl or Cmd with the wheel (or pinch) to zoom, arrow keys to move the selection.</span>
  </p>
  {#if metricNote}
    <p class="summary metricnote" data-testid="grid-metric-note">{metricNote}</p>
  {/if}

  {#if error}
    <ErrorView {error} onretry={() => store.refresh()} compact />
  {/if}

  <div class="main">
    <div class="wrap" bind:clientWidth={wrapW}>
      {#if store.matched === null && !error}
        <div class="loading" data-testid="grid-loading"><Loading text="Loading the shard grid…" variant="mark-lg" /></div>
      {/if}
      <canvas bind:this={canvas} aria-hidden="true" style:width="{cw}px" style:height="{ch}px"></canvas>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <div
        class="scroller"
        bind:this={scroller}
        tabindex="0"
        role="application"
        aria-roledescription="shard grid"
        aria-label="Shard grid, indices by nodes"
        aria-describedby="grid-summary"
        data-testid="grid-scroller"
        onscroll={() => scheduleDraw()}
        onpointerdown={onPointerDown}
        onpointermove={onPointerMove}
        onpointerup={onPointerUp}
        onpointercancel={onPointerUp}
        onpointerleave={() => {
          pendingHover = null;
          clearHover();
        }}
        ondblclick={onDoubleClick}
        onkeydown={onKeyDown}
      >
        <div class="spacer-el" bind:this={spacer}></div>
      </div>

      {#if tip && !drag}
        <div class="tip" role="tooltip" style={tipStyle} data-testid="grid-tooltip">
          <strong class="mono">{tip.title}</strong>
          {#each tip.lines as l (l)}<div>{l}</div>{/each}
          {#if tip.index !== null}
            {#if tipRows === null}
              <div class="muted"><Loading text="Loading shards…" /></div>
            {:else if tipRows.length > 0}
              <ul>
                {#each tipRows.slice(0, 8) as s (`${s.shard}-${s.primary}-${s.node}`)}
                  <li>
                    <span class="pr" class:primary={s.primary}>{s.primary ? 'P' : 'R'}</span>
                    {shardLine(s)}
                  </li>
                {/each}
                {#if tipRows.length > 8}<li class="muted">and {tipRows.length - 8} more</li>{/if}
              </ul>
            {/if}
          {/if}
        </div>
      {/if}

      {#if loading && store.matched !== null}
        <div class="busy" aria-hidden="true"></div>
      {/if}
    </div>

    {#if panelOpen && panel}
      <ShardPanel
        {ctx}
        {cache}
        info={panel}
        version={store.version}
        onclose={() => {
          panelOpen = false;
          scroller?.focus({ preventScroll: true });
        }}
        onzoom={zoomToRow}
        onmoved={onMoved}
      />
    {/if}
  </div>

  <div class="sr" aria-live="polite" role="status" data-testid="grid-announce">{announce}</div>
</div>

<style>
  .gridview {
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
  .zoom {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .zoom input[type='range'] {
    width: 130px;
    accent-color: var(--accent);
  }
  .zoom button {
    min-width: 28px;
  }
  .spacer {
    flex: 1;
  }
  .toolbar.rolebar {
    padding-top: 0;
  }
  .switch {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 12.5px;
  }
  .switch.off {
    color: var(--text-muted);
  }
  .scale {
    font-size: 12.5px;
    color: var(--text-muted);
    border: 1px dashed var(--border);
    border-radius: 10px;
    padding: 1px 9px;
    cursor: help;
    white-space: nowrap;
  }
  .qm {
    display: inline-block;
    width: 14px;
    height: 14px;
    line-height: 13px;
    text-align: center;
    border: 1px solid var(--text-muted);
    border-radius: 50%;
    font-size: 10px;
    margin-left: 2px;
  }
  .table-link {
    white-space: nowrap;
  }
  .colorby {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 12.5px;
  }
  .metricnote {
    padding-top: 0;
  }
  .legendbar {
    display: flex;
    align-items: flex-start;
    gap: 14px;
    padding: 2px 16px;
  }
  .legendbar .link {
    flex: none;
    font-size: 12px;
    white-space: nowrap;
  }
  .summary {
    margin: 0;
    padding: 2px 16px 6px;
    font-size: 12.5px;
    color: var(--text-muted);
  }
  .hint {
    margin-left: 6px;
    opacity: 0.85;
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
  .loading {
    position: absolute;
    inset: 0;
    z-index: 2;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--text-muted);
    pointer-events: none;
  }
  canvas {
    position: absolute;
    left: 0;
    top: 0;
    display: block;
  }
  .scroller {
    position: absolute;
    inset: 0;
    overflow: auto;
    overscroll-behavior: contain;
    cursor: default;
    touch-action: pan-x pan-y;
    outline-offset: -2px;
  }
  .scroller:global(.panning) {
    cursor: grabbing;
    user-select: none;
  }
  .spacer-el {
    width: 1px;
    height: 1px;
  }
  .tip {
    position: absolute;
    z-index: 10;
    max-width: 340px;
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
  .tip ul {
    margin: 4px 0 0;
    padding: 4px 0 0 0;
    list-style: none;
    border-top: 1px solid var(--row-border);
  }
  .tip li {
    padding: 1px 0;
  }
  .muted {
    color: var(--text-muted);
  }
  .mono {
    font-family: var(--mono);
    font-size: 12px;
  }
  .pr {
    display: inline-block;
    width: 15px;
    text-align: center;
    border-radius: 3px;
    font-size: 10px;
    font-weight: 700;
    border: 1px solid var(--g-started);
    background: var(--g-started-light);
    color: var(--g-ink-light);
  }
  .pr.primary {
    background: var(--g-started);
    color: var(--g-ink-strong);
  }
  .busy {
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
    height: 2px;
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
