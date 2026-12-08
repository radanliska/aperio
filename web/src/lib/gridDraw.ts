/**
 * Canvas drawing of the shard grid. Everything is drawn in CSS pixels (the caller scales the
 * context by the device pixel ratio). Colors come from CSS custom properties (`readPalette`),
 * so light and dark themes need no code.
 *
 * Color-blind safety: state is never carried by red/green alone.
 *  - Shard state has its own hue (blue, orange, purple, vermillion; the Okabe-Ito set) AND a
 *    texture or glyph once cells are big enough (hatch = unassigned, arrow = relocating,
 *    ring = initializing).
 *  - Primary vs replica is a lightness difference (solid strong fill vs a light fill with an
 *    outline) plus a dot marker on big cells.
 *  - Aggregate tiles are a one-hue density ramp (lightness); problems are amber (yellow) and
 *    vermillion with hatch (red). Row health in the gutter uses shapes: circle, triangle, square.
 */

import {
  CELL_STRIDE,
  STATE_INITIALIZING,
  STATE_RELOCATING,
  STATE_STARTED,
  STATE_UNASSIGNED,
  TILE_STRIDE,
  type Chunk,
  type Level,
  type Range,
} from './grid';

export interface Palette {
  surface: string;
  bg: string;
  empty: string;
  line: string;
  text: string;
  muted: string;
  accent: string;
  accentSoft: string;
  pseudo: string;
  /** [strong, light] per state, index = state code. */
  state: [string, string][];
  /** Dark ink on light fills and light ink on strong fills. */
  inkOnStrong: string;
  inkOnLight: string;
  ramp: string[];
  /** Sequential ramp of the size and rate layers, step 0 (none) .. 7. */
  heat: string[];
  amber: string;
  vermillion: string;
  /** Texture drawn over a light fill / over a strong fill. */
  hatchOnLight: CanvasPattern | null;
  hatchOnStrong: CanvasPattern | null;
  healthGreen: string;
  healthYellow: string;
  healthRed: string;
}

function makeHatch(color: string): CanvasPattern | null {
  if (typeof document === 'undefined') return null;
  const c = document.createElement('canvas');
  c.width = 6;
  c.height = 6;
  const g = c.getContext('2d');
  if (!g) return null;
  g.strokeStyle = color;
  g.lineWidth = 1.2;
  g.beginPath();
  g.moveTo(-1, 7);
  g.lineTo(7, -1);
  g.moveTo(-1, 1);
  g.lineTo(1, -1);
  g.moveTo(5, 7);
  g.lineTo(7, 5);
  g.stroke();
  return g.createPattern(c, 'repeat');
}

export function readPalette(el: Element): Palette {
  const cs = getComputedStyle(el);
  const v = (name: string, fallback: string) => cs.getPropertyValue(name).trim() || fallback;
  const pair = (n: string, a: string, b: string): [string, string] => [v(`--g-${n}`, a), v(`--g-${n}-light`, b)];
  const ramp: string[] = [];
  for (let i = 0; i < 8; i++) ramp.push(v(`--g-ramp-${i}`, '#4a90d9'));
  const heat: string[] = [];
  for (let i = 0; i < 8; i++) heat.push(v(`--g-heat-${i}`, '#2f947a'));
  return {
    surface: v('--surface', '#fff'),
    bg: v('--g-bg', '#fff'),
    empty: v('--g-empty', '#f3f4f6'),
    line: v('--g-line', '#e5e7eb'),
    text: v('--text', '#111'),
    muted: v('--text-muted', '#666'),
    accent: v('--accent', '#d9480f'),
    accentSoft: v('--g-select-row', 'rgba(217,72,15,0.12)'),
    pseudo: v('--g-pseudo', 'rgba(240,140,0,0.10)'),
    state: [
      pair('started', '#1f6fb5', '#a9cdee'),
      pair('relocating', '#d98200', '#f6d08c'),
      pair('initializing', '#8e4f9a', '#dfc3e5'),
      pair('unassigned', '#c8400a', '#f2b9a0'),
    ],
    inkOnStrong: v('--g-ink-strong', '#ffffff'),
    inkOnLight: v('--g-ink-light', '#10243a'),
    ramp,
    heat,
    amber: v('--g-amber', '#f0b429'),
    vermillion: v('--g-vermillion', '#c8400a'),
    hatchOnLight: makeHatch(v('--g-hatch-on-light', 'rgba(0,0,0,0.55)')),
    hatchOnStrong: makeHatch(v('--g-hatch-on-strong', 'rgba(255,255,255,0.7)')),
    healthGreen: v('--ok', '#2f9e44'),
    healthYellow: v('--warn', '#f08c00'),
    healthRed: v('--error', '#d6252b'),
  };
}

