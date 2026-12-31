#!/usr/bin/env node
// Generates the REST console catalog (web/src/lib/consolecatalog.json) from the official
// machine-readable Elasticsearch specification (elastic/elasticsearch-specification,
// output/schema/schema.json), one schema per major: branch 8.19 and branch 9.4.
//
//   node scripts/gen-console-catalog.mjs [--spec-dir DIR] [--out FILE] [--refresh]
//
// - The two schemas are downloaded from raw.githubusercontent.com into --spec-dir (default
//   $TMPDIR/aperio-es-spec) and reused on later runs (--refresh downloads again).
// - Nothing is written by hand: every endpoint, path, body key, enum value, and description comes
//   from the specification. What this script chooses is only WHICH endpoints get a body catalog
//   (BODY_ENDPOINTS) and how much text is kept (one sentence per description).
// - Every entry carries a version mask `v`: 1 = only in 8.19, 2 = only in 9.x; absent = both.
//   The console shows a single-major entry as "8 only" / "9 only".
// - The output is bounded (see MAX_* below); the generator fails when a bound is exceeded.
//
// The catalog is generated from the specification, NOT verified against a live cluster: run
// scripts/verify-console-catalog.sh against Elasticsearch 8 and 9 for that.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import https from 'node:https';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
// Newest minor of each supported major: a catalog entry is "9" when the 9.x specification has it.
const SPEC_BRANCHES = { 8: '8.19', 9: '9.4' };
/** Highest minor a major's specification describes; an item that starts later is not in that major. */
const MAX_VERSION = { 8: [8, 19], 9: [9, 4] };

/** Deprecated endpoints that clusters still serve and users still type (kept although the spec deprecates them). */
export const KEEP_DEPRECATED = new Set(['indices.put_template', 'indices.get_template', 'indices.delete_template']);

/**
 * Corrections found by scripts/verify-console-catalog.sh against live clusters, for facts the specification does not
 * carry (a key backported to 8.19 without an availability tag). Key: `<TypeName>.<property>` (the specification
 * interface name); value: the mask to use (1 = 8.19 only, 2 = 9.x only, 3 = both).
 */
export const MASK_OVERRIDES = {
  // Query DSL `kql`, the `diversify` retriever and the chunk rescorer were backported to 8.19 (the live 8.19.26 accepts them).
  'QueryContainer.kql': 3,
  'RetrieverContainer.diversify': 3,
  'TextSimilarityReranker.chunk_rescorer': 3,
};

/** Whole types the live 8.19 accepts although only the 9.x specification has them (mask 3 for the type and its keys). */
export const TYPE_MASK_OVERRIDES = new Set(['KqlQuery', 'DiversifyRetriever', 'ChunkRescorer', 'ChunkRescorerChunkingSettings']);

/**
 * Keys the specification lists that live 8.19.26 and 9.4.10 both reject (found by scripts/verify-console-catalog.sh).
 * Key: `<TypeName>.<property>` of the type the key sits on (the concrete specification interface, inherited keys
 * included), or `body.<endpoint>.<property>` for a request body. The generator fails when an entry matches nothing,
 * so a stale entry cannot linger after the specification is fixed.
 */
export const DENY = new Set([
  'MoreLikeThisQuery.routing',
  'MoreLikeThisQuery.version',
  'MoreLikeThisQuery.version_type',
  'FieldCollapse.collapse',
  'InnerHits.field',
  'Highlight.max_fragment_length',
  'HighlightField.max_fragment_length',
  'body.render_search_template.file',
  'AggregationContainer.moving_avg',
  'AggregationContainer.line',
  'AutoDateHistogramAggregation.offset',
  'AutoDateHistogramAggregation.params',
  'DateHistogramAggregation.params',
  'CartesianBoundsAggregation.script',
  'GeoBoundsAggregation.script',
  'ChangePointAggregation.format',
  'CumulativeCardinalityAggregation.gap_policy',
  'CumulativeSumAggregation.gap_policy',
  'GeoCentroidAggregation.count',
  'GeoCentroidAggregation.location',
  'InferenceAggregation.format',
  'InferenceAggregation.gap_policy',
  'MovingPercentilesAggregation.format',
  'MovingPercentilesAggregation.gap_policy',
  'MovingPercentilesAggregation.keyed',
  'NormalizeAggregation.gap_policy',
  'ScriptedMetricAggregation.field',
  'ScriptedMetricAggregation.missing',
  'ScriptedMetricAggregation.script',
  'SignificantTextAggregation.execution_hint',
  'TermsAggregation.missing_bucket',
  'TermsAggregation.missing_order',
  'TopMetricsAggregation.field',
  'TopMetricsAggregation.missing',
  'TopMetricsAggregation.script',
]);

