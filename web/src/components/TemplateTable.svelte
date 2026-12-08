<script lang="ts">
  import { FILTER_HINT_LABEL, filterHint, filterPlaceholder } from '../lib/filterText';
  // One paged, searchable, sortable list of templates (one kind), with the row actions.
  import { untrack } from 'svelte';
  import type { TemplateRow } from '../api-types/TemplateRow';
  import type { TemplateWindow } from '../api-types/TemplateWindow';
  import { access } from '../lib/access.svelte';
  import { api } from '../lib/api';
  import type { ClusterContext } from '../lib/cluster.svelte';
  import type { SortState } from '../lib/sorting';
  import { formatInt } from '../lib/format';
  import { hiddenCount, templateParams, type TemplateKind, type TemplateListQuery } from '../lib/templates';
  import { WindowedList } from '../lib/windowed.svelte';
  import Hint from './Hint.svelte';
  import VirtualTable, { type Column } from './VirtualTable.svelte';

  const TEMPLATE_PAGE = { composable: 'templatesComposable', component: 'templatesComponent', legacy: 'templatesLegacy' } as const;

  const TEXT = {
    search: 'Filter templates',
    count: (matched: number, total: number) =>
      `${formatInt(matched)}${matched !== total ? ` of ${formatInt(total)}` : ''} ${total === 1 ? 'template' : 'templates'}`,
    asOf: (time: string) => `as of ${time}`,
    asOfTitle: 'Elasticsearch is asked at most every 5 seconds',
    empty: {
      composable: 'This cluster has no composable index templates yet.',
      component: 'This cluster has no component templates yet.',
      legacy: 'This cluster has no legacy templates.',
    },
    emptySearch: 'No template matches the filter.',
    table: {
      composable: 'Composable index templates',
      component: 'Component templates',
      legacy: 'Legacy templates',
    },
    columns: {
      name: 'Name',
      patterns: 'Index patterns',
      priority: 'Priority',
      order: 'Order',
      composed_of: 'Composed of',
      data_stream: 'Data stream',
      version: 'Version',
      meta: '_meta',
      overlaps: 'Overlaps',
      used_by: 'Used by',
      actions: 'Actions',
    },
    legend: {
      priority:
        'When several templates match a new index name, only the one with the highest priority applies; the others are ignored. Two templates with overlapping patterns may not share a priority. A missing priority counts as 0.',
      composed_of:
        'The component templates this template is built from, in order. Later components override earlier ones, and the template’s own settings, mappings, and aliases override them all.',
      data_stream: 'Yes when the template creates data streams (append-only time series) instead of plain indices.',
      meta: 'A free-form object kept with the template: owner, description, anything. Elasticsearch ignores it.',
      overlaps:
        'Other composable templates whose index patterns overlap this one (an approximation; it can miss patterns like log* against *-metrics). The one with the higher priority wins.',
      labels: {
        priority: 'About the priority',
        composed_of: 'About composed of',
        data_stream: 'About data streams',
        meta: 'About _meta',
        overlaps: 'About overlaps',
      },
    },
    yes: 'yes',
    none: '–',
    more: (n: number) => `+${n} more`,
    view: 'View',
    edit: 'Edit',
    clone: 'Clone',
    delete: 'Delete',
    viewTitle: (n: string) => `View ${n}`,
    editTitle: (n: string) => `Edit ${n}`,
    cloneTitle: (n: string) => `Clone ${n} under a new name`,
    deleteTitle: (n: string) => `Delete ${n}`,
    legacyNote:
      'Legacy templates are read-only here. They only apply to a new index when no composable template matches its name. To replace one, create a composable template with the same index patterns and then delete the legacy one with the REST console.',
  };

  interface Props {
    ctx: ClusterContext;
    kind: TemplateKind;
    query: TemplateListQuery;
    /** Changes after a write: the list is fetched again. */
    refreshKey: number;
    onview: (name: string) => void;
    onedit: (name: string) => void;
    onclone: (name: string) => void;
    ondelete: (row: TemplateRow) => void;
  }

  // The sentence that explains these buttons is next to the create buttons of the screen (same id).
  const gate = $derived(access.gate('templates.write'));

  let { ctx, kind, query = $bindable(), refreshKey, onview, onedit, onclone, ondelete }: Props = $props();

  const apiBase = untrack(() => ctx.apiBase);
  const kindNow = untrack(() => kind);
  let takenAt = $state<number | null>(null);

  const list = new WindowedList<TemplateRow, TemplateListQuery>({
    query: untrack(() => ({ ...query })),
    fetchPage: async (q, offset, limit, signal) => {
      const w = await api.get<TemplateWindow>(`${apiBase}/templates/${kindNow}`, templateParams(q, offset, limit), signal);
      if (!signal.aborted) takenAt = w.taken_at;
      return w;
    },
  });

  let unregister: (() => void) | undefined;
  $effect(() => {
    untrack(() => {
      unregister = ctx.register(list, []);
      list.ensureRange(0, 0);
    });
    return () => {
      unregister?.();
      list.destroy();
    };
  });

  $effect(() => {
    const ms = ctx.refreshMs;
    if (ms <= 0 || ctx.live.connection !== 'live') return;
    const id = setInterval(() => {
      if (!document.hidden) list.refresh();
    }, ms);
    return () => clearInterval(id);
  });

  $effect(() => {
    const q = { ...query };
    untrack(() => {
      list.setQuery(q, q.q !== list.query.q ? 250 : 0);
      list.ensureRange(0, 0);
    });
  });

  let seenRefresh = untrack(() => refreshKey);
  $effect(() => {
    const key = refreshKey;
    if (key !== seenRefresh) {
      seenRefresh = key;
      untrack(() => list.refresh());
    }
  });

  const columns = $derived.by((): Column[] => {
    if (kind === 'composable') {
      return [
        { key: 'name', label: TEXT.columns.name, sort: 'name', width: 'minmax(170px, 1.4fr)' },
        { key: 'patterns', label: TEXT.columns.patterns, sort: 'index_patterns', width: 'minmax(150px, 1.2fr)' },
        { key: 'priority', label: TEXT.columns.priority, sort: 'priority', width: '84px', align: 'right' },
        { key: 'composed_of', label: TEXT.columns.composed_of, sort: 'composed_of', width: 'minmax(150px, 1.2fr)' },
        { key: 'data_stream', label: TEXT.columns.data_stream, sort: 'data_stream', width: '104px' },
        { key: 'version', label: TEXT.columns.version, sort: 'version', width: '84px', align: 'right' },
        { key: 'meta', label: TEXT.columns.meta, sort: 'has_meta', width: '72px' },
        { key: 'overlaps', label: TEXT.columns.overlaps, sort: 'overlaps', width: '110px' },
        { key: 'actions', label: TEXT.columns.actions, exempt: 'Buttons that act on one row, not data', width: '250px' },
      ];
    }
    if (kind === 'component') {
      return [
        { key: 'name', label: TEXT.columns.name, sort: 'name', width: 'minmax(200px, 1.6fr)' },
        { key: 'version', label: TEXT.columns.version, sort: 'version', width: '84px', align: 'right' },
        { key: 'meta', label: TEXT.columns.meta, sort: 'has_meta', width: '72px' },
        { key: 'used_by', label: TEXT.columns.used_by, sort: 'used_by', width: 'minmax(220px, 2fr)' },
        { key: 'actions', label: TEXT.columns.actions, exempt: 'Buttons that act on one row, not data', width: '250px' },
      ];
    }
    return [
      { key: 'name', label: TEXT.columns.name, sort: 'name', width: 'minmax(200px, 1.6fr)' },
      { key: 'patterns', label: TEXT.columns.patterns, sort: 'index_patterns', width: 'minmax(220px, 2fr)' },
      { key: 'order', label: TEXT.columns.order, sort: 'order', width: '84px', align: 'right' },
      { key: 'version', label: TEXT.columns.version, sort: 'version', width: '84px', align: 'right' },
      { key: 'actions', label: TEXT.columns.actions, exempt: 'Buttons that act on one row, not data', width: '100px' },
    ];
  });
  const minWidth = $derived(kind === 'composable' ? 1100 : kind === 'component' ? 780 : 620);

  const onsort = (next: SortState) => Object.assign(query, next);

  const matched = $derived(list.matched);
  const countText = $derived(matched === null ? ' ' : TEXT.count(matched, list.total));
  const asOf = $derived(takenAt === null ? '' : new Date(takenAt).toLocaleTimeString([], { hour12: false }));
  const emptyText = $derived(query.q.trim() === '' ? TEXT.empty[kind] : TEXT.emptySearch);

  function names(shown: readonly string[], count: number): string {
    const more = hiddenCount(shown, count);
    return more > 0 ? `${shown.join(', ')} ${TEXT.more(more)}` : shown.join(', ');
  }
