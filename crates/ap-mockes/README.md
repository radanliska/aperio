# ap-mockes

A mock Elasticsearch HTTP server over deterministically generated synthetic data. It stands in for a cluster that is too large to run locally (default: 50,000 indices, about 330,000 shards, 200 nodes) and is used for performance tests and UI development of aperio.

## Run

```bash
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
cargo run --release -p ap-mockes                      # 127.0.0.1:9200, 50k indices, 200 nodes
cargo run --release -p ap-mockes -- --indices 2000 --nodes 20 --user elastic --password changeme
cargo test -p ap-mockes
```

| Flag | Default | Meaning |
|---|---|---|
| `--listen` | `127.0.0.1:9200` | listen address (plain HTTP) |
| `--indices` | `50000` | number of generated indices |
| `--nodes` | `200` | number of generated nodes |
| `--seed` | `42` | generator seed; the same seed always produces the same cluster |
| `--user`, `--password` | unset | when set, HTTP basic auth is required (401 with an ES-style error otherwise, also for `GET /_security/_authenticate`, which answers the signed-in user as ES does); when unset, requests without credentials and with any credentials are accepted (a cluster in mode `none`) |
| `--es-version` | `8.15.0` | version reported by `GET /` and in `_cat/nodes` |
| `--relocating N` | unset | have exactly `N` shards relocating: the generated relocations and initializing copies settle first, so `0` leaves nothing being recovered; the moves stay `RELOCATING` and show in `_cat/recovery?active_only=true` (see below) |
| `--planned N` | `0` | report `N` planned moves in `GET _internal/desired_balance` |
| `--desired-balance` | `available` | how `GET _internal/desired_balance` answers: `available`, `not-found` (404), `forbidden` (403), `bad-shape` (200 with an unexpected body) |
| `--privileges` | `granted` | how `POST _security/user/_has_privileges` (the permission pre-check for editing cluster settings) answers: `granted` (`has_all_requested: true`), `denied` (`false`), `no-security` (400 `no handler found`, like a cluster without `_security`), `not-found` (404), `broken` (500); module `src/server/security.rs` |
| `--forbid-setting TEXT` | unset | `PUT _cluster/settings` answers 403 (`cluster:admin/settings/update` unauthorized, granted by the cluster privileges `manage,all`) for a body that sets a key containing `TEXT` |
| `--aliases N` | unset | replace the default aliases (one on every 50th index) with about `N` synthetic ones: names `a-00000`, ..., two indices each (the first is the write index), some with filters, routing, or hidden |
| `--no-security-api` | off | `GET _security/_authenticate` answers 405, like a cluster whose access control is ReadonlyREST or a proxy and that has no `_security` API (everything else works) |
| `--snapshots N` | unset | replace the 14 snapshots of the repository `ap-fs` with `N` synthetic ones (the repositories `ap-fs` and `ap-s3` always exist) |
| `--ilm-managed N` | `120` | number of indices that have an ILM policy, spread over the indices, some in every phase, one in thirteen with a failed step |
| `--ilm-by-age` | off | the phase of the synthetic managed indices follows their age (the latest phase of the policy whose `min_age` has passed, never `delete`: that step has not run yet) and every fifth one has a lifecycle date a few days after its creation (rolled over), so `_ilm/explain` returns `age`, `lifecycle_date_millis`, and `phase` that agree; used by the Capacity planner tests. The nodes are tiered without a flag (hot, warm, cold, general data, with `disk.total` and `disk.used`), the indices sit on the tier of their age, and `--relocating N` shows active recoveries with `bytes_recovered` and `time` |
| `--ilm-stop-delay-ms MS` | `0` | after `POST _ilm/stop` the mode stays `STOPPING` for `MS` milliseconds, then `STOPPED` |
| `--restrict-cluster` | off | the account holds no cluster privilege (see "Restricted accounts") |
| `--grant-cluster CSV` | unset | the account holds exactly these cluster privileges, for example `monitor,manage_ilm`; implies a restricted account |
| `--visible-prefixes CSV` | unset | the account sees only indices whose name starts with one of these prefixes, for example `apda-a-,apda-b-` |
| `--broken` | off | a deliberately unhealthy cluster for the Health check (see "Operations and health sources") |
| `--refuse-paths CSV` | unset | refuses every request whose path contains one of these texts (for example `/_cat/nodes,/_cluster/health`) with 401 `forbidden_response` (403 with `--restrict-style ror172`); everything else works |
| `--restrict-style` | `native` | how refusals are answered: `native` (403 `security_exception`), `ror159` (401 `forbidden_response`), `ror172` (403 `forbidden_response`) |

