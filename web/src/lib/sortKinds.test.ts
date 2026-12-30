import { describe, expect, it } from 'vitest';

/**
 * Audit of the column kinds of every table. A column header is written with `SortTh` (or the
 * virtual table's `Column`), and its kind (`number`, `bytes`, `duration`, `percent`, `version`,
 * `date`, default `text`) decides how its values compare (`lib/sorting.ts`). This test reads the
 * sources, lists every `SortTh` column with its kind, and fails for a column that sounds numeric
 * (a size, count, rate, percent, duration, age, version) but is declared as text, unless it is
 * in `TEXT_ON_PURPOSE` with the reason. Extend the allow-list with a reason, never with a guess.
 */
const raw = import.meta.glob<string>('../components/*.svelte', { query: '?raw', import: 'default', eager: true });
const sources = Object.entries(raw).map(([path, text]) => ({ file: path.slice(path.lastIndexOf('/') + 1), text }));

interface Col {
  file: string;
  key: string;
  label: string;
  kind: string;
  exempt: boolean;
}

function columns(): Col[] {
  const out: Col[] = [];
  for (const { file, text } of sources) {
    for (const m of text.matchAll(/<SortTh\b([^>]*?)\/?>/g)) {
      const attrs = m[1] ?? '';
      const colCall = /\.col\(\s*(?:'([^']*)'|"([^"]*)"|[^,)]*)(?:\s*,\s*'([a-z]+)')?/.exec(attrs);
      const key = /\bkey="([^"]*)"/.exec(attrs)?.[1] ?? /\bkey:\s*'([^']*)'/.exec(attrs)?.[1] ?? colCall?.[1] ?? colCall?.[2] ?? '';
      const kind = /\bkind="([a-z]+)"/.exec(attrs)?.[1] ?? /\bkind:\s*'([a-z]+)'/.exec(attrs)?.[1] ?? colCall?.[3] ?? 'text';
      const label = /\blabel="([^"]*)"/.exec(attrs)?.[1] ?? /\blabel=\{([^}]*)\}/.exec(attrs)?.[1] ?? '';
      out.push({ file, key, label, kind, exempt: /\bexempt\b/.test(attrs) });
    }
  }
  return out;
}

const KINDS = new Set(['text', 'number', 'bytes', 'duration', 'percent', 'version', 'date']);
const NUMERIC_WORD = /(^|[^a-z])(size|bytes|docs|count|shards?|rate|per_?s|percent|pct|duration|time|took|age|days|uptime|wait|version|total|used|free|heap|cpu|load|memory|rejections?|queue|segments|deleted|reclaim|position|offsets|progress|nodes|primaries|runs|threads|active|completed|retention|generation|indices|pri|rep)([^a-z]|$)/i;

/** `file:key` of a text column that really holds text although its name sounds numeric, with the reason. */
const TEXT_ON_PURPOSE: Record<string, string> = {
  'HotspotsPanel.svelte:kind': 'primary or replica, a word',
  'TasksPanel.svelte:description': 'free text',
  'SearchShapesPanel.svelte:indices': 'list of index names',
  'SearchShapesPanel.svelte:nodes': 'list of node names',
  'SearchShapesPanel.svelte:clients': 'list of client names',
  'SearchSlowlogPanel.svelte:indices': 'list of index names',
  'SearchSlowlogPanel.svelte:nodes': 'list of node names',
  'MasterQueuePanel.svelte:priority': 'sorts by the rank of the priority word, starts ascending (URGENT first)',
  'MasterQueuePanel.svelte:executing': 'yes or no',
  'AnalysisResult.svelte:type': 'token type word',
  'ForceMergeRunning.svelte:phase': 'phase word',
  'ForceMergeIndices.svelte:verdict': 'sorts by the rank of the verdict word',
  'IndexAliasesPanel.svelte:index_routing': 'a routing value, text',
  'IndexAliasesPanel.svelte:search_routing': 'a routing value, text',
  'IndexAliasesPanel.svelte:hidden': 'yes or no',
  'IndexAliasesPanel.svelte:write': 'yes or no',
  'NodeDetail.svelte:pool': 'thread pool name',
  'NodeDetail.svelte:collector': 'collector name',
  'SearchSlowlogThresholds.svelte:key': 'setting name',
  'SearchSlowlogThresholds.svelte:example': 'example text',
  'SearchInspectorPanel.svelte:shard': 'index[shard] label, text',
  'ProfileTree.svelte:breakdown': 'text summary of a breakdown',
};

describe('column kinds of every table', () => {
  const cols = columns();

  it('finds the headers', () => {
    expect(cols.length).toBeGreaterThan(150);
  });

  it('declares only known kinds', () => {
    expect(cols.filter((c) => !KINDS.has(c.kind)).map((c) => `${c.file}:${c.key}=${c.kind}`)).toEqual([]);
  });

  it('declares no numeric-sounding column as text', () => {
    const bad = cols
      .filter((c) => !c.exempt && c.kind === 'text' && c.key !== '' && NUMERIC_WORD.test(c.key))
      .map((c) => `${c.file}:${c.key}`)
      .filter((id) => !(id in TEXT_ON_PURPOSE));
    expect(bad, 'declare the kind (ts.col(key, "bytes")) or add it to TEXT_ON_PURPOSE with the reason').toEqual([]);
  });

  it('keeps no stale allow-list entry', () => {
    const seen = new Set(cols.filter((c) => c.kind === 'text').map((c) => `${c.file}:${c.key}`));
    expect(Object.keys(TEXT_ON_PURPOSE).filter((id) => !seen.has(id))).toEqual([]);
  });
});
