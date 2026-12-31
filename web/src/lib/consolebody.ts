/**
 * Completion inside the request body of the console (and of the other JSON editors): the keys the
 * catalog knows at the cursor, value hints (enum values, true/false), and field names of the index
 * in the path.
 *
 * Pure apart from the injected field provider: `scanJson` reads the text in front of the cursor
 * with a small forgiving scanner (the text is usually half typed), `resolve` walks the key path
 * through the catalog, and `completeBody` builds the options. The CodeMirror glue is in
 * `codeeditor.ts`; this file has no DOM and no CodeMirror.
 */
import {
  maskLabel,
  parseType,
  stepInto,
  type Alt,
  type Catalog,
  type PropRow,
} from './consolecatalog';
import { matchEndpoint } from './consolepath';
import type { FieldProvider } from './consolefields';

export interface BodyOption {
  label: string;
  /** Short right-hand text: the value type, and "8 only" / "9 only". */
  detail: string;
  /** One-line documentation. */
  info: string;
  /** Replaces the text from the start of the word to `end`. */
  insert: string;
  /** Cursor offset inside `insert` (default: its end). */
  caret?: number;
  kind: 'key' | 'value' | 'field';
}

export interface BodyCompletion {
  from: number;
  /** The cursor: the text between `from` and `to` is what the options are filtered by. */
  to: number;
  /** The end of the text an accepted option replaces (the rest of the token after the cursor). */
  end: number;
  options: BodyOption[];
  /** The options keep matching while the text typed after `from` fits this pattern. */
  validFor: RegExp;
}

export interface Frame {
  kind: 'obj' | 'arr';
  /** The key whose value is being written (objects). */
  key: string | null;
  keys: Set<string>;
  /** A value has just ended: only a comma or a closer may follow. */
  done: boolean;
}

export interface Scan {
  frames: Frame[];
  /** The cursor is inside a string: where its content starts. */
  strStart: number | null;
  /** In a string: it is a key (an object waiting for a key), else a value. */
  strIsKey: boolean;
}

/** Reads `text[0..pos)` and reports the open containers and whether the cursor is inside a string. */
export function scanJson(text: string, pos: number): Scan {
  const frames: Frame[] = [];
  let strStart: number | null = null;
  let strIsKey = false;
  let pending: string | null = null;
  const top = () => frames[frames.length - 1];
  const valueEnded = () => {
    const f = top();
    if (f) f.done = true;
  };
  for (let i = 0; i < pos; i++) {
    const ch = text[i]!;
    if (strStart !== null) {
      if (ch === '\\') i++;
      else if (ch === '"') {
        const content = text.slice(strStart, i);
        strStart = null;
        if (strIsKey) pending = content;
        else valueEnded();
      }
      continue;
    }
    switch (ch) {
      case '"': {
        const f = top();
        strStart = i + 1;
        strIsKey = !!f && f.kind === 'obj' && f.key === null && !f.done;
        break;
      }
      case '{':
        frames.push({ kind: 'obj', key: null, keys: new Set(), done: false });
        break;
      case '[':
        frames.push({ kind: 'arr', key: null, keys: new Set(), done: false });
        break;
      case '}':
      case ']':
        frames.pop();
        valueEnded();
        break;
      case ':': {
        const f = top();
        if (f && f.kind === 'obj' && pending !== null) {
          f.key = pending;
          f.keys.add(pending);
          f.done = false;
          pending = null;
        }
        break;
      }
      case ',': {
        const f = top();
        if (f) {
          f.key = null;
          f.done = false;
        }
        pending = null;
        break;
      }
      default:
        break;
    }
  }
  return { frames, strStart, strIsKey };
}

/** The key path from the root to the innermost container (arrays add nothing). Null when the text is not well formed enough. */
export function keyPath(scan: Scan): string[] | null {
  const path: string[] = [];
  for (let i = 0; i < scan.frames.length - 1; i++) {
    const f = scan.frames[i]!;
    if (f.kind === 'obj') {
      if (f.key === null) return null;
      path.push(f.key);
    }
  }
  return path;
}

/** Walks `path` from the root alternatives. */
export function resolve(catalog: Catalog, root: Alt[], path: string[]): Alt[] {
  let alts = root;
  for (const key of path) {
    alts = stepInto(catalog, alts, key);
    if (alts.length === 0) return [];
  }
  return alts;
}

