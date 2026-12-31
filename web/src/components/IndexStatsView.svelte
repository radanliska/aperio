<script lang="ts">
  import type { IndexStats } from '../api-types/IndexStats';
  import type { StatsGroup } from '../api-types/StatsGroup';
  import { EM_DASH, formatBytes, formatInt } from '../lib/format';
  import { TableSort } from '../lib/tablesort.svelte';
  import { formatDuration } from '../lib/units';
  import SortTh from './SortTh.svelte';

  let { stats }: { stats: IndexStats } = $props();

  type Fmt = 'int' | 'bytes' | 'ms';
  interface Metric {
    label: string;
    fmt: Fmt;
    get: (g: StatsGroup) => number | null | undefined;
  }
  interface Group {
    title: string;
    metrics: Metric[];
  }

  const groups: Group[] = [
    {
      title: 'Documents and storage',
      metrics: [
        { label: 'Documents', fmt: 'int', get: (g) => g.docs?.count },
        { label: 'Deleted documents', fmt: 'int', get: (g) => g.docs?.deleted },
        { label: 'Store size', fmt: 'bytes', get: (g) => g.store?.size_in_bytes },
      ],
    },
    {
      title: 'Indexing',
      metrics: [
        { label: 'Index operations', fmt: 'int', get: (g) => g.indexing?.index_total },
        { label: 'Index time', fmt: 'ms', get: (g) => g.indexing?.index_time_in_millis },
        { label: 'Current indexing', fmt: 'int', get: (g) => g.indexing?.index_current },
        { label: 'Failed index operations', fmt: 'int', get: (g) => g.indexing?.index_failed },
        { label: 'Delete operations', fmt: 'int', get: (g) => g.indexing?.delete_total },
        { label: 'Delete time', fmt: 'ms', get: (g) => g.indexing?.delete_time_in_millis },
      ],
    },
    {
      title: 'Search',
      metrics: [
        { label: 'Open contexts', fmt: 'int', get: (g) => g.search?.open_contexts },
        { label: 'Queries', fmt: 'int', get: (g) => g.search?.query_total },
        { label: 'Query time', fmt: 'ms', get: (g) => g.search?.query_time_in_millis },
        { label: 'Current queries', fmt: 'int', get: (g) => g.search?.query_current },
        { label: 'Fetches', fmt: 'int', get: (g) => g.search?.fetch_total },
        { label: 'Fetch time', fmt: 'ms', get: (g) => g.search?.fetch_time_in_millis },
        { label: 'Scrolls', fmt: 'int', get: (g) => g.search?.scroll_total },
        { label: 'Scroll time', fmt: 'ms', get: (g) => g.search?.scroll_time_in_millis },
      ],
    },
    {
      title: 'Get',
      metrics: [
        { label: 'Get operations', fmt: 'int', get: (g) => g.get?.total },
        { label: 'Get time', fmt: 'ms', get: (g) => g.get?.time_in_millis },
        { label: 'Found', fmt: 'int', get: (g) => g.get?.exists_total },
        { label: 'Missing', fmt: 'int', get: (g) => g.get?.missing_total },
      ],
    },
    {
      title: 'Segments and merges',
      metrics: [
        { label: 'Segments', fmt: 'int', get: (g) => g.segments?.count },
        { label: 'Segment memory', fmt: 'bytes', get: (g) => g.segments?.memory_in_bytes },
        { label: 'Merges running', fmt: 'int', get: (g) => g.merges?.current },
        { label: 'Merges total', fmt: 'int', get: (g) => g.merges?.total },
        { label: 'Merge time', fmt: 'ms', get: (g) => g.merges?.total_time_in_millis },
        { label: 'Merged documents', fmt: 'int', get: (g) => g.merges?.total_docs },
        { label: 'Merged size', fmt: 'bytes', get: (g) => g.merges?.total_size_in_bytes },
      ],
    },
    {
      title: 'Refresh and flush',
      metrics: [
        { label: 'Refreshes', fmt: 'int', get: (g) => g.refresh?.total },
        { label: 'Refresh time', fmt: 'ms', get: (g) => g.refresh?.total_time_in_millis },
        { label: 'Flushes', fmt: 'int', get: (g) => g.flush?.total },
        { label: 'Flush time', fmt: 'ms', get: (g) => g.flush?.total_time_in_millis },
      ],
    },
  ];

  function show(v: number | null | undefined, fmt: Fmt): string {
    if (v === null || v === undefined) return EM_DASH;
    return fmt === 'bytes' ? formatBytes(v) : fmt === 'ms' ? formatDuration(v) : formatInt(v);
  }

  // Rows where ES reported nothing for either group (for example ES 9 has no segment memory) are left out.
  // The metrics come in a meaningful order; a click on a header sorts every group by that column.
  const ts = new TableSort({ sort: '', dir: 'asc' });
  const visible = $derived(
    groups
      .map((g) => ({
        title: g.title,
        metrics: g.metrics.filter((m) => m.get(stats.primaries) != null || m.get(stats.total) != null),
      }))
      .filter((g) => g.metrics.length > 0),
  );

  const headline = $derived([
    { label: 'Documents', value: show(stats.primaries.docs?.count, 'int'), sub: 'primaries' },
    { label: 'Primary store', value: show(stats.primaries.store?.size_in_bytes, 'bytes'), sub: 'primaries only' },
    { label: 'Total store', value: show(stats.total.store?.size_in_bytes, 'bytes'), sub: 'with replicas' },
    { label: 'Segments', value: show(stats.total.segments?.count, 'int'), sub: 'total' },
  ]);