The environment variable `APERIO_MOCK_READ_DELAY_MS` (a comma-separated list of `TEXT=MS`, for example `_cat/shards=800,_cat/indices=200`) delays every `GET` whose path contains `TEXT` by `MS` milliseconds, to imitate a slow cluster; unset, nothing is delayed.

Logs go to stdout (`RUST_LOG` is honored): startup time, dataset size, and one line per request with latency. Authorization headers are never logged.

## Endpoints

All responses carry `X-elastic-product: Elasticsearch`. Errors use the ES shape `{"error":{"root_cause":[...],"type":...,"reason":...},"status":N}`. Gzip is applied when the client sends `Accept-Encoding: gzip`.

- `GET /`, `GET /_security/_authenticate`, `GET /_cluster/health`, `GET /_nodes/{node}[/{os,jvm}]` (node info), `GET /{index}`-level reads used by the detail screens: `_mapping`, `_stats[/{metrics}]`, `_settings`
- `GET /_cat/indices[/{pattern}]`, `GET /_cat/shards[/{pattern}]`, `GET /_cat/nodes`
  - `format=json` (strings only, like ES) or plain text (default; header with `v`); other formats return 406.
  - `h=` column selection with ES aliases (`docs.count`/`dc`, `store.size`/`ss`, `node.role`/`r`, `unassigned.reason`/`ur`, ...) and `*` globs; the JSON key is the name the client asked for.
  - `bytes=b|kb|mb|gb|tb|pb` gives numeric sizes, the default is human readable (`1.5gb`). `full_id=true`, `health=` (indices).
  - `{pattern}` is a comma-separated list with `*` globs, `_all` and `-exclusions`; an unknown concrete name returns 404.
