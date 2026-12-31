/**
 * Cross-links: a name shown in a table opens the detail of that item. This is the ONE place that
 * knows the route of each kind (`EntityLink.svelte` renders it as a plain `<a href>`, so Back, a
 * middle click and the keyboard work and no request is made to draw the link). Views never build
 * these routes by hand: `entityLinks.test.ts` fails for a hand-built detail route and for a table
 * with a name column that is not in `NAME_COLUMN_TARGETS`.
 */
import { clusterHash } from './route';

/** What a name can point at, and where each kind opens. */
export type EntityKind = 'index' | 'node' | 'datastream' | 'ilm-policy' | 'template';

/** The detail route of each kind: the tab and what the argument carries. */
export const ENTITY_ROUTES: Record<EntityKind, { tab: string; note: string }> = {
  index: { tab: 'index', note: 'Index detail (`#/c/<cluster>/index/<name>`, optional section such as `shards` or `settings`).' },
  node: { tab: 'node', note: 'Node detail (`#/c/<cluster>/node/<name>`).' },
  datastream: { tab: 'datastreams', note: 'Data stream detail (`#/c/<cluster>/datastreams/<name>`).' },
  'ilm-policy': { tab: 'ilm', note: 'ILM > Policies with the policy opened for viewing (`#/c/<cluster>/ilm/view:<name>`).' },
  template: { tab: 'templates', note: 'Data > Templates with the composable template opened in the editor (`#/c/<cluster>/templates/composable:<name>`).' },
};

/** The ILM route argument that opens the policy `name` for viewing. */
export const ilmViewArg = (name: string): string => `view:${name}`;

/** The hash route of the detail of `name`, with every part URL-encoded. `sub` names a section of an index or node detail. */
export function entityHref(cluster: string, kind: EntityKind, name: string, sub?: string): string {
  switch (kind) {
    case 'index':
    case 'node':
      return clusterHash(cluster, kind, name, sub);
    case 'datastream':
      return clusterHash(cluster, 'datastreams', name, sub);
    case 'ilm-policy':
      return clusterHash(cluster, 'ilm', ilmViewArg(name));
    case 'template':
      return clusterHash(cluster, 'templates', `composable:${name}`);
  }
}

/**
 * Every table column that shows a name of something, with where the name leads: a kind (the
 * column renders an `EntityLink` of that kind, or a link that uses `entityHref`) or `{ none: reason }`
 * for a name that has no detail screen of its own (or that IS the detail already). Key:
 * `<Component file>:<column key>`. A new table with a name column adds its line here.
 */
export const NAME_COLUMN_TARGETS: Record<string, EntityKind | { none: string }> = {
  'AliasesView.svelte:alias': { none: 'an alias has no detail screen; its row edits in place' },
  'AliasesView.svelte:index': 'index',
  'AllocationView.svelte:desired': 'node',
  'AllocationView.svelte:index': 'index',
  'AllocationView.svelte:node': 'node',
  'DataStreamDetailView.svelte:name': 'index',
  'DataStreamDetailView.svelte:policy': 'ilm-policy',
  'DataStreamTable.svelte:indices': { none: 'a number of items, not a name' },
  'DataStreamTable.svelte:name': 'datastream',
  'DataStreamTable.svelte:template': 'template',
  'ForceMergeIndices.svelte:index': 'index',
  'ForceMergeRunning.svelte:index': 'index',
  'HotspotsPanel.svelte:index': 'index',
  'HotspotsPanel.svelte:node': 'node',
  'IlmBulkDialog.svelte:index': { none: 'a preview of the indices a bulk change touches, inside the dialog' },
  'IlmBulkDialog.svelte:indices': { none: 'a number of items, not a name' },
  'IlmBulkDialog.svelte:policy': { none: 'a preview inside the dialog; the policy is the one being changed' },
  'IlmBulkDialog.svelte:stream': { none: 'a preview of the data streams a bulk change touches, inside the dialog' },
  'IlmIndices.svelte:index': { none: 'opens the ILM drawer of the index in place (the drawer links to the index detail)' },
  'IlmIndices.svelte:policy': 'ilm-policy',
  'IlmPolicies.svelte:indices': { none: 'a count that links to the indices of the policy' },
  'IlmPolicies.svelte:name': { none: 'opens the policy in place (the same view an ilm-policy link opens)' },
  'IndexAliasesPanel.svelte:alias': { none: 'an alias has no detail screen; the link leads to the aliases list' },
  'IndexingPressurePanel.svelte:node': 'node',
  'IndicesView.svelte:name': 'index',
  'NodeShards.svelte:index': 'index',
  'NodeShards.svelte:target': 'node',
  'NodesView.svelte:name': 'node',
  'ProfileTree.svelte:node': { none: 'a node of a query plan, not an Elasticsearch node' },
  'RatesPanel.svelte:name': 'index',
  'RelocationActive.svelte:from': 'node',
  'RelocationActive.svelte:index': { none: 'opens the move panel in place (it links to the index)' },
  'RelocationActive.svelte:to': 'node',
  'RelocationPlanned.svelte:from': 'node',
  'RelocationPlanned.svelte:index': { none: 'opens the move panel in place (it links to the index)' },
  'RelocationPlanned.svelte:to': 'node',
  'RepositoriesPanel.svelte:name': { none: 'opens the snapshots of the repository in place (no route of its own yet)' },
  'SlmPolicies.svelte:indices': { none: 'index name patterns, not the name of one index' },
  'SlmPolicies.svelte:name': { none: 'a snapshot lifecycle policy has no detail screen; its row opens in place' },
  'SlmPolicies.svelte:repository': { none: 'a repository has no route of its own yet' },
  'RunningPanel.svelte:node': 'node',
  'SearchIndexStatsPanel.svelte:index': 'index',
  'SearchIndexStatsPanel.svelte:node': 'node',
  'SearchInspectorPanel.svelte:node': { none: 'the panel has no cluster context to build the link with' },
  'SearchShapesPanel.svelte:indices': { none: 'a list of names in one cell' },
  'SearchShapesPanel.svelte:nodes': { none: 'a list of names in one cell' },
  'SearchSlowlogPanel.svelte:indices': { none: 'a list of names in one cell' },
  'SearchSlowlogPanel.svelte:nodes': { none: 'a list of names in one cell' },
  'ShardPanel.svelte:node': 'node',
  'SnapshotRestoreDialog.svelte:target': { none: 'the name of an index the restore creates; it may not exist yet' },
  'SnapshotsPanel.svelte:indices': { none: 'a number of items, not a name' },
  'SnapshotsPanel.svelte:name': { none: 'opens the snapshot in place (no route of its own yet)' },
  'SummaryStrip.svelte:indices': { none: 'not a table: the counters of the strip link to the lists' },
  'SummaryStrip.svelte:nodes': { none: 'not a table: the counters of the strip link to the lists' },
  'TasksPanel.svelte:node': 'node',
  'TemplateTable.svelte:name': { none: 'opens the template editor in place' },
  'ThreadPoolsPanel.svelte:node': { none: 'opens the hot threads of the node (an Ops view), not the node detail' },
};
