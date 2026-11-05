#!/usr/bin/env node
// Whole-process memory and latency of a release ap-server on the synthetic 50k/200 cluster
// (docs/ARCHITECTURE.md 3.2, "Memory and allocator"). Needs Node 20+.
//
//   ap-mockes --listen 127.0.0.1:9400                               # 50k indices, 200 nodes
//   NO_COLOR=1 RUST_LOG=info,ap_es=debug APERIO_SESSION_KEY=... \
//     ap-server --dev-auth --insecure-cookies --listen 127.0.0.1:9401 --config bench.toml > server.log &
//   node scripts/bench/rss.mjs --server http://127.0.0.1:9401 --mock http://127.0.0.1:9400 \
//     --pid $! --log server.log --out result.json --csv rss.csv
//
// bench.toml: `[cache] refresh_interval = "10s"` and one cluster `mock` -> the mock.
//
// Phases, one after the other in the same server process:
//   a  one user logs in, loads the first snapshot, then idles
//   b  that user holds an SSE stream and polls windows for 5 minutes; the mock changes now and then
//   c  ten distinct users (own name and password, so ten snapshots) poll and hold a stream, 5 minutes
//   d  everybody leaves; RSS is watched for 3 minutes (the idle cache is released after 60 s)
// Every phase length can be overridden: --secs a=45,b=300,c=300,d=180.

import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';

const args = new Map();
for (let i = 2; i < process.argv.length; i += 2) args.set(process.argv[i].replace(/^--/, ''), process.argv[i + 1]);
const SERVER = args.get('server') ?? 'http://127.0.0.1:9401';
const MOCK = args.get('mock') ?? 'http://127.0.0.1:9400';
const PID = Number(args.get('pid'));
const LOG = args.get('log');
const OUT = args.get('out') ?? 'rss-result.json';
const CSV = args.get('csv') ?? 'rss.csv';
const CLUSTER = args.get('cluster') ?? 'mock';
const secs = { a: 45, b: 300, c: 300, d: 180 };
for (const part of (args.get('secs') ?? '').split(',').filter(Boolean)) {
  const [k, v] = part.split('=');
  secs[k] = Number(v);
}
if (!PID) throw new Error('--pid of ap-server is required');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const rssKb = () =>
  process.platform === 'linux'
    ? Number(/VmRSS:\s+(\d+)/.exec(readFileSync(`/proc/${PID}/status`, 'utf8'))[1])
    : Number(execFileSync('ps', ['-o', 'rss=', '-p', String(PID)]).toString().trim());
// macOS keeps idle pages in a compressed store that `ps` does not count as resident, so RSS
// understates a process that has been quiet; `footprint` (phys_footprint, what Activity Monitor
// shows as "Memory") includes compressed pages. Both are recorded; null where `footprint` is missing.
function footprintMb() {
  if (process.platform === 'linux') return null;
  try {
    const out = execFileSync('footprint', ['-p', String(PID), '--noCategories'], { stdio: ['ignore', 'pipe', 'ignore'] }).toString();
    const m = /Footprint:\s+([\d.]+)\s+(B|KB|MB|GB)/.exec(out);
    if (!m) return null;
    return Number(m[1]) * { B: 1 / 1048576, KB: 1 / 1024, MB: 1, GB: 1024 }[m[2]];
  } catch {
    return null;
  }
}
const pct = (xs, p) => {
  if (!xs.length) return null;
  const s = [...xs].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.floor((p / 100) * s.length))];
};

// ---- RSS sampler ----
const samples = []; // {t (s since start), rss (MB), phase}
let phase = 'init';
const t0 = Date.now();
const sampler = setInterval(() => {
  try {
    samples.push({ t: (Date.now() - t0) / 1000, mb: rssKb() / 1024, fp: footprintMb(), phase });
  } catch {
    /* process gone */
  }
}, 1000);

// ---- virtual users ----
const latencies = {}; // phase -> kind -> [ms]
function note(kind, ms) {
  ((latencies[phase] ??= {})[kind] ??= []).push(ms);
}

class User {
  constructor(i) {
    this.name = `bench-user-${i}`;
    this.password = `pw-${i}-${Math.random().toString(36).slice(2)}`;
    this.cookie = '';
    this.stop = false;
    this.abort = new AbortController();
    this.etag = {};
    this.events = 0;
  }
  async login() {
    const res = await fetch(`${SERVER}/api/auth/login`, {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-requested-with': 'aperio' },
      body: JSON.stringify({ username: this.name, password: this.password }),
    });
    if (!res.ok) throw new Error(`login ${res.status}`);
    this.cookie = res.headers.getSetCookie().map((c) => c.split(';')[0]).join('; ');
  }
  async get(kind, path) {
    const started = performance.now();
    const res = await fetch(`${SERVER}/api/c/${CLUSTER}${path}`, {
      headers: { cookie: this.cookie, ...(this.etag[path] ? { 'if-none-match': this.etag[path] } : {}) },
      signal: this.abort.signal,
    });
    await res.arrayBuffer();
    note(kind, performance.now() - started);
    const tag = res.headers.get('etag');
    if (tag) this.etag[path] = tag;
    if (res.status >= 400) throw new Error(`${kind} ${res.status}`);
  }
  async openStream() {
    const res = await fetch(`${SERVER}/api/c/${CLUSTER}/events`, {
      headers: { cookie: this.cookie, accept: 'text/event-stream' },
      signal: this.abort.signal,
    });
    if (!res.ok) throw new Error(`events ${res.status}`);
    (async () => {
      try {
        for await (const chunk of res.body) this.events += chunk.length > 0 ? 1 : 0;
      } catch {
        /* aborted */
      }
    })();
  }
  async poll() {
    while (!this.stop) {
      try {
        await this.get('summary', '/summary');
        const offset = Math.floor(Math.random() * 49_800);
        await this.get('indices', `/indices?offset=${offset}&limit=200&sort=name`);
        await this.get('nodes', '/nodes?limit=200');
        const row = Math.floor(Math.random() * 49_900);
        await this.get('grid', `/grid?offset=${row}&limit=100`);
      } catch (e) {
        if (this.stop) return;
        console.error(`${this.name}: ${e.message}`);
      }
      await sleep(2500 + Math.random() * 1000);
    }
  }
  leave() {
    this.stop = true;
    this.abort.abort();
  }
}

