# aperio Performance: load test with up to 100 users

How `ap-server` behaves when 100 people use it at once on a 50,000-index, 200-node cluster, how that was measured, what it found, and what is still open. The performance rules it checks are server RAM of a few GB at most, no CPU work blocking the async runtime, identical concurrent requests coalesced, a cap on in-flight requests per cluster, and changes sent as deltas over SSE. The design is in `ARCHITECTURE.md` chapter 3, and the single-user numbers of the data path are there too (3.2, 5.12, 5.14). This document adds the many-user picture.

## 1. Method

`crates/ap-loadtest` is a small Rust driver (tokio and reqwest, nothing else new, never part of the default test run: `cargo test` only compiles it and runs its unit tests). `scripts/loadtest.sh` builds the release binaries and runs it. For every run the driver starts a **fresh** `ap-mockes` (50,000 indices, about 330,000 shards, 200 nodes) and a fresh release `ap-server` on ports 9900 and 9901, runs the virtual users, samples both processes once a second with `ps` (RSS, CPU time) and every five seconds with `lsof` (open files), reads the request counter of the mock, and prints the report. No Docker and no real Elasticsearch are involved.

```bash
scripts/loadtest.sh                         # modes none, login, mix with 1, 10, and 100 users, 2 minutes each (about 25 minutes)
scripts/loadtest.sh --quick                 # 30 s runs with 1 and 10 users
scripts/loadtest.sh --modes login --users 100 -- --shared-account --mutations-per-hour 0
target/release/ap-loadtest --help           # every option: --screens, --think-min-ms, --cooldown, --public-cluster-list, ...
```

**Modes.** `none`: `--auth none`, the cluster has `auth = "none"`, users just open the app; every visitor is the same anonymous identity, so there is one snapshot. `login`: `--dev-auth`, every user signs in with a name and password of their own (`user042`, `pw-042-secret`; the mock accepts any account), so every user has a snapshot of their own (3.3), the worst case for memory. `login` with `--shared-account`: all users sign in as one account, one snapshot again. `mix`: `--dev-auth` with two clusters on the same mock, `big` in mode `login` (70% of the users) and `open` in mode `none` (30%); a user switches cluster now and then.

