import { describe, expect, it } from 'vitest';

/**
 * Every plain `<table>` is either resizable (`use:resizableTable={{ id }}`) or says why not
 * (`data-resize-exempt="reason"`), and the literal ids are unique. Source scan, like tableIds.test.ts.
 */
const raw = import.meta.glob<string>('../**/*.svelte', { query: '?raw', import: 'default', eager: true });

describe('resizable plain tables', () => {
  const tags: { file: string; tag: string }[] = [];
  for (const [path, text] of Object.entries(raw)) {
    if (path.endsWith('/SortTh.svelte')) continue;
    for (const m of text.matchAll(/<table(?=[\s>])[\s\S]*?(?<!=)>(?=\s|$)/g)) tags.push({ file: path, tag: m[0] });
  }

  it('finds the tables', () => {
    expect(tags.length).toBeGreaterThan(30);
  });

  it('every table is resizable or exempt with a reason', () => {
    const bad = tags.filter((t) => !/use:resizableTable=/.test(t.tag) && !/data-resize-exempt="[^"]{8,}"/.test(t.tag));
    expect(bad.map((t) => t.file)).toEqual([]);
  });

  it('literal ids are unique', () => {
    const ids = tags.map((t) => /use:resizableTable=\{\{\s*id:\s*'([^']+)'/.exec(t.tag)?.[1]).filter((x): x is string => !!x);
    expect(ids.length).toBeGreaterThan(10);
    expect(ids.filter((id, i) => ids.indexOf(id) !== i)).toEqual([]);
  });
});