/** Keys the specification names wrongly: `<TypeName>.<property>` -> the name the clusters parse. */
export const RENAMES = {
  'SpecifiedDocument.id': '_id',
  'SpecifiedDocument.index': '_index',
};

/** DENY and RENAMES entries that matched something (the generator fails on a stale entry). */
const usedRules = new Set();

/** Endpoints whose request body gets a key catalog; every other endpoint only gets its path. */
export const BODY_ENDPOINTS = [
  'search',
  'count',
  'msearch',
  'async_search.submit',
  'search_template',
  'render_search_template',
  'field_caps',
  'explain',
  'terms_enum',
  'knn_search',
  'eql.search',
  'sql.query',
  'indices.validate_query',
  'indices.update_aliases',
  'indices.put_alias',
  'indices.create',
  'indices.put_settings',
  'indices.put_mapping',
  'indices.put_index_template',
  'indices.put_template',
  'indices.simulate_index_template',
  'indices.simulate_template',
  'indices.rollover',
  'indices.analyze',
  'indices.clone',
  'indices.shrink',
  'indices.split',
  'indices.put_data_lifecycle',
  'cluster.put_component_template',
  'cluster.put_settings',
  'cluster.reroute',
  'reindex',
  'update_by_query',
  'delete_by_query',
  'update',
  'bulk',
  'mget',
  'ilm.put_lifecycle',
  'slm.put_lifecycle',
  'snapshot.create',
  'snapshot.create_repository',
  'snapshot.restore',
  'ingest.put_pipeline',
  'ingest.simulate',
];

/** Types kept as an opaque object (no property list): they are huge and rarely typed by hand. */
const OPAQUE = new Set(['_types.mapping.RuntimeField', '_types.Script']);

const MAX_DESC = 96;
const MAX_ENUM = 24;
const MAX_PROPS = 80;
export const MAX_RAW_BYTES = 900 * 1024;

// ---------------------------------------------------------------------------------------------
// download
// ---------------------------------------------------------------------------------------------
function download(url, file) {
  return new Promise((resolve, reject) => {
    https
      .get(url, { headers: { 'User-Agent': 'aperio-catalog-generator' } }, (res) => {
        if (res.statusCode !== 200) {
          reject(new Error(`${url}: HTTP ${res.statusCode}`));
          return;
        }
        const out = fs.createWriteStream(file);
        res.pipe(out);
        out.on('finish', () => out.close(resolve));
        out.on('error', reject);
      })
      .on('error', reject);
  });
}

async function loadSchema(dir, major, refresh) {
  const branch = SPEC_BRANCHES[major];
  const file = path.join(dir, `schema-${branch}.json`);
  if (refresh || !fs.existsSync(file)) {
    fs.mkdirSync(dir, { recursive: true });
    const url = `https://raw.githubusercontent.com/elastic/elasticsearch-specification/${branch}/output/schema/schema.json`;
    process.stderr.write(`downloading ${url}\n`);
    await download(url, file);
  }
  return JSON.parse(fs.readFileSync(file, 'utf8'));
}

