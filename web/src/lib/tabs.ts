import type { Component } from 'svelte';
import IndicesView from '../components/IndicesView.svelte';
import NodesView from '../components/NodesView.svelte';
import EventsView from '../components/EventsView.svelte';
import DiagnosticsTab from '../components/DiagnosticsTab.svelte';
import CatView from '../components/CatView.svelte';
import ClusterSettings from '../components/ClusterSettings.svelte';
import IndexDetail from '../components/IndexDetail.svelte';
import NodeDetail from '../components/NodeDetail.svelte';
import OverviewView from '../components/OverviewView.svelte';
import AllocationLazy from '../components/AllocationLazy.svelte';
import RelocatingView from '../components/RelocatingView.svelte';
import ConsoleLazy from '../components/ConsoleLazy.svelte';
import AliasesLazy from '../components/AliasesLazy.svelte';
import SnapshotsLazy from '../components/SnapshotsLazy.svelte';
import OpsLazy from '../components/OpsLazy.svelte';
import SearchAnalysisLazy from '../components/SearchAnalysisLazy.svelte';
import ForceMergeLazy from '../components/ForceMergeLazy.svelte';
import HealthCheckLazy from '../components/HealthCheckLazy.svelte';
import IlmLazy from '../components/IlmLazy.svelte';
import AnalysisView from '../components/AnalysisView.svelte';
import CapacityLazy from '../components/CapacityLazy.svelte';
import DataStreamsLazy from '../components/DataStreamsLazy.svelte';
import TemplatesLazy from '../components/TemplatesLazy.svelte';
import CreateIndexLazy from '../components/CreateIndexLazy.svelte';
import DataExplorerLazy from '../components/DataExplorerLazy.svelte';
import type { ClusterContext } from './cluster.svelte';
import type { GroupId } from './nav';

export interface TabDef {
  /** Route segment: `#/c/<cluster>/<id>`. */
  id: string;
  label: string;
  /** Menu group of the top navigation (`NAV_GROUPS` in nav.ts); omit for a flat first-level tab. */
  group?: GroupId;
  /** Omit while the tab is not built yet: the shell shows a "coming soon" placeholder. */
  component?: Component<{ ctx: ClusterContext; arg?: string; sub?: string }>;
  /** Stage of docs/PLAN.md that delivers the tab (shown in the placeholder). */
  stage?: number;
  /** Detail routes (`#/c/<cluster>/<id>/<arg>`) are not listed in the tab bar. */
  hidden?: boolean;
  /** The tab that is highlighted while this (hidden) route is shown. */
  parent?: string;
  /** Listed in the tab bar and the quick switcher only while extended debug mode is on. */
  debugOnly?: boolean;
  /** The entry of its group that takes the focus when the group menu opens (the first one when none is flagged). */
  groupDefault?: boolean;
}

/**
 * The screens of a cluster view, in navigation order (the entries of a group are alphabetical). To add a screen: one line here with its `group`
 * (or none for a first-level tab); build a component that takes `{ ctx: ClusterContext }` and set
 * `component` on the entry (entries without one show the "coming soon" placeholder). Detail routes
 * (`index`, `node`) are `hidden` entries; they also receive the route argument as `arg`.
 */
export const tabs: readonly TabDef[] = [
  { id: 'grid', label: 'Overview', component: OverviewView },
  { id: 'nodes', label: 'Nodes', component: NodesView },
  { id: 'aliases', label: 'Aliases', group: 'data', component: AliasesLazy },
  { id: 'create-index', label: 'Create index', group: 'data', component: CreateIndexLazy },
  // The Data explorer; also the deep link of one target: `#/c/<cluster>/explorer/<index, alias, stream, or pattern>`.
  { id: 'explorer', label: 'Data explorer', group: 'data', component: DataExplorerLazy },
  // Also the deep link of one data stream: `#/c/<cluster>/datastreams/<name>` (the route argument is the name).
  { id: 'datastreams', label: 'Data Streams', group: 'data', component: DataStreamsLazy },
  { id: 'ilm', label: 'ILM', group: 'data', component: IlmLazy },
  { id: 'indices', label: 'Indices', group: 'data', component: IndicesView, groupDefault: true },
  { id: 'snapshots', label: 'Snapshots', group: 'data', component: SnapshotsLazy },
  { id: 'templates', label: 'Templates', group: 'data', component: TemplatesLazy },
  { id: 'allocation', label: 'Allocation', group: 'monitor', component: AllocationLazy },
  { id: 'health', label: 'Health check', group: 'monitor', component: HealthCheckLazy, groupDefault: true },
  { id: 'ops', label: 'Performance', group: 'monitor', component: OpsLazy },
  { id: 'relocating', label: 'Relocating', group: 'monitor', component: RelocatingView },
  { id: 'searchanalysis', label: 'Search analysis', group: 'monitor', component: SearchAnalysisLazy },
  { id: 'analysis', label: 'Analysis', group: 'tools', component: AnalysisView, groupDefault: true },
  { id: 'capacity', label: 'Capacity planner', group: 'tools', component: CapacityLazy },
  { id: 'cat', label: 'Cat', group: 'tools', component: CatView },
  { id: 'forcemerge', label: 'Force merge advisor', group: 'tools', component: ForceMergeLazy },
  { id: 'settings', label: 'Settings', component: ClusterSettings },
  { id: 'console', label: 'REST console', component: ConsoleLazy },
  { id: 'events', label: 'Events', component: EventsView },
  { id: 'diagnostics', label: 'Diagnostics', component: DiagnosticsTab, debugOnly: true },
  { id: 'index', label: 'Index', component: IndexDetail, hidden: true, parent: 'indices' },
  { id: 'node', label: 'Node', component: NodeDetail, hidden: true, parent: 'nodes' },
];

/** The tabs to list: without the `debugOnly` ones while extended debug mode is off. */
export function visibleTabs(debugOn: boolean): readonly TabDef[] {
  return debugOn ? tabs : tabs.filter((t) => !t.debugOnly);
}

export const DEFAULT_TAB = 'grid';

export function findTab(id: string): TabDef | undefined {
  return tabs.find((t) => t.id === id);
}