- `GET|PUT /_cluster/settings` (`flat_settings`, `include_defaults`), kept in memory.
- `_cat/indices` also serves growing counters (`indexing.index_total`, `search.query_*`, `search.fetch_*`, `search.scroll_*`, `search.open_contexts`; `time=ms` honored) and `_nodes/stats` growing indexing/search/get totals (node 0 busiest), both derived from the time since start, so rates can be tried.
- `GET /_nodes/stats[/{metric}]` with `filter_path` (`*` within a segment, `**`, `-exclusions`). `filter_path` and `pretty` also work on the other small JSON responses.
- The Relocating tab's sources (`src/server/relocation.rs`, derived from the same data as `_cat/shards`): `GET /_cat/recovery?active_only=true` lists the relocating shards (type `peer`, source and target node) and the initializing copies (a replica copies from its primary's node, a primary reads its store) with progress that **advances with the mock's clock** (a bar fills in about a minute, then starts again; `time=ms` gives plain milliseconds), `GET /_internal/desired_balance` (the real shape; with a `filter_path` that names `routing_table` only the fields aperio asks for, as ES does; gzip) lists every shard group with `current` and `desired.node_ids` (a relocating copy is desired on its target; planned moves from `Plan::set_planned` or `--planned` put the copy on another node), and `POST|GET /_cluster/allocation/explain` answers for an unassigned shard (`no` decisions per candidate node) and for a started or relocating one (`can_remain`, `can_rebalance_*`). The cluster settings defaults include the recovery and rebalance limits.
- The REST console's helpers (`src/server/console.rs`): `GET|POST /_search` and `/{index}/_search` (no hits), `POST /{index}/_delete_by_query` (deletes nothing), `POST|PUT /_bulk` and `/{index}/_bulk`, `GET|POST /_msearch`, and the mock-only `/_ap_mock/...`: `echo[/...]` (any method; answers method, path as received, query, content type, body, and whether an `Authorization` header came), `size/N` (N bytes of text in lines of 100 bytes), `stats` (`{requests, writes, max_in_flight}`: how many requests, this one included, and how many writes reached the mock and the most handled at once, `?reset=true` restarts that maximum; for load tests), `slow/MS`, `status/CODE` (an ES-shaped error with that status), `redirect` (302), `warn` (two deprecation `Warning` headers), and `binary` (bytes that are not UTF-8).
- Dated data streams (`src/dated.rs`, added by `main.rs` for the binary only, so the library generator and its tests are unchanged): `logs-dated-<yyyy.MM.dd>` (30 daily streams, lifecycle with a 30 day retention: grows without limit), `multi-dated-<yyyy.MM.dd>` (6 daily streams of 5 backing indices, lifecycle 30 days: part 2 of the forecast is not zero), `metrics-dated-<yyyy-MM-dd>` (8 daily streams, no deletion), `traces-dated-<yyyyMMdd>` (12 daily streams, ILM `ap-delete-after-30d`: steady state), `backfill-dated-<yyyyMMdd>` (6 streams of earlier days created within the last half hour, no deletion: too little history), `quiet-dated-<yyyyMMdd>` (7 daily streams, the newest 10 days old: no longer growing), `resolved-dated-<yyyy.MM.dd>` (10 streams 40 to 49 days old: resolved), `legacy-dated-<yyyy.MM.dd>` (6 streams 60 to 65 days old: resolved, for the ignore rules), and with `--broken` also `audit-dated-<yyyy.MM.dd>` (90 daily streams, no deletion). Each stream has one backing index (five for `multi-dated`) `.ds-<stream>-<creation date>-<generation>` whose creation date follows the real clock (not the mock's fixed "now"), for the Health check `datastream_dated_names`.
- Screens added later, each in its own module of `src/server/`: aliases (`aliases.rs`: `_cat/aliases`, `GET _alias`, `GET {index}/_alias[/{alias}]`, `POST _aliases` with atomic semantics), analysis (`analysis.rs`: `_analyze` with the standard tokenizers and filters, `html_strip`, explain, and analysis settings on the `logs-*` indices), create index (`create.rs`: `PUT /{index}`, the index definition reads, `POST _index_template/_simulate_index/{name}` over three fixed templates), templates (`templates.rs`: composable, component, and legacy templates in memory, composition, the same-priority rule, the in-use refusal, `_simulate`), ILM (`ilm.rs`: status, start, stop, policies, explain, retry, move, remove, and policy writes), snapshots (`snapshots.rs`: repositories, snapshot list and detail, create, delete, restore, `_status`; a snapshot or restore started in a test runs 30 s), the cluster settings (`cluster_settings.rs` with `data/cluster-defaults.json`, about 900 settings recorded from a real answer, non-dynamic and unknown keys refused with ES's texts), and `security.rs` (`_security/user/_has_privileges`), and data streams (`datastreams.rs`: `GET _data_stream[/{name}]` and `GET _data_stream/_stats`, computed from the indices named `.ds-<stream>-<yyyy.mm.dd>-<generation>`, about one stream per 16 indices; the environment variable `APERIO_MOCK_DS_STATS_DELAY_MS`, default `0`, makes `_data_stream/_stats` wait that many milliseconds like the slow call on a big cluster).
- Mutations (kept in memory, reflected by `_cat`): `DELETE /{index}`, `POST /{index}/_close`, `_open`, `_refresh`, `_flush`, `_forcemerge`, `_cache/clear` (the last four also without an index, for all indices), and `POST /_cluster/reroute` with `move` and `allocate_replica` commands (`dry_run` is honored; moves complete immediately; a failing command applies nothing).

## Operations and health sources

Modules `src/server/insight.rs` and `src/server/health.rs`. Everything that changes over time is a function of the time since the mock started, so a screen that polls sees queues grow and tasks age; nothing runs in the background. One data node (the first) is the busy one; the others are idle.

- `GET _tasks[?detailed=true&group_by=none|nodes|parents&actions=&nodes=&parent_task_id=]`: a fixed set of tasks on the data nodes. Coordinating `indices:data/write/bulk` (five short, three running for minutes, with `bulk[s]` and `bulk[s][p]` children), `indices:data/read/search` (five shapes in the real description format `indices[a,b], search_type[QUERY_THEN_FETCH], source[{...}]`: match, `script_score`, a leading wildcard, terms aggregations, a bool filter; some with `X-Opaque-Id`) with `indices:data/read/search[phase/query]` children (`parent_task_id`), a cancellable `indices:data/write/reindex`, `indices:admin/forcemerge`, `cluster:admin/snapshot/create`, a recovery task, and the `cluster:monitor/tasks/lists` request itself. `description` appears only with `detailed=true`. Running times grow with the clock.
- `GET _tasks/{node}:{id}` (404 `resource_not_found_exception` when it is not running, 400 for a malformed id), `POST _tasks/{id}/_cancel` and `POST _tasks/_cancel?actions=` answer like ES (`{"node_failures":[],"nodes":{...:{"tasks":{id:{..., "cancelled":true}}}}}`); a cancelled task (and its children) stays listed with `cancelled: true` for 4 seconds and then ends. A task that is not cancellable gives 400 (`doesn't support cancellation`), an unknown one 404. The cancellations are kept in memory.
- `GET _cluster/pending_tasks`: five to eight tasks (`URGENT`, `HIGH`, `NORMAL`; the first `executing`) whose count changes over time; `_cluster/health` reports the same `number_of_pending_tasks` and `task_max_waiting_in_queue_millis`.
- `GET _nodes/stats[/{metrics}[/{index metrics}]]` now also has `indexing_pressure` (`memory.current|total|limit_in_bytes`, rejections), `breaker` (answered as `breakers` with six breakers and `tripped`), and `process` with `open_file_descriptors`, `max_file_descriptors` and `cpu.percent`. `thread_pool` lists ten pools: the busy node's write queue grows (35 per second up to the queue size of 10,000) and its rejections rise, the others have empty queues; `completed` grows. `indices` gains `merges` (the second and third data node run four to eight merges at a time), `query_cache`, `request_cache`, `fielddata`, and `search.open_contexts`. `_nodes/stats/indices/merge` (also a list such as `search,query_cache`) keeps only those parts of `indices`; an unknown metric or index metric is a 400 (`contains unrecognized metric`).
- `GET _nodes/{node}` and `_nodes/_all/thread_pool` list `thread_pool.<name>` with `type`, `size` (or `core`/`max`) and `queue_size` (`-1` unbounded).
- `GET _nodes/{node|_all}/hot_threads` and `GET _nodes/hot_threads`: plain text in the ES layout (`::: {name}{id}...`, `Hot threads at ...`, `100.0% (500ms out of 500ms) cpu usage by thread 'elasticsearch[name][write][T#1]'` and a stack); `threads`, `ignore_idle_threads` and `type` are honored. It is not a metric of the node info.
- `GET {index}/_settings/{names}` (comma list, `*` allowed, the `index.` prefix optional): only the matching settings, indices without a match are left out. A few indices (one in about 10,000, and always the 18th) have `index.blocks.read_only_allow_delete: true`, also in their plain `_settings`.
- `GET _migration/deprecations` (`src/server/health.rs`; honors `filter_path`): the real shape with `cluster_settings`, `node_settings`, `index_settings` (per index name, the 2nd, 4th, and with `--broken` the 6th index), plus empty `data_streams`, `ilm_policies`, and `templates`. Normally two warnings (cluster, node), one warning and one critical entry on indices; with `--broken` the cluster and node entries are critical and the indices have three critical entries (the warning stays).
- `GET {indices}/_mapping` honors `filter_path` (the Health check asks for `*.mappings.properties,*.mappings.runtime`). The three open indices with the most documents carry a mapping near the field limit: 970 fields (97 % of the default limit of 1,000), 850 (85 %), and 1,700 fields under `index.mapping.total_fields.limit: 2000` (shown in their `_settings`, 85 %). Indices without `--ilm-managed` coverage have no `index.lifecycle.name`, which the "Indices without an ILM policy" check reports (`_ilm/policy` lists the managed ones in `in_use_by.indices`).
- `GET _license`: `basic`, `active`, no expiry. `GET _slm/policy[/nightly]`: one policy with `last_success` (2 hours ago) and `last_failure` (20 hours ago, so the last run counts as succeeded), `GET _slm/status`: `RUNNING`. The dates use the real clock, as aperio compares them with it.
- The slow-log source of the Search analysis screen (`src/server/slowlog.rs`): the index `slowlog-demo` holds 400 slow-log documents in the Filebeat `elasticsearch` module layout (dotted field names `@timestamp`, `elasticsearch.slowlog.source`, `elasticsearch.slowlog.took`, `elasticsearch.index.name`, `elasticsearch.node.name`; seven query shapes with changing literals, tooks from 500 ms to 20 s, every fifth as text such as `1234.5ms`), spread over the last 100 hours of the real clock. `POST slowlog-demo/_search` honors `size`, the `now-<n>h` bound of a range filter on `@timestamp`, and `filter_path`. `GET slowlog-demo/_settings/{names}` answers the search slow-log settings (flat, with `include_defaults`: query warn `10s` and info `5s` set, the rest at the default `-1`); other indices answer no slow-log settings. Point `[search_analysis] slowlog_index = "slowlog-demo"` at it.
- `GET _cat/segments/{indices}` (an exact comma list or patterns; an unknown name is a 404; `h=`, `bytes=b`, `format=json`): one row per segment. Three indices in every thousand are fragmented (14 segments per shard, a third of the documents deleted, so the Force merge advisor recommends them), the others have one or two clean segments. `GET _cat/segments` without an index keeps its single row per shard.
- `GET|POST _cluster/allocation/explain` answers for the first unassigned shard, or 400 `unable to find any unassigned shards to explain` when there is none.
- `POST {index}/_search` with `"profile": true` answers `profile.shards` for the first four primaries of the searched indices (a bool query with two term clauses, a top-hits collector, and a fetch phase), for the query inspector.

**`--broken`** (`AppState::set_broken`, `Cluster::make_broken`): status red with about 300 unassigned copies (every reason, a few primaries), `cluster.routing.allocation.enable: none` in the persistent settings, the first data node at 96.8 % disk (over the flood stage), the first three data nodes at 91, 93, and 95 % heap, an even number of master-eligible nodes, a trial license that expires in five days (`expiry_date_in_millis` from the real clock), an SLM policy whose last run failed an hour ago, 140 pending master tasks, write rejections and indexing-pressure rejections in the thousands on the busy node, tripped breakers on two nodes, one node with 61,000 of 65,535 file descriptors in use, and critical deprecations in `_migration/deprecations`.

## Test controls (library use)

Tests that embed the mock (`ap_mockes::server::{AppState, app}`) can change it while it runs:

- `AppState::mutate(|cluster| ...)` applies a change to the dataset and publishes it. `Cluster::{add_index, remove_node, unassign_shard, start_relocation, finish_relocations}` (`src/mutate.rs`) change the cluster the way a live one changes: the new index gets shards, a leaving node unassigns its shards and hands over the master role, a started relocation stays `RELOCATING` until finished. `Cluster::delete_indices` and the other methods in `src/ops.rs` work as before.
- `AppState::relocation()` (`src/server/relocation.rs`): `set_planned(Vec<PlannedShard>)` (a copy of `index`/`shard` on node `from` is planned to move to `to`; `seed_planned(&cluster, n)` picks some), `set_desired_balance(DesiredBalance::{Available, NotFound, Forbidden, BadShape})`; `seed_relocations(&mut cluster, n)` starts `n` relocations and `settle(&mut cluster)` completes every relocation and initializing copy.
- `AppState::insight()` (`src/server/insight.rs`): `broken()` and `reset_cancelled()`; `AppState::set_broken()` turns on the broken cluster (see above).
- `AppState::restrict()` (`src/server/restrict.rs`): a restricted account, see "Restricted accounts". `AppState::snapshot()` then returns the cluster as the account sees it, `snapshot_full()` the whole data.
- `AppState::faults()` (`src/server/faults.rs`) controls write requests (`POST`, `PUT`, `DELETE`; reads are never touched): `set_delay` adds latency, `set_unavailable(true)` answers 503, `forbid_indices_containing("marker")` answers 403 `security_exception` for any write whose decoded path contains the marker, and `write_requests()` returns the method and decoded path of every write that arrived. Two switches affect reads too: `set_reject_auth(true)` answers every request with 401 `security_exception` (credentials that stopped being valid), and `set_security_disabled(true)` makes `GET /_security/_authenticate` answer 405 like a cluster without security (where the endpoint only exists for `POST`).

## Restricted accounts

By default the account may do everything. `--restrict-cluster`, `--grant-cluster` and `--visible-prefixes` (module `src/server/restrict.rs`) turn it into an account with limited rights; the application under test sees what the account may see and gets refusals for the rest. All three work together with `--user`/`--password`; the credentials are checked first.

- **Cluster privileges** (`--restrict-cluster`: none; `--grant-cluster monitor,manage_ilm,...`: exactly these). `manage` and `all` give everything except the security privileges, `manage_ilm` gives `read_ilm`, `create_snapshot` gives `monitor_snapshot`. A request needs:

  | Request | Privilege |
  |---|---|
  | `GET /`, `_cluster/health`, `_cluster/settings`, `_nodes*`, every `_cat/*` (also `_cat/indices` for allowed indices), `_cluster/allocation/explain`, `_internal/desired_balance` | `monitor` |
  | `PUT _cluster/settings`, `_cluster/reroute` | `manage` |
  | `GET _ilm/policy*`, `_ilm/status`, `GET {index}/_ilm/explain` | `read_ilm` |
  | `PUT`/`DELETE _ilm/policy`, `_ilm/start|stop|move`, `{index}/_ilm/retry|remove` | `manage_ilm` |
  | `GET _index_template*`, `_component_template*`, `_template*` | `monitor` or `manage_index_templates` |
  | template writes and `_simulate` | `manage_index_templates` |
  | `GET _snapshot*`, `_snapshot/_status` | `monitor_snapshot` |
  | `PUT`/`POST _snapshot/{repo}/{snapshot}` | `create_snapshot` |
  | repository create/delete/verify/cleanup, snapshot delete and restore | `manage` |
  | `GET _security/_authenticate`, `POST _security/user/_has_privileges`, index APIs | nothing |

- **Visible indices** (`--visible-prefixes`). `_cat/indices`, `_cat/shards`, `_cat/recovery`, `_cat/aliases`, `GET _alias`, `GET _resolve/index`, stats and all wildcard or `_all` expansions cover the visible indices only (cluster-wide APIs such as `_cluster/health`, `_cat/nodes`, `_nodes/stats`, `_cluster/reroute`, ILM policies and snapshots are not filtered). An explicit name that is not visible is refused, for reads and writes alike, with 403 `action [indices:admin/get] is unauthorized for user [mock] ... on indices [name]` (also the names in the body of `POST _aliases`). The cluster rules apply first: without `monitor`, `GET _cat/indices` is a 403 even for allowed indices. `GET _resolve/index[/{expr}]` is answered by the mock for this purpose.
- **Style** (`--restrict-style`). `native` refuses with 403 `security_exception`. `ror159` and `ror172` answer ReadonlyREST like: `forbidden_response` with status 401 (1.59) or 403 (1.72, which also answers unknown credentials with 403); `GET /` stays allowed, and `_security/user/_has_privileges` answers 400 `no handler found` (the account check has no `_security` API there; `--no-security-api` does the same once something is restricted).
- **`POST _security/user/_has_privileges`** parses `{"cluster": [...], "index": [{"names": [...], "privileges": [...]}]}` and answers per cluster privilege (following the granted set and its implications; `--privileges denied` makes them all false) and per index name (all true when the name is visible, a wildcard pattern when it starts with a visible prefix). A body with neither part still answers the single `manage` entry.

From tests: `state.restrict()` has `set_cluster_privileges(Option<&[&str]>)`, `restrict_all_cluster()`, `set_visible_prefixes(Option<&[&str]>)`, and `set_style(Style::{Native, Ror159, Ror172})`; `None` lifts a restriction. Not covered: the `index` query parameter, index names inside search or bulk bodies, and routes the mock does not implement.

## Use in the end-to-end suite

`scripts/e2e.sh` starts a fresh mock for every group (default 50,000 indices / 200 nodes on port 9600; `--user elastic --password changeme`) and passes the group's flags through `MOCK_EXTRA`, for example `--indices 300 --nodes 12 --aliases 250` for `aliases`, `--indices 300 --nodes 12 --ilm-managed 60 --ilm-stop-delay-ms 1500` for `ilm`, `--relocating 3000 --planned 4000` for `relocating-perf`, and `--privileges denied|no-security|broken` for the three `relocating-edit-perm` runs. The authentication group starts four small mocks on ports 9620 to 9623 (the fourth with `--no-security-api`). The header of `scripts/e2e.sh` lists the ports and variables.

## Generated data

- Names: `logs-{app,nginx,audit,k8s}-<service>-YYYY.MM.DD`, `metrics-{system,app,k8s,jvm}-<service>-YYYY.MM.DD`, `.ds-{logs,metrics}-<service>-default-YYYY.MM.DD-00000N`, `<service>-<entity>-00000N`, and 16 system indices (`.kibana_*`, `.security-7`, `.apm-*`, ...).
- 1 to 5 primary shards (plus a small tail up to 10), 88% have 1 replica, 8% none, 4% two. Indices are spread over hot, warm and cold tiers; a few permille are closed.
- About 0.9% of indices are yellow (unassigned replicas) and 0.1% red; unassigned shards carry reasons (`NODE_LEFT`, `ALLOCATION_FAILED`, `INDEX_CREATED`, `REPLICA_ADDED`, ...). A handful of shards are relocating or initializing.
- Nodes: 3 dedicated masters (`m`, one elected), hot (`hs`, `hirs`), warm (`w`), cold (`c`, `cw`), general data (`di`), coordinating (`-`, `ir`). With fewer than 8 nodes all nodes are `dim`.
- The "current time" is fixed (2026-10-29T12:00:00Z) so the data never depends on the clock.

## Limits of realism

- The mock is built from documentation, not from captured responses. Real clusters may differ in row sizes, reason mix and index naming.
- The `_cat` APIs other than indices, shards, and nodes (`src/server/cat_more.rs`) answer fixed sample tables, and `s=` sorting is not implemented. Search answers have no hits; the console helpers (`/_ap_mock/...`) and the mock-only behaviors above are not Elasticsearch.
- Node resource figures (heap, cpu, disk) are random per node and are not derived from the shard data; disk usage does not match shard sizes.
- A relocation from `_cluster/reroute` completes instantly; no shard is ever left in `RELOCATING` by a command (`--relocating` and `seed_relocations` are the way to have moving shards). The recovery progress is a function of the clock and a per-shard phase, not of bytes actually copied, and a relocation never ends by itself. The desired balance has no balancing logic: it is the current allocation plus the planned moves you give it, and the answer for 50,000 indices is a real 47 MB JSON (7 MB gzipped), built on every request.
- Closed indices have no rows in `_cat/shards` and show `null` health and sizes.
- Wildcards match all indices, including closed and hidden ones, as `_cat` does by default.
- Index settings are accepted without validation; cluster settings are validated against the recorded list. There is no TLS.