// ---------------------------------------------------------------------------------------------
// text helpers
// ---------------------------------------------------------------------------------------------
/** The first sentence of a description, on one line, at most MAX_DESC characters. */
export function oneLine(text) {
  if (!text) return '';
  let t = String(text).replace(/\s+/g, ' ').trim();
  // Drop markdown links and admonition markers.
  t = t.replace(/\[([^\]]+)\]\([^)]*\)/g, '$1').replace(/^(IMPORTANT|NOTE|TIP|WARNING):\s*/i, '');
  const m = /^(.+?[.!?])(\s|$)/.exec(t);
  if (m) t = m[1];
  if (t.length > MAX_DESC) t = t.slice(0, MAX_DESC - 1).replace(/[\s,;:(]+\S*$/, '') + '\u2026';
  return t;
}

const key = (n) => `${n.namespace}.${n.name}`;

// ---------------------------------------------------------------------------------------------
// one version: schema -> model
// ---------------------------------------------------------------------------------------------
/** Parses "8.19.0" to [8, 19]; null when absent. */
function ver(v) {
  const m = /^(\d+)\.(\d+)/.exec(v || '');
  return m ? [Number(m[1]), Number(m[2])] : null;
}

/** True when `since` starts after the newest minor of `major`. */
export function startsAfter(since, major) {
  const v = ver(since);
  if (!v) return false;
  const [mm, mn] = MAX_VERSION[major];
  return v[0] > mm || (v[0] === mm && v[1] > mn);
}

/**
 * Whether an item is part of the stack API of `major`: it has stack availability, is public (not private, not behind
 * a feature flag), and does not start after the newest minor of that major. Serverless-only items have no `stack`.
 */
export function inStack(av, major) {
  if (!av) return true;
  if (!av.stack) return false;
  if (av.stack.visibility === 'private' || av.stack.visibility === 'feature_flag') return false;
  return !startsAfter(av.stack.since, major);
}

/** True when the only thing keeping a stack item out is `visibility: private`. */
function onlyPrivate(av, major) {
  return !!av?.stack && av.stack.visibility === 'private' && !startsAfter(av.stack.since, major);
}

/** The path parameters that must be present, from the request definition. */
export function requiredParams(req) {
  return (req?.path || []).filter((p) => p.required).map((p) => p.name);
}

/** A url is usable only when it names every required path parameter (and only parameters the request declares). */
export function urlComplete(url, req) {
  const used = new Set([...url.path.matchAll(/\{([^}]+)\}/g)].map((m) => m[1]));
  return requiredParams(req).every((n) => used.has(n));
}

function paramKind(endpoint, param) {
  const n = endpoint;
  if (param === 'index' || param === 'indices' || param === 'target') return 'index';
  if (param === 'repository') return 'repo';
  if (param === 'snapshot') return 'snapshot';
  if (param === 'policy' && n.startsWith('ilm.')) return 'policy';
  if (param === 'name') {
    if (/alias/.test(n)) return 'alias';
    if (/^indices\.(get|delete|exists)_data_stream|^indices\.(get|put|delete|explain)_data_lifecycle|^indices\.data_streams_stats|^indices\.migrate_to_data_stream|^indices\.promote_data_stream/.test(n))
      return 'datastream';
    if (/^indices\.(get|delete|exists|put|simulate)_index_template|^indices\.simulate_template/.test(n)) return 'template:index';
    if (/^cluster\.(get|delete|exists|put)_component_template/.test(n)) return 'template:component';
    if (/^indices\.(get|delete|exists|put)_template/.test(n)) return 'template:legacy';
    if (/^snapshot\..*repository/.test(n)) return 'repo';
    if (n.startsWith('ilm.')) return 'policy';
  }
  return '';
}

class Builder {
  constructor(schema, major) {
    this.schema = schema;
    this.major = major;
    this.byKey = new Map();
    for (const t of schema.types) this.byKey.set(key(t.name), t);
    /** key -> {c, desc, props:[{name, aliases, desc, d}], extra} */
    this.types = new Map();
    this.queue = [];
    this.guard = new Set();
  }

