#!/usr/bin/env node
// Checks the REST console catalog (web/src/lib/consolecatalog.json) against a LIVE Elasticsearch:
// every catalogued path template and the body keys down to a bounded depth. Started by
// scripts/verify-console-catalog.sh (read its header for the variables and the safety notes).
//
// How a probe stays side-effect free: every request carries the query parameter
// `aperio_catalog_probe=1`, which no Elasticsearch handler knows. A handler parses its path and
// body first and rejects an unknown parameter BEFORE it runs, so:
//   - a route that does not exist answers "no handler found" / "Incorrect HTTP method";
//   - a route that exists (and a body whose keys are all known) answers "unrecognized parameter";
//   - a body with a key the parser does not know answers "unknown field [key]" (and similar).
// By default only GET routes are probed; PROBE_WRITES=1 also probes POST, PUT, and DELETE routes
// and write bodies. That relies on the parameter check coming first: run it on a throwaway
// cluster the first time.
import { execSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const env = process.env;
const BASE = (env.ES_URL || '').replace(/\/+$/, '');
const DRY = env.DRY_RUN === '1';
const WRITES = env.PROBE_WRITES === '1';
const MAX_DEPTH = Number(env.PROBE_DEPTH || 3);
const MAX_PROBES = Number(env.MAX_PROBES || 10000);
const CONCURRENCY = Number(env.CONCURRENCY || 4);
const CATALOG = env.CATALOG || path.join(HERE, '..', 'web', 'src', 'lib', 'consolecatalog.json');
const PROBE = 'aperio-catalog-probe';
const PARAM = 'aperio_catalog_probe=1';

if (!DRY && !BASE) {
  console.error('ES_URL is required (for example https://localhost:9201)');
  process.exit(2);
}

const catalog = JSON.parse(fs.readFileSync(CATALOG, 'utf8'));
const types = catalog.types;

// ---- type descriptors (same grammar as web/src/lib/consolecatalog.ts) --------------------------
function splitTop(s, sep) {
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
const unwrap = (s) => (s.startsWith('(') && s.endsWith(')') ? s.slice(1, -1) : s);
function alts(desc) {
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

// ---- the live cluster ----------------------------------------------------------------------------
function headers() {
  const h = { 'content-type': 'application/json', accept: 'application/json' };
  if (env.ES_API_KEY) h.authorization = `ApiKey ${env.ES_API_KEY}`;
  else if (env.ES_USER) h.authorization = 'Basic ' + Buffer.from(`${env.ES_USER}:${env.ES_PASSWORD || ''}`).toString('base64');
  return h;
}

// Requests that made the cluster exit (an Elasticsearch bug, not a catalog error). The probe is recorded, the
// script waits for the cluster to come back (the container restarts), and goes on.
const crashed = [];
async function waitForCluster() {
  // RESTART_CMD brings the cluster back when it does not restart by itself (for example `scripts/stack.sh es8`).
  if (env.RESTART_CMD) {
    try {
      execSync(env.RESTART_CMD, { stdio: 'ignore' });
    } catch {
      /* the wait below decides */
    }
  }
  for (let i = 0; i < 90; i++) {
    try {
      const r = await fetch(`${BASE}/`, { headers: headers() });
      if (r.status < 500) return true;
    } catch {
      /* still down */
    }
    await new Promise((r) => setTimeout(r, 2000));
  }
  return false;
}
async function call(method, url, body) {
  if (env.TRACE) console.error(`> ${method} ${url} ${body === undefined ? '' : JSON.stringify(body)}`);
  let res;
  try {
    res = await fetch(BASE + url, { method, headers: headers(), body: body === undefined ? undefined : JSON.stringify(body) });
  } catch (e) {
    if (url === '/') throw e;
    const what = `${method} ${url.replace(/\?.*/, '')} ${body === undefined ? '' : JSON.stringify(body)}`;
    if (!(await waitForCluster())) throw new Error(`the cluster did not answer after: ${what}`);
    crashed.push(what);
    return { status: 599, text: 'the cluster exited on this request' };
  }
  return { status: res.status, text: await res.text() };
}

function reasons(text) {
  try {
    const j = JSON.parse(text);
    const out = [];
    const walk = (e) => {
      if (!e || typeof e !== 'object') return;
      if (typeof e.reason === 'string') out.push(e.reason);
      (e.root_cause || []).forEach(walk);
      walk(e.caused_by);
    };
    if (typeof j.error === 'string') out.push(j.error);
    else walk(j.error);
    return out.join(' | ');
  } catch {
    return text.slice(0, 300);
  }
}

const MISSING = /no handler found|Incorrect HTTP method|no endpoint|unrecognized path/i;

// ---- path probes -----------------------------------------------------------------------------------
function concrete(template) {
  return template.replace(/\{[^}]+\}/g, PROBE);
}

function pathProbes() {
  const out = [];
  for (const row of catalog.endpoints) {
    const [methods, template, name] = row;
    const mask = typeof row[4] === 'number' ? row[4] : 3;
    for (const m of String(methods).split(',')) {
      if (m === 'HEAD') continue;
      if (m !== 'GET' && !WRITES) continue;
      out.push({ kind: 'path', method: m, template, name, mask, url: `${concrete(template)}?${PARAM}` });
    }
  }
  return out;
}

// ---- body probes -----------------------------------------------------------------------------------
const READ_BODIES = new Set(['search', 'count', 'indices.validate_query', 'field_caps', 'explain', 'terms_enum', 'msearch', 'mget', 'render_search_template']);

/** Properties reachable below `desc`, as {chain: [keys], key, mask}. */
function bodyProbes() {
  const out = [];
  const seen = new Set();
  for (const row of catalog.endpoints) {
    const body = row[5];
    if (!body) continue;
    const name = String(row[2]);
    if (seen.has(name)) continue;
    seen.add(name);
    if (!WRITES && !READ_BODIES.has(name)) continue;
    const methods = String(row[0]).split(',');
    const method = ['POST', 'PUT', 'GET'].find((m) => methods.includes(m)) || methods[0];
    const mask = typeof row[4] === 'number' ? row[4] : 3;
    const ndjson = name === 'bulk' || name === 'msearch';
    if (ndjson) continue; // line-delimited bodies are not probed
    const base = { method, template: String(row[1]), name, mask, url: `${concrete(String(row[1]))}?${PARAM}` };
    const visit = (desc, chain, depth, visiting) => {
      if (depth > MAX_DEPTH) return;
      for (const a of alts(desc)) {
        if (a.k === 'obj') {
          const t = types[a.id];
          if (!t || visiting.has(a.id)) continue;
          for (const p of t.p) {
            const pmask = typeof p[3] === 'number' ? p[3] : 3;
            out.push({ kind: 'body', ...base, chain, key: p[0], leaf: leafValue(p[1]), mask: base.mask & pmask || pmask });
            for (const alias of p[4] || []) {
              out.push({ kind: 'body', ...base, chain, key: alias, leaf: leafValue(p[1]), mask: base.mask & pmask || pmask });
            }
            const next = new Set(visiting).add(a.id);
            visit(p[1], [...chain, p[0]], depth + 1, next);
          }
        } else if (a.k === 'map') {
          for (const o of a.of) visit(descOf(o), [...chain, 'probe'], depth + 1, visiting);
        }
      }
    };
    visit(body, [], 0, new Set());
  }
  return out;
}
function descOf(a) {
  return a.k === 'obj' ? `obj:${a.id}` : 'any';
}
function leafValue(desc) {
  // A list-typed key probed with null is read as "not supported" by several query parsers, so send an empty list.
  if (typeof desc === 'string' && desc.startsWith('arr:')) return [];
  const a = alts(desc)[0];
  if (a && (a.k === 'obj' || a.k === 'map')) return {};
  return null;
}

function bodyFor(p) {
  let cur = { [p.key]: p.leaf };
  for (let i = p.chain.length - 1; i >= 0; i--) cur = { [p.chain[i]]: cur };
  return cur;
}

function unknownKey(text, key) {
  const k = key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return new RegExp(`(unknown field \\[${k}\\]|does not support \\[${k}\\]|unknown query \\[${k}\\]|Unknown aggregation type \\[${k}\\]|unknown key \\[${k}\\]|Unrecognized field \\[${k}\\])`, 'i').test(text);
}

// ---- run -----------------------------------------------------------------------------------------------
async function pool(items, worker) {
  let i = 0;
  const run = async () => {
    while (i < items.length) {
      const my = items[i++];
      await worker(my);
    }
  };
  await Promise.all(Array.from({ length: CONCURRENCY }, run));
}

async function main() {
  let paths = pathProbes();
  let bodies = bodyProbes();
  // Elasticsearch 8.19.12 exits (AssertionError "Impossible token received: VALUE_NULL") when a script query
  // carries a null boost or _name; those probes would only restart the cluster, so they are left out.
  const KNOWN_CRASH = (b) => b.chain[b.chain.length - 1] === 'script' && (b.key === 'boost' || b.key === '_name');
  bodies = bodies.filter((b) => !KNOWN_CRASH(b));
  let truncated = false;
  if (paths.length + bodies.length > MAX_PROBES) {
    truncated = true;
    bodies = bodies.slice(0, Math.max(0, MAX_PROBES - paths.length));
  }
  console.log(`catalog ${CATALOG}`);
  console.log(`probes: ${paths.length} paths, ${bodies.length} body keys${truncated ? ` (cut at MAX_PROBES=${MAX_PROBES})` : ''}; writes ${WRITES ? 'ON' : 'off'}; depth ${MAX_DEPTH}`);
  if (DRY) return;

  const info = JSON.parse((await call('GET', '/')).text);
  const version = info.version?.number || '?';
  const major = String(version).split('.')[0];
  const bit = major === '8' ? 1 : major === '9' ? 2 : 3;
  console.log(`cluster: Elasticsearch ${version} (major ${major})`);

  const fails = [];
  const maskMismatch = [];
  const unsure = [];
  let ok = 0;

  await pool(paths, async (p) => {
    const r = await call(p.method, p.url);
    if (r.status === 599) return;
    if (r.status === 401 || r.status === 403) return void unsure.push(`${p.method} ${p.template} -> ${r.status}`);
    const missing = MISSING.test(r.text);
    const expected = (p.mask & bit) !== 0;
    if (missing && expected) fails.push(`FAIL path  ${p.method} ${p.template}  (${p.name})  ${reasons(r.text).slice(0, 120)}`);
    else if (!missing && !expected) maskMismatch.push(`MASK path  ${p.method} ${p.template}  (${p.name}) exists on ${major} but the catalog says ${p.mask === 1 ? '8 only' : '9 only'}`);
    else ok++;
  });

  await pool(bodies, async (p) => {
    const r = await call(p.method, p.url, bodyFor(p));
    if (r.status === 599) return;
    if (r.status === 401 || r.status === 403) return void unsure.push(`body ${p.name} ${[...p.chain, p.key].join('.')} -> ${r.status}`);
    const text = reasons(r.text);
    const missingRoute = MISSING.test(r.text);
    const unknown = !missingRoute && unknownKey(text, p.key);
    const expected = (p.mask & bit) !== 0;
    const where = `${p.method} ${p.template} body ${[...p.chain, p.key].join('.')}`;
    if (missingRoute) unsure.push(`${where} -> route missing`);
    else if (unknown && expected) fails.push(`FAIL body  ${where}  (${p.name})  ${text.slice(0, 140)}`);
    else if (!unknown && !expected) maskMismatch.push(`MASK body  ${where}  accepted on ${major} but the catalog says ${p.mask === 1 ? '8 only' : '9 only'}`);
    else ok++;
  });

  fails.sort();
  maskMismatch.sort();
  for (const l of fails) console.log(l);
  for (const l of maskMismatch) console.log(l);
  for (const c of crashed) console.log(`CRASH the cluster exited on: ${c}`);
  console.log(`\nok ${ok}, FAIL ${fails.length}, mask mismatch ${maskMismatch.length}, could not tell (401/403, route missing for a body probe) ${unsure.length}, cluster exited ${crashed.length}`);
  if (unsure.length > 0 && env.SHOW_UNSURE === '1') for (const l of unsure) console.log(`  ? ${l}`);
  process.exit(fails.length > 0 ? 1 : 0);
}

main().catch((e) => {
  console.error(e.stack || e);
  process.exit(2);
});