export interface RowInfo {
  /** Text of the label (an index name, or a range of names for a bucket). */
  label: string;
  /** Health of the row: for a slice row 'green' | 'yellow' | 'red' | null (closed). */
  health: 'green' | 'yellow' | 'red' | null;
  closed: boolean;
}

export interface Marker {
  /** Unit row and unit column (the pseudo column is `totalCols - 1`). */
  row: number;
  col: number;
}

export interface DrawInput {
  /** Canvas size in CSS pixels. */
  w: number;
  h: number;
  /** Width of the row label gutter and height of the column header gutter. */
  lw: number;
  hh: number;
  level: Level;
  scrollLeft: number;
  scrollTop: number;
  range: Range;
  chunks: Chunk[];
  /** Columns in unit space (nodes plus pseudo). */
  totalCols: number;
  /** Draw the header and the band of the pseudo column (false: it is empty and stays blank). Default true. */
  showUnassigned?: boolean;
  rowInfo: (r: number) => RowInfo | undefined;
  colName: (d: number) => string | null | undefined;
  selected: Marker | null;
  hover: Marker | null;
  /** Hovering a header: highlight the whole row or column. */
  hoverRowOnly: number | null;
  hoverColOnly: number | null;
  palette: Palette;
  loading: boolean;
  empty: boolean;
  /** A short description of the zoom, drawn in the corner. */
  scaleText: string;
  /** Average shard copies per index-node pair of the whole cluster (reference of the density ramp). */
  refDensity: number;
}

export interface DrawStats {
  ms: number;
  rects: number;
}

const FONT_MONO = '11px ui-monospace, "SF Mono", Menlo, Consolas, monospace';
const FONT_UI = '12px system-ui, -apple-system, "Segoe UI", Roboto, sans-serif';
const FONT_CELL = '600 11px system-ui, -apple-system, "Segoe UI", Roboto, sans-serif';

let monoCharW = 6.6;
let measured = false;
function measureMono(g: CanvasRenderingContext2D): number {
  if (!measured) {
    g.font = FONT_MONO;
    const w = g.measureText('MMMMMMMMMM').width / 10;
    if (w > 3) monoCharW = w;
    measured = true;
  }
  return monoCharW;
}

/** Fits `text` into `maxPx` with an ellipsis, assuming a fixed character width. */
export function truncateMono(text: string, maxPx: number, charW: number): string {
  const max = Math.floor(maxPx / charW);
  if (max <= 1) return '';
  return text.length <= max ? text : `${text.slice(0, max - 1)}…`;
}

/**
 * Density (shard copies per index-node pair of the tile) to a ramp step 0..7, relative to
 * `ref`, the cluster-wide average density: an average tile lands in the middle of the ramp,
 * a tile with several times the average at the dark end.
 */
export function rampStep(total: number, pairs: number, ref: number): number {
  const ratio = total / Math.max(1, pairs) / Math.max(1e-6, ref);
  const x = ratio / (ratio + 1);
  return Math.min(7, Math.max(0, Math.floor(x * 8)));
}

/** Splits a long name over two lines, preferably after a `-`, `.` or `_` in the second half of the first line. */
export function wrapLabel(label: string, perLine: number): [string, string] {
  if (label.length <= perLine) return [label, ''];
  let cut = perLine;
  search: for (const seps of ['-', '._']) {
    for (let i = perLine; i > perLine / 2; i--) {
      if (seps.includes(label[i - 1] ?? '')) {
        cut = i;
        break search;
      }
    }
  }
  return [label.slice(0, cut), label.slice(cut)];
}