  /** The descriptor (structured) of a value type. */
  desc(v, depth = 0) {
    if (!v || depth > 12) return { k: 'any' };
    switch (v.kind) {
      case 'instance_of':
        return this.ref(v.type, depth);
      case 'array_of':
        return { k: 'arr', of: this.desc(v.value, depth + 1) };
      case 'dictionary_of':
      case 'named_value_of':
        return {
          k: 'map',
          key: v.key && v.key.kind === 'instance_of' && v.key.type.name === 'Field' ? 'field' : 'name',
          of: this.desc(v.value, depth + 1),
        };
      case 'union_of':
        return this.union(v.items.map((i) => this.desc(i, depth + 1)));
      case 'literal_value':
        if (typeof v.value === 'number') return { k: 'num' };
        if (typeof v.value === 'boolean') return { k: 'bool' };
        return { k: 'enum', v: [String(v.value)] };
      case 'tuple_of':
        return { k: 'arr', of: { k: 'any' } };
      default:
        return { k: 'any' };
    }
  }

  ref(t, depth) {
    if (t.namespace === '_builtins') {
      if (t.name === 'string') return { k: 'str' };
      if (t.name === 'boolean') return { k: 'bool' };
      if (t.name === 'number') return { k: 'num' };
      return { k: 'any' };
    }
    const kk = key(t);
    if (kk === '_types.Field') return { k: 'field' };
    const def = this.byKey.get(kk);
    if (!def) return { k: 'any' };
    if (def.kind === 'enum') {
      return { k: 'enum', v: def.members.slice(0, MAX_ENUM).map((m) => m.name) };
    }
    if (def.kind === 'type_alias') {
      if (this.guard.has(kk)) return { k: 'any' };
      this.guard.add(kk);
      const d = this.desc(def.type, depth + 1);
      this.guard.delete(kk);
      return d;
    }
    if (def.kind === 'interface') {
      this.want(kk);
      return { k: 'obj', t: kk };
    }
    return { k: 'any' };
  }

  union(items) {
    const flat = [];
    for (const i of items) (i.k === 'union' ? i.of : [i]).forEach((x) => flat.push(x));
    const uniq = [];
    const seen = new Set();
    for (const i of flat) {
      const s = JSON.stringify(i);
      if (!seen.has(s)) {
        seen.add(s);
        uniq.push(i);
      }
    }
    const prim = new Set(['str', 'num', 'bool', 'any']);
    const rich = uniq.filter((i) => !prim.has(i.k));
    let out;
    if (rich.length > 0) {
      out = rich;
      // A plain boolean stays useful next to an object (true / false values).
      if (uniq.some((i) => i.k === 'bool')) out = [...rich, { k: 'bool' }];
    } else if (uniq.some((i) => i.k === 'bool') && uniq.length === 1) out = [{ k: 'bool' }];
    else if (uniq.some((i) => i.k === 'str')) out = [{ k: 'str' }];
    else out = uniq.slice(0, 1);
    // `X` next to `X[]`: arrays are transparent for the console, keep one.
    const arrOf = new Set(out.filter((i) => i.k === 'arr').map((i) => JSON.stringify(i.of)));
    out = out.filter((i) => i.k === 'arr' || !arrOf.has(JSON.stringify(i)));
    return out.length === 1 ? out[0] : { k: 'union', of: out };
  }

  want(kk) {
    if (this.types.has(kk)) return;
    this.types.set(kk, null); // reserved: filled when dequeued
    this.queue.push(kk);
  }

  flush() {
    while (this.queue.length > 0) {
      const kk = this.queue.shift();
      this.types.set(kk, this.buildType(kk));
    }
  }

  propsOf(def, depth = 0) {
    const out = [];
    if (def.inherits && depth < 5) {
      const base = this.byKey.get(key(def.inherits.type));
      if (base && base.kind === 'interface') out.push(...this.propsOf(base, depth + 1));
    }
    out.push(...(def.properties || []));
    return out;
  }

