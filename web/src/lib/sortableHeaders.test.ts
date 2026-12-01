import { describe, expect, it } from 'vitest';

/**
 * Every table is sortable by each of its columns (CONTRIBUTING.md, "Tables"). The rule is kept by
 * construction: a column header is written with `SortTh.svelte` (sortable, or `exempt` with a
 * reason), never as a raw `<th>`, and the one component that draws the headers of the virtualized
 * tables (`VirtualTable.svelte`) is the only other place that writes `role="columnheader"`.
 * This test reads the sources and fails for a table that bypasses the shared header; the
 * Playwright spec `sortable-headers` checks the rendered result of every screen.
 */
const raw = import.meta.glob<string>('../components/*.svelte', { query: '?raw', import: 'default', eager: true });
const sources = new Map<string, string>(Object.entries(raw).map(([path, text]) => [path.slice(path.lastIndexOf('/') + 1), text]));
const files = [...sources.keys()];
const source = (f: string): string => sources.get(f) ?? '';

describe('sortable table headers', () => {
  it('finds the component sources', () => {
    expect(files.length).toBeGreaterThan(100);
  });

  it('no component writes a raw column <th> (row headers, scope="row", are fine)', () => {
    const offenders = files.filter((f) => f !== 'SortTh.svelte' && /<th(?![^>]*scope="row")[\s>]/.test(source(f)));
    expect(offenders, 'use <SortTh label=... {...ts.col(key)} /> or <SortTh label=... exempt="reason" />').toEqual([]);
  });

  it('only the virtual table draws its own column headers, and it sets aria-sort', () => {
    const offenders = files.filter((f) => f !== 'VirtualTable.svelte' && /role="columnheader"/.test(source(f)));
    expect(offenders).toEqual([]);
    const vt = source('VirtualTable.svelte');
    expect(vt).toMatch(/role="columnheader"[^>]*aria-sort=/);
  });

  it('every exemption gives a reason', () => {
    for (const f of files) {
      const text = source(f);
      for (const m of text.matchAll(/<SortTh\b[^>]*\bexempt(?:=(\{[^}]*\}|"[^"]*"))?/g)) {
        expect(m[1] ?? '', `${f}: an exempt header needs a reason`).not.toMatch(/^(""|\{''\}|\{""\})$/);
        expect(m[1], `${f}: exempt without a value`).toBeDefined();
      }
    }
  });
});
