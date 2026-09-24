/**
 * Mapping tree for the index detail. Nodes are created lazily from the raw mapping object
 * (children only when a node is expanded), so a mapping with tens of thousands of fields
 * costs nothing until the user opens it. Searching walks the raw object without allocating
 * nodes, and the visible rows are flattened into an array a virtual list renders.
 */

export type NodeKind = 'field' | 'object' | 'multi' | 'runtime';

export interface MapNode {
  /** Unique id: the dotted path, `r:` prefixed for runtime fields. */
  id: string;
  /** Dotted path as ES knows the field. */
  path: string;
  name: string;
  depth: number;
  kind: NodeKind;
  /** `keyword`, `text`, `object`, `nested`, ... (`object` when ES omits the type). */
  type: string;
  /** Short attribute summary: `analyzer: standard, index: false`. */
  attrs: string;
  childCount: number;
  raw: Record<string, unknown>;
}

export interface MappingRoot {
  roots: MapNode[];
  /** Top-level options other than `properties` and `runtime` (`dynamic`, `_source`, `_meta`, ...), scalars shown inline. */
  options: Array<{ key: string; value: string }>;
}

const SKIP_ATTRS = new Set(['type', 'properties', 'fields', 'script', 'meta']);
const MAX_ATTR_LEN = 120;

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function childMaps(raw: Record<string, unknown>): { properties?: Record<string, unknown>; fields?: Record<string, unknown> } {
  const out: { properties?: Record<string, unknown>; fields?: Record<string, unknown> } = {};
  if (isRecord(raw['properties'])) out.properties = raw['properties'];
  if (isRecord(raw['fields'])) out.fields = raw['fields'];
  return out;
}

function countChildren(raw: Record<string, unknown>): number {
  const { properties, fields } = childMaps(raw);
  return (properties ? Object.keys(properties).length : 0) + (fields ? Object.keys(fields).length : 0);
}

