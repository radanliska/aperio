import type { Column } from '../components/VirtualTable.svelte';
import { storage, type SafeStorage } from './storage';

/**
 * Column widths the user chose, kept per table in `localStorage` (one key, `ap.colw`). Pure functions: the table
 * component owns the state, this file owns the arithmetic, the template string and the storage format.
 */
export const MIN_WIDTH = 48;
export const MAX_WIDTH = 1000;
export const MAX_TABLES = 80;
export const MAX_COLUMNS = 120;
export const STEP = 10;
export const STEP_BIG = 50;
export const STORAGE_KEY = 'ap.colw';

/** Column key to width in px (a rounded integer). */
export type Widths = Record<string, number>;

export function clampWidth(px: number): number {
  if (!Number.isFinite(px)) return MIN_WIDTH;
  return Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, Math.round(px)));
}

export function sanitizeWidths(raw: unknown): Widths {
  const out: Widths = {};
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return out;
  let n = 0;
  for (const [key, value] of Object.entries(raw)) {
    if (typeof value !== 'number' || !Number.isFinite(value)) continue;
    if (n >= MAX_COLUMNS) break;
    out[key] = clampWidth(value);
    n += 1;
  }
  return out;
}

function readAll(store: SafeStorage): Record<string, unknown> {
  const all = store.getJson<unknown>(STORAGE_KEY, {});
  return typeof all === 'object' && all !== null && !Array.isArray(all) ? (all as Record<string, unknown>) : {};
}

export function loadWidths(tableId: string, store: SafeStorage = storage): Widths {
  return sanitizeWidths(readAll(store)[tableId]);
}

/** An empty map removes the entry; a saved table moves to the end of the object, the oldest ones are dropped past the cap. */
export function saveWidths(tableId: string, w: Widths, store: SafeStorage = storage): void {
  const all = readAll(store);
  delete all[tableId];
  const clean = sanitizeWidths(w);
  if (Object.keys(clean).length > 0) all[tableId] = clean;
  const ids = Object.keys(all);
  for (const id of ids.slice(0, Math.max(0, ids.length - MAX_TABLES))) delete all[id];
  if (Object.keys(all).length === 0) store.remove(STORAGE_KEY);
  else store.setJson(STORAGE_KEY, all);
}

export function resetAllWidths(tableId: string, store: SafeStorage = storage): void {
  saveWidths(tableId, {}, store);
}

export function stepWidth(current: number, dir: -1 | 1, big: boolean): number {
  return clampWidth(current + dir * (big ? STEP_BIG : STEP));
}

export interface TemplateInput {
  columns: Column[];
  lead: number;
  user: Widths;
  grow: Record<string, number>;
  live?: { key: string; px: number } | null;
}

export function baseMin(c: Column): number {
  const m = /^(?:minmax\(\s*)?(\d+(?:\.\d+)?)px/.exec(c.width);
  return m ? Number(m[1]) : 0;
}

/** The track a column has without a user width: its base width, widened to what its header or values need. */
export function widened(c: Column, grow: Record<string, number>): string {
  const need = grow[c.key];
  if (need === undefined) return c.width;
  const fixed = /^(\d+(?:\.\d+)?)px$/.exec(c.width);
  if (fixed) return `${Math.max(Number(fixed[1]), need)}px`;
  const range = /^minmax\(\s*(\d+(?:\.\d+)?)px\s*,(.*)\)$/.exec(c.width);
  if (range) return `minmax(${Math.max(Number(range[1]), need)}px,${range[2]})`;
  return c.width;
}

function userPx(c: Column, i: TemplateInput): number | undefined {
  if (i.live && i.live.key === c.key) return i.live.px;
  return i.user[c.key];
}

export function trackOf(c: Column, i: TemplateInput): string {
  const px = userPx(c, i);
  return px === undefined ? widened(c, i.grow) : `${px}px`;
}

export function buildTemplate(i: TemplateInput): string {
  return `${i.lead ? `${i.lead}px ` : ''}${i.columns.map((c) => trackOf(c, i)).join(' ')}`;
}

export function effectiveMin(c: Column, i: TemplateInput): number {
  const px = userPx(c, i);
  return px !== undefined ? px : Math.max(baseMin(c), i.grow[c.key] ?? 0);
}

export function innerMinWidth(minWidth: number, i: TemplateInput): number {
  let delta = 0;
  let total = i.lead;
  let custom = false;
  for (const c of i.columns) {
    const px = userPx(c, i);
    if (px !== undefined) custom = true;
    delta += px !== undefined ? px - baseMin(c) : Math.max(0, (i.grow[c.key] ?? 0) - baseMin(c));
    total += effectiveMin(c, i);
  }
  // Without a user width the result is exactly what it always was; the floor only applies to a customized table.
  return custom ? Math.max(minWidth + delta, total) : minWidth + delta;
}