// ---- mock mutations ----
let victims = [];
async function loadVictims() {
  const res = await fetch(`${MOCK}/_cat/indices?format=json&h=index`);
  victims = (await res.json()).map((r) => r.index).filter((n) => !n.startsWith('.'));
}
async function mutateOnce() {
  if (!victims.length) return;
  const a = victims.splice(Math.floor(Math.random() * victims.length), 1)[0];
  const b = victims[Math.floor(Math.random() * victims.length)];
  await fetch(`${MOCK}/${encodeURIComponent(a)}`, { method: 'DELETE' }).catch(() => {});
  await fetch(`${MOCK}/${encodeURIComponent(b)}/_close`, { method: 'POST' }).catch(() => {});
}
let mutating = false;
(async () => {
  while (true) {
    await sleep(20_000);
    if (mutating) await mutateOnce();
  }
})();

// ---- run ----
const phaseSummary = {};
const mark = (name) => {
  phase = name;
  console.log(`[${((Date.now() - t0) / 1000).toFixed(0)}s] phase ${name}`);
};
const phaseStarts = {};
const phaseEnds = {};
async function runPhase(name, seconds, body) {
  mark(name);
  phaseStarts[name] = new Date();
  await body(seconds);
  phaseEnds[name] = new Date();
}

await loadVictims();
const first = new User(0);
const users = [first];

await runPhase('a', secs.a, async (s) => {
  await first.login();
  const started = performance.now();
  await first.get('first_summary', '/summary'); // cold: builds the snapshot
  console.log(`first snapshot via /summary: ${(performance.now() - started).toFixed(0)} ms`);
  await sleep(s * 1000);
});

await runPhase('b', secs.b, async (s) => {
  mutating = true;
  await first.openStream();
  first.stop = false;
  const p = first.poll();
  await sleep(s * 1000);
  void p;
});

await runPhase('c', secs.c, async (s) => {
  for (let i = 1; i < 10; i++) {
    const u = new User(i);
    users.push(u);
    await u.login();
    await u.openStream();
    void u.poll();
    await sleep(500);
  }
  await sleep(s * 1000);
});

await runPhase('d', secs.d, async (s) => {
  mutating = false;
  for (const u of users) u.leave();
  await sleep(s * 1000);
});
clearInterval(sampler);

// ---- refresh durations from the server log ----
const refresh = {};
if (LOG) {
  const re = /^(\S+Z)\s+DEBUG\s+ap_es::cache:\s+snapshot refreshed.*?duration_ms=(\d+)/;
  for (const line of readFileSync(LOG, 'utf8').split('\n')) {
    const m = re.exec(line.replace(/\x1b\[[0-9;]*m/g, ''));
    if (!m) continue;
    const at = new Date(m[1]);
    for (const name of Object.keys(phaseStarts)) {
      if (at >= phaseStarts[name] && at < phaseEnds[name]) (refresh[name] ??= []).push(Number(m[2]));
    }
  }
}

const result = { secs, phases: {} };
for (const name of Object.keys(phaseStarts)) {
  const inPhase = samples.filter((s) => s.phase === name);
  const mine = inPhase.map((s) => s.mb);
  const tail = mine.slice(-Math.max(10, Math.floor(mine.length / 4)));
  const fps = inPhase.map((s) => s.fp).filter((v) => v !== null);
  const fpTail = fps.slice(-Math.max(10, Math.floor(fps.length / 4)));
  const lat = {};
  for (const [kind, xs] of Object.entries(latencies[name] ?? {})) {
    lat[kind] = { n: xs.length, p50: +pct(xs, 50).toFixed(1), p95: +pct(xs, 95).toFixed(1), max: +Math.max(...xs).toFixed(1) };
  }
  result.phases[name] = {
    footprint_mb: fps.length
      ? { start: +fps[0].toFixed(0), peak: +Math.max(...fps).toFixed(0), steady_median_of_last_quarter: +pct(fpTail, 50).toFixed(0), end: +fps.at(-1).toFixed(0) }
      : null,
    rss_mb: { start: +mine[0]?.toFixed(0), peak: +Math.max(...mine).toFixed(0), steady_median_of_last_quarter: +pct(tail, 50).toFixed(0), end: +mine.at(-1)?.toFixed(0) },
    snapshot_refresh_ms: refresh[name]
      ? { n: refresh[name].length, p50: pct(refresh[name], 50), p95: pct(refresh[name], 95), max: Math.max(...refresh[name]) }
      : null,
    request_latency_ms: lat,
  };
}
result.peak_rss_mb = +Math.max(...samples.map((s) => s.mb)).toFixed(0);
const allFp = samples.map((s) => s.fp).filter((v) => v !== null);
result.peak_footprint_mb = allFp.length ? +Math.max(...allFp).toFixed(0) : null;
writeFileSync(OUT, JSON.stringify(result, null, 2));
writeFileSync(CSV, ['t,rss_mb,footprint_mb,phase', ...samples.map((s) => `${s.t.toFixed(0)},${s.mb.toFixed(1)},${s.fp === null ? '' : s.fp.toFixed(1)},${s.phase}`)].join('\n'));
console.log(JSON.stringify(result, null, 2));
process.exit(0);