export function attrSummary(raw: Record<string, unknown>): string {
  const parts: string[] = [];
  for (const [k, v] of Object.entries(raw)) {
    if (SKIP_ATTRS.has(k)) continue;
    if (typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean') parts.push(`${k}: ${v}`);
    else if (Array.isArray(v) && v.every((x) => typeof x === 'string' || typeof x === 'number')) parts.push(`${k}: ${v.join(', ')}`);
  }
  const text = parts.join(', ');
  return text.length > MAX_ATTR_LEN ? `${text.slice(0, MAX_ATTR_LEN - 1)}…` : text;
}

function makeNode(
  name: string,
  parentPath: string,
  depth: number,
  def: unknown,
  kind: NodeKind,
): MapNode {
  const raw = isRecord(def) ? def : {};
  const path = parentPath ? `${parentPath}.${name}` : name;
  const typeValue = raw['type'];
  const hasProps = isRecord(raw['properties']);
  const type = typeof typeValue === 'string' ? typeValue : hasProps ? 'object' : 'unknown';
  const nodeKind: NodeKind = kind === 'field' && (type === 'object' || type === 'nested') ? 'object' : kind;
  return {
    id: kind === 'runtime' ? `r:${path}` : path,
    path,
    name,
    depth,
    kind: nodeKind,
    type,
    attrs: attrSummary(raw),
    childCount: countChildren(raw),
    raw,
  };
}

/** Top-level nodes: mapped fields first, then runtime fields. */
export function buildMappingTree(mappings: Record<string, unknown> | null | undefined): MappingRoot {
  const roots: MapNode[] = [];
  const options: Array<{ key: string; value: string }> = [];
  if (!mappings) return { roots, options };
  if (isRecord(mappings['properties'])) {
    for (const [name, def] of Object.entries(mappings['properties'])) roots.push(makeNode(name, '', 0, def, 'field'));
  }
  if (isRecord(mappings['runtime'])) {
    for (const [name, def] of Object.entries(mappings['runtime'])) roots.push(makeNode(name, '', 0, def, 'runtime'));
  }
  for (const [k, v] of Object.entries(mappings)) {
    if (k === 'properties' || k === 'runtime') continue;
    if (typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean') options.push({ key: k, value: String(v) });
    else options.push({ key: k, value: Array.isArray(v) ? `${v.length} item(s)` : '{…}' });
  }
  return { roots, options };
}

/** The children of a node (properties first, then multi-fields). Created on demand. */
export function childrenOf(node: MapNode): MapNode[] {
  const { properties, fields } = childMaps(node.raw);
  const out: MapNode[] = [];
  const kind: NodeKind = node.kind === 'runtime' ? 'runtime' : 'field';
  if (properties) for (const [n, d] of Object.entries(properties)) out.push(makeNode(n, node.path, node.depth + 1, d, kind));
  if (fields) for (const [n, d] of Object.entries(fields)) out.push(makeNode(n, node.path, node.depth + 1, d, 'multi'));
  return out;
}

export interface MappingFilter {
  /** Ids of nodes that match the search. */
  matches: Set<string>;
  /** Ids of nodes that are ancestors of a match (shown, expanded). */
  ancestors: Set<string>;
  /** True when the match cap was hit. */
  capped: boolean;
}

function matchesNeedle(path: string, type: string, needle: string): boolean {
  return path.toLowerCase().includes(needle) || type.toLowerCase().includes(needle);
}

/**
 * Case-insensitive substring search over field paths and types. Walks the raw object
 * (no node allocation) and stops after `cap` matches.
 */
export function searchMapping(mappings: Record<string, unknown> | null | undefined, query: string, cap = 2000): MappingFilter {
  const filter: MappingFilter = { matches: new Set(), ancestors: new Set(), capped: false };
  const needle = query.trim().toLowerCase();
  if (!mappings || needle === '') return filter;

  // Returns true when this subtree contains a match.
  const walk = (name: string, parentPath: string, def: unknown, runtime: boolean, ancestors: string[]): boolean => {
    if (filter.capped) return false;
    const raw = isRecord(def) ? def : {};
    const path = parentPath ? `${parentPath}.${name}` : name;
    const id = runtime ? `r:${path}` : path;
    const t = typeof raw['type'] === 'string' ? raw['type'] : isRecord(raw['properties']) ? 'object' : '';
    let found = false;
    if (matchesNeedle(path, t, needle)) {
      if (filter.matches.size >= cap) {
        filter.capped = true;
        return false;
      }
      filter.matches.add(id);
      found = true;
    }
    const { properties, fields } = childMaps(raw);
    const chain = [...ancestors, id];
    let childFound = false;
    for (const group of [properties, fields]) {
      if (!group) continue;
      for (const [n, d] of Object.entries(group)) {
        if (walk(n, path, d, runtime, chain)) childFound = true;
        if (filter.capped) break;
      }
    }
    if (childFound) filter.ancestors.add(id);
    return found || childFound;
  };

  if (isRecord(mappings['properties'])) {
    for (const [n, d] of Object.entries(mappings['properties'])) walk(n, '', d, false, []);
  }
  if (isRecord(mappings['runtime'])) {
    for (const [n, d] of Object.entries(mappings['runtime'])) walk(n, '', d, true, []);
  }
  return filter;
}

export interface VisibleRow {
  node: MapNode;
  expanded: boolean;
  /** Has children that can be shown (under a filter: children that match or lead to a match). */
  expandable: boolean;
  matched: boolean;
}

/**
 * Flattens the tree into the rows currently visible. `choices` holds the user's explicit
 * open/closed decisions by node id; without one a node is closed, except under a filter where
 * ancestors of a match are open. Under a filter only matches and their ancestors are shown.
 */
export function visibleRows(
  root: MappingRoot,
  choices: ReadonlyMap<string, boolean>,
  filter?: MappingFilter,
  limit = 100_000,
): VisibleRow[] {
  const out: VisibleRow[] = [];
  const active = filter !== undefined && (filter.matches.size > 0 || filter.ancestors.size > 0);
  const inFilter = (id: string) => !active || filter!.matches.has(id) || filter!.ancestors.has(id);

  const visit = (node: MapNode): void => {
    if (out.length >= limit) return;
    const kids = node.childCount === 0 ? [] : active ? childrenOf(node).filter((c) => inFilter(c.id)) : null;
    const expandable = kids === null ? true : kids.length > 0;
    const isExpanded = expandable && (choices.get(node.id) ?? (active && filter!.ancestors.has(node.id)));
    out.push({ node, expanded: isExpanded, expandable, matched: active && filter!.matches.has(node.id) });
    if (isExpanded) {
      for (const child of kids ?? childrenOf(node)) visit(child);
    }
  };
  for (const r of root.roots) {
    if (inFilter(r.id)) visit(r);
    if (out.length >= limit) break;
  }
  return out;
}
