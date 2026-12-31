/**
 * Completion of the console's method and path box (pure, no DOM, no requests).
 *
 * `suggestPath` works on the typed text and the catalog: it matches the complete segments in front
 * of the cursor against every endpoint template of the chosen method, and offers the next literal
 * segment of each match plus, where the template has a parameter, the kind of name that belongs
 * there (`index`, `alias`, `policy`, ...). The names themselves come from `consoleentities.ts`, so
 * this module never makes a request.
 */
import { maskLabel, type Catalog, type Endpoint } from './consolecatalog';
import { METHODS, type ConsoleMethod } from './console';

export type EntityKind = 'index' | 'alias' | 'datastream' | 'policy' | 'repo' | 'snapshot' | 'template:index' | 'template:component' | 'template:legacy';

export interface PathOption {
  /** The segment text. */
  label: string;
  /** What it is: the endpoint description, one line. */
  detail: string;
  /** True when this segment can end the path or nothing continues it: no slash is added. */
  last: boolean;
  /** "8 only", "9 only" or an empty string. */
  version: string;
  /** The methods of the endpoints this segment belongs to (catalog order, e.g. `GET`, `PUT`). */
  methods: string[];
  /** True when none of those endpoints accepts the selected method: accepting it switches the method. */
  foreign: boolean;
}

export interface PathSuggestion {
  /** Offset in the typed text where the segment being typed starts (replaced by the choice). */
  from: number;
  /** The text of the segment being typed. */
  partial: string;
  options: PathOption[];
  /** The kinds of names wanted at this position (the caller fetches them). */
  entities: EntityKind[];
  /** The part of `partial` the names are searched with (after the last comma). */
  entityPrefix: string;
  /** Where the replaced text of an entity choice starts (after the last comma of the segment). */
  entityFrom: number;
  /** The repository typed before a snapshot name, when there is one. */
  repository: string | undefined;
}

export interface MethodSuggestion {
  from: number;
  methods: ConsoleMethod[];
}

const MAX_OPTIONS = 60;

/** The segment shape of a template parameter: `{name}` or `{name:kind}`. */
export function paramOf(segment: string): { name: string; kind: EntityKind | '' } | null {
  const m = /^\{([^:}]+)(?::([^}]+))?\}$/.exec(segment);
  if (!m) return null;
  return { name: m[1]!, kind: (m[2] ?? '') as EntityKind | '' };
}

function literalFits(typed: string, literal: string): boolean {
  return literal.toLowerCase().startsWith(typed.toLowerCase());
}

/**
 * Method words for the start of the box: typing `PO` (no slash yet) offers POST, and a request
 * line such as `GET /_cat` is understood by the caller through `splitRequestLine`.
 */
export function suggestMethod(text: string): MethodSuggestion | null {
  if (text.startsWith('/')) return null;
  if (!/^[A-Za-z]*$/.test(text)) return null;
  const typed = text.toUpperCase();
  const methods = METHODS.filter((m) => m.startsWith(typed));
  return methods.length > 0 ? { from: 0, methods } : null;
}

const METHOD_PREFERENCE = ['GET', 'POST', 'PUT', 'DELETE', 'HEAD'];

/**
 * The method to use after accepting `methods` while `current` is selected: the current one when the
 * endpoint supports it, else the most natural (GET, POST, PUT, DELETE, HEAD).
 */
export function methodFor(methods: readonly string[], current: string): string {
  if (methods.length === 0 || methods.includes(current)) return current;
  for (const m of METHOD_PREFERENCE) if (methods.includes(m)) return m;
  return methods[0]!;
}

function matches(e: Endpoint, method: string | null): boolean {
  return method === null || e.methods.includes(method);
}

/**
 * What can follow the typed path. `text` is the whole box (without a method word); the query part
 * (after `?`) gets no suggestions. `method` limits the endpoints (null: any).
 */
