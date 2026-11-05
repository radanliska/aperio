#!/usr/bin/env node
// Cost of the extended debug mode (docs/ARCHITECTURE.md 5.26) on the synthetic 50k/200 cluster:
// cold snapshot and window latency with the mode off, at `debug`, and at `trace`, plus the
// process memory with the ring buffer full. Needs Node 20+.
//
//   ap-mockes --listen 127.0.0.1:9420                               # 50k indices, 200 nodes
//   APERIO_SESSION_KEY=$(openssl rand -base64 32) \
//     ap-server --dev-auth --insecure-cookies --listen 127.0.0.1:9421 --config bench.toml &
//   node scripts/bench/debug-overhead.mjs --server http://127.0.0.1:9421 --pid $! [--rounds 5] [--windows 400]
//
// bench.toml: one cluster `mock` pointing at the mock; `[cache] refresh_interval = "10s"`.
// One server process runs the three modes in turn (switched through PUT /api/debug); every
// round logs in as a new user, so the first request builds a cold snapshot of its own.
//
// `--memory 1` runs the memory protocol instead, on a FRESH server process: one user who never
// loads a snapshot (the requests are `GET /api/clusters`, so no 25 MB snapshot and no 100 MB
// refresh transient hide the cost of the buffer), a warm-up, then the memory with the mode off,
// at `debug` and at `trace` with the 8 MB buffer full, around building the bundle, and after
// switching off.

import { execFileSync } from 'node:child_process';

const args = new Map();
for (let i = 2; i < process.argv.length; i += 2) args.set(process.argv[i].replace(/^--/, ''), process.argv[i + 1]);
const SERVER = args.get('server') ?? 'http://127.0.0.1:9421';
const PID = Number(args.get('pid'));
const ROUNDS = Number(args.get('rounds') ?? 5);
const WINDOWS = Number(args.get('windows') ?? 400);
const CLUSTER = args.get('cluster') ?? 'mock';
if (!PID) throw new Error('--pid of ap-server is required');

const rssMb = () => Number(execFileSync('ps', ['-o', 'rss=', '-p', String(PID)]).toString().trim()) / 1024;
// macOS keeps idle pages in a compressed store that `ps` does not count, so RSS understates a
// quiet process there; `footprint` (phys_footprint) includes them. Both are reported (MB).
function footprintMb() {
  try {
    const out = execFileSync('footprint', ['-p', String(PID), '--noCategories'], { stdio: ['ignore', 'pipe', 'ignore'] }).toString();
    const m = /Footprint:\s+([\d.]+)\s+(B|KB|MB|GB)/.exec(out);
    return m ? Math.round(Number(m[1]) * { B: 1 / 1048576, KB: 1 / 1024, MB: 1, GB: 1024 }[m[2]]) : null;
  } catch {
    return null;
  }
}
const mem = () => ({ rss_mb: Math.round(rssMb()), footprint_mb: footprintMb() });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const pct = (xs, p) => [...xs].sort((a, b) => a - b)[Math.min(xs.length - 1, Math.floor((p / 100) * xs.length))];
const median = (xs) => pct(xs, 50);