export function drawGrid(g: CanvasRenderingContext2D, d: DrawInput): DrawStats {
  const t0 = performance.now();
  const { w, h, lw, hh, level: L, palette: P } = d;
  let rects = 0;

  g.setLineDash([]);
  g.fillStyle = P.bg;
  g.fillRect(0, 0, w, h);

  // ---- cells, clipped to the cell area -------------------------------------------------
  g.save();
  g.beginPath();
  g.rect(lw, hh, Math.max(0, w - lw), Math.max(0, h - hh));
  g.clip();
  g.fillStyle = P.empty;
  g.fillRect(lw, hh, w - lw, h - hh);

  const pseudoCol = L.cols - 1;
  // pseudo column band behind the cells
  if (L.rows > 0 && d.showUnassigned !== false) {
    const px = lw + pseudoCol * L.colW - d.scrollLeft;
    g.fillStyle = P.pseudo;
    g.fillRect(px, hh, L.colW, h - hh);
  }

  for (const chunk of d.chunks) {
    rects += drawChunk(g, chunk, d);
  }
  if (L.rowH >= 14 && L.colW >= 14 && L.rows > 0) {
    // faint grid lines so empty cells read as cells
    g.strokeStyle = P.line;
    g.lineWidth = 1;
    g.beginPath();
    const xs = Math.floor((d.scrollLeft % L.colW) * -1);
    for (let x = lw + xs; x < w; x += L.colW) {
      const px = Math.round(x) - 0.5;
      g.moveTo(px, hh);
      g.lineTo(px, h);
    }
    const ys = Math.floor((d.scrollTop % L.rowH) * -1);
    for (let y = hh + ys; y < h; y += L.rowH) {
      const py = Math.round(y) - 0.5;
      g.moveTo(lw, py);
      g.lineTo(w, py);
    }
    g.stroke();
  }
  if (d.loading && d.chunks.length === 0) {
    g.fillStyle = P.muted;
    g.font = FONT_UI;
    g.textAlign = 'center';
    g.textBaseline = 'middle';
    g.fillText('Loading…', lw + (w - lw) / 2, hh + (h - hh) / 2);
  }
  if (d.empty) {
    g.fillStyle = P.muted;
    g.font = FONT_UI;
    g.textAlign = 'center';
    g.textBaseline = 'middle';
    g.fillText('No indices to show.', lw + (w - lw) / 2, hh + (h - hh) / 2);
  }

  // highlights
  if (d.hoverRowOnly !== null) bandRow(g, d, d.hoverRowOnly, P.accentSoft);
  if (d.hoverColOnly !== null) bandCol(g, d, d.hoverColOnly, P.accentSoft);
  if (d.selected) {
    bandRow(g, d, d.selected.row, P.accentSoft);
    outline(g, d, d.selected, P.accent, 2);
  }
  if (d.hover && !(d.selected && d.selected.row === d.hover.row && d.selected.col === d.hover.col)) {
    outline(g, d, d.hover, P.text, 1);
  }
  g.restore();

  // ---- gutters ----------------------------------------------------------------------
  drawGutters(g, d);

  return { ms: performance.now() - t0, rects };
}