  buildType(kk) {
    const def = this.byKey.get(kk);
    const t = { c: def.variants?.kind === 'container', desc: oneLine(def.description), props: [], extra: null };
    if (OPAQUE.has(kk)) return t;
    const seen = new Set();
    for (const p of this.propsOf(def)) {
      if (t.props.length >= MAX_PROPS) break;
      if (!inStack(p.availability, this.major)) continue;
      if (p.containerProperty && p.name === 'meta') continue;
      const ruleKey = `${def.name.name}.${p.name}`;
      if (DENY.has(ruleKey)) {
        usedRules.add(ruleKey);
        continue;
      }
      let name = p.name;
      if (ruleKey in RENAMES) {
        usedRules.add(ruleKey);
        name = RENAMES[ruleKey];
      }
      if (seen.has(name)) continue;
      seen.add(name);
      t.props.push({ name, aliases: p.aliases || [], desc: oneLine(p.description), d: this.desc(p.type), since: ver(p.availability?.stack?.since), owner: def.name.name, dep: !!p.deprecation });
    }
    const ap = (def.behaviors || []).find((b) => b.type.name === 'AdditionalProperty' && b.generics);
    if (ap) {
      const [kv, vv] = ap.generics;
      t.extra = {
        k: 'map',
        key: kv.kind === 'instance_of' && kv.type.name === 'Field' ? 'field' : 'name',
        of: this.desc(vv),
      };
    }
    return t;
  }

  /** Endpoints with their urls and, for BODY_ENDPOINTS, the body descriptor. */
  endpoints() {
    const out = [];
    for (const e of this.schema.endpoints) {
      if (!inStack(e.availability, this.major) && !(this.keepPrivate?.has(e.name) && !e.deprecation && onlyPrivate(e.availability, this.major)))
        continue;
      if (e.name.startsWith('_internal')) continue;
      const req = e.request ? this.byKey.get(key(e.request)) : null;
      const kinds = {};
      for (const p of req?.path || []) kinds[p.name] = paramKind(e.name, p.name);
      const urls = (e.urls || []).filter((u) => !u.deprecation && urlComplete(u, req));
      if (urls.length === 0) continue;
      let body = null;
      if (req && BODY_ENDPOINTS.includes(e.name) && req.body) {
        if (req.body.kind === 'properties') {
          const synth = `body.${e.name}`;
          const props = (req.body.properties || [])
            .filter((p) => inStack(p.availability, this.major))
            .filter((p) => {
              const rk = `${synth}.${p.name}`;
              if (DENY.has(rk)) usedRules.add(rk);
              return !DENY.has(rk);
            })
            .slice(0, MAX_PROPS)
            .map((p) => ({ name: p.name, aliases: p.aliases || [], desc: oneLine(p.description), d: this.desc(p.type), since: ver(p.availability?.stack?.since), owner: synth, dep: !!p.deprecation }));
          this.types.set(synth, { c: false, desc: '', props, extra: null });
          body = { k: 'obj', t: synth };
        } else if (req.body.kind === 'value') {
          body = this.desc(req.body.value);
        }
        this.flush();
      }
      out.push({
        name: e.name,
        deprecated: !!e.deprecation,
        since: ver(e.availability?.stack?.since),
        desc: oneLine(e.description),
        privilege: e.privileges || null,
        urls: urls.map((u) => ({ m: u.methods, p: u.path })),
        kinds,
        body,
      });
    }
    this.flush();
    return out;
  }
}

// ---------------------------------------------------------------------------------------------
// merging the two majors
// ---------------------------------------------------------------------------------------------
function mergeMask(a, b) {
  return (a ? 1 : 0) | (b ? 2 : 0);
}

/**
 * The mask after the two corrections the specification itself supports: an item the 9.x specification dates to a
 * release at or before 8.19 exists in 8.19 as well (a backport the 8.19 specification missed), and a manual override
 * from a live check wins over both.
 */
export function fixMask(mask, since, overrideKey) {
  if (overrideKey in MASK_OVERRIDES) return MASK_OVERRIDES[overrideKey];
  if (mask === 2 && since && !startsAfter(since.join('.'), 8)) return 3;
  return mask;
}