function typeLabel(alts: Alt[]): string {
  const first = alts[0];
  if (!first) return '';
  const suffix = first.arr ? '[]' : '';
  switch (first.k) {
    case 'obj':
    case 'map':
      return `object${suffix}`;
    case 'enum':
      return `enum${suffix}`;
    case 'field':
      return `field${suffix}`;
    case 'str':
      return `string${suffix}`;
    case 'num':
      return `number${suffix}`;
    case 'bool':
      return `boolean${suffix}`;
    default:
      return '';
  }
}

/** What is typed after the key name: an object, an array, quotes, or nothing. */
function valueStub(alts: Alt[]): { text: string; caret: number } {
  const first = alts[0];
  if (!first) return { text: '', caret: 0 };
  if (first.arr) return first.k === 'obj' || first.k === 'map' ? { text: ': [{}]', caret: 4 } : { text: ': []', caret: 3 };
  switch (first.k) {
    case 'obj':
    case 'map':
      return { text: ': {}', caret: 3 };
    case 'str':
    case 'field':
    case 'enum':
      return { text: ': ""', caret: 3 };
    default:
      return { text: ': ', caret: 2 };
  }
}

const VALID_FOR = /^[\w.@*-]*$/;

/** Keys of an object alternative that are not already in the object. */
function keyOptions(catalog: Catalog, alts: Alt[], have: Set<string>, inString: boolean, followedByColon: boolean): BodyOption[] {
  const out: BodyOption[] = [];
  const seen = new Set<string>();
  for (const alt of alts) {
    if (alt.k !== 'obj') continue;
    const t = catalog.doc.types[alt.id];
    if (!t) continue;
    for (const row of t.p as PropRow[]) {
      for (const name of [row[0], ...(row[4] ?? [])]) {
        if (have.has(name) || seen.has(name)) continue;
        seen.add(name);
        const pa = parseType(row[1]);
        const stub = valueStub(pa);
        const ver = maskLabel(row[3]);
        const text = `"${name}"` + (followedByColon ? '' : stub.text);
        out.push({
          label: name,
          detail: [typeLabel(pa), ver].filter(Boolean).join(' \u00b7 '),
          info: row[2] || t.d || '',
          insert: inString ? name + '"' + (followedByColon ? '' : stub.text) : text,
          caret: followedByColon ? undefined : (inString ? name.length + 1 : name.length + 2) + stub.caret,
          kind: 'key',
        });
      }
    }
  }
  return out;
}

function wantsFields(alts: Alt[]): boolean {
  return alts.some((a) => a.k === 'field');
}

function wantsFieldKeys(catalog: Catalog, alts: Alt[]): boolean {
  return alts.some((a) => {
    if (a.k === 'map') return a.key === 'field';
    if (a.k === 'obj') {
      const x = catalog.doc.types[a.id]?.x;
      return !!x && parseType(x).some((m) => m.k === 'map' && m.key === 'field');
    }
    return false;
  });
}

export interface Roots {
  /** The alternatives at the root of the text; for NDJSON, of the line. */
  root: Alt[];
  /** The index (or pattern) named in the path, for field names; '' when there is none. */
  target: string;
}

/** Roots of the body of `method path`, or null when the catalog has no body for it. */
export function rootsFor(catalog: Catalog, method: string, path: string): { roots: Roots; name: string } | null {
  const hit = matchEndpoint(catalog, method, path);
  if (!hit || !hit.endpoint.body) return null;
  const idx = Object.entries(hit.params).find(([k]) => k.endsWith(':index'));
  let target = '';
  if (idx) {
    try {
      target = decodeURIComponent(idx[1]);
    } catch {
      target = idx[1];
    }
  }
  return { roots: { root: parseType(hit.endpoint.body), target }, name: hit.endpoint.name };
}

