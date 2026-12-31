// Pure helpers of scripts/verify-console-catalog.mjs (no network, no catalog file), kept apart so they can be
// unit-tested: scripts/catalog-scripts.test.mjs (`node --test scripts/`).

/** Splits `s` at `sep` outside parentheses. */
export function splitTop(s, sep) {
  const out = [];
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

export const unwrap = (s) => (s.startsWith('(') && s.endsWith(')') ? s.slice(1, -1) : s);

/** The alternatives of a type descriptor with arrays seen through: [{k:'obj', id} | {k:'map', of} | {k:'leaf'}]. */
export function alts(desc) {
  if (!desc) return [];
  return splitTop(desc, '~').flatMap((p) => one(p));
}

function one(p) {
  if (p.startsWith('(')) return alts(unwrap(p));
  if (p.startsWith('arr:')) return alts(unwrap(p.slice(4)));
  if (p.startsWith('obj:')) return [{ k: 'obj', id: p.slice(4) }];
  if (p.startsWith('map:')) {
    const rest = p.slice(4);
    return [{ k: 'map', of: alts(unwrap(rest.slice(rest.indexOf(':') + 1))) }];
  }
  return [{ k: 'leaf' }];
}

/**
 * A value of the type the specification declares for a key, used as the probe value: a string for str/field/any,
 * 0 for num, true for bool, the first member for an enum, an empty list for a list, {} for obj/map. For a union
 * the first alternative decides. (A null value makes several parsers answer something other than "unknown field".)
 */
export function probeValue(desc) {
  if (typeof desc !== 'string' || desc === '') return 'probe';
  const first = splitTop(desc, '~')[0];
  if (first.startsWith('(')) return probeValue(unwrap(first));
  if (first.startsWith('arr:')) return [];
  if (first.startsWith('obj:') || first.startsWith('map:')) return {};
  if (first.startsWith('enum:')) return first.slice(5).split('|')[0];
  if (first === 'num') return 0;
  if (first === 'bool') return true;
  return 'probe';
}

/** The request body for a probe: the key with its typed value nested under its chain of parent keys. */
export function bodyFor(p) {
  let cur = { [p.key]: p.leaf };
  for (let i = p.chain.length - 1; i >= 0; i--) cur = { [p.chain[i]]: cur };
  return cur;
}

/**
 * True when an Elasticsearch error text says the parser does not know `key`. A text that says the parser "failed to
 * parse field [key]" means it DID dispatch to the key (the probe value was merely empty, for example a named object
 * such as a retriever or a query vector builder), so the key is known whatever nested message follows.
 */
export function unknownKey(text, key) {
  const k = key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  if (new RegExp(`failed to parse field \\[${k}\\]`).test(text)) return false;
  return new RegExp(`(unknown field \\[${k}\\]|does not support \\[${k}\\]|unknown query \\[${k}\\]|Unknown aggregation type \\[${k}\\]|unknown key \\[${k}\\]|Unrecognized field \\[${k}\\])`, 'i').test(text);
}

export const MISSING = /no handler found|Incorrect HTTP method|no endpoint|unrecognized path/i;

/** A concrete URL path for a template: every `{param}` becomes `placeholder`. */
export function concrete(template, placeholder) {
  return template.replace(/\{[^}]+\}/g, placeholder);
}

/** The probes the script skips because they make Elasticsearch 8.19.12 exit (null boost or _name in a script query). */
export function knownCrash(b) {
  return b.chain[b.chain.length - 1] === 'script' && (b.key === 'boost' || b.key === '_name');
}