function build(schemas) {
  const models = {};
  for (const major of [8, 9]) {
    const b = new Builder(schemas[major], major);
    // The 9.x specification marks some endpoints that 8.19 documents (node shutdown, autoscaling) as private: they
    // are not documented for 9, but the cluster still serves them. Keep them unless the endpoint is deprecated.
    if (major === 9) b.keepPrivate = new Set(models[8].endpoints.filter((e) => !e.deprecated).map((e) => e.name));
    models[major] = { b, endpoints: b.endpoints(), types: b.types };
  }

  // ---- ids for types
  const allKeys = new Set([...models[8].types.keys(), ...models[9].types.keys()]);
  const nameCount = new Map();
  for (const k of allKeys) {
    const short = k.startsWith('body.') ? k : k.slice(k.lastIndexOf('.') + 1);
    nameCount.set(short, (nameCount.get(short) || 0) + 1);
  }
  const idOf = new Map();
  for (const k of allKeys) {
    if (k.startsWith('body.')) {
      idOf.set(k, k);
      continue;
    }
    const short = k.slice(k.lastIndexOf('.') + 1);
    if (nameCount.get(short) === 1) idOf.set(k, short);
    else {
      const ns = k.slice(0, k.lastIndexOf('.')).split('.').pop();
      idOf.set(k, `${ns}.${short}`);
    }
  }

  // A union is `A~B`; inside `arr:` or `map:` it is wrapped as `(A~B)`.
  const wrap = (d, major) => (d.k === 'union' ? `(${str(d, major)})` : str(d, major));
  const str = (d, major) => {
    switch (d.k) {
      case 'str':
      case 'num':
      case 'bool':
      case 'any':
      case 'field':
        return d.k;
      case 'enum':
        for (const v of d.v) {
          if (/[~()|]/.test(v)) throw new Error(`enum value ${JSON.stringify(v)} needs escaping`);
        }
        return `enum:${d.v.join('|')}`;
      case 'obj':
        return `obj:${idOf.get(d.t)}`;
      case 'arr':
        return `arr:${wrap(d.of, major)}`;
      case 'map':
        return `map:${d.key}:${wrap(d.of, major)}`;
      case 'union':
        return d.of.map((x) => str(x, major)).join('~');
      default:
        return 'any';
    }
  };

  // ---- types
  const types = {};
  for (const k of [...allKeys].sort()) {
    const a = models[8].types.get(k);
    const b = models[9].types.get(k);
    const base = a || b;
    const entry = {};
    if (base.desc) entry.d = base.desc;
    if (base.c) entry.c = 1;
    const shortName = k.startsWith('body.') ? k : k.slice(k.lastIndexOf('.') + 1);
    const wholeType = TYPE_MASK_OVERRIDES.has(shortName);
    if (wholeType) usedRules.add(`type:${shortName}`);
    const mask = wholeType ? 3 : mergeMask(a, b);
    if (mask !== 3) entry.v = mask;
    const props = new Map();
    for (const [major, t] of [[8, a], [9, b]]) {
      if (!t) continue;
      for (const p of t.props) {
        const cur = props.get(p.name) || { p, mask: 0, major, dep: true };
        cur.mask |= major === 8 ? 1 : 2;
        // Deprecated in every major that has it: dropped. Deprecated in one major only: still served by the other.
        cur.dep = cur.dep && p.dep;
        props.set(p.name, cur);
      }
    }
    for (const cur of props.values()) {
      const ok = `${cur.p.owner}.${cur.p.name}`;
      if (ok in MASK_OVERRIDES) usedRules.add(ok);
      cur.mask = wholeType ? 3 : fixMask(cur.mask, cur.p.since, ok);
    }
    entry.p = [...props.values()].filter((c) => !c.dep).map(({ p, mask: m, major }) => {
      const row = [p.name, str(p.d, major), p.desc];
      if (m !== 3) row.push(m);
      else if (p.aliases.length) row.push(3);
      if (p.aliases.length) row.push(p.aliases);
      return row;
    });
    const extra = (a || b).extra;
    if (extra) entry.x = str(extra, a ? 8 : 9);
    types[idOf.get(k)] = entry;
  }

  // ---- endpoints
  const merged = new Map();
  const deprecatedIn = new Map();
  for (const major of [8, 9]) {
    for (const e of models[major].endpoints) {
      if (e.deprecated) deprecatedIn.set(e.name, (deprecatedIn.get(e.name) || 0) + 1);
    }
  }
  for (const major of [8, 9]) {
    for (const e of models[major].endpoints) {
      // Deprecated in every major that has it: clusters may still answer, but the console does not suggest it.
      const present = models[8].endpoints.some((x) => x.name === e.name) + models[9].endpoints.some((x) => x.name === e.name);
      if (deprecatedIn.get(e.name) === present && !KEEP_DEPRECATED.has(e.name)) continue;
      const cur = merged.get(e.name) || { e, mask: 0, urls: new Map(), body: null };
      cur.mask |= major === 8 ? 1 : 2;
      for (const u of e.urls) {
        const k2 = u.p;
        const entry = cur.urls.get(k2) || { m: new Set(), mask: 0, kinds: e.kinds };
        u.m.forEach((m) => entry.m.add(m));
        entry.mask |= major === 8 ? 1 : 2;
        cur.urls.set(k2, entry);
      }
      if (!cur.body && e.body) cur.body = str(e.body, major);
      merged.set(e.name, cur);
    }
  }
  const endpoints = [];
  for (const [name, c] of [...merged.entries()].sort((x, y) => x[0].localeCompare(y[0]))) {
    for (const [p, u] of [...c.urls.entries()].sort((x, y) => x[0].localeCompare(y[0]))) {
      const tpl = p.replace(/\{([^}]+)\}/g, (_, n) => {
        const k = u.kinds[n];
        return k ? `{${n}:${k}}` : `{${n}}`;
      });
      const row = [[...u.m].sort().join(','), tpl, name, c.e.desc];
      const mask = u.mask;
      const hasBody = !!c.body;
      if (mask !== 3 || hasBody) row.push(mask);
      if (hasBody) row.push(c.body);
      endpoints.push(row);
    }
  }
  const stale = [...DENY, ...Object.keys(RENAMES), ...Object.keys(MASK_OVERRIDES), ...[...TYPE_MASK_OVERRIDES].map((t) => `type:${t}`)].filter(
    (r) => !usedRules.has(r),
  );
  if (stale.length > 0) throw new Error(`rules that match nothing in the specification (remove or fix them): ${stale.join(', ')}`);
  return { types, endpoints };
}

