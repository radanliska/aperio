/**
 * Pure helpers of the "Indices and shards" section of the node detail: the list query and its
 * request parameters, the sort rules per view, and the route of the section.
 */
export type NodeShardsView = 'shards' | 'indices';

export interface NodeShardsListQuery {
  view: NodeShardsView;
  /** A server sort key of the view; the default order is by index name. */
  sort: string;
  dir: 'asc' | 'desc';
  /** Filter over the index name (text, or a pattern with `*`). */
  q: string;
  /** Shards view only: `started`, `initializing`, `relocating`, or empty for all. */
  state: '' | 'started' | 'initializing' | 'relocating';
  /** Shards view only: `primary`, `replica`, or empty for both. */
  copy: '' | 'primary' | 'replica';
}

export const SHARD_SORT_FIELDS: readonly string[] = ['index', 'shard', 'copy', 'state', 'docs', 'size'];
export const INDEX_SORT_FIELDS: readonly string[] = ['index', 'shards', 'primaries', 'replicas', 'size'];

export function emptyNodeShardsQuery(): NodeShardsListQuery {
  return { view: 'shards', sort: 'index', dir: 'asc', q: '', state: '', copy: '' };
}

/** Query-string parameters of `GET nodes/{name}/shards`; defaults are left out. */
export function nodeShardsParams(
  query: NodeShardsListQuery,
  offset: number,
  limit: number,
): Record<string, string | number | boolean | undefined> {
  const shards = query.view === 'shards';
  const fields = shards ? SHARD_SORT_FIELDS : INDEX_SORT_FIELDS;
  const sort = fields.includes(query.sort) ? query.sort : 'index';
  return {
    view: shards ? undefined : 'indices',
    offset,
    limit,
    sort: sort === 'index' ? undefined : sort,
    dir: sort === 'index' && query.dir === 'asc' ? undefined : query.dir,
    q: query.q.trim() || undefined,
    state: shards ? query.state || undefined : undefined,
    copy: shards ? query.copy || undefined : undefined,
  };
}

/** Sort state after a click on a header: the same column flips the direction; a text column starts ascending, a number column descending. */
export function nextNodeShardsSort(
  current: { sort: string; dir: 'asc' | 'desc' },
  field: string,
): { sort: string; dir: 'asc' | 'desc' } {
  if (current.sort === field) return { sort: field, dir: current.dir === 'asc' ? 'desc' : 'asc' };
  const numeric = ['docs', 'size', 'shards', 'primaries', 'replicas'].includes(field);
  return { sort: field, dir: numeric ? 'desc' : 'asc' };
}

/** Sections of the node detail, in the order of the tab strip; the first is the default. */
export const NODE_SECTIONS = [
  { id: 'overview', label: 'Overview' },
  { id: 'shards', label: 'Indices and shards' },
] as const;
export type NodeSection = (typeof NODE_SECTIONS)[number]['id'];

/** The section a route names; an unknown or missing name is the overview. */
export function nodeSectionOf(sub: string | undefined): NodeSection {
  return NODE_SECTIONS.some((s) => s.id === sub) ? (sub as NodeSection) : 'overview';
}

/** The route argument of a section: the overview has none (the plain node route). */
export function nodeSectionHashSub(section: NodeSection): string | undefined {
  return section === 'overview' ? undefined : section;
}
