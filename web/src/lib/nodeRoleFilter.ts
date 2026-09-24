/**
 * The node-type (role) selection shared by the Nodes tab, the density map and the shard matrix.
 * Every view owns its own selection and starts with an empty one whenever the user comes to it
 * (see `NodeRoleFilter.svelte`); nothing else of the view state is touched by that reset.
 */
import { NODE_ROLES, type RoleMode } from './windows';

/** The part of a view state that the role buttons edit (`NodeQuery` has these fields too). */
export interface RoleSelection {
  /** Role names (a subset of `NODE_ROLES`, display order); empty = no role filter. */
  role: string[];
  /** `or`: a node with any selected role; `and`: with all of them. */
  roleMode: RoleMode;
}

export function emptyRoleSelection(): RoleSelection {
  return { role: [], roleMode: 'or' };
}

/** True while at least one role is selected. */
export function hasRoleSelection(v: Pick<RoleSelection, 'role'>): boolean {
  return v.role.length > 0;
}

/**
 * Back to "no node-type filter": clears the roles and the AND/OR switch and nothing else, so
 * the name filters, chips, and shard states of the view are kept (summary-strip and event links
 * set those right before they switch tabs).
 */
export function resetRoleSelection(v: RoleSelection): void {
  v.role = [];
  v.roleMode = 'or';
}

/** Request parameters of a selection: the mode only matters with at least two roles (`or` is the default). */
export function roleParams(v: Partial<RoleSelection> | undefined): { role?: string; role_mode?: string } {
  const role = v?.role ?? [];
  if (role.length === 0) return {};
  return { role: role.join(','), role_mode: role.length > 1 && v?.roleMode === 'and' ? 'and' : undefined };
}

/** The selection as text, e.g. `hot / warm` (OR) or `hot + master` (AND). */
export function roleSummary(v: RoleSelection): string {
  return v.role.join(v.roleMode === 'and' ? ' + ' : ' / ');
}

/** True for a role name the buttons offer (guards values restored from outside). */
export function isNodeRole(name: string): boolean {
  return (NODE_ROLES as readonly string[]).includes(name);
}
