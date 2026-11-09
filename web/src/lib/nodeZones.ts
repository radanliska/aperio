/**
 * The zone selection of the Nodes tab: the values of the `zone` node attribute, shown as toggle
 * buttons next to the role buttons. Like the role selection it belongs to the view and starts
 * empty whenever the tab is entered (see `ZoneFilter.svelte`).
 */
import type { NodeRow } from '../api-types/NodeRow';
import { api } from './api';

/** The node attribute the Zone column and the filter use. */
export const ZONE_ATTR = 'zone';

/** The part of a view state that the zone buttons edit (`NodeQuery.zone`). */
export interface ZoneSelection {
  /** Selected zone values; empty or absent = no zone filter. */
  zone?: string[];
}

/** The distinct, sorted zone values of some rows (empty values and nodes without a zone are left out). */
export function zoneValues(rows: ReadonlyArray<Pick<NodeRow, 'zone'>>, known: readonly string[] = []): string[] {
  const set = new Set(known);
  for (const r of rows) if (r.zone) set.add(r.zone);
  return [...set].sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
}

/** The selection after a click on a zone button. */
export function toggleZone(selected: readonly string[], zone: string, all: readonly string[]): string[] {
  const next = selected.includes(zone) ? selected.filter((z) => z !== zone) : [...selected, zone];
  return all.filter((z) => next.includes(z)).concat(next.filter((z) => !all.includes(z)));
}

/** Back to "no zone filter". */
export function resetZoneSelection(v: ZoneSelection): void {
  v.zone = [];
}

/** Request parameter of a selection: `attr=zone:dc1,zone:dc2` (values are alternatives). */
export function zoneParams(zone: readonly string[] | undefined): { attr?: string } {
  return zone && zone.length > 0 ? { attr: zone.map((z) => `${ZONE_ATTR}:${z}`).join(',') } : {};
}

/** True while at least one zone is selected. */
export function hasZoneSelection(v: ZoneSelection | undefined): boolean {
  return (v?.zone?.length ?? 0) > 0;
}

/**
 * The zone values of the whole cluster, read from `GET nodes` (the first 500 nodes). Resolves to an
 * empty list when the account may not read the node attributes or the request fails: the views then
 * show no zone buttons.
 */
export async function loadKnownZones(apiBase: string, signal?: AbortSignal): Promise<string[]> {
  try {
    const w = await api.get<{ rows: NodeRow[] }>(`${apiBase}/nodes`, { limit: 500, sort: 'name' }, signal);
    return zoneValues(w.rows);
  } catch {
    return [];
  }
}