</script>

<div class="bar">
  <label class="search">
    <span class="sr">{TEXT.search}</span>
    <input
      type="search"
      placeholder={filterPlaceholder(TEMPLATE_PAGE[kind])}
      bind:value={query.q}
      autocomplete="off"
      spellcheck="false"
      data-testid="tpl-search"
    />
  </label>
  <Hint text={filterHint(TEMPLATE_PAGE[kind])} label={FILTER_HINT_LABEL} />
  <span class="count" role="status" aria-live="polite" data-testid="tpl-count">{countText}</span>
  {#if asOf}<span class="asof" title={TEXT.asOfTitle}>{TEXT.asOf(asOf)}</span>{/if}
</div>
{#if kind === 'composable'}
  <div class="legend" data-testid="tpl-legend">
    <span>{TEXT.columns.priority}<Hint text={TEXT.legend.priority} label={TEXT.legend.labels.priority} /></span>
    <span>{TEXT.columns.composed_of}<Hint text={TEXT.legend.composed_of} label={TEXT.legend.labels.composed_of} /></span>
    <span>{TEXT.columns.data_stream}<Hint text={TEXT.legend.data_stream} label={TEXT.legend.labels.data_stream} /></span>
    <span>{TEXT.columns.meta}<Hint text={TEXT.legend.meta} label={TEXT.legend.labels.meta} /></span>
    <span>{TEXT.columns.overlaps}<Hint text={TEXT.legend.overlaps} label={TEXT.legend.labels.overlaps} /></span>
  </div>
{:else if kind === 'legacy'}
  <p class="note" data-testid="tpl-legacy-note">{TEXT.legacyNote}</p>
{/if}

<VirtualTable {list} {columns} sort={query.sort} dir={query.dir} {onsort} label={TEXT.table[kind]} {minWidth} {emptyText}>
  {#snippet cell(row: TemplateRow, col: Column)}
    {#if col.key === 'name'}
      <span class="mono strong" title={row.name}>{row.name}</span>
    {:else if col.key === 'patterns'}
      <span class="mono" title={row.index_patterns.join(', ')}>{row.index_patterns.join(', ') || TEXT.none}</span>
    {:else if col.key === 'priority'}
      <span class:muted={row.priority === null}>{row.priority ?? TEXT.none}</span>
    {:else if col.key === 'order'}
      <span class:muted={row.order === null}>{row.order ?? TEXT.none}</span>
    {:else if col.key === 'composed_of'}
      <span class="mono" title={row.composed_of.join(', ')}>{row.composed_of.join(', ') || TEXT.none}</span>
    {:else if col.key === 'data_stream'}
      <span class:muted={!row.data_stream}>{row.data_stream ? TEXT.yes : TEXT.none}</span>
    {:else if col.key === 'version'}
      <span class:muted={row.version === null}>{row.version ?? TEXT.none}</span>
    {:else if col.key === 'meta'}
      <span class:muted={!row.has_meta}>{row.has_meta ? TEXT.yes : TEXT.none}</span>
    {:else if col.key === 'overlaps'}
      <span class:muted={row.overlaps_count === 0} title={names(row.overlaps, row.overlaps_count)}>{row.overlaps_count || TEXT.none}</span>
    {:else if col.key === 'used_by'}
      <span class="mono" class:muted={row.used_by_count === 0} title={names(row.used_by, row.used_by_count)}>
        {row.used_by_count === 0 ? TEXT.none : names(row.used_by, row.used_by_count)}
      </span>
    {:else}
      <span class="acts">
        <button type="button" class="mini" title={TEXT.viewTitle(row.name)} onclick={() => onview(row.name)} data-testid="tpl-view">{TEXT.view}</button>
        {#if kind !== 'legacy'}
          <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.editTitle(row.name)} onclick={() => onedit(row.name)} data-testid="tpl-edit">{TEXT.edit}</button>
          <button type="button" class="mini" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.cloneTitle(row.name)} onclick={() => onclone(row.name)} data-testid="tpl-clone">{TEXT.clone}</button>
          <button type="button" class="mini danger" disabled={gate.disabled} aria-describedby={gate.describedby} title={gate.reason ?? TEXT.deleteTitle(row.name)} onclick={() => ondelete(row)} data-testid="tpl-delete">{TEXT.delete}</button>
        {/if}
      </span>
    {/if}
  {/snippet}
</VirtualTable>

<style>
  .bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 16px 6px;
    flex-wrap: wrap;
  }
  .search input {
    width: 400px;
    max-width: 100%;
  }
  .count {
    margin-left: auto;
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }
  .asof {
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .legend {
    display: flex;
    gap: 16px;
    flex-wrap: wrap;
    padding: 0 16px 6px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .note {
    margin: 0;
    padding: 0 16px 8px;
    color: var(--text-muted);
    font-size: 13px;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12.5px;
  }
  .strong {
    font-weight: 600;
  }
  .muted {
    color: var(--text-muted);
  }
  .acts {
    display: inline-flex;
    gap: 6px;
  }
  .mini {
    padding: 0 8px;
    font-size: 12px;
    line-height: 20px;
  }
  .mini.danger {
    color: var(--error);
    border-color: color-mix(in srgb, var(--error) 50%, var(--border));
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
