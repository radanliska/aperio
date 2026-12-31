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
import { alts, bodyFor, concrete as concreteWith, knownCrash, MISSING, probeValue, unknownKey } from './catalog-probe-lib.mjs';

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

// ---- path probes -----------------------------------------------------------------------------------
const concrete = (template) => concreteWith(template, PROBE);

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
// _validate/query checks the request parameters BEFORE it parses the body (and answers {"valid":false} otherwise), so a
// probe cannot tell a known key from an unknown one there: its query keys are probed through _search instead.
const NO_BODY_PROBE = new Set(['indices.validate_query']);
const READ_BODIES = new Set(['search', 'count', 'field_caps', 'explain', 'terms_enum', 'msearch', 'mget', 'render_search_template']);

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
    if (NO_BODY_PROBE.has(name)) continue;
    if (!WRITES && !READ_BODIES.has(name)) continue;
    const methods = String(row[0]).split(',');
    const method = ['POST', 'PUT', 'GET'].find((m) => methods.includes(m)) || methods[0];
    const mask = typeof row[4] === 'number' ? row[4] : 3;
    const ndjson = name === 'bulk' || name === 'msearch';
    if (ndjson) continue; // line-delimited bodies are not probed
    const base = { method, template: String(row[1]), name, mask, url: `${concrete(String(row[1]))}?${PARAM}` };
    const visit = (desc, chain, depth, visiting, amask = 3) => {
      if (depth > MAX_DEPTH) return;
      for (const a of alts(desc)) {
        if (a.k === 'obj') {
          const t = types[a.id];
          if (!t || visiting.has(a.id)) continue;
          for (const p of t.p) {
            const pmask = typeof p[3] === 'number' ? p[3] : 3;
            out.push({ kind: 'body', ...base, chain, key: p[0], leaf: probeValue(p[1]), mask: base.mask & pmask || pmask, amask });
            for (const alias of p[4] || []) {
              out.push({ kind: 'body', ...base, chain, key: alias, leaf: probeValue(p[1]), mask: base.mask & pmask || pmask, amask });
            }
            const next = new Set(visiting).add(a.id);
            visit(p[1], [...chain, p[0]], depth + 1, next, amask & pmask);
          }
        } else if (a.k === 'map') {
          for (const o of a.of) visit(descOf(o), [...chain, 'probe'], depth + 1, visiting, amask);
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
  bodies = bodies.filter((b) => !knownCrash(b));
  let truncated = false;
  if (paths.length + bodies.length > MAX_PROBES) {
    truncated = true;
    bodies = bodies.slice(0, Math.max(0, MAX_PROBES - paths.length));
  }
  console.log(`catalog ${CATALOG}`);
  console.log(`probes: ${paths.length} paths, ${bodies.length} body keys${truncated ? ` (cut at MAX_PROBES=${MAX_PROBES})` : ''}; writes ${WRITES ? 'ON' : 'off'}; depth ${MAX_DEPTH}`);
  if (DRY) {
    const kinds = {};
    for (const b of bodies) {
      const t = Array.isArray(b.leaf) ? 'list' : b.leaf === null ? 'null' : typeof b.leaf;
      kinds[t] = (kinds[t] || 0) + 1;
    }
    console.log(`probe value types: ${JSON.stringify(kinds)}`);
    return;
  }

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
    // The parent key does not exist on this major, so the cluster never reaches the child key: nothing to judge.
    if (((p.amask ?? 3) & bit) === 0) return;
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