function drawChunk(g: CanvasRenderingContext2D, chunk: Chunk, d: DrawInput): number {
  const { level: L, palette: P, lw, hh, w, h } = d;
  const cellH = L.cellH;
  const cellW = L.cellW;
  const rowH = chunk.bucket * cellH;
  const colW = chunk.nodeBucket * cellW;
  const x0 = lw - d.scrollLeft;
  const y0 = hh - d.scrollTop;

  // Chunk extent in pixels; skip when outside.
  const left = x0 + chunk.colStart * colW;
  const top = y0 + chunk.rowStart * rowH;
  const right = left + chunk.colCount * colW;
  const bottom = top + chunk.rowCount * rowH;
  if (right < lw || left > w || bottom < hh || top > h) return 0;

  // The chunk replaces whatever is below it (placeholders of another level).
  g.fillStyle = P.empty;
  g.fillRect(left, top, right - left, bottom - top);
  const pseudoAt = chunk.names.indexOf(null);
  if (pseudoAt >= 0 && d.showUnassigned !== false) {
    g.fillStyle = P.pseudo;
    g.fillRect(left + pseudoAt * colW, top, colW, bottom - top);
  }

  // Rows of this chunk that are on screen.
  const rFirst = Math.max(0, Math.floor((hh - top) / rowH));
  const rLast = Math.min(chunk.rowCount - 1, Math.ceil((h - top) / rowH));
  // Columns of the chunk on screen.
  const cFirst = Math.max(0, Math.floor((lw - left) / colW));
  const cLast = Math.min(chunk.colCount - 1, Math.ceil((w - left) / colW));
  const gap = rowH >= 9 && colW >= 9 ? 1 : 0;
  const cw = Math.max(1, colW - gap);
  const ch = Math.max(1, rowH - gap);
  const pairs = chunk.bucket * chunk.nodeBucket;
  let rects = 0;

  if (chunk.kind === 'slice') {
    const cells = chunk.cells;
    const big = colW >= 15 && rowH >= 15;
    const huge = colW >= 20 && rowH >= 20;
    if (big) {
      g.font = FONT_CELL;
      g.textAlign = 'center';
      g.textBaseline = 'middle';
    }
    // Size and rate layers: a sequential fill per cell; unassigned copies keep their state style.
    const steps = chunk.steps;
    for (let r = rFirst; r <= rLast; r++) {
      const end = chunk.rowIndex[r + 1]!;
      const y = top + r * rowH;
      for (let i = chunk.rowIndex[r]!; i < end; i++) {
        const o = i * CELL_STRIDE;
        const c = cells[o + 1]!;
        if (c < cFirst || c > cLast) continue;
        const packed = cells[o + 2]!;
        const state = packed & 3;
        const primary = (packed & 4) !== 0;
        const count = packed >> 3;
        const x = left + c * colW;
        if (steps && state !== STATE_UNASSIGNED) {
          drawHeatCell(g, P, x, y, cw, ch, steps[i]!, state);
        } else {
          drawShardCell(g, P, x, y, cw, ch, state, primary, count, big, huge);
        }
        rects++;
      }
    }
  } else {
    const tiles = chunk.tiles;
    const steps = chunk.steps;
    const showHatch = cw >= 8 && ch >= 8;
    let lastStyle = '';
    for (let r = rFirst; r <= rLast; r++) {
      const end = chunk.rowIndex[r + 1]!;
      const y = top + r * rowH;
      for (let i = chunk.rowIndex[r]!; i < end; i++) {
        const o = i * TILE_STRIDE;
        const c = tiles[o + 1]!;
        if (c < cFirst || c > cLast) continue;
        const total = tiles[o + 2]!;
        const relocating = tiles[o + 3]!;
        const initializing = tiles[o + 4]!;
        const unassigned = tiles[o + 5]!;
        const unassignedPrimaries = tiles[o + 6]!;
        let style: string;
        if (unassignedPrimaries > 0) style = P.vermillion;
        else if (steps) style = P.heat[steps[i]!]!;
        else if (unassigned > 0 || initializing > 0 || relocating > 0) style = P.amber;
        else style = P.ramp[rampStep(total, pairs, d.refDensity)]!;
        if (style !== lastStyle) {
          g.fillStyle = style;
          lastStyle = style;
        }
        const x = left + c * colW;
        g.fillRect(x, y, cw, ch);
        if (unassignedPrimaries > 0 && showHatch && P.hatchOnStrong) {
          g.fillStyle = P.hatchOnStrong;
          g.fillRect(x, y, cw, ch);
          lastStyle = '';
        }
        rects++;
      }
    }
  }
  return rects;
}

/** A cell of the size or rate layer: the sequential fill, and the glyph of a non-started state. */
function drawHeatCell(
  g: CanvasRenderingContext2D,
  P: Palette,
  x: number,
  y: number,
  w: number,
  h: number,
  step: number,
  state: number,
): void {
  g.fillStyle = P.heat[step] ?? P.heat[0]!;
  g.fillRect(x, y, w, h);
  if (state === STATE_STARTED || w < 8 || h < 8) return;
  // Dark steps take the light ink, light steps the dark one (the steps are monotone in lightness).
  g.fillStyle = step >= 4 ? P.inkOnStrong : P.inkOnLight;
  g.strokeStyle = g.fillStyle;
  if (state === STATE_RELOCATING) {
    const cx = x + w - 3;
    const cy = y + h / 2;
    g.beginPath();
    g.moveTo(cx - 4, cy - 3.5);
    g.lineTo(cx, cy);
    g.lineTo(cx - 4, cy + 3.5);
    g.closePath();
    g.fill();
  } else if (state === STATE_INITIALIZING) {
    g.lineWidth = 1.5;
    g.beginPath();
    g.arc(x + w - 5, y + h / 2, 2.5, 0, Math.PI * 2);
    g.stroke();
  }
}