export function suggestPath(catalog: Catalog, text: string, method: string | null): PathSuggestion | null {
  if (text.includes('?') || text.includes('#')) return null;
  const withSlash = text.startsWith('/') ? text : text === '' ? '/' : null;
  if (withSlash === null) return null;
  const segs = withSlash.split('/').slice(1);
  const partial = segs[segs.length - 1] ?? '';
  const done = segs.slice(0, -1);
  const from = withSlash.length - partial.length;
  const comma = partial.lastIndexOf(',');
  const entityPrefix = partial.slice(comma + 1);
  const entityFrom = from + comma + 1;

  const byLabel = new Map<string, PathOption>();
  const ends = new Map<string, { more: boolean; terminal: boolean; own: boolean }>();
  const entities = new Set<EntityKind>();
  let repository: string | undefined;
  for (const e of catalog.endpoints) {
    if (e.segments.length <= done.length) continue;
    const own = matches(e, method);
    let ok = true;
    for (let i = 0; i < done.length && ok; i++) {
      const seg = e.segments[i]!;
      ok = paramOf(seg) !== null || seg === done[i];
    }
    if (!ok) continue;
    const next = e.segments[done.length]!;
    const more = e.segments.length > done.length + 1;
    const terminal = !more;
    const param = paramOf(next);
    if (param) {
      if (!own) continue;
      if (param.kind && !partial.startsWith('_')) {
        entities.add(param.kind);
        if (param.kind === 'snapshot') {
          const at = e.segments.findIndex((x) => paramOf(x)?.name === 'repository');
          if (at >= 0 && at < done.length) repository = done[at];
        }
      }
      continue;
    }
    if (comma < 0 && literalFits(partial, next)) {
      const have = byLabel.get(next);
      if (!have) {
        byLabel.set(next, { label: next, detail: e.description, last: false, version: maskLabel(e.mask), methods: [...e.methods], foreign: !own });
        ends.set(next, { more, terminal, own });
      } else {
        const t = ends.get(next)!;
        for (const m of e.methods) if (!have.methods.includes(m)) have.methods.push(m);
        if (own && !t.own) {
          t.own = true;
          have.foreign = false;
          have.detail = e.description;
          have.version = maskLabel(e.mask);
        }
        t.more ||= more;
        t.terminal ||= terminal;
      }
    }
  }
  for (const [label, t] of ends) byLabel.get(label)!.last = t.terminal || !t.more;
  const options = [...byLabel.values()]
    .sort((a, b) => Number(a.foreign) - Number(b.foreign) || a.label.localeCompare(b.label))
    .slice(0, MAX_OPTIONS);
  if (options.length === 0 && entities.size === 0) return null;
  return { from, partial, options, entities: [...entities], entityPrefix, entityFrom, repository };
}

/** The text a chosen literal segment puts into the box: the segment and a slash unless it ends the template. */
export function applyLiteral(text: string, s: PathSuggestion, opt: PathOption): string {
  return text.slice(0, s.from) + opt.label + (opt.last ? '' : '/');
}

/** The text a chosen name puts into the box: the name and a slash. */
export function applyEntity(text: string, s: PathSuggestion, name: string): string {
  return text.slice(0, s.entityFrom) + name + '/';
}

/** The endpoint a complete path belongs to (templates of equal length, parameters matching anything). */
export function matchEndpoint(catalog: Catalog, method: string, path: string): { endpoint: Endpoint; params: Record<string, string> } | null {
  const q = path.indexOf('?');
  const clean = q === -1 ? path : path.slice(0, q);
  const segs = clean.split('/').filter((s) => s !== '');
  let fallback: { endpoint: Endpoint; params: Record<string, string> } | null = null;
  for (const e of catalog.endpoints) {
    if (e.segments.length !== segs.length) continue;
    const params: Record<string, string> = {};
    let ok = true;
    for (let i = 0; i < segs.length && ok; i++) {
      const t = e.segments[i]!;
      const p = paramOf(t);
      if (p) params[p.name + (p.kind ? `:${p.kind}` : '')] = segs[i]!;
      else ok = t === segs[i];
    }
    if (!ok) continue;
    const hit = { endpoint: e, params };
    if (e.methods.includes(method) && e.body) return hit;
    if (e.methods.includes(method) && !fallback) fallback = hit;
    else if (!fallback && e.body) fallback = hit;
  }
  return fallback;
}