**Virtual user.** Signs in (modes with a login; before that it asks `GET /api/auth/me` and `GET /api/clusters` as the SPA does), loads the first screen with five requests in parallel (summary, indices, nodes, overview, grid), opens **one** event stream on the cluster it looks at (and moves it when it switches cluster), then loops for the whole run: think 1 to 4 s, then one action, picked by weight per mille: indices window 220 (sort, direction, `q`, `health`, `status` filters, 1 to 3 pages), overview page 180, grid slice or aggregate 120, node list 90, index detail 120 (detail, shards, ILM, aliases, sometimes stats again), node detail 80, `_cat` tables 80 (a third of them `cat/shards`, the big one), ILM 50, small reads 53 (relocations, aliases, templates, repositories, cluster settings, capabilities, allocation), planned moves 7 (the 47 MB desired-balance document). Independently, every 10 s (the UI's default refresh interval) it polls `summary` with the ETag it holds and, when the version changed, refetches the window on screen. Requests carry `Accept-Encoding: gzip` and `If-None-Match` like a browser; latency is measured until the whole body arrived. A change is a randomly timed (exponential) write, **6 per user and hour** by default: an index setting, a bulk refresh or flush, the allocation switch, the replica count (these invalidate the snapshots of the cluster for everybody, 3.5), or a shard move.

**Windows and what is reported.** The users start evenly over a ramp-up (20 s for 100 users, 5 s for 10, none for 1); the tables describe the steady window after it (120 s here unless stated). Per endpoint: count, throughput, p50, p95, p99, max, 304 answers, unexpected statuses, mean bytes on the wire. Also: statuses of the whole run (401 before the login and 404 of a name the mock does not have are expected and not counted as failures), login and first-screen times, per event stream the opens, drops, 35 s stalls (the keepalive comes every 15 s), reconnects and message counts, RSS, CPU, and open files of both processes, the requests that reached the mock (`GET /_ap_mock/stats`: requests, writes, and the most requests handled at once) against the requests of the users, and the warnings in the server log.

**What this does not say.** The mock answers in 1 to 5 ms (and a `_cat/shards` of 330,000 rows in about 200 ms), a real Elasticsearch is slower, and the cap on in-flight requests per cluster matters more with it. The driver, the mock, and the server share one machine (macOS arm64, 10 cores, 16 GB, loopback), so the CPU of the three adds up; at 100 users with a snapshot each the mock itself used 2.5 to 3 cores. The system allocator of macOS keeps what it grew to for a while, which makes RSS peaks larger and noisier than on Linux (the memory section below says how much). No Linux, no TLS, no LDAP, no reverse proxy, and one browser tab per user.

## 2. Results

Release build, 50,000 indices, 200 nodes, 6 changes per user and hour, steady window of 120 s. Throughput and latency are of all requests of the steady window; "mock" is the number of requests that arrived at the mock in that window.

| mode | users | req/s | p50 | p95 | p99 | failed | server RSS peak | server CPU | open files | users' requests | at the mock |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| none | 1 | 1.0 | 3.7 ms | 15 ms | 219 ms | 0 | 200 MB | 2% | 24 | 122 | 128 |
| none | 10 | 8.7 | 2.2 ms | 13 ms | 241 ms | 0 | 526 MB | 5% | 68 | 1,040 | 546 |
| none | 100 | 87.4 | 1.2 ms | 10 ms | 170 ms | 0 | 1,231 MB | 16% | 519 | 10,490 | 4,227 |
| login | 1 | 1.0 | 3.1 ms | 23 ms | 230 ms | 0 | 200 MB | 2% | 23 | 124 | 128 |
| login | 10 | 8.7 | 2.3 ms | 19 ms | 241 ms | 0 | 1,762 MB | 19% | 68 | 1,038 | 1,119 |
| login | 100 | 73.0 | 3.0 ms | **2,679 ms** | **5,572 ms** | 0 | 3,603 MB | 307% | 520 | 8,763 | 11,684 |
| mix | 1 | 1.0 | 3.8 ms | 201 ms | 229 ms | 0 | 246 MB | 2% | 23 | 116 | 116 |
| mix | 10 | 9.2 | 2.3 ms | 86 ms | 244 ms | 0 | 2,334 MB | 16% | 72 | 1,108 | 985 |
| mix | 100 | 85.4 | 2.0 ms | 423 ms | 3,452 ms | 0 | 3,059 MB | 224% | 524 | 10,245 | 9,807 |

CPU is the share of one core (307% is three cores busy). With one user the p99 is the cold snapshot build of the first request (about 230 ms); every other request is answered in a few milliseconds. **Nothing failed in any run: no 429, 5xx, or 401 beyond the expected ones, no transport error, no dropped or stalled event stream (every stream got its `hello` within 10 ms and saw a message at least every 15 s), and no warning in the server log.** (Reads that may legitimately answer 404, such as a detail of an index that is gone, are allowed to; the mix run at 100 users had 9 such answers, and a `--strict` run, which counts them as failures, of 40 mixed users for a minute had none.)

The three runs at 100 users, by endpoint (p50 / p95 / p99, milliseconds):

| endpoint | none | login, one account per user | login, no changes | mix | login, one shared account |
|---|---|---|---|---|---|
| `summary` poll (ETag) | 0.3 / 1.1 / 135 | 0.3 / **4,173** / 6,407 | 0.3 / 5.7 / 10 | 0.3 / 717 / 3,060 | 0.4 / 2.3 / 159 |
| window refetch (mostly 304) | 0.7 / 2.6 / 4.3 | 1.9 / 4.6 / 7.0 | 1.9 / 5.6 / 9.6 | 1.1 / 4.2 / 7.1 | 0.8 / 3.8 / 6.1 |
| indices window | 0.9 / 6.7 / 191 | 2.0 / **3,834** / 5,809 | 1.7 / 8.9 / 224 | 1.2 / 996 / 3,973 | 1.1 / 5.6 / 203 |
| overview page | 1.1 / 6.3 / 191 | 2.4 / 3,953 / 5,240 | 2.6 / 10.6 / 229 | 1.6 / 2,014 / 4,134 | 1.3 / 6.0 / 190 |
| grid slice | 0.8 / 33 / 172 | 2.4 / 4,565 / 5,689 | 2.4 / 12 / 265 | 1.4 / 1,656 / 3,493 | 1.0 / 18 / 197 |
| grid aggregate (50 KB) | 8.6 / 24 / 182 | 11 / 4,459 / 5,740 | 9.0 / 25 / 185 | 8.5 / 2,677 / 4,401 | 10.8 / 30 / 189 |
| node list | 1.4 / 7.3 / 200 | 2.5 / 4,690 / 6,770 | 1.5 / 11 / 141 | 1.6 / 3,081 / 4,514 | 1.9 / 107 / 244 |
| index detail (3 ES calls) | 3.5 / 9.2 / 11 | 10.8 / 45 / 63 | 8.1 / 42 / 62 | 5.4 / 20 / 49 | 4.7 / 13 / 15 |
| node detail (2 ES calls) | 5.8 / 13 / 15 | 8.0 / 37 / 67 | 6.7 / 41 / 87 | 6.0 / 16 / 54 | 8.4 / 17 / 20 |
| `cat/shards` (200,000 rows) | 4.0 / 251 / 261 | 334 / 390 / 457 | 314 / 370 / 386 | 270 / 363 / 384 | 2.3 / 268 / 279 |
| ILM explain table | 0.9 / 57 / 74 | 67 / 102 / 128 | 58 / 87 / 124 | 51 / 82 / 99 | 1.2 / 56 / 78 |
| planned moves (47 MB) | 0.6 / 200 / 211 | 283 / 2,420 / 5,786 | 248 / 272 / 366 | 261 / 3,618 / 5,589 | 170 / 214 / 221 |

(`login, no changes` is a separate 60 s run with `--mutations-per-hour 0`.)

### 2.1 What the numbers say

**One snapshot (mode `none`, or a shared account): the rules hold with room to spare.** 100 users make 87 requests per second at 1 to 10 ms (p95), the server uses 16% of one core and at most 1.2 GB (a few hundred MB once the transient work of a refresh and the per-screen tables have gone), and the windows, the grid, and the overview are answered from memory. Identical concurrent requests are coalesced: in a run that only visits snapshot screens (`--screens indices,overview,grid,nodes`, no changes), 100 users made **4,509 requests in 60 s and 35 of them reached the mock**, about 6 refreshes of 5 to 6 requests each (one per 10 s), a ratio of 129 to 1 (RSS 290 MB). The 4,227 requests at the mock in the full mix are the index and node detail screens, the `_cat` tables, ILM, and the refreshes after changes, which are each different or deliberately not shared. The runtime is not blocked by CPU work: while the server used three cores, a request that only reads a static list (`cat` list) took 0.3 / 5 / 8 ms (p50 / p95 / p99), and a revalidation 304 took 1.9 / 4.6 / 7.0 ms.

**One snapshot per user (mode `login`): fine until changes arrive faster than the refreshes can follow.** The cost of a user is a snapshot of their own (3.3: never shared, because of document-level security), refreshed every interval while their event stream is open, which at 100 users is 10 refreshes per second of 5 to 6 requests each and 97 requests per second at the mock. Without changes the same 100 users are fine (p95 54 ms, p99 312 ms overall, windows p95 under 13 ms, the server at 250% CPU and 3.0 GB). The cause of the tail is the **invalidation storm**: a change (an index setting that matters, a bulk operation, an allocation switch, a replica count, a console write) invalidates the snapshots of **every** user of the cluster, and each of the 100 users refreshes at once, bypassing the adaptive interval (3.5, 3.6). With 6 changes per user and hour (one change somewhere every 6 s) the refreshes never catch up and every read that needs a user's snapshot waits for it: p95 2.7 s, p99 5.6 s for the windows, the overview, the grid, and `summary`. At one change per minute (0.6 per user and hour) the same run has p95 68 ms and p99 402 ms overall (windows 350 ms at p99). The queue drains at about 16 snapshot builds per second on this machine: 100 users signing in in the same second (`--ramp 0`) each wait for their first snapshot, p50 3.4 s and p95 6.3 s (login itself takes 6 ms, no 429 with 100 simultaneous logins against the dev provider; against LDAP the 32-in-flight cap of 5.1 would answer 429 with `Retry-After: 1` and the driver retries).

**Mixed clusters behave as their parts.** In `mix` the users on the `open` cluster (30%) share one snapshot and stay at milliseconds, those on `big` wait as in `login`, and the two caps are independent (the mock saw 8 requests at once, 4 per cluster). With `[ui] public_cluster_list = false` (10 users, 30 s) the only difference is the 401 of `GET /api/clusters` before the login, which the SPA expects.

**Per-cluster cap on requests in flight.** The mock never saw more than 4 requests at once from one cluster, in every run (8 with two clusters). Snapshot refreshes never take more than 3 of the 4 slots (section 3), so a detail read, a `_cat` table, or an ILM page waits at most for another read.

**Memory.** One snapshot of this cluster is about 150 to 190 MB of RSS on macOS after its first build (`--users 1`: 366 MB at the build, then 181 to 307 MB while the user changes things once a second); later builds reuse freed memory, so the marginal cost of a user is lower than that. With one account per user the server held, over the steady window, 1.1 GB (10 users, whole mix) and 2.2 to 2.7 GB (100 users) with peaks of 1.8 to 3.6 GB; the peak depends on how many refreshes coincide and on the allocator, and **it is noisy**: eleven runs of 10 users with a single screen each peaked at 0.7 to 2.5 GB, two runs of the same configuration at 1.8 and 2.5 GB, and no screen explains it alone. The earlier measurement in `ARCHITECTURE.md` 3.2 (10 users that only poll and hold a stream: 504 MB peak, 345 MB steady, 23 to 29 MB per user of footprint) is the lower end; screens that keep per-user tables (the 200,000-row `cat/shards`, the ILM table, the planned moves, grid and detail caches) and changes that force refreshes add to it. The memory is released after the users leave (the idle snapshot after six intervals): 75 s after the last user left the server held 393 MB and 1,272 MB in the two 100-user runs that waited, and 236 MB right after the `none` run (3.2 measured the fall-back on macOS and musl for ten users). 100 users with a snapshot each stay within 4 GB here, so "a few GB at most" holds for this load, with little to spare, and shared-identity users (`none`, one account) cost almost nothing (290 MB with snapshot screens only, 1.2 GB with the whole mix).

**Open files.** About 5 per simulated user (the first screen opens five connections that stay in the keep-alive pool) plus 14 at rest: 520 for 100 users. A browser opens up to six connections per host over HTTP/1.1, so a soft `nofile` limit of 1,024 is reached at about 150 to 200 browsers; Docker and systemd services normally have far more, the default of the shell here is 1,048,576.

**Event streams.** 100 users held 100 streams for the whole run in every mode with one identity per user (239 openings in `mix`, where users move between clusters), with no drop, no stall, no reconnect, and no `reset`; the messages are one `invalidate` per refresh, `change` messages when something changed, and a keepalive every 15 s. With `--shared-account` all 100 users are one account, and the limit of 16 streams per user and cluster (5.5) applies as designed: 17 streams were open, and the other 83 clients were refused with 429 and retried every second (10,811 refusals in 2 minutes; the driver now waits for the `Retry-After` of the answer).

### 2.2 Density map color layers (indexing rate and size)

`GET grid?metric=rate` and `metric=size` (ARCHITECTURE 5.12) on the synthetic 50,000-index, 200-node mock, release builds of `ap-server` and `ap-mockes` with no application login, snapshot refresh interval 10 minutes (so the snapshot is not rebuilt during a run). The machine is a laptop (macOS arm64, 10 cores, 16 GB) and the mock is synthetic with generated counters, so absolute numbers say little about a real cluster; the ratios are what matter. One sequential client over loopback, 100 requests per row (30 where marked), no `If-None-Match`, latency until the whole body arrived. The rate rows were measured with two fresh counter samples about 3 s apart.

| request (200 columns) | p50 | p95 | body |
|---|---:|---:|---:|
| slice, 50 rows, state | 0.42 ms | 0.73 ms | 10 KB |
| slice, 50 rows, rate | 0.48 ms | 0.75 ms | 11 KB |
| slice, 50 rows, size | 0.48 ms | 0.75 ms | 14 KB |
| aggregate K=100, 19 rows (what the client asks for), state | 0.40 ms | 0.46 ms | 60 KB |
| aggregate K=100, 19 rows, rate | 1.69 ms | 2.32 ms | 77 KB |
| aggregate K=100, 19 rows, size | 0.82 ms | 1.10 ms | 107 KB |
| aggregate K=100, 500 rows (the server cap, 30 requests), state | 7.2 ms | 8.5 ms | 1.6 MB |
| aggregate K=100, 500 rows, rate | 38 ms | 46 ms | 2.0 MB |
| `rates/indices?limit=1` (the feed the client sends before each rate refresh) | 11 ms | 13 ms | 0.4 KB |

**Server memory** (RSS, one process): 123 MB with the state layer after the first snapshot and the requests above; 125 MB after the rate and size requests, with a peak of 135 MB while they ran (the second counter sample of 50,000 indices is kept by Rates in any case). The layer adds no per-request state: the sums are computed per answer from the counter pair that Rates keeps, and the grid handler makes no Elasticsearch call.

**What the extra cost is.** A rate answer looks up the two counters of every index of the answered window (a binary search in each sample), so a chunk the size the client asks for costs about 1 ms more and the 500-bucket cap (never requested by the client) about 30 ms more, all on the blocking pool. A size answer is a plain sum over the shards already walked. The extra bytes are the `values` array (two decimals for rates, whole bytes for sizes).

**Drawing.** The draw code path is the same as for the state layer: the color step of every cell and tile is computed once when a chunk is decoded (`Uint8Array`), and the frame looks up the fill by step instead of by state, so the per-cell cost is one array read, so the browser figures of the state layer (ACCEPTANCE.md section 1) apply.

### 2.3 New screens, 0.5.0

The data paths added in 0.5.0, measured on the synthetic 50,000-index, 200-node mock (`ap-mockes --user elastic --password changeme`) with a release `ap-server` (`--auth none`, one cluster of mode `basic`, default `[cache]`, so a snapshot refresh interval of 10 s). The machine is this laptop (macOS arm64, 10 cores, 16 GB, loopback), single user, one sequential client, no `Accept-Encoding`, latency until the whole body arrived, and **other heavy processes (browser tests, a Docker stack) were running on the same machine during the runs**, so absolute numbers are noisy. "Cold" is the first call on a fresh server; the snapshot is built by the first call that needs it (`rates/indices`, 76 ms and `hotspots/nodes`, 233 ms in the run below: the snapshot build is about 240 ms), so the endpoints that come after it in the list are cheaper cold than they would be as the very first call. "Warm" is 30 further calls straight after; most of these are answers from the per-screen caches (TTLs of ARCHITECTURE 3.7 and CONFIGURATION 4.4), so the warm column measures the cache path and the JSON encoding, not Elasticsearch. The `rates*` and `hotspots*` rows were measured after a second sample 6 s later, so that rates exist.

| endpoint | cold ms | warm p50 / p95 / max ms | KB | notes |
|---|---:|---:|---:|---|
| `threadpools` | 13.5 | 1.4 / 1.6 / 1.7 | 23 | 200 nodes |
| `tasks` | 1.3 | 0.2 / 0.3 / 0.7 | 14 | |
| `pending-tasks` | 0.6 | 0.2 / 0.3 / 0.5 | 0.9 | |
| `indexing-pressure` | 5.3 | 0.3 / 0.4 / 0.5 | 85 | the largest of the page; 200 nodes |
| `rates` | 5.2 | 0.3 / 0.4 / 0.4 | 37 | 25 KB before the second sample |
| `rates/indices?limit=100` | 75.8 | 7.6 / 8.8 / 9.3 | 16 | 97 ms right after the second sample (first sort of 50,000 rates) |
| `rates/datastreams` | 1.6 | 7.8 / 8.1 / 9.1 | 4.5 | |
| `hotspots/nodes` | 232.6 | 1.5 / 1.6 / 1.6 | 53 | cold includes the snapshot build |
| `hotspots/shards` | 53.2 | 11.0 / 11.3 / 11.6 | 0.4 | |
| `hotspots/placement` | 4.4 | 11.5 / 12.4 / 13.2 | 15 | the slowest warm endpoint of the set |
| `healthcheck` | 65.1 | 0.2 / 0.3 / 0.3 | 18 | cached 15 s; a fresh server is 340 ms including the snapshot build (below) |
| `forcemerge/advice?limit=50` | 54.3 | 0.2 / 0.2 / 0.2 | 25 | cached 10 s |
| `forcemerge/ilm` | 11.3 | 0.2 / 0.2 / 0.2 | 0.2 | |
| `searchanalysis/shapes` | 0.4 | 0.2 / 0.3 / 0.7 | 2.7 | |
| `searchanalysis/indices?limit=50` | 104.8 | 2.4 / 2.6 / 111 | 95 | the max is the rebuild of the table once per sample |
| `searchanalysis/slowlog` | 0.3 | 0.2 / 0.2 / 0.2 | 0.2 | |
| `grid?metric=rate` | 0.4 | 0.3 / 0.3 / 0.4 | 21 | from the snapshot, see 2.2 for the chunk sizes |
| `grid?metric=size` | 0.4 | 0.2 / 0.2 / 0.3 | 26 | |
| `indices` (prefetch) | 0.5 | 0.2 / 0.3 / 0.3 | 47 | |
| `nodes` (prefetch) | 0.4 | 0.4 / 0.4 / 0.4 | 131 | the largest list answer |
| `aliases` (prefetch) | 0.3 | 0.2 / 0.2 / 0.2 | 43 | |
| `templates/composable` (prefetch) | 0.8 | 0.1 / 0.1 / 0.1 | 1.4 | |
| `data-streams` (prefetch) | 1.3 | 0.2 / 0.2 / 0.2 | 48 | |

No endpoint was slower than 2 s cold or 300 ms at p95 warm.

**Health check at 50,000 indices.** A fresh server answers in 334 to 337 ms (two runs), 65 ms when the snapshot already exists. With every check disabled the same request takes 240 ms, which is the snapshot build alone (the check run reads the snapshot), so the 26 checks add about 95 ms. Enabling one group at a time on top of that: the ILM group (`ilm`, `ilm_unmanaged`, `datastream_dated_names`) +110 ms, the `_all/_settings` and mapping group (`read_only_blocks`, `total_fields_limit`) +28 ms, `_cat/indices` and cluster health (`cluster_status`, `zero_replicas`) +27 ms, the `_nodes/stats` group +9 ms, the `_cat/shards` group +1 ms (it reads the snapshot), the rest under 15 ms. Nothing dominates apart from ILM.

**Server memory** (RSS, `ps -o rss=`, macOS): idle server 11 to 12 MB, 12 MB after sign-in (before the first call); 117 MB after the cold calls of the table (snapshot of 50,000 indices included); 140 MB after 100 more calls of the heaviest endpoint (`hotspots/placement`). A burst of 50 concurrent `indices` on a fresh server peaked at 131 MB.

**Samplers and pair stores, polled for 2 minutes each at 5 s** (the screen's own calls every 5 s, after the snapshot was built; RSS before / after, with the minimum and maximum seen): Rates 97 to 56 MB (52 to 114), Hot spots 33 to 162 MB (72 to 222), Search analysis 52 to 59 MB (48 to 76). 30 s after all three the server was at 11 MB. **These deltas are not a clean measure**: RSS on macOS falls and rises by tens of MB when the system compresses pages under memory pressure (the machine was busy), the numbers above include the transient snapshot refresh every 10 s, and the idle value of 11 MB shows that the stores and snapshot are released once nobody polls. What can be said is that none of the three screens, polled continuously, kept the server above 222 MB, far from the +300 MB limit.

**Coalescing and prefetch.** 50 concurrent `indices` calls on a fresh server (no snapshot yet): all 200, p50 248 ms, **6 requests reached the mock** (one snapshot build). The same 50 calls right after: 0 requests at the mock, p50 11 ms. After 12 s (past the refresh interval): 5 requests at the mock for 50 calls, p50 250 ms, because the read waits for the refresh (section 4, item 1). 50 prefetch `indices` calls on an idle server: all 200. With 10 different `_cat/shards` tables in flight (about 190 ms each, 4 permits) the first four prefetch calls (30 ms apart) were refused with 429 in 0.6 to 18 ms, and the next six, after the cluster had room again (fewer than half the permits busy), were 200 in about 1 ms; a prefetch call right afterwards is 200. Side observation, not new in 0.5.0: ten different `_cat/shards` column sets held in the cat cache took the server to 436 MB.

**What these numbers are:** server-side times on macOS arm64 against the mock, which answers in milliseconds, so the cold numbers are mostly the server's own work and the snapshot build; `hotspots/skew` and `tasks` ran with the few running tasks the mock has; the browser figures are in ACCEPTANCE.md section 1.

### 2.4 Load check before 0.5.0

A short run of `ap-loadtest` with the 0.5.0 release binaries against the synthetic 50,000 indices / 200 nodes mock on one laptop (10 cores), with other work running at the same time (so the latencies are pessimistic). One account per user, think time 1 to 4 s, all screens visited, ramp-up 15 to 20 s, then 30 to 60 s of steady state:

| Mode | Users | Requests | Per second | p50 | p95 | Longest | Failed |
|---|---:|---:|---:|---:|---:|---:|---:|
| `none` | 10 | 255 | 8.5 | 1.3 ms | 16 ms | 358 ms | 0 |
| `login` | 10 | 248 | 8.3 | 2.6 ms | 109 ms | 518 ms | 0 |
| `mix` | 25 | 1,023 | 22.7 | 1.8 ms | 70 ms | 245 ms | 0 |
| `login` | 50 | 2,486 | 41.4 | 2.1 ms | 237 ms | 2.6 s | 0 |

No request failed in any run, and the event streams ended without an error (50 users: 50 hello, 351 invalidate, 100 change messages). The server started at 11 MB of resident memory. The longest request in each run is the first snapshot build of a user. These are short runs.

### 2.5 First load of the Overview (0.6.0)

On a large cluster the Overview showed "Loading the shard matrix" until the first answer of `GET overview`, which waits for the cluster snapshot. What was found, measured on the synthetic 50,000-index / 329,382-shard / 200-node mock (release builds, loopback, this laptop with other work running, so absolute times are noisy):

**The build is already parallel.** The four required sources run at once; the build lasts as long as the slowest of them, which is `_cat/shards`: its body is 60 MB of JSON (8 MB gzipped), downloaded and then gunzipped and parsed in one task. Without any artificial latency: `_cat/shards` 111 ms fetch + 113 ms parse, `_cat/indices` 45 + 34 ms (12.6 MB, 50,086 rows), `_cat/nodes` and `_cluster/health` 1 to 2 ms, `_cat/nodeattrs` 5 ms, assembling the tables 2 ms; the whole build 225 ms (first `overview` request 0.23 s in the first run; 0.38 to 0.46 s in later runs while the machine was busy). On a real cluster the fetch dominates (Elasticsearch itself spends seconds on `_cat/shards` for hundreds of thousands of shards), so the parse is small beside it. All columns of the `_cat/shards` and `_cat/indices` requests are used (the unassigned reason, document and store counts, the uuid, and the creation date appear on screen), so there is nothing to trim.

**Optional sources must not extend the first load.** Before 0.6.0 the build also waited for `_nodes/os` (processor counts, a fan-out to every node) and `_cat/nodeattrs`, however long they took. They now get at most 2 s after the required sources are in. With `APERIO_MOCK_READ_DELAY_MS`:

| mock latency | before | after |
|---|---|---|
| shards 3,000 ms, indices 1,500, nodes 300, health 200, `_nodes/os` 2,500, nodeattrs 200 | 3.23 s | 3.22 s (the shards dominate; nothing else could be hidden) |
| shards 3,000 ms, `_nodes/os` 8,000 ms | 8.01 s | 5.23 s (3.1 s shards + 2 s grace) |

The required sources are also queued ahead of the optional ones for the cluster's in-flight slots (3 for a background build with the default cap of 4), and the shards are started first.

**Not done, and why.** A progressive first answer (indices and nodes before the shards arrive) would need a partial snapshot: the tables are joined with the shard counts, the overview answer is built from the whole snapshot, and a half-built snapshot would have to be told apart everywhere it is read. The browser still never receives the whole snapshot. Instead the loading text says what is happening (elapsed seconds and the real stage, `GET snapshot/progress`, ARCHITECTURE 5.14).

**Reading the timing on your own cluster.** Switch on the debug mode (Ctrl+K, "Switch on debug mode"), open the Overview once (or wait for a refresh), then download the bundle on the Diagnostics screen. `summary.snapshot_build` holds, per source (`indices`, `shards`, `nodes`, `health`, `attrs`): the number of builds, average and maximum download (`fetch_*_ms`) and parse (`parse_*_ms`) time, `total_avg_ms` (download plus parse, what the build waits for), the rows and bytes of the last answer (wire and decoded); `builds` is the time of whole builds, `assemble` the time to join the tables, and `dominant_required_source` names the required source with the largest `total_avg_ms`. The raw events (`snapshot` / `source`, `fetched`, `assembled`, `refresh`) are in `server_events`, and `summary.es_endpoints` has the per-endpoint averages and maxima of every call including queueing for a slot. A source whose `fetch_*_ms` is far above the others is Elasticsearch (or the network); a large `parse_*_ms` is this server. The timing needs the debug mode, which is off by default.

### 2.6 Progress reporting (0.6.0)

The progress of a slow read costs a `tokio::sync::watch` store per finished unit (a chunk of `_cat/segments` or `_cat/shards`, a check) and one serialized line per change, a few hundred bytes; with 120 chunks at most 120 lines per run, and lines are coalesced when several units finish between two writes. It reads no extra Elasticsearch data and keeps no per-index state. The cost is a store and a line per unit. A request without `Accept: application/x-ndjson` runs the same code with a no-op handle. The determinate percentages are measured against the mock with `APERIO_MOCK_READ_DELAY_MS` (Playwright spec `work-progress`): the health check percentage rises in several steps, the force merge cluster-list phase and the search statistics stay indeterminate.

### 2.7 New screens, 0.8.0

Measured on the 50,000-index / 329,000-shard / 200-node mock, release build, loopback; the full method and every figure are in the ARCHITECTURE sections named here.

- **Text filter over every column (5.43):** the filter strings of the Indices and Nodes tables grow the snapshot from 20.3 MB to 34.8 MB (14.3 MB for the 50,109 index rows); the refresh median is 266 ms before and 308 ms now, the server RSS after the first snapshot 120.9 MB before and 142.7 MB now, and an Indices window with `q=nginx` takes 0.84 ms (0.47 ms before) through the bench.
- **Allocation (5.41):** a page of 25 to 30 rows is 20 to 42 KB of JSON; the first call after the snapshot is loaded takes 197 ms (it reads the desired-balance document), a page whose digests are cached 1.3 to 1.7 ms, a page explained anew 4 to 9 ms against the mock; 24 concurrent requests all answered 200 within 0.47 s while the snapshot was rebuilt; the server memory is 122 MB with the snapshot loaded and 171 MB after the first Allocation call.
- **Planned-move estimate, network traffic, and disk full in (5.16, 5.39, 5.40):** the costs and the sizes of the answers are recorded in those sections; none of them adds a call to the snapshot refresh (each reads its own source only while a screen shows it).

### 2.8 Stale-while-revalidate (0.9.0)

What changed: a read past the refresh interval is answered from the held cluster snapshot (or `_cat` table) at once while one background task refreshes it (ARCHITECTURE 3.7, `cache.max_stale_secs`); before, it waited for the refresh.

**Method.** Machine: macOS 26 arm64 (Apple silicon, 10 cores, 16 GB) with other work running on it; the mock (`ap-mockes`, 50,000 indices, 329,000 shards, 200 nodes, `--auth none`), the server, and the client all on loopback on that one machine. Both servers are release builds: before = the tree at the start of this change (`release/0.9.0`), after = this change; same mock, same config (`refresh_interval = "2s"`, `max_stale_secs` at its default 120 in the after run), one cluster in mode `none`. The client is a small Node script (not in the repository) that does two things. **(1) Stale first byte:** for each of `summary`, `indices?limit=50`, `nodes?limit=50`, and `overview?limit=20` it warms the cache, waits 4.5 s (past the fresh window of `max(2 s, 2 x the build time)`), and times the request until the response headers arrive; five rounds per route, median and maximum. **(2) 25 clients for 30 s:** each loops over the four routes with 250 ms between its requests; first-byte latency per route, the requests that reached the mock (`/_ap_mock/stats` before and after), and the RSS of the server process sampled every 100 ms (`ps`). "Slow cluster" is `APERIO_MOCK_READ_DELAY_MS=_cat/shards=800` (a 0.8 s `_cat/shards`; the whole snapshot build takes about 1.05 s); "fast" is the mock as it is (a build of about 0.25 to 0.35 s).

| Stale first byte, ms (median / max of 5) | slow before | slow after | fast before | fast after |
|---|---|---|---|---|
| `summary` | 1066 / 1084 | 3.1 / 5.1 | 479 / 680 | 4.5 / 5.9 |
| `indices` | 1074 / 1080 | 2.1 / 5.7 | 358 / 374 | 5.1 / 7.7 |
| `nodes` | 1075 / 1081 | 1.6 / 2.2 | 357 / 366 | 2.9 / 4.8 |
| `overview` | 1095 / 1144 | 4.7 / 7.9 | 276 / 366 | 9.5 / 9.9 |

| 25 clients, 30 s | slow before | slow after | fast before | fast after |
|---|---|---|---|---|
| p50 / p95 / max of the four routes, ms | 2.7-3.7 / 1105 / 1182 | 1.3-2.3 / 3.7-5.9 / 64 | 5.2-7.7 / 291-293 / 308 | 0.9-1.1 / 2.8-3.5 / 24 |
| requests answered per route | 388 | 727 | 613 | 727 |
| requests that reached the mock (3 runs, before / after) | 67, 62, 57 / 62, 62, 52 | | 77, 77, 77 / 77, 77, 77 | |
| errors | 0 | 0 | 0 | 0 |

Reading: a read that arrives while the snapshot is stale used to cost the whole refresh (1.07 s here, 0.28 to 0.48 s on the fast mock; on a real cluster with a `_cat/shards` of seconds, that is the blinking icon of the todo item); now it costs 1.6 to 9.5 ms and the state header says `refreshing`. The load on Elasticsearch did not change (the same number of calls reach the mock, 52 to 67 against 57 to 67 in the slow runs and 77 against 77 in the fast ones): the refresh cadence is still `max(interval, 2 x build time)` and there is still one refresh at a time, started by whichever reader first finds the snapshot stale. The clients simply get through about twice as many requests because none of them waits (the throughput row).

**Memory.** The cache keeps one snapshot, exactly as before: the new snapshot is built next to the old one and swapped in, the old one is freed when the last reader of it lets go (unit test `a_reader_holds_one_snapshot_while_the_refresh_swaps_in_another` checks with a weak reference that the cache keeps no extra copy). RSS cannot separate the two builds on this machine: the same binary gave a maximum of 236, 377, and 590 MB (before, slow mock) and 224, 236, and 534 MB (before, fast mock), the new one 200, 375, and 411 MB (slow) and 231, 441, and 657 MB (fast), with 148 to 456 MB at the end of the runs; macOS compresses and returns pages unpredictably and the other work on the machine changes the peaks (the 100 MB of transient `_cat` bodies of a refresh dominate). The memory claim therefore rests on the design and the test, not on RSS. What the change does hold longer is the snapshot of a user who stopped asking: it is released after `max(six intervals, cache.max_stale_secs)` instead of six intervals (60 s before, 120 s now with the defaults), so with N users who all left a minute ago the server holds N snapshots (about 25 MB each, section 2) up to a minute longer; set `cache.max_stale_secs` to 0 to get the old behavior.

**Not measured here:** a real cluster (the cost of a slow `_cat/shards` on production hardware), 100 users (section 2.1 stands; the refresh storm after a change is observation 2 below), and the Linux builds.

### 2.9 REST console (0.9.0)

Measured by the Playwright spec `console-perf` (`scripts/e2e.sh --only console-perf`) on a fresh 50,000-index / 200-node mock and a release `ap-server`, in system Chrome on macOS arm64; the JS heap is `JSHeapUsedSize` after two forced garbage collections. The workout is 30 rounds of: typing a path that opens the endpoint list, typing a body that opens the body-key popup, typing a `match` body that opens the field-name popup (the mapping of `explorer-demo`, one `mapping-fields` call in all 30 rounds because the answer is cached), and every sixth round sending `GET /_cluster/health`.

| point | JS heap |
|---|---:|
| Indices screen, 50,000 indices loaded | 5.9 MB |
| REST console opened | 6.4 MB |
| after the 30 autocomplete rounds | 12.1 MB |

The console adds about 0.5 MB when opened and about 6 MB after the workout, far below the 100 MB budget of the tab (the spec asserts it). The code is a lazy chunk: `ConsoleView` is 31 KB (11.2 KB gzip) with 6.5 KB of CSS (gzip 1.6 KB), and the endpoint and body catalog `consolecatalog` is 512 KB (68.2 KB gzip, 52 KB brotli), loaded only when the console is opened; no other screen pays for it. One run, not repeated; the 6 MB growth was not checked for a plateau beyond 30 rounds.

### 2.10 Scale check at 100,000 indices (0.9.1)

The stated target of this project stays 50,000 indices / 200 nodes (see the open observation 6 below); this section records what was measured when the synthetic cluster was doubled.

**Machine and method.** macOS 26.7.3, Apple M5, 10 cores, 16 GB, arm64. Release binaries of `ap-server`, `ap-mockes`, and `ap-loadtest`; loopback; the mock started with `ap-mockes --indices 100000 --nodes 250 --ilm-managed 100000` (100,109 indices, 658,833 shards, 250 nodes, unique names; generation takes 80 ms and the mock holds about 73 MB idle) and, as the same-day baseline, the default mock (50,000 / 200). The server ran with `refresh_interval = "10s"`, mock on 9500, server on 9501. Snapshot and memory figures come from `scripts/bench/rss.mjs` (phases a 30 s, b 180 s, c 240 s, d 150 s, one run per size), the in-process figures from `cargo run --release -p ap-es --example bench_stage35` (`APERIO_BENCH_INDICES` / `APERIO_BENCH_NODES`, three runs), the per-screen figures from a Node script that logs in once and times each endpoint cold (first call) and 20 times warm, the load figures from `scripts/loadtest.sh` (90 s steady state), and the browser figures from `scripts/e2e.sh --scale` (system Chrome, one worker). The macOS swap file showed 9.7 GB used before the first run and did not grow during the runs (free memory stayed at 42 percent), so the runs are not swap-bound, but the machine was not idle: other applications were open. Throughput and memory figures are single runs of the long scripts, so treat differences under 10 percent as noise (macOS compressed memory moves RSS by tens of MB, see 2.1).

| metric | 50k / 200 | 100k / 250 |
|---|---:|---:|
| snapshot fetch and parse in process (bench_stage35, median of 3) | 246 ms | 475 ms |
| snapshot size in memory (bench_stage35) | 34.8 MB | 69.5 MB |
| snapshot refresh through the server, p50 / p95 / max (phase b, 19 refreshes) | 255 / 271 / 271 ms | 478 / 550 / 550 ms |
| same, 10 users (phase c, about 250 refreshes) | 254 / 272 / 532 ms | 492 / 520 / 572 ms |
| server RSS, 1 user: right after the first snapshot / quiet again | 143 / 143 MB | 268 / 110 MB |
| server RSS peak, 1 user with a stream and polling, 3 min | 217 MB | 438 MB |
| 10 distinct users: RSS steady (median of last quarter) / peak | 382 / 592 MB | 751 / 963 MB |
| same, `footprint` steady / peak | 325 / 610 MB | 779 / 975 MB |
| RSS after everybody left (phase d, 150 s) | 14 MB | 13 MB |
| windows during the 10-user phase (indices, nodes, grid) p50 / p95 | 1.7 / 4.8, 0.5 / 2.6, 1.0 / 2.9 ms | 1.5 / 6.8, 0.7 / 4.6, 1.2 / 6.7 ms |
| diff of two snapshots, one busy step (352 events), cold / signatures cached | 4.0 ms / n/a | 8.1 ms / 4.2 ms |
| change message after closing or opening one index | n/a | 288 bytes (arrives with the next 10 s refresh) |

The per-user cost of a snapshot rises from about 24 MB (50k) to about 64 MB (100k, steady: (751 - 110) / 10), so 100 distinct accounts need roughly 6.4 GB of snapshots at this size; that run was not done (a 16 GB machine shared with the mock and the load driver). The design (one snapshot per user, 3.3) is unchanged.

**Per screen, server side** (one login, cold = first call, warm = 20 further calls; 100,109 indices):

| screen | cold | warm p50 / p95 |
|---|---:|---:|
| indices window (default sort / first sort of another column) | 0.5 ms / 1.6-1.7 ms | 0.3-0.4 / 0.3-0.9 ms |
| indices `q=nginx` | 6.2 ms | 1.5 / 1.6 ms |
| nodes, overview page, grid slice, grid aggregate | 0.4-3.5 ms | 0.4-0.5 / 0.4-1.2 ms |
| `_cat/shards` (658,568 rows, not truncated): first call / sorted / text filter | 597 / 33 / 7.5 ms | 0.3 / 0.5 ms |
| rates (indices) | 171 ms | 16.6 / 222 ms |
| hot spots (nodes / shards / placement) | 481 / 300 / 32 ms | 1.9 / 26 / 29 ms (p50) |
| health check | 189 ms | 0.4 / 0.6 ms |
| relocating, planned (3,000 moving, 4,000 planned) | 2 ms, 373 ms | 0.5 / 3 ms |
| force merge advice | 869 ms | 0.4 / 0.9 ms |
| ILM explain (100,000 managed, not truncated) | 1.0 ms | 0.5 / 1.8 ms |
| data streams, aliases, allocation problems | 0.3-9.7 ms | 0.3-1.3 / 0.7-1.6 ms |

At 50,000 indices the same cold calls were 245 ms (summary), 296 ms (`_cat/shards`), 87 ms (rates), 401 ms (force merge advice); every cold figure at 100k is between 1.3 and 2.2 times the 50k one. The server's RSS after this whole tour (including the full `_cat/shards` table) was 468 MB for one user.

**Load test** (`scripts/loadtest.sh`, 90 s steady, 6 changes per user and hour; "mock" is the number of requests that reached the mock):

| run | 50k: p95 / failed / RSS peak | 100k: p95 / failed / RSS peak |
|---|---|---|
| none, 1 user | 243 ms / 0 / 264 MB | 453 ms / 0 / 647 MB |
| none, 10 users | 17 ms / 0 / 415 MB | 26 ms / 0 / 1,177 MB |
| none, 100 users | 19 ms / 0 / 797 MB | 28 ms / 0 / 1,405 MB |
| login, 1 user | 240 ms / 0 / 558 MB | 485 ms / 0 / 412 MB |
| login, 10 users | 27 ms / 0 / 1,159 MB | 84 ms / 0 / 1,393 MB |
| mix, 1 user | 238 ms / 0 / 456 MB | 471 ms / 0 / 569 MB |
| mix, 10 users | 66 ms / 0 / 862 MB | 95 ms / 0 / 1,698 MB |

(The none rows, the 50k login and mix rows, and the 100k login and mix rows were three separate script runs; the p95 of the one-user rows is the cold first request and varies between runs.) There were no failed requests and no stream problems in any run. In the 100-user run 2,911 of 7,837 requests reached the mock at 100k (2,983 of 7,856 at 50k).

**Browser** (`scripts/e2e.sh --scale`, production build in system Chrome, 100,109 indices x 250 nodes; the specs assert the 100 MB heap, the 50 ms long-task limit, and the frame limits):

| measure | 50k / 200 | 100k / 250 |
|---|---:|---:|
| JS heap, largest value of any spec | 12.2 MB (console workout) | 14.9 MB (list scroll) |
| first rows of Indices after login, cold snapshot / warm | 321 ms / 115-139 ms | 833 ms / 111-116 ms |
| first Overview card after login, warm | 113-117 ms | 116-117 ms |
| Overview matrix first complete paint | 404 ms | 906 ms |
| Overview page first paint (40 cards) | 317 ms | 836 ms |
| frame p95 while scrolling, worst frame | 18.4-18.7 ms, 20.7 ms | 18.7 ms, 23.4 ms |
| long tasks over 50 ms (1x CPU) | 0 | 0 |
| held tiles / cells peak (fixed limits 50,000 / 20,000) | 49,958 / 19,851 | 49,561 / 19,808 |

With a 4x CPU throttle `grid-memory` passes at 100k, but `overview-perf` fails at both sizes: 100k shows one to two long tasks of 54 to 56 ms in three runs, 50k shows one of 56 to 73 ms in two runs on the same day. The long task is therefore not caused by the size, but the limit (no long task over 50 ms at 4x CPU) is not met at either size; see open observation 6.

**Fixed while doing this.** The row caps that a 100k cluster exceeds were raised: `_cat` tables 200,000 to 1,000,000 rows (a 100k cluster has about 658,000 shard rows; at 50k the table was already cut at 200,000 of 329,000), Rates per-index rows 100,000 to 250,000, ILM explain rows 50,000 to 250,000. Memory stays bounded by `cache.cat_max_bytes`; the `truncated` flag and its banner remain. Measured above: none of these screens is truncated at 100k and all stay within their latency. A test of the `relocating-perf` spec no longer loops forever when the list shrinks during the sweep (the spec read the scroll end once; it hung at 100k, in about two of three runs, because a refresh removed a row while it scrolled).

**Not run.** 100 distinct login accounts at 100k (about 6.4 GB of snapshots on a 16 GB machine); `--shard-factor 2` and `--nodes 500`; one run of each long script instead of three (the in-process figures are medians of 3); the 4x CPU throttle runs were 1 (100k) and 2 (50k) per spec.

## 3. Problems found, and fixed

1. **Only 16 users of an open cluster got live updates** (fixed in this branch). The limit of 16 event streams belongs to the event hub, and a hub belongs to a cache key; a cluster in mode `none` has one key for every visitor, so the 17th browser tab of the whole server was answered `429`. The first 100-user run in mode `none` opened 22 streams and got 5,754 refusals as the clients retried. `MAX_ANONYMOUS_STREAMS` (512) now applies to the shared anonymous key; named users keep 16. People who sign in with one shared account, to a `basic` cluster or to the application, still share 16 (ARCHITECTURE 5.5); the same holds for one `login` account used by many people (the `--shared-account` run, above). Regression test: `visitors_of_an_open_cluster_do_not_share_the_sixteen_streams_of_one_user` (`crates/ap-server/tests/events.rs`).
2. **Requests that never touch a snapshot waited behind every user's refresh** (fixed in this branch). All requests to a cluster, snapshot refreshes included, queue for the same 4 slots in arrival order, and 100 users make 10 refreshes of 5 to 6 requests each per second. Index detail, node detail, `_cat`, ILM, aliases, and the cluster settings were answered at p50 1.1 s and p95 5.6 s (index detail), against 3 ms for one user. Snapshot refreshes now take one place from a second semaphore with one place fewer than the cap before they take a slot (`EsClient::for_background`), so at least one slot is always free for everything else. Same run after the change: index detail p50 10 ms, p95 42 ms, p99 67 ms; ILM tables p95 53 to 121 ms; cluster settings p95 6 ms. The cap on requests in flight is unchanged (4); a cap of 1 has no reserve. Regression test: `background_work_leaves_a_slot_for_the_other_requests` (`crates/ap-es/tests/mock.rs`).

### 3.1 `_cat` table cache capped by bytes

Ten column sets of `_cat/shards` held by one account at 50,000 indices pushed the server to 436 MB RSS, because the `_cat` table cache was bounded only by entry count (32). It is now capped by estimated bytes (`cache.cat_max_bytes`, default 256 MiB) and by entries per account (`cache.cat_max_entries_per_user`, default 16), least recently used first (ARCHITECTURE 3.7). Measured in-process against the synthetic 50,000-index mock (release build, ten column sets of `shards` fetched one after another by one account, `crates/ap-es` `CatCache`): the estimate grows to 121 MB for ten tables without a cap and stops at 53 MB (four tables) with a 64 MB cap, with the oldest tables evicted. Process RSS in that test (342 MB uncapped, 336 MB capped) did not separate the two: the mock runs in the same process, the allocator keeps freed pages, and the transient parse buffers dominate, so the byte estimate, not RSS, is what the cap is verified against (unit tests: `crates/ap-es/tests/cat_cache.rs`).

## 4. Open observations

These are measured, not fixed: each is either a design decision recorded elsewhere or too large for a safe small change.

1. **Reads wait for a refresh when the snapshot is stale** (`ClusterCache::get`): fixed in 0.9.0 for the list screens, see 2.8. A stale snapshot is now served while one background task refreshes it, up to `cache.max_stale_secs`; the reads that need a current answer by nature (health check, force merge advisor, capacity estimates, Relocating, allocation) still wait. The freshness guarantee of 3.6 changed accordingly: an answer can be up to `max_stale_secs` old, says so in `X-Aperio-Data-State` and `X-Aperio-Data-Age`, and is never older than the last change made through Aperio.
2. **A change invalidates every user's snapshot at once.** With one snapshot per user the cost of a change is N forced refreshes. Debouncing forced refreshes (for example at most one per user per few seconds) or refreshing a user's snapshot only when that user next reads it (the event stream drivers refresh eagerly while a stream is open) would remove the storm; neither was tried.
3. **One snapshot per user is the memory and CPU limit** (3.3). 100 distinct users on a 50,000-index cluster took 2.2 to 3.6 GB and three cores here and need `cache.refresh_interval` raised on a real cluster, where each refresh also costs Elasticsearch a `_cat/shards` of 330,000 rows. The decision not to share snapshots (DLS) stands; the numbers are the price.
4. **Peak memory follows the number of refreshes that coincide.** A bound on concurrent snapshot builds (two per cluster, half the cap, taken before the fetch) was tried and **did not** lower the peaks (eleven runs of 10 users before and after: 0.7 to 2.5 GB and 0.7 to 1.8 GB, within the noise of the allocator), so it was not kept.
5. **Cold start storm.** 100 users with 100 snapshots to build at once take 6 s for the last one (about 16 builds per second); acceptable, and unrelated to the steady state.
6. **The 4x CPU throttle run of the Overview perf spec has a 54 to 73 ms long task at both sizes.** `APERIO_E2E_CPU_THROTTLE=4 scripts/e2e.sh --only overview-perf` fails its "no long task over 50 ms" assertion at 50,000 and at 100,000 indices alike (one to two tasks, 54 to 73 ms), so it is not a scale effect; it was found while checking 100,000 indices and not investigated further. Until it is fixed, the documented size stays 50,000 indices and 200 nodes; the 100,000 figures of 2.10 are recorded as measured, with this limit.

## 5. What the numbers describe

The numbers come from macOS arm64 (the Linux x86_64 musl build and its runs under emulation are in ACCEPTANCE.md section 3), with the server reached directly (no TLS or reverse proxy in front), the login `--dev-auth` (so the 32-login cap and the 15 s limit of a whole LDAP login are not part of the load), a mock Elasticsearch (the `_cat/shards` cost and the per-cluster cap are those of a mock that answers in milliseconds), one browser-like client per user (HTTP/1.1, no canvas, no worker cost), the few mutations the mock supports, and one machine on which the mock, the driver, and the server compete for the same ten cores.