class Client {
  cookie = '';
  async call(method, path, body) {
    const headers = { 'x-requested-with': 'aperio', accept: 'application/json' };
    if (this.cookie) headers.cookie = this.cookie;
    if (body !== undefined) headers['content-type'] = 'application/json';
    const t = performance.now();
    const res = await fetch(`${SERVER}/api${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
    const text = await res.text();
    const ms = performance.now() - t;
    const set = res.headers.get('set-cookie');
    if (set) this.cookie = set.split(';')[0];
    return { status: res.status, ms, json: text ? JSON.parse(text) : null, debugHeader: res.headers.get('x-aperio-debug') };
  }
  async login(user) {
    const r = await this.call('POST', '/auth/login', { username: user, password: 'pw' });
    if (r.status !== 200) throw new Error(`login ${r.status}`);
  }
}

async function setMode(admin, mode) {
  const body = mode === 'off' ? { enabled: false, level: null } : { enabled: true, level: mode };
  const r = await admin.call('PUT', '/debug', body);
  if (r.status !== 200) throw new Error(`toggle ${mode}: ${r.status} ${JSON.stringify(r.json)}`);
  return r.json;
}

async function measure(mode, round) {
  const c = new Client();
  await c.login(`bench-${mode}-${round}`);
  const cold = await c.call('GET', `/c/${CLUSTER}/summary`);
  if (cold.status !== 200) throw new Error(`summary ${cold.status}`);
  const windows = [];
  for (let i = 0; i < WINDOWS; i++) {
    const offset = (i * 1237) % 49800;
    const r = await c.call('GET', `/c/${CLUSTER}/indices?offset=${offset}&limit=200&sort=name`);
    if (r.status !== 200) throw new Error(`indices ${r.status}`);
    windows.push(r.ms);
  }
  return { cold: cold.ms, p50: pct(windows, 50), p95: pct(windows, 95), max: Math.max(...windows) };
}

if (args.get('memory')) {
  const user = new Client();
  await user.login('bench-memory');
  const windowCall = () => user.call('GET', '/clusters');
  for (let i = 0; i < 3000; i++) await windowCall(i);
  await sleep(2000);
  const out = { off: mem() };
  for (const mode of ['debug', 'trace']) {
    await setMode(user, 'off');
    await sleep(1000);
    await setMode(user, mode);
    let i = 0;
    let status = (await user.call('GET', '/debug')).json;
    for (; i < 60000 && status.dropped_events === 0; i++) {
      await windowCall(i);
      if (i % 500 === 0) status = (await user.call('GET', '/debug')).json;
    }
    status = (await user.call('GET', '/debug')).json;
    await sleep(500);
    out[mode] = { requests_to_fill: i, buffer_events: status.buffer_events, buffer_bytes: status.buffer_bytes, buffer_full: mem() };
    const t = performance.now();
    await user.call('GET', '/debug/bundle');
    out[mode].bundle_ms = Math.round(performance.now() - t);
    out[mode].after_bundle = mem();
    await sleep(2000);
    out[mode].settled = mem();
  }
  await setMode(user, 'off');
  await sleep(3000);
  out.off_again = mem();
  console.log(JSON.stringify(out, null, 2));
  process.exit(0);
}

const admin = new Client();
await admin.login('bench-admin');
const results = {};
const rss = {};
for (const mode of ['off', 'debug', 'trace', 'off']) {
  const label = mode === 'off' && results.trace ? 'off-again' : mode;
  await setMode(admin, mode);
  await sleep(500);
  const rounds = [];
  for (let r = 0; r < ROUNDS; r++) rounds.push(await measure(label, r));
  results[label] = {
    cold_ms: median(rounds.map((x) => x.cold)),
    window_p50_ms: median(rounds.map((x) => x.p50)),
    window_p95_ms: median(rounds.map((x) => x.p95)),
    window_max_ms: Math.max(...rounds.map((x) => x.max)),
    rounds: rounds.map((x) => Math.round(x.cold)),
  };
  rss[label] = { after_rounds_mb: rssMb() };
  if (mode !== 'off') {
    // Fill the ring buffer: windows until events are being dropped (or 40k requests).
    const c = new Client();
    await c.login(`bench-fill-${label}`);
    let status = (await admin.call('GET', '/debug')).json;
    for (let i = 0; i < 40000 && status.dropped_events === 0; i++) {
      await c.call('GET', `/c/${CLUSTER}/indices?offset=${(i * 997) % 49800}&limit=50`);
      if (i % 500 === 0) status = (await admin.call('GET', '/debug')).json;
    }
    status = (await admin.call('GET', '/debug')).json;
    rss[label].buffer_full_mb = rssMb();
    rss[label].buffer = { events: status.buffer_events, bytes: status.buffer_bytes, dropped: status.dropped_events };
    // Time a bundle download too.
    const t = performance.now();
    const b = await admin.call('GET', '/debug/bundle');
    rss[label].bundle = { ms: Math.round(performance.now() - t), status: b.status };
    rss[label].after_bundle_mb = rssMb();
  }
}
await setMode(admin, 'off');
await sleep(1000);
rss.final_off_mb = rssMb();
console.log(JSON.stringify({ results, rss }, null, 2));
