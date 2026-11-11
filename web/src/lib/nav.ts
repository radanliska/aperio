/**
 * Pure logic of the two-level top navigation and the quick switcher. It knows nothing about
 * Svelte or the screens' components: it works on the minimal `NavTab` shape, so `tabs.ts` stays
 * the only place where a screen is registered (see web/README.md).
 */

/** The menu groups, in the order they are declared here. A tab joins one with `group: '<id>'`. */
export const NAV_GROUPS = [
  { id: 'inspect', label: 'Data inspect' },
  { id: 'work', label: 'Data work' },
  { id: 'ops', label: 'Cluster operations' },
] as const;

export type GroupId = (typeof NAV_GROUPS)[number]['id'];

export interface NavTab {
  id: string;
  label: string;
  group?: GroupId;
  hidden?: boolean;
  parent?: string;
  component?: unknown;
  groupDefault?: boolean;
}

export interface NavLeaf {
  id: string;
  label: string;
  /** No component yet: the screen shows the "coming soon" placeholder. */
  soon: boolean;
  /** The entry the group menu focuses when it opens. */
  isDefault?: boolean;
}

export type NavItem =
  | { kind: 'tab'; tab: NavLeaf }
  | { kind: 'group'; id: GroupId; label: string; tabs: NavLeaf[] };

const leaf = (t: NavTab): NavLeaf => ({ id: t.id, label: t.label, soon: !t.component, ...(t.groupDefault ? { isDefault: true } : {}) });

/** Index of the entry a group menu focuses on opening: the flagged default, else the first. */
export function defaultIndex(tabs: readonly NavLeaf[]): number {
  return Math.max(0, tabs.findIndex((t) => t.isDefault));
}

export function groupLabel(id: GroupId | undefined): string {
  return NAV_GROUPS.find((g) => g.id === id)?.label ?? '';
}

/**
 * The first level: flat tabs and groups in the order of `tabs`; a group sits where its first
 * member is. Hidden (detail) tabs are not listed. A tab with an unknown group stays flat.
 */
export function buildNav(tabs: readonly NavTab[]): NavItem[] {
  const out: NavItem[] = [];
  const groups = new Map<GroupId, Extract<NavItem, { kind: 'group' }>>();
  for (const t of tabs) {
    if (t.hidden) continue;
    const def = NAV_GROUPS.find((g) => g.id === t.group);
    if (!def) {
      out.push({ kind: 'tab', tab: leaf(t) });
      continue;
    }
    let g = groups.get(def.id);
    if (!g) {
      g = { kind: 'group', id: def.id, label: def.label, tabs: [] };
      groups.set(def.id, g);
      out.push(g);
    }
    g.tabs.push(leaf(t));
  }
  return out;
}

/** The listed tab that is highlighted for a route: the tab itself, or the `parent` of a hidden one. */
export function activeTabId(tabs: readonly NavTab[], route: string): string | undefined {
  const t = tabs.find((x) => x.id === route);
  if (!t) return undefined;
  return t.hidden ? t.parent : t.id;
}

/** The group that holds the highlighted tab of a route, if any. */
export function activeGroup(tabs: readonly NavTab[], route: string): GroupId | undefined {
  const id = activeTabId(tabs, route);
  return tabs.find((x) => x.id === id)?.group;
}

export interface SwitchEntry {
  id: string;
  label: string;
  /** Empty for a flat tab. */
  group: string;
  soon: boolean;
  /** A command of the palette (not a screen): `id` names the command. */
  command?: boolean;
}

export const CMD_DEBUG_ON = 'debug-on';
export const CMD_DEBUG_OFF = 'debug-off';

/**
 * Palette commands for extended debug mode. None until the status is known or when the server
 * forbids switching at runtime (`debug.allow_runtime_toggle` false).
 */
export function debugCommands(status: { enabled: boolean; allow_runtime_toggle: boolean } | null): SwitchEntry[] {
  if (!status || !status.allow_runtime_toggle) return [];
  return status.enabled
    ? [{ id: CMD_DEBUG_OFF, label: 'Switch off debug mode', group: 'Command', soon: false, command: true }]
    : [{ id: CMD_DEBUG_ON, label: 'Switch on debug mode', group: 'Command', soon: false, command: true }];
}

/** Every listed screen, flat and grouped, in navigation order. */
export function switcherEntries(tabs: readonly NavTab[]): SwitchEntry[] {
  return tabs
    .filter((t) => !t.hidden)
    .map((t) => ({ id: t.id, label: t.label, group: groupLabel(t.group), soon: !t.component }));
}

function isSubsequence(needle: string, hay: string): boolean {
  let i = 0;
  for (const c of hay) if (c === needle[i] && ++i === needle.length) return true;
  return needle.length === 0;
}

/** Lower is better; -1 = no match. */
function score(e: SwitchEntry, q: string): number {
  const label = e.label.toLowerCase();
  const full = `${e.group} ${e.label}`.toLowerCase();
  if (label.startsWith(q)) return 0;
  if (label.split(/[\s-]+/).some((w) => w.startsWith(q))) return 1;
  if (label.includes(q)) return 2;
  if (full.includes(q)) return 3;
  const compact = q.replace(/\s+/g, '');
  if (isSubsequence(compact, label)) return 4;
  return -1;
}

/** Filters and ranks the entries for the quick switcher: best first, stable among equals. */
export function filterEntries(entries: readonly SwitchEntry[], query: string): SwitchEntry[] {
  const q = query.trim().toLowerCase();
  if (!q) return [...entries];
  return entries
    .map((e, i) => ({ e, i, s: score(e, q) }))
    .filter((x) => x.s >= 0)
    .sort((a, b) => a.s - b.s || a.i - b.i)
    .map((x) => x.e);
}
