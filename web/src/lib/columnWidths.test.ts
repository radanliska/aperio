import { describe, expect, it } from 'vitest';
import type { Column } from '../components/VirtualTable.svelte';
import { SafeStorage, type StorageLike } from './storage';
import {
  MAX_COLUMNS,
  MAX_TABLES,
  STORAGE_KEY,
  baseMin,
  buildTemplate,
  clampWidth,
  effectiveMin,
  innerMinWidth,
  loadWidths,
  resetAllWidths,
  sanitizeWidths,
  saveWidths,
  stepWidth,
  type TemplateInput,
} from './columnWidths';

const col = (key: string, width: string): Column => ({ key, label: key, width });
const columns = [col('a', '90px'), col('b', 'minmax(170px, 1fr)'), col('c', '120px')];

// The code the table had before the user could size columns; the oracle for "nothing changes by default".
function oldWidened(c: Column, grow: Record<string, number>): string {
  const need = grow[c.key];
  if (need === undefined) return c.width;
  const fixed = /^(\d+(?:\.\d+)?)px$/.exec(c.width);
  if (fixed) return `${Math.max(Number(fixed[1]), need)}px`;
  const range = /^minmax\(\s*(\d+(?:\.\d+)?)px\s*,(.*)\)$/.exec(c.width);
  if (range) return `minmax(${Math.max(Number(range[1]), need)}px,${range[2]})`;
  return c.width;
}
const oldTemplate = (cols: Column[], lead: boolean, grow: Record<string, number>) => `${lead ? '36px ' : ''}${cols.map((c) => oldWidened(c, grow)).join(' ')}`;
const oldExtra = (cols: Column[], grow: Record<string, number>) => cols.reduce((s, c) => s + Math.max(0, (grow[c.key] ?? 0) - baseMin(c)), 0);
const input = (over: Partial<TemplateInput> = {}): TemplateInput => ({ columns, lead: 0, user: {}, grow: {}, live: null, ...over });

function memoryStore(): { store: SafeStorage; data: Map<string, string> } {
  const data = new Map<string, string>();
  const backend: StorageLike = { getItem: (k) => data.get(k) ?? null, setItem: (k, v) => void data.set(k, v), removeItem: (k) => void data.delete(k) };
  return { store: new SafeStorage(() => backend), data };
}

describe('buildTemplate', () => {
  it('is the old template without user widths', () => {
    const grows: Record<string, number>[] = [{}, { a: 130 }, { b: 300 }, { a: 100, b: 200, c: 50 }];
    for (const grow of grows) {
      for (const lead of [false, true]) {
        expect(buildTemplate(input({ grow, lead: lead ? 36 : 0 }))).toBe(oldTemplate(columns, lead, grow));
      }
    }
  });
  it('a user width replaces a px and a minmax track; live beats user; unknown keys are ignored', () => {
    expect(buildTemplate(input({ user: { a: 200, b: 333, gone: 999 } }))).toBe('200px 333px 120px');
    expect(buildTemplate(input({ user: { a: 200 }, live: { key: 'a', px: 77 } }))).toBe('77px minmax(170px, 1fr) 120px');
    expect(buildTemplate(input({ user: { a: 200 }, grow: { a: 500 } }))).toBe('200px minmax(170px, 1fr) 120px');
  });
});

describe('innerMinWidth', () => {
  it('equals the old formula without user widths', () => {
    const grows: Record<string, number>[] = [{}, { a: 130 }, { a: 100, b: 200 }];
    for (const grow of grows) {
      expect(innerMinWidth(900, input({ grow }))).toBe(900 + oldExtra(columns, grow));
    }
  });
  it('widens and narrows with user widths but keeps the sum of the columns', () => {
    expect(innerMinWidth(900, input({ user: { a: 190 } }))).toBe(1000);
    expect(innerMinWidth(900, input({ user: { a: 48 } }))).toBe(900 - 42);
    expect(innerMinWidth(300, input({ user: { a: 48 } }))).toBe(48 + 170 + 120);
    expect(effectiveMin(columns[0]!, input({ user: { a: 60 }, grow: { a: 300 } }))).toBe(60);
    expect(effectiveMin(columns[0]!, input({ grow: { a: 300 } }))).toBe(300);
  });
});

describe('clampWidth and stepWidth', () => {
  it('clamps', () => {
    expect(clampWidth(NaN)).toBe(48);
    expect(clampWidth(Infinity)).toBe(48);
    expect(clampWidth(3)).toBe(48);
    expect(clampWidth(5000)).toBe(1000);
    expect(clampWidth(100.6)).toBe(101);
  });
  it('steps', () => {
    expect(stepWidth(100, 1, false)).toBe(110);
    expect(stepWidth(100, 1, true)).toBe(150);
    expect(stepWidth(100, -1, false)).toBe(90);
    expect(stepWidth(50, -1, true)).toBe(48);
    expect(stepWidth(990, 1, true)).toBe(1000);
  });
});

describe('sanitizeWidths', () => {
  it('drops everything that is not a width', () => {
    expect(sanitizeWidths(null)).toEqual({});
    expect(sanitizeWidths([1, 2])).toEqual({});
    expect(sanitizeWidths('x')).toEqual({});
    expect(sanitizeWidths({ a: 'x', b: NaN, c: -5, d: 200.4, e: 99999, f: null })).toEqual({ c: 48, d: 200, e: 1000 });
  });
  it('keeps at most 120 columns', () => {
    const big = Object.fromEntries(Array.from({ length: 300 }, (_, i) => [`k${i}`, 100]));
    expect(Object.keys(sanitizeWidths(big))).toHaveLength(MAX_COLUMNS);
  });
});

describe('storage', () => {
  it('round trips, resets and deletes empty entries', () => {
    const { store, data } = memoryStore();
    saveWidths('nodes', { name: 200 }, store);
    expect(loadWidths('nodes', store)).toEqual({ name: 200 });
    expect(JSON.parse(data.get(STORAGE_KEY)!)).toEqual({ nodes: { name: 200 } });
    saveWidths('nodes', {}, store);
    expect(data.has(STORAGE_KEY)).toBe(false);
    saveWidths('a', { x: 100 }, store);
    saveWidths('b', { x: 100 }, store);
    resetAllWidths('a', store);
    expect(loadWidths('a', store)).toEqual({});
    expect(loadWidths('b', store)).toEqual({ x: 100 });
  });
  it('corrupt or wrong-shaped data gives defaults', () => {
    const { store, data } = memoryStore();
    data.set(STORAGE_KEY, '{bad json');
    expect(loadWidths('nodes', store)).toEqual({});
    data.set(STORAGE_KEY, '[1]');
    expect(loadWidths('nodes', store)).toEqual({});
    saveWidths('nodes', { a: 100 }, store);
    expect(loadWidths('nodes', store)).toEqual({ a: 100 });
  });
  it('blocked storage neither throws on load nor on save', () => {
    const store = new SafeStorage(() => {
      throw new Error('blocked');
    });
    expect(loadWidths('nodes', store)).toEqual({});
    expect(() => saveWidths('nodes', { a: 100 }, store)).not.toThrow();
  });
  it('keeps the most recently saved 80 tables', () => {
    const { store } = memoryStore();
    for (let i = 0; i < MAX_TABLES + 5; i++) saveWidths(`t${i}`, { a: 100 }, store);
    expect(loadWidths('t0', store)).toEqual({});
    expect(loadWidths('t4', store)).toEqual({});
    expect(loadWidths('t5', store)).toEqual({ a: 100 });
    expect(loadWidths(`t${MAX_TABLES + 4}`, store)).toEqual({ a: 100 });
  });
});