/** The alternatives of one NDJSON line of a bulk or multi-search body, by what came before it. */
export function ndjsonRoot(catalog: Catalog, name: string, lines: string[]): Alt[] | null {
  const has = (id: string) => (catalog.doc.types[id] ? parseType(`obj:${id}`) : null);
  const items = lines.filter((l) => l.trim() !== '');
  if (name === 'msearch') return items.length % 2 === 0 ? has('MultisearchHeader') : has('SearchRequestBody');
  if (name === 'bulk') {
    const cur = items.length;
    // Walk the earlier lines: an action line (index, create, update) is followed by a source line, delete is not.
    let expectSource = false;
    let last = '';
    for (let i = 0; i < cur; i++) {
      if (expectSource) {
        expectSource = false;
        continue;
      }
      const m = /^\s*\{\s*"(index|create|update|delete)"/.exec(items[i]!);
      last = m?.[1] ?? '';
      expectSource = last === 'index' || last === 'create' || last === 'update';
    }
    if (!expectSource) return has('OperationContainer');
    return last === 'update' ? has('UpdateAction') : [];
  }
  return null;
}

export interface BodyRequest {
  method: string;
  path: string;
}

/** The completion at `pos` of a JSON body (or one NDJSON line), or null when there is nothing to offer. */
export async function completeBody(
  catalog: Catalog,
  req: BodyRequest,
  text: string,
  pos: number,
  ndjson: boolean,
  fields: FieldProvider | null,
): Promise<BodyCompletion | null> {
  const found = rootsFor(catalog, req.method, req.path);
  if (!found) return null;
  let base = 0;
  let root = found.roots.root;
  if (ndjson) {
    base = text.lastIndexOf('\n', pos - 1) + 1;
    const before = text.slice(0, base).split('\n');
    const r = ndjsonRoot(catalog, found.name, before);
    if (!r) return null;
    root = r;
  }
  const scan = scanJson(text.slice(base), pos - base);
  const top = scan.frames[scan.frames.length - 1];
  if (!top) return null;
  const path = keyPath(scan);
  if (path === null) return null;

  const inString = scan.strStart !== null;
  // The word being typed, quoted or bare.
  let from = pos;
  if (inString) from = base + scan.strStart!;
  else {
    const m = /[\w.@*-]+$/.exec(text.slice(base, pos));
    if (m) from = pos - m[0].length;
  }
  // Replace the rest of the token as well: up to a closing quote, or the end of the bare word.
  let to = pos;
  let followedByColon = false;
  if (inString) {
    const rest = /^[^"\n]*/.exec(text.slice(pos))![0];
    to = pos + rest.length;
    if (text[to] === '"') {
      to += 1;
      followedByColon = /^\s*:/.test(text.slice(to));
    }
  } else {
    to = pos + /^[\w.@*-]*/.exec(text.slice(pos))![0].length;
  }

  const asKey = top.kind === 'obj' && top.key === null && (!top.done || inString) && (!inString || scan.strIsKey);
  const asValue = (top.kind === 'obj' && top.key !== null && !top.done) || (top.kind === 'arr' && (!top.done || inString));
  if (!asKey && !asValue) return null;

  const options: BodyOption[] = [];
  if (asKey) {
    const alts = resolve(catalog, root, path);
    if (alts.length === 0) return null;
    options.push(...keyOptions(catalog, alts, top.keys, inString, followedByColon));
    if (wantsFieldKeys(catalog, alts) && fields && found.roots.target) {
      const f = await fields(found.roots.target);
      for (const fe of f.fields) {
        if (top.keys.has(fe.name)) continue;
        options.push({
          label: fe.name,
          detail: fe.kind,
          info: `Field of ${found.roots.target}`,
          insert: inString ? fe.name + '"' + (followedByColon ? '' : ': ') : `"${fe.name}": `,
          kind: 'field',
        });
      }
    }
  } else {
    const keyPathValue = top.kind === 'obj' ? [...path, top.key!] : path;
    const alts = resolve(catalog, root, keyPathValue);
    // The replaced range already covers a closing quote that was there, so a string value always gets its own.
    const quote = (v: string) => (inString ? `${v}"` : `"${v}"`);
    for (const alt of alts) {
      if (alt.k === 'enum') {
        for (const v of alt.v) options.push({ label: v, detail: 'value', info: '', insert: quote(v), kind: 'value' });
      } else if (alt.k === 'bool' && !inString) {
        for (const v of ['true', 'false']) options.push({ label: v, detail: 'boolean', info: '', insert: v, kind: 'value' });
      }
    }
    if (wantsFields(alts) && fields && found.roots.target) {
      const f = await fields(found.roots.target);
      for (const fe of f.fields) {
        options.push({ label: fe.name, detail: fe.kind, info: `Field of ${found.roots.target}`, insert: quote(fe.name), kind: 'field' });
      }
    }
  }
  if (options.length === 0) return null;
  return { from, to: pos, end: to, options, validFor: VALID_FOR };
}
