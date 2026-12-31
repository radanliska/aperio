import { describe, expect, it } from 'vitest';

/**
 * Every `<VirtualTable>` names itself with a `tableId` (the key of its stored column widths), and no two tables share a
 * literal id. Source scan, like sortableHeaders.test.ts.
 */
const raw = import.meta.glob<string>('../**/*.svelte', { query: '?raw', import: 'default', eager: true });

describe('table ids', () => {
  const tags: { file: string; tag: string }[] = [];
  for (const [path, text] of Object.entries(raw)) {
    if (path.endsWith('/VirtualTable.svelte')) continue;
    for (const m of text.matchAll(/<VirtualTable\b[\s\S]*?(?<!=)>(?=\s|$)/g)) tags.push({ file: path, tag: m[0] });
  }

  it('finds the callers', () => {
    expect(tags.length).toBeGreaterThanOrEqual(14);
  });

  it('every caller has a tableId', () => {
    expect(tags.filter((t) => !/\btableId=/.test(t.tag)).map((t) => t.file)).toEqual([]);
  });

  it('literal ids are unique', () => {
    const ids = tags.map((t) => /\btableId="([^"]+)"/.exec(t.tag)?.[1]).filter((x): x is string => !!x);
    expect(ids.length).toBeGreaterThan(5);
    expect(ids.filter((id, i) => ids.indexOf(id) !== i)).toEqual([]);
  });
});
