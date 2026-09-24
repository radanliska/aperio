/**
 * Where an index or node named in an event leads. Until the index and node detail routes are
 * wired in here, a link opens the Indices or Nodes tab with the name as the text filter.
 * Swap the bodies below for the detail routes when those exist; callers do not change.
 */
import type { ClusterContext } from './cluster.svelte';
import type { SegmentLink } from './events-model';
import { clusterHash } from './route';
import { navigate } from './router.svelte';

/** The href of the tab a link leads to (the filter is applied by `openLink` on click). */
export function linkHref(cluster: string, link: SegmentLink): string {
  return clusterHash(cluster, link === 'index' ? 'indices' : 'nodes');
}

/** Filters the target list to `name` and navigates to it. */
export function openLink(ctx: ClusterContext, link: SegmentLink, name: string): void {
  if (link === 'index') {
    // An exact name can be hidden by the health/status chips, so they are cleared too.
    Object.assign(ctx.indexView, { q: name, health: [], status: [], shardState: [] });
    ctx.indexSelection.clear();
  } else {
    // An exact name can be hidden by the role buttons, so they are cleared too.
    Object.assign(ctx.nodeView, { q: name, role: [], roleMode: 'or' });
  }
  navigate(linkHref(ctx.id, link));
}
