/** Pure logic of the cluster switcher in the top bar. */
import { clusterHash } from './route';

export interface SwitchTab {
  hidden?: boolean;
  debugOnly?: boolean;
  parent?: string;
}

/**
 * Where a switch to another cluster lands: the same top-level section when it exists there (a detail
 * screen such as one index falls back to its list, because names are cluster specific), else the default.
 */
export function switchTarget(
  targetId: string,
  currentTab: string | undefined,
  find: (id: string) => SwitchTab | undefined,
  defaultTab: string,
  debugOn: boolean,
): string {
  let id = currentTab ?? '';
  let def = find(id);
  if (def?.hidden && def.parent) {
    id = def.parent;
    def = find(id);
  }
  if (!def || def.hidden || (def.debugOnly && !debugOn)) id = defaultTab;
  return clusterHash(targetId, id);
}

/** The clusters whose name contains the text (case-insensitive), in the given order. */
export function filterClusters<T extends { name: string }>(list: readonly T[], text: string): T[] {
  const t = text.trim().toLowerCase();
  return t === '' ? [...list] : list.filter((c) => c.name.toLowerCase().includes(t));
}

/** The next index in a list of `count` entries after an arrow key, wrapping around. */
export function stepIndex(current: number, count: number, key: 'ArrowDown' | 'ArrowUp'): number {
  if (count <= 0) return -1;
  if (current < 0) return key === 'ArrowDown' ? 0 : count - 1;
  return (current + (key === 'ArrowDown' ? 1 : count - 1)) % count;
}