function drawShardCell(
  g: CanvasRenderingContext2D,
  P: Palette,
  x: number,
  y: number,
  w: number,
  h: number,
  state: number,
  primary: boolean,
  count: number,
  big: boolean,
  huge: boolean,
): void {
  const [strong, light] = P.state[state] ?? P.state[0]!;
  if (primary) {
    g.fillStyle = strong;
    g.fillRect(x, y, w, h);
  } else {
    g.fillStyle = light;
    g.fillRect(x, y, w, h);
    if (w >= 6 && h >= 6) {
      g.strokeStyle = strong;
      g.lineWidth = 1;
      g.strokeRect(x + 0.5, y + 0.5, w - 1, h - 1);
    }
  }
  if (w >= 8 && h >= 8) {
    if (state === STATE_UNASSIGNED) {
      const pattern = primary ? P.hatchOnStrong : P.hatchOnLight;
      if (pattern) {
        g.fillStyle = pattern;
        g.fillRect(x, y, w, h);
      }
    } else if (state === STATE_RELOCATING) {
      // arrow triangle pointing right
      g.fillStyle = primary ? P.inkOnStrong : P.inkOnLight;
      const cx = x + w - 3;
      const cy = y + h / 2;
      g.beginPath();
      g.moveTo(cx - 4, cy - 3.5);
      g.lineTo(cx, cy);
      g.lineTo(cx - 4, cy + 3.5);
      g.closePath();
      g.fill();
    } else if (state === STATE_INITIALIZING) {
      g.strokeStyle = primary ? P.inkOnStrong : P.inkOnLight;
      g.lineWidth = 1.5;
      g.beginPath();
      g.arc(x + w - 5, y + h / 2, 2.5, 0, Math.PI * 2);
      g.stroke();
    }
  }
  if (big) {
    g.fillStyle = primary ? P.inkOnStrong : P.inkOnLight;
    g.fillText(String(count), x + w / 2 - (huge ? 1 : 0), y + h / 2 + 0.5);
    if (huge && primary) {
      // primary marker: a small dot in the top-left corner
      g.beginPath();
      g.arc(x + 5, y + 5, 2, 0, Math.PI * 2);
      g.fill();
    }
  }
}

function cellRect(d: DrawInput, row: number, col: number): { x: number; y: number; w: number; h: number } {
  const L = d.level;
  const r = Math.floor(row / L.K);
  const c = col >= d.totalCols - 1 ? L.cols - 1 : Math.min(Math.max(0, L.cols - 2), Math.floor(col / L.M));
  return {
    x: d.lw + c * L.colW - d.scrollLeft,
    y: d.hh + r * L.rowH - d.scrollTop,
    w: L.colW,
    h: L.rowH,
  };
}

function bandRow(g: CanvasRenderingContext2D, d: DrawInput, row: number, color: string): void {
  const r = cellRect(d, row, 0);
  g.fillStyle = color;
  g.fillRect(d.lw, r.y, d.w - d.lw, Math.max(1, r.h));
}

function bandCol(g: CanvasRenderingContext2D, d: DrawInput, col: number, color: string): void {
  const r = cellRect(d, 0, col);
  g.fillStyle = color;
  g.fillRect(r.x, d.hh, Math.max(1, r.w), d.h - d.hh);
}

function outline(g: CanvasRenderingContext2D, d: DrawInput, m: Marker, color: string, width: number): void {
  const r = cellRect(d, m.row, m.col);
  const gap = r.w >= 9 && r.h >= 9 ? 1 : 0;
  g.strokeStyle = color;
  g.lineWidth = width;
  g.strokeRect(r.x + width / 2 - gap * 0.5, r.y + width / 2 - gap * 0.5, Math.max(2, r.w - width), Math.max(2, r.h - width));
}

function drawHealthMarker(g: CanvasRenderingContext2D, P: Palette, health: RowInfo['health'], x: number, cy: number, tall: boolean): void {
  if (health === null) return;
  const color = health === 'red' ? P.healthRed : health === 'yellow' ? P.healthYellow : P.healthGreen;
  g.fillStyle = color;
  if (!tall) {
    if (health !== 'green') g.fillRect(x - 6, cy - 1.5, 4, 3);
    return;
  }
  g.beginPath();
  if (health === 'green') {
    g.arc(x, cy, 3.5, 0, Math.PI * 2); // circle
  } else if (health === 'yellow') {
    g.moveTo(x, cy - 4); // triangle
    g.lineTo(x + 4, cy + 3);
    g.lineTo(x - 4, cy + 3);
    g.closePath();
  } else {
    g.rect(x - 3.5, cy - 3.5, 7, 7); // square
  }
  g.fill();
}

