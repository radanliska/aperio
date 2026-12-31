/**
 * The REST console catalog: endpoints, paths, and body keys generated from the official
 * Elasticsearch specification by `scripts/gen-console-catalog.mjs` (8.19 and 9.4). The JSON is
 * loaded with a dynamic import the first time a completion is asked for, so it is a chunk of its
 * own, fetched only by a user who opens the console (or an editor that completes).
 *
 * Row layouts (see the generator for the full description):
 * - endpoint: [methods "GET,POST", path template, endpoint name, description, mask?, body?]
 * - type:     {d, c, v, x, p: [[name, type, description, mask?, aliases?]]}
 *
 * The catalog is generated from the specification and is not verified against a live cluster:
 * `scripts/verify-console-catalog.sh` does that.
 */

export type Mask = 1 | 2 | 3;

export interface CatalogDoc {
  spec: Record<string, string>;
  endpoints: Array<(string | number)[]>;
  types: Record<string, CatalogType>;
}

export type PropRow = [name: string, type: string, description: string, mask?: number, aliases?: string[]];

export interface CatalogType {
  d?: string;
  c?: 1;
  v?: number;
  /** The type of the keys that are not listed (field names, usually). */
  x?: string;
  p: PropRow[];
}

/** One alternative of what a position in a body can hold. */
export type Alt =
  | { k: 'str' | 'num' | 'bool' | 'any' | 'field'; arr?: boolean }
  | { k: 'enum'; v: string[]; arr?: boolean }
  | { k: 'obj'; id: string; arr?: boolean }
  | { k: 'map'; key: 'field' | 'name'; of: Alt[]; arr?: boolean };

export interface Endpoint {
  methods: string[];
  /** Segments of the path template; a parameter is `{name}` or `{name:kind}`. */
  segments: string[];
  template: string;
  name: string;
  description: string;
  mask: number;
  /** The body descriptor, when the endpoint has a body catalog. */
  body: string | null;
}

export interface Catalog {
  doc: CatalogDoc;
  endpoints: Endpoint[];
}

export function buildCatalog(doc: CatalogDoc): Catalog {
  const endpoints: Endpoint[] = doc.endpoints.map((row) => {
    const template = String(row[1]);
    return {
      methods: String(row[0]).split(','),
      segments: template.split('/').filter((s) => s !== ''),
      template,
      name: String(row[2]),
      description: String(row[3] ?? ''),
      mask: typeof row[4] === 'number' ? row[4] : 3,
      body: (row[5] as unknown as string | undefined) ?? null,
    };
  });
  return { doc, endpoints };
}

let loading: Promise<Catalog> | null = null;

/** The catalog, loaded once; a failed load can be retried by the next call. */
export function loadCatalog(): Promise<Catalog> {
  loading ??= import('./consolecatalog.json').then((m) => buildCatalog((m.default ?? m) as unknown as CatalogDoc)).catch((e: unknown) => {
    loading = null;
    throw e;
  });
  return loading;
}

/** "8 only" or "9 only" for a single-major entry, else an empty string. */
export function maskLabel(mask: number | undefined): string {
  if (mask === 1) return '8 only';
  if (mask === 2) return '9 only';
  return '';
}

const parsed = new Map<string, Alt[]>();

/** Splits at `sep` outside parentheses. */
function splitTop(s: string, sep: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (c === '(') depth++;
    else if (c === ')') depth--;
    else if (c === sep && depth === 0) {
      out.push(s.slice(start, i));
      start = i + 1;
    }
  }
  out.push(s.slice(start));
  return out;
}

/** The alternatives of a type descriptor (`A~B` is a union); arrays are transparent and marked on the alternative. */
export function parseType(desc: string | undefined): Alt[] {
  if (desc === undefined) return [];
  const hit = parsed.get(desc);
  if (hit) return hit;
  const out = dedupe(splitTop(desc, '~').flatMap((part) => parseOne(part)));
  parsed.set(desc, out);
  return out;
}

function unwrap(s: string): string {
  return s.startsWith('(') && s.endsWith(')') ? s.slice(1, -1) : s;
}

function parseOne(desc: string): Alt[] {
  if (desc.startsWith('(')) return parseType(unwrap(desc));
  if (desc.startsWith('arr:')) return parseType(unwrap(desc.slice(4))).map((a) => ({ ...a, arr: true }));
  if (desc.startsWith('obj:')) return [{ k: 'obj', id: desc.slice(4) }];
  if (desc.startsWith('enum:')) return [{ k: 'enum', v: desc.slice(5).split('|').filter((v) => v !== '') }];
  if (desc.startsWith('map:')) {
    const rest = desc.slice(4);
    const colon = rest.indexOf(':');
    const key = rest.slice(0, colon) === 'field' ? 'field' : 'name';
    return [{ k: 'map', key, of: parseType(unwrap(rest.slice(colon + 1))) }];
  }
  if (desc === 'str' || desc === 'num' || desc === 'bool' || desc === 'field') return [{ k: desc }];
  return [{ k: 'any' }];
}

export function dedupe(alts: Alt[]): Alt[] {
  const seen = new Set<string>();
  const out: Alt[] = [];
  for (const a of alts) {
    const key = JSON.stringify(a);
    if (!seen.has(key)) {
      seen.add(key);
      out.push(a);
    }
  }
  return out;
}

/** The alternatives found under `key` of an object position. */
export function stepInto(catalog: Catalog, alts: Alt[], key: string): Alt[] {
  const out: Alt[] = [];
  for (const alt of alts) {
    if (alt.k === 'obj') {
      const t = catalog.doc.types[alt.id];
      if (!t) continue;
      const row = t.p.find((p) => p[0] === key || p[4]?.includes(key));
      if (row) {
        out.push(...parseType(row[1]));
        continue;
      }
      if (t.x) for (const x of parseType(t.x)) if (x.k === 'map') out.push(...x.of);
    } else if (alt.k === 'map') {
      out.push(...alt.of);
    }
  }
  return dedupe(out);
}
