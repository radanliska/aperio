// The text of the filter field of every table: the placeholder and the hint list the columns the
// server searches (see `crates/ap-es/src/search.rs`). One place, so a page cannot promise columns
// it does not search.

export type FilterPage =
  | 'nodes'
  | 'indices'
  | 'grid'
  | 'dataStreams'
  | 'aliases'
  | 'templatesComposable'
  | 'templatesComponent'
  | 'templatesLegacy'
  | 'snapshots'
  | 'ilmPolicies'
  | 'slmPolicies'
  | 'ilmIndices'
  | 'nodeShards'
  | 'planned'
  | 'active'
  | 'rates'
  | 'searchStats'
  | 'forceMerge';

const INDEX_COLUMNS = 'name, UUID, health, status, primaries, replicas, docs, size, primary size, created, rates';

/** The columns a page's filter searches, as the headers name them. */
export const FILTER_COLUMNS: Record<FilterPage, string> = {
  nodes: 'name, IP, zone and other attributes, roles, master, heap, RAM, CPU, load, indexing and search rate, network traffic, disk, time to watermark, disk full in, shards, version, uptime',
  indices: INDEX_COLUMNS,
  grid: INDEX_COLUMNS,
  dataStreams: 'name, status, generation, indices, size, docs, rates, template, retention, last write',
  aliases: 'alias, index, filter, routing, write index, hidden',
  templatesComposable: 'name, index patterns, priority, components, data stream, version, metadata, overlaps',
  templatesComponent: 'name, version, metadata, used by',
  templatesLegacy: 'name, index patterns, order, version',
  snapshots: 'name, state, start, duration, indices, shards',
  ilmPolicies: 'name, phases, retention, indices, data size, data streams, templates, version, modified',
  slmPolicies: 'name, schedule, snapshot name pattern, repository, indices, retention, last success, last failure and its reason, next run, snapshot being taken, snapshot counts, version, modified',
  ilmIndices: 'index, policy, phase, action, step, age, docs, sizes, failed, reason',
  nodeShards: 'index, shard, type, state, docs, size, relocating to',
  planned: 'index, shard, from, to, size, primary or replica (the reason a move has not started is worked out per row in the browser and is not searched)',
  active: 'index, shard, why, stage, from, to, bytes, files, elapsed, estimate',
  rates: 'name and every rate shown',
  searchStats: 'name and every figure shown',
  forceMerge: 'every column of the index table, and why an index is skipped',
};

/** What a filter word can be, the same on every page. */
export const FILTER_RULES =
  'Type several words and a row must match all of them, in any order. A word is part of any value in the row, upper or lower case. A word with * is a pattern that must match a whole value, for example logs-* or 10.0.*. Sizes can be typed as they show (1.5 GB), dates as 2026-03-01, and a flag by the name of its column (master).';

/** The placeholder starts with "Filter by name" (or the row names of the page): it searches the other columns too. */
export function filterPlaceholder(page: FilterPage): string {
  const rows = page === 'planned' || page === 'active' ? 'index, node' : 'name';
  return `Filter by ${rows}, or any column (text, or a pattern with *)`;
}

/** The hint next to the field: the columns of the page, then the rules. */
export function filterHint(page: FilterPage): string {
  return `Searches every column of this table: ${FILTER_COLUMNS[page]}. ${FILTER_RULES}`;
}

export const FILTER_HINT_LABEL = 'About the filter';