// ---------------------------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------------------------
async function main() {
  const args = process.argv.slice(2);
  const opt = (n, d) => {
    const i = args.indexOf(n);
    return i >= 0 ? args[i + 1] : d;
  };
  const dir = opt('--spec-dir', path.join(os.tmpdir(), 'aperio-es-spec'));
  const out = opt('--out', path.join(HERE, '..', 'web', 'src', 'lib', 'consolecatalog.json'));
  const refresh = args.includes('--refresh');
  const schemas = {};
  for (const major of [8, 9]) schemas[major] = await loadSchema(dir, major, refresh);
  const { types, endpoints } = build(schemas);
  const doc = {
    // Row layouts: endpoints [methods, path template, endpoint name, description, mask?, body?],
    // types[id] {d description, c container, v mask, x extra-key type, p [[name, type, desc, mask?, aliases?]]}.
    // A path parameter `{name:kind}` names what the console suggests there.
    // Type strings: str num bool any field | enum:a|b | obj:Id | arr:T | map:field|name:T | A~B (union, wrapped in
    // parentheses inside arr: and map:).
    // Masks: 1 = 8.19 only, 2 = 9.0 only, absent = both.
    spec: { 8: SPEC_BRANCHES[8], 9: SPEC_BRANCHES[9] },
    endpoints,
    types,
  };
  const text = JSON.stringify(doc);
  if (text.length > MAX_RAW_BYTES) {
    throw new Error(`the catalog is ${text.length} bytes, over the ${MAX_RAW_BYTES} byte bound: trim BODY_ENDPOINTS or OPAQUE`);
  }
  fs.writeFileSync(out, text + '\n');
  process.stderr.write(
    `wrote ${out}: ${text.length} bytes, ${endpoints.length} endpoint rows, ${Object.keys(types).length} types\n`,
  );
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((e) => {
    process.stderr.write(`${e.stack || e}\n`);
    process.exit(1);
  });
}