function drawGutters(g: CanvasRenderingContext2D, d: DrawInput): void {
  const { w, h, lw, hh, level: L, palette: P } = d;
  const charW = measureMono(g);

  // backgrounds
  g.fillStyle = P.surface;
  g.fillRect(0, hh, lw, h - hh);
  g.fillRect(lw, 0, w - lw, hh);
  g.fillRect(0, 0, lw, hh);
  g.strokeStyle = P.line;
  g.lineWidth = 1;
  g.beginPath();
  g.moveTo(lw + 0.5, 0);
  g.lineTo(lw + 0.5, h);
  g.moveTo(0, hh + 0.5);
  g.lineTo(w, hh + 0.5);
  g.stroke();

  // corner: scale description
  g.fillStyle = P.muted;
  g.font = FONT_UI;
  g.textAlign = 'left';
  g.textBaseline = 'alphabetic';
  const lines = d.scaleText.split('\n');
  for (let i = 0; i < lines.length; i++) g.fillText(lines[i]!, 10, hh - 10 - (lines.length - 1 - i) * 15);

  // ---- row labels ---------------------------------------------------------------------
  g.save();
  g.beginPath();
  g.rect(0, hh + 1, lw, h - hh);
  g.clip();
  g.font = FONT_MONO;
  g.textBaseline = 'middle';
  g.textAlign = 'left';
  const rowStep = Math.max(1, Math.ceil(14 / L.rowH));
  const tall = L.rowH >= 11;
  const selRow = d.selected ? Math.floor(d.selected.row / L.K) : -1;
  for (let r = d.range.r0; r <= d.range.r1; r++) {
    if (r % rowStep !== 0 && !tall) continue;
    const info = d.rowInfo(r);
    if (!info) continue;
    const cy = hh + r * L.rowH - d.scrollTop + L.rowH / 2;
    if (cy < hh + 4 || cy > h) continue;
    drawHealthMarker(g, P, info.health, 12, cy, tall || r % rowStep === 0);
    g.fillStyle = info.closed ? P.muted : r === selRow ? P.accent : P.text;
    const maxPx = lw - 30;
    if (L.rowH >= 30 && info.label.length * charW > maxPx) {
      // tall rows: wrap a long name onto a second line instead of cutting it
      const [first, second] = wrapLabel(info.label, Math.max(2, Math.floor(maxPx / charW)));
      g.fillText(first, 22, cy - 7);
      g.fillText(truncateMono(second, maxPx, charW), 22, cy + 7);
    } else {
      g.fillText(truncateMono(info.label, maxPx, charW), 22, cy + 0.5);
    }
  }
  g.restore();

  // ---- column headers -----------------------------------------------------------------
  g.save();
  g.beginPath();
  g.rect(lw + 1, 0, w - lw, hh);
  g.clip();
  g.font = FONT_MONO;
  g.textBaseline = 'middle';
  g.textAlign = 'left';
  const colStep = Math.max(1, Math.ceil(13 / L.colW));
  const selCol = d.selected
    ? d.selected.col >= d.totalCols - 1
      ? L.cols - 1
      : Math.min(Math.max(0, L.cols - 2), Math.floor(d.selected.col / L.M))
    : -1;
  for (let c = d.range.d0; c <= d.range.d1; c++) {
    if (c % colStep !== 0 && L.colW < 13 && c !== L.cols - 1 && c !== selCol) continue;
    const name = d.colName(c);
    if (name === undefined) continue;
    if (name === null && d.showUnassigned === false) continue;
    const cx = lw + c * L.colW - d.scrollLeft + L.colW / 2;
    if (cx < lw - 4 || cx > w + 4) continue;
    const label = name === null ? 'unassigned' : name;
    g.save();
    g.translate(cx, hh - 8);
    g.rotate(-Math.PI / 2);
    g.fillStyle = name === null ? P.vermillion : c === selCol ? P.accent : P.text;
    g.fillText(truncateMono(label, hh - 14, charW), 0, 0);
    g.restore();
  }
  g.restore();
}