</script>

<div class="stats">
  <div class="headline">
    {#each headline as h (h.label)}
      <div class="tile">
        <div class="tl">{h.label}</div>
        <div class="tv">{h.value}</div>
        <div class="ts">{h.sub}</div>
      </div>
    {/each}
  </div>

  <div class="groups">
    {#each visible as g (g.title)}
      <section>
        <h3>{g.title}</h3>
        <table data-resize-exempt="dialog, drawer, popup or nested table">
          <thead>
            <tr>
              <SortTh label="Metric" {...ts.col('metric')} />
              <SortTh label="Primaries" {...ts.col('primaries', 'number')} />
              <SortTh label="Total" {...ts.col('total', 'number')} />
            </tr>
          </thead>
          <tbody>
            {#each ts.apply(g.metrics, (m, k) => (k === 'metric' ? m.label : m.get(k === 'primaries' ? stats.primaries : stats.total) ?? null)) as m (m.label)}
              <tr>
                <th scope="row">{m.label}</th>
                <td class="num">{show(m.get(stats.primaries), m.fmt)}</td>
                <td class="num">{show(m.get(stats.total), m.fmt)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>
    {/each}
  </div>
  <p class="note">Primaries count the primary shards only; Total includes replicas. Counters are totals since the shards started.</p>
</div>

<style>
  .stats {
    padding: 12px 16px 24px;
    overflow: auto;
    flex: 1;
    min-height: 0;
  }
  .headline {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(170px, 1fr));
    gap: 12px;
    margin-bottom: 16px;
  }
  .tile {
    padding: 10px 14px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
  }
  .tl {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
    font-weight: 600;
  }
  .tv {
    font-size: 22px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .ts {
    font-size: 12px;
    color: var(--text-muted);
  }
  .groups {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(380px, 1fr));
    gap: 16px;
    align-items: start;
  }
  section {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    overflow: hidden;
  }
  h3 {
    margin: 0;
    padding: 8px 12px;
    font-size: 13px;
    background: var(--surface-2);
    border-bottom: 1px solid var(--border);
  }
  table {
    width: 100%;
    border-collapse: collapse;
  }
  table :global(th),
  td {
    padding: 4px 12px;
    text-align: left;
    font-weight: normal;
    border-bottom: 1px solid var(--row-border);
  }
  table :global(thead th) {
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.03em;
    color: var(--text-muted);
    font-weight: 600;
  }
  tbody tr:last-child th,
  tbody tr:last-child td {
    border-bottom: none;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .note {
    color: var(--text-muted);
    margin: 16px 0 0;
    font-size: 12.5px;
  }
</style>
