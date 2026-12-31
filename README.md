<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/branding/logo-wordmark-on-dark.png">
    <img src="docs/branding/logo-wordmark-on-light.png" alt="Aperio" width="420">
  </picture>
</p>

<h3 align="center">The Elasticsearch admin UI that stays fast, even when your cluster is huge.</h3>

<p align="center">
  <a href="https://github.com/radanliska/aperio/actions/workflows/ci.yml"><img alt="CI status" src="https://img.shields.io/github/actions/workflow/status/radanliska/aperio/ci.yml?branch=main&amp;label=CI"></a>
  <a href="https://github.com/radanliska/aperio/releases"><img alt="Latest release" src="https://img.shields.io/github/v/release/radanliska/aperio"></a>
  <a href="https://github.com/radanliska/aperio/actions/workflows/codeql.yml"><img alt="CodeQL status" src="https://img.shields.io/github/actions/workflow/status/radanliska/aperio/codeql.yml?branch=main&amp;label=CodeQL"></a>
  <a href="https://scorecard.dev/viewer/?uri=github.com/radanliska/aperio"><img alt="OpenSSF Scorecard" src="https://api.scorecard.dev/projects/github.com/radanliska/aperio/badge"></a>
  <a href="LICENSE"><img alt="License: PolyForm Noncommercial 1.0.0" src="https://img.shields.io/badge/license-PolyForm%20Noncommercial%201.0.0-blue"></a>
  <a href="https://hub.docker.com/r/radan16/aperio"><img alt="Docker Hub pulls" src="https://img.shields.io/docker/pulls/radan16/aperio"></a>
</p>

- **Built for huge clusters.** Designed and measured against a synthetic cluster of 50,000 indices, 329,000 shards, and 200 nodes: the browser tab stays at a few MB of JavaScript heap, because the server filters, sorts, and pages and the browser only receives the window it shows. (Measured on a synthetic cluster of that size: [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md). The same commands were also run on a synthetic cluster of 100,000 indices, 658,833 shards, and 250 nodes: [docs/PERFORMANCE.md](docs/PERFORMANCE.md) section 2.10.)
- **Small to run.** One static binary or one Docker image, no database, no other service.
- **Your account, your permissions.** Requests run under the signed-in user's own Elasticsearch account, so Elasticsearch decides what each person may do. Accounts with few privileges (including ReadonlyREST) get a partial view instead of an error.
- **Elasticsearch 8.x and 9.x**, with the screens an operator needs: shard matrix and density map, bulk index operations, edits staged and reviewed as a diff before anything is written, ILM, snapshots, data streams, a health check, a force merge advisor with a running merge monitor, an allocation screen that explains unassigned and misplaced shards, a connection test, search analysis, a data explorer for the documents of an index, and a REST console.

<p align="center">
  <img src="docs/img/demo.gif" alt="Animated demo of Aperio: connecting to a cluster and signing in, the Overview with the shard matrix and density map, the Indices list, Rates, ILM policies, Search analysis, the snapshot policies, and the REST console with autocomplete" width="900">
</p>

> **License in short.** Aperio is **source-available**, under the [PolyForm Noncommercial License 1.0.0](LICENSE) (it is not open source). You may read it, run it, and modify it for noncommercial purposes at no cost: personal use, and noncommercial organizations such as charities, schools, public research, and government. Companies get a free 14-day evaluation; continued commercial use needs a commercial license from IT Bay, s.r.o. See [COMMERCIAL.md](COMMERCIAL.md) or write to **aperio@it-bay.cz**. The license text is authoritative.

## Quick start

You have an Elasticsearch 8 or 9 cluster and want to look at Aperio. You need Docker.

```bash
docker run --rm --name aperio --read-only --cap-drop ALL --user 10001:10001 \
  --add-host host.docker.internal:host-gateway \
  -p 127.0.0.1:9000:9000 radan16/aperio:latest
```

1. Open <http://localhost:9000>. The Connect screen appears.
2. Type the URL of your Elasticsearch, for example `https://es.example.com:9200`. The address must be reachable **from the container**: an Elasticsearch on the machine running Docker is `https://host.docker.internal:9200` (the `--add-host` option makes that name work on Linux too).
3. If the cluster uses a self-signed certificate, tick **Do not verify the TLS certificate** (the screen flags it as an insecure connection; the safer way is a CA, see below).
4. Choose **Username and password (an account of that cluster)** and press **Connect**, then sign in with an Elasticsearch account (a native user such as `elastic`). No LDAP is involved. For Elasticsearch without security pick **No authentication**.

What to know:

- There is no sign-in to Aperio itself by default; every cluster asks for its own Elasticsearch account. An LDAP, Active Directory, or single sign-on (OpenID Connect) login in front of Aperio is optional ([docs/CONFIGURATION.md](docs/CONFIGURATION.md)).
- With no configuration file there is no session key either: a random one is generated, so sign-ins end when the container restarts (the log says so with warnings).
- Sign-ins are kept in `Secure` cookies. Chrome accepts them over plain http on `localhost` and `127.0.0.1`; on any other host name, put a TLS-terminating reverse proxy in front, because browsers refuse `Secure` cookies on other plain-http origins ([docs/GETTING-STARTED.md](docs/GETTING-STARTED.md) sets that up with one script).

For a permanent setup, give Aperio a config file and a stable session key (`openssl rand -base64 32`). Minimal `aperio.toml` with one cluster:

```toml
[server]
session_key_file = "/run/secrets/session_key"

[[clusters]]
id = "mycluster"
name = "My cluster"
url = "https://host.docker.internal:9200"
auth = "basic"
# ca_file = "/etc/aperio/es-ca.pem"   # trust your private CA (mount the file); preferred
insecure = true                        # self-signed certificate: skips verification, flagged in the UI
```

```bash
openssl rand -base64 32 > session_key
chmod 644 aperio.toml session_key    # the container runs as user 10001
docker run -d --name aperio --read-only --cap-drop ALL --user 10001:10001 \
  --add-host host.docker.internal:host-gateway -p 127.0.0.1:9000:9000 \
  -v "$PWD/aperio.toml:/etc/aperio/aperio.toml:ro" -v "$PWD/session_key:/run/secrets/session_key:ro" \
  radan16/aperio:latest
```

Open <http://localhost:9000>, click the cluster, and sign in with your Elasticsearch account. Add one `[[clusters]]` block per cluster; `auth_check = "root"` is for ReadonlyREST or a proxy without the `_security` API. Use `safeguards.allow_insecure = false` to forbid skipping certificate checks everywhere (the defaults allow it). Every key is in [docs/CONFIGURATION.md](docs/CONFIGURATION.md).

The image is multi-arch, `linux/amd64` and `linux/arm64` (tags `latest` and the exact version, for example `0.9.1`); Docker picks the variant that matches the host, so there is no emulation on x86_64 hosts or on Apple Silicon. With Docker Desktop (macOS or Windows) use the same two commands in its terminal. Tested here: this exact command pair, from the Docker Hub image (the `linux/amd64` variant, under emulation) on an Apple Silicon Mac with colima, against Elasticsearch 9.3.4 and 8.19.12 (self-signed certificates) with the `elastic` account, in Chrome. Behind HTTPS, Kubernetes, and everything else: [Deployment](#deployment-docker-image-standalone-binary-kubernetes).

## Why Aperio

Aperio is a focused admin tool for Elasticsearch operators. Kibana's Stack Management is one area of a large analytics product, and Cerebro, the small admin UI it grew out of, has had no release since 2021. Aperio covers the day-to-day operations of both (indices, shards, templates, ILM, snapshots, a console) and adds views for big clusters (a density map of every index, relocations in progress and planned, hot spots, a health check, a force merge advisor). The table is a short version; every row has its source and access date in [docs/COMPARISON.md](docs/COMPARISON.md).

| | Aperio 0.9.1 | Kibana Stack Management | Cerebro 0.9.4 |
|---|---|---|---|
| Latest release | 0.9.1 | v9.6.0 (2026-12-07) | v0.9.4 (2021-04-10); the latest commit on `master` is from 2021-07-03 |
| Index operations (open, close, force merge, refresh, clear cache, flush, delete) | ✓ | ✓ | ✓ |
| Shard allocation view and shard relocation | ✓ | ✗ | ✓ |
| Why a shard is unassigned or stays where it is (allocation explain) | ✓ | ✗ | ✗ |
| Planned shard moves and time to balance | ✓ | ✗ | ✗ |
| Diagnosing a failed connection | ✓ | ✗ | ✗ |
| Clusters in one UI | ✓ | ✗ | ✓ |
| Force merge: running merges and advice | ✓ | ✗ | ✗ |
| Warning before a node disk fills | ✓ | ✗ | ✗ |
| Data streams | ✓ | ✓ | ✗ |
| Index lifecycle management (ILM) | ✓ | ✓ | ✗ |
| Snapshots and restore | ✓ | ✓ | ✓ |
| REST console | ✓ | ✓ | ✓ |
| Search query profiling | ✓ | ✓ | ✗ |
| Analyzer testing (`_analyze`) | ✓ | ✗ | ✓ |
| Staged edits of index and cluster settings, reviewed as a diff before anything is written | ✓ | ✗ | ✗ |
| Capacity planner: tier-move estimate, ILM what-if, policy switch | ✓ | ✗ | ✗ |
| Hot spots: hot nodes, hot shards, shard skew, uneven placement | ✓ | ✗ | ✗ |
| Indexing and search rates per node, per index, and per data stream | ✓ | ✓ | ✗ |
| Network traffic per node | ✓ | ✗ | ✗ |
| Health check with offenders and links to the fixing screen | ✓ | ✗ | ✗ |
| Search analysis: live query shapes, slow log by shape, anti-pattern checks | ✓ | ✗ | ✗ |
| Performance: thread pools, running tasks with Cancel, master pending tasks, hot threads | ✓ | ✓ | ✗ |
| Index operations on a whole filter, with confirmation | ✓ | ✗ | ✓ |
| One text filter over every column of a table | ✓ | ✗ | ✗ |
| Restricted accounts: a partial view instead of an error | ✓ | ✗ | ✗ |
| View an index’s mappings | ✓ | ✓ | ✓ |
| Data explorer: browse the documents of an index | ✓ | ✓ | ✗ |
| Live events feed of cluster changes with replay | ✓ | ✗ | ✗ |
| Browser notifications when a long action ends | ✓ | ✗ | ✗ |
| Behavior on very large clusters | Measured only against a synthetic Elasticsearch of about 50,000 indices, 329,000 shards, and 200 nodes on one laptop: cluster snapshot refresh 308 ms (median), server memory 142.7 MB after the first snapshot, an Indices window with a text filter 0.84 ms in the benchmark, and a browser tab JavaScript heap of at most 9.1 MB (measured 2026-10-29). With one shared snapshot (no per-user login), 100 simulated users made 87 requests per second at 1 to 10 ms (p95) against the same synthetic cluster ([PERFORMANCE.md](https://github.com/radanliska/aperio/blob/main/docs/PERFORMANCE.md)). No run against a real cluster of that size ([ACCEPTANCE.md](https://github.com/radanliska/aperio/blob/main/docs/ACCEPTANCE.md)) | The scaling guide sizes Kibana by concurrent users: 1 vCPU and 2 GB of memory for about 10 users, plus the same for every 10 more, up to 8.4 vCPU and 8 GB; it gives no index or node count. For Elastic Cloud Serverless, each project supports up to 15,000 indices | The overview makes seven `GET` calls on every refresh, among them `_cluster/state/master_node,routing_table,blocks`, and returns every index in one JSON response |
| What it runs on | One static binary (14.8 MB for Linux x86_64; also Linux arm64, macOS arm64, and macOS x86_64) or one distroless multi-arch Docker image (`linux/amd64`, `linux/arm64`); no database; Elasticsearch 8.x and 9.x | Node.js: the Linux, Darwin, and Windows packages and the Docker image include it, and a separately maintained Node.js is not supported. Elasticsearch is its backing database (the `.kibana` indices), the same version is needed across the stack, and rolling upgrades are not supported. Stack Monitoring data is collected with Elastic Agent or Metricbeat | Needs Java 11 or newer; a Docker image is linked from the README |

A check mark means the product's own documentation or source shows the feature. A cross means we looked in the product's documentation or source for it on 2026-12-08 and found no such feature. The rows without marks (release, behavior on very large clusters, and what each product runs on) show text. AutoOps is a separate Elastic product and is not compared. Details and versions: [docs/COMPARISON.md](docs/COMPARISON.md).

## What it is for

Aperio is first of all a small, very fast application for large corporate Elastic stacks: tens of thousands of indices, hundreds of nodes, several data centers (clusters laid out in zones, with the zone shown and filterable on every node), and petabytes of data. It was designed and measured against a synthetic cluster of **50,000 indices, 329,000 shards, 200 nodes, and 4.7 PB**, where a browser tab stays at a few MB of JavaScript heap and the whole server process needs tens of MB per user. Its biggest advantage over Cerebro is exactly this: it stays quick and light on very large deployments, because the server keeps one in-memory snapshot of the cluster and the browser only ever receives the window it shows.

Small clusters and small deployments work just as well: one static binary or one Docker image, no database, no other service.

**More than Cerebro.** It started as a modern replacement for [Cerebro](https://github.com/lmenezes/cerebro) (no release since 2021) and keeps its feature set. On top it adds, among others: a density map for thousands of indices, bulk operations on a whole filter, staged edits with a reviewed diff before anything is written, cluster settings with the source of every value, ILM, snapshots and restore, composable templates, a data explorer to browse, search and edit the documents of an index (writes only after a diff and an explicit confirmation), a REST console, a view of the shards that are relocating and the moves still planned, a live list of cluster changes, node filters by role and zone (also on the Overview), partial views for accounts with few privileges (including ReadonlyREST), sign-in through LDAP or Active Directory or straight into the cluster, and an optional diagnostics mode for troubleshooting.

The backend is a single static Rust binary (axum, rustls, 12.6 MB on macOS arm64 and 15.5 MB for Linux x86_64) with the Svelte 5 frontend embedded. There is no database: clusters live in a TOML file, UI preferences in `localStorage`, and the session in an encrypted cookie.

## Screens

| | |
|---|---|
| ![Overview: nodes by indices with shard squares](docs/img/overview-shards.png) | ![Overview: density map by shard state](docs/img/overview-grid.png) |
| ![Overview: density map colored by indexing rate](docs/img/overview-grid-rate.png) | ![Data, Indices list](docs/img/indices.png) |
| ![Index settings review dialog](docs/img/index-settings-review.png) | ![Events: live list of cluster changes](docs/img/events.png) |
| ![The Data menu in the top bar](docs/img/menu-data.png) | ![The cluster switcher dropdown](docs/img/cluster-switcher.png) |
| ![Performance: thread pools with findings](docs/img/performance.png) | ![Performance: running tasks](docs/img/performance-tasks.png) |
| ![Performance: Rates, Indices section](docs/img/rates.png) | ![Performance: hot spots](docs/img/hot-spots.png) |
| ![Health check with a summary bar](docs/img/health-check.png) | ![Health check: all dated data stream groups](docs/img/health-check-dated.png) |
| ![Health check in the dark theme](docs/img/health-check-dark.png) | ![Force merge advisor with verdict chips](docs/img/force-merge.png) |
| ![Search analysis: live shapes](docs/img/search-analysis.png) | ![Relocating: shards moving now and the throttling limits](docs/img/relocating.png) |
| ![ILM: policies with phases and retention](docs/img/ilm-policies.png) | ![Capacity planner: the ILM what-if](docs/img/ilm-what-if.png) |
| ![Snapshots of a repository](docs/img/snapshots.png) | ![Data Streams list](docs/img/data-streams.png) |
| ![Node detail](docs/img/node-detail.png) | ![Cluster settings filtered to shard allocation](docs/img/cluster-settings.png) |
| ![Allocation: why shards are unassigned or stay put](docs/img/allocation.png) | ![Relocating, Planned: the master's planned moves with a time to balance](docs/img/relocating-planned.png) |
| ![Force merge: running merges above the advisor](docs/img/force-merge-running.png) | ![Nodes: network traffic columns](docs/img/nodes-network.png) |
| ![Test connection: a failed sign-in with the diagnosis](docs/img/connect-test.png) | ![Snapshots, Policies: snapshot lifecycle management](docs/img/slm-policies.png) |
| ![REST console: endpoint suggestions in the path box](docs/img/console-autocomplete.png) | ![REST console: field names from the mapping](docs/img/console-fields.png) |
| ![ILM: the unmanaged filter and the bulk policy change](docs/img/ilm-bulk-move.png) | ![Data Streams: the rollover confirmation with a dry run](docs/img/data-streams-rollover.png) |
| ![REST console: with PUT selected, an endpoint that needs GET is suggested with a GET badge](docs/img/console-method-badge.png) | ![Nodes: a widened Name column and the Reset column widths bar](docs/img/columns-resized.png) |

Left to right, top to bottom:

1. Overview, Shards view (the default, like Cerebro): nodes down the side, a page of indices across, every shard a numbered square.
2. Overview, Density map: every index at once on a canvas, colored by shard state.
3. Density map colored by indexing rate, from sampled counters, with the legend.
4. Indices: a virtualized, server-filtered and server-sorted list with bulk operations; every column header sorts.
5. Index settings: edits are staged and shown as a diff before anything is sent.
6. Events: the live list of cluster changes over SSE.
7. Top bar: the wordmark and a group menu with its entries in alphabetical order.
8. Cluster switcher: the configured clusters, by name, one click away.
9. Performance, Thread pools, Pools section: cards per pool and a findings strip that merges every source (the Nodes section holds the table).
10. Performance, Running tasks: presets, filters, totals, and a cancellable reindex.
11. Performance, Rates, Indices section: the busiest indices by indexing rate (Nodes is the other section), sortable by every column.
12. Performance, Hot spots, Nodes section: hot nodes by tier and write placement warnings (Shards, Skew, and Placement are the other sections).
13. Health check: critical, warning, and OK checks with the summary bar and the reason for each.
14. Health check, dated data streams: every group of streams that differ only by a date, growing groups first, with forecast, filters, and a link to Data Streams.
15. The Health check in the dark theme.
16. Force merge advisor: a verdict in words for each index, with the reasons.
17. Search analysis, Live shapes: masked query shapes with counts, times, and findings.
18. Relocating: shards moving now with progress and time left, moves per node, and the throttling limits.
19. ILM: every policy with its phases and retention, and the ILM status.
20. Capacity planner, ILM what-if: change the phase ages of a policy and see the data per tier before and after (analysis only).
21. Snapshots: the snapshots of a repository with state, duration, and failed shards (the Repositories, Policies, and Running tabs are next to it).
22. Data Streams: backing indices, size, template, and retention (ILM policy or data stream lifecycle).
23. Node detail: heap, CPU, load, disk, thread pools with rejections, garbage collection, and circuit breakers.
24. Cluster settings: every setting with its default and source; dynamic ones are edited through a reviewed change.
25. Allocation: the shards that are unassigned or that the master wants elsewhere, each with a cause in plain words, the controlling setting, and how sure the explanation is.
26. Relocating, Planned: the moves the master plans, with the time to balance.
27. Force merge: the running merges shown above the advisor.
28. Nodes: node-to-node traffic as rates and totals.
29. Test connection: a failed sign-in, with the diagnosis and what to try.
30. Snapshots, Policies: the SLM status and statistics, and every policy with its schedule, retention, last success and failure, and next run.
31. REST console: the path box suggests endpoints from the catalog as you type.
32. REST console: the body editor suggests field names from the mapping of the index in the path.
33. ILM, Indices, only unmanaged: change the policy of every matching index, with an impact preview before anything is written.
34. Data Streams: a rollover asks for confirmation, names the write index, and can run a dry run first.

## Features

Defined in [docs/SCOPE.md](docs/SCOPE.md); how each one was verified is in [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md). Reads are served from an in-memory snapshot of the cluster, and the browser only ever gets the window it shows.

**Navigation.** A top bar with first-level links (Overview, Nodes, Settings, REST console, Events) and three menus: **Data** (Aliases, Create index, Data explorer, Data Streams, ILM, Indices, Snapshots, Templates), **Monitor** (Allocation, Health check, Performance, Relocating, Search analysis), **Tools** (Analysis, Capacity planner, Cat, Force merge advisor). The cluster name in the top bar opens a **cluster switcher** that lists the configured clusters and keeps the current section when the target has it. Ctrl+K (Cmd+K) opens a quick switcher over all screens. The browser tab title names the screen and the cluster. Drag a column header edge to resize a column in the windowed tables and the main plain tables (arrow keys work too, a double click resets); widths are remembered per table in the browser. The refresh interval selector (Off, 5 s, 10 s, 30 s, 1 min, 5 min) and a refresh button sit at the top right. A bell next to the theme selector switches on browser notifications for a relocation, force merge, snapshot, or restore that ends while the tab is in the background (off by default; the browser asks for permission only when you switch it on).

**Screens**
- **Overview** has two views behind a toggle. *Shards* (the default, like Cerebro): node cards down the side (master, roles, heap, disk, CPU), a page of index cards across (docs, size, shards, an actions menu), every shard a numbered square (primary solid and bold, replica light), arrows and keys to page, the page size following the window width. *Density map* for thousands of indices: the index x node grid on a canvas, with zoom, aggregation when zoomed out, colors by health and shard state, a tooltip, and a side panel with the shards of a cell. Both share the filters of the Indices screen (a text that searches every column, or a `*` pattern; health, status, shard state) and have a node filter (the same text search over every node column, role with AND/OR); a button at the top left, "Show only affected indices", keeps the indices with an unassigned, relocating, or initializing shard in both views; a shard can be relocated from the side panel.
- **Indices:** virtualized, server-filtered and server-sorted list with bulk selection and indexing and search rates per index; open, close, delete, refresh, flush, force merge, and clear cache on a selection or on a whole filter, with explicit confirmation of destructive steps and streamed progress. an *Edit* action on every row opens the settings editor. **Index detail:** settings (dynamic ones editable through a review step, with an *ILM policy* field that picks a policy from the policy list instead of typing `index.lifecycle.name`; an *Edit settings* button), mappings (a lazy tree, 40,000+ fields), stats, shards, aliases, and ILM.
- **Nodes:** list with roles, master, heap, RAM, CPU, load, disk (with the cluster's disk watermarks marked and the room left to the next one), shard count, and version; optional network traffic columns (in/s, out/s, in total, out total, node to node or client HTTP) and a *Disk full in* column (a range for the time until the node reaches its disk watermarks, sortable); role filter buttons; a Percent / Absolute switch (used and maximum heap, RAM, and disk, CPU in cores); node detail with an Overview (JVM, OS, thread pools, breakers) and an Indices and shards section (every shard copy on the node, or the indices on it, sortable and filterable, linked to the index detail).
- **Relocating** (Monitor): the shards moving right now (progress bars, source to target, per-node incoming and outgoing counts) and the throttling limits, which can be edited in place; a second sub-tab, **Planned**, with the master's planned moves from Elasticsearch's internal desired-balance API (marked as unsupported, hidden gracefully where it is missing) with an estimate of the data they move and the time until they are done (a range), and for the visible rows the reason a planned move has not started; the allocation explain of a shard on demand.
- **Allocation** (Monitor): the shards that are unassigned or that the master wants on another node, filtered, sorted, and paged on the server; the visible page is explained with the cluster's allocation explain (nodes with the same verdict are grouped) and each row gets a plain-words cause, advice, and how sure that advice is. Where the desired-balance API is refused, the screen names the missing privilege and lists the unassigned shards only.
- **Cat:** the 21 read-only `_cat` APIs as a table, paged and sorted on the server (for `recovery`, "Active only" is on by default).
- **Settings:** every cluster setting with the source of its effective value, from a curated catalog of the dynamic ones; edits are staged, reviewed, and written to **persistent** or **transient** settings (the UI warns that transient is discouraged).
- **Events:** the live list of cluster changes (new and deleted indices, joined and left nodes, master and health changes, relocations), computed from snapshot diffs and delivered over SSE with replay and reconnect.
- **REST console:** one request at a time as the signed-in user, a JSON/NDJSON editor with live validation, history and saved requests in the browser, copy as curl; `DELETE` and `_delete_by_query` need confirmation, which the server enforces too. **Autocomplete:** endpoints (those of other methods too, marked with a badge; accepting one switches the method) and names of indices, aliases, data streams, templates, policies, repositories, and snapshots in the path box; body keys and value hints generated from the Elasticsearch REST API specification (8.19 and 9.0, keys of one major only are marked); field names from the mapping of the index in the path. The same completion works in the ILM policy, alias actions, and template editors.
- **Create index:** a form with a validated name, typed settings, a mappings editor, aliases, "start from" an existing index or the template that would apply, and an "Edit as JSON" mode.
- **Aliases:** list of all aliases (server paged and searched), add, edit, remove, a guided atomic move, and a JSON editor for several actions at once.
- **Templates:** composable and component templates (list, view, edit, clone, create, delete, simulate); legacy templates read-only.
- **Data Streams:** the data streams of the cluster (server paged, sorted, and searched) with the total size, documents, template, and retention (ILM policy or data stream lifecycle); hidden and system streams and the time of the last write are switched on separately; *Indexing/s* and *Search/s* columns from the sampled rates (also as chips in the detail), and a detail with the backing indices, which link to the index detail; *Assign indices* adds existing indices to a stream (searched picker, a review of exactly which indices are added, optionally with the stream's ILM policy written to them, and a per-index result), *Roll over* (optional dry run and conditions) and *Delete* (the typed name confirms; all backing indices go too).
- **Capacity planner:** analysis only, nothing is changed in the cluster. *Move between tiers* estimates a move of indices to another data tier (selected by index, data stream, or ILM policy name as an exact name, prefix, glob, or regular expression, plus age and size): shards and primary/replica data to move, the disk of each tier before and after, indices that cannot be placed, and a rough duration based on the speed of the recoveries running now. *ILM what-if* edits a copy of a policy and shows how the data moves between the tiers (capacity freed or needed, and a steady state for the daily ingest). *Switch policy* does the same for a selection of indices (by name, data stream, or current policy) that would get a stored or ad-hoc policy.
- **Analysis:** test an analyzer, a field, or a custom chain on a text, with the tokens, a highlighted strip, and a stage-by-stage explain.
- **Performance** (Monitor; formerly called Tasks and thread pools): thread pools per node and pool (queue, rejections and completions per second, an approximate queue wait, skew, sparklines), running tasks with presets, filters, parent and child grouping and a confirmed *Cancel*, the master pending-task queue, indexing pressure per node, hot threads on demand, and a findings strip over all of it. The thread pools are split into **Pools** (summary cards) and **Nodes** (the table of every node and pool). A small request-driven sampler keeps recent counters in memory only while someone watches.
- **Rates and Hot spots:** indexing and search rates for the cluster, nodes, the busiest indices and data streams, and one index (also on the Overview, node detail, and index detail). Rates has **Nodes** and **Indices** sections, sortable by every column, with a filter for nodes that searches every column. Hot spots has **Nodes** (hot nodes against the tier average), **Shards** (hot shards among sampled candidates), **Skew** (shard skew of one index), and **Placement** (an uneven placement check) sections; each has its own address and loads only when open.
- **Health check:** 26 read-only checks (including indices without an ILM policy, mapping field limits, upgrade deprecations, and groups of data streams that differ only by a date, listed in full with paging, sorting, filters, *Copy names*, and an ignore list) with severity, offenders, links to the screen that fixes them, a hint that explains every check, and thresholds in `[health_check]`; a check can be hidden per browser or switched off with `[health_check] disabled`; a check that is not allowed or cannot be read is shown as not checked, never as healthy.
- **Force merge advisor:** running force merges (also the Force merge preset of the running tasks), and a verdict per index (recommended, optional, not useful, write index) with segments per shard, deleted share, estimated reclaimed space and transient disk need, an ILM view with policy snippets, and the action through the existing force merge flow (`[force_merge]` thresholds).
- **Search analysis:** live query shapes from running searches (literals masked, memory only), search statistics per index and node, a profiling inspector for a pasted query, a Slow log tab that groups the slow-log documents of a configured index (`[search_analysis]`) by the same masked shape, and checks for common query anti-patterns.
- **ILM:** status with Start and Stop, policies (list with a Retention view (the retention per tier as a bar or as columns) and a Usage view (indices, data streams, templates, and the total size of the indices that use each policy), JSON editor with a phase view, starters, delete with the in-use warning), and the lifecycle state of managed indices (with document count, primary size, and total size) with Retry, Move to step, Remove policy, and Assign policy. *Change policy* assigns, switches, or removes the policy of a filtered set of indices, a data stream, or all indices of a policy after an impact preview (data per tier before and after, skipped indices, warnings), and can update the index template of a data stream with a diff; *Only unmanaged* lists the indices without a policy.
- **Snapshots:** repositories (`fs`, `s3`, any other type as JSON; verify, clean up), the snapshot list with detail, create, delete (wildcards need the exact names confirmed), and restore with a preview; running snapshots and restores; **Policies**: snapshot lifecycle (SLM) policies with their schedule read in words, last success and failure, next run, and retention, create, edit, and delete, Run now, the SLM mode with Start and Stop, Run retention now, and the SLM statistics.
- **Restricted accounts:** an account with few cluster privileges, or rights on some index prefixes only, gets a partial view instead of an error: the lists show what Elasticsearch (or ReadonlyREST) lets it see, node names come from the shard list and the health from the visible indices when the cluster endpoints are refused (labeled as such), every control it may not use stays visible but disabled with the reason, a "Limited access" indicator lists what is missing and why in Elasticsearch's own words, and the app never signs the user out because of missing permissions. What each screen needs is in [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) (section 10.1).
- **Every table is sortable by each of its columns** (click or keyboard, an arrow, `aria-sort`); windowed tables are ordered on the server.
- **Honest progress on slow reads:** the Overview first load, Force merge advisor, Health check, Hot spots, Search analysis, and Capacity planner show the real phase and elapsed time, and a percentage only when the work has measurable units; the indicator is the Aperio mark filling clockwise.
- Every screen that writes shows the exact request first and needs an explicit confirmation; Elasticsearch's own errors, including a 403 with the missing privilege, are shown as they came.

**Connecting and signing in**
- Predefined clusters from the config, or a typed URL (HTTPS, optional "do not verify the certificate" with a visible warning, named custom CA bundles).
- Authentication is chosen **per cluster**: `login` (the application login, LDAP/AD, forwarded to the cluster), `basic` (an Elasticsearch account typed for that cluster, no LDAP needed; `auth_check = "root"` verifies it with `GET /` for ReadonlyREST or a proxy that has no `_security` API), or `none` (Elasticsearch without security). The application login itself is optional and off by default: no LDAP is needed to start (the advanced LDAP login is set up with `auth.provider = "ldap"` and an `[auth.ldap]` section, single sign-on with `auth.provider = "oidc"` and an `[auth.oidc]` section, see `docs/CONFIGURATION.md`). **Single sign-on (OpenID Connect):** authorization code with PKCE, `state` and `nonce`, ID token verified against the provider's keys, optional group restriction, optional sign-out at the provider; it decides who may open Aperio, and the clusters then take an Elasticsearch account typed per cluster (`basic`) or none. With an application login the cluster picker is the first screen (`[ui] public_cluster_list`, on by default): only a `login` cluster asks for the LDAP sign-in, a `basic` cluster asks for its own account, and a `none` cluster is open; set `public_cluster_list = false` to put the LDAP login in front of everything (see docs/CONFIGURATION.md). Requests run under the user's own account, so Elasticsearch enforces permissions.
- Sessions are encrypted stateless cookies: `session.idle_timeout` (sliding) and `session.max_age` accept durations or `"never"`; a `basic` sign-in is kept in one encrypted cookie per browser tab, bound to one cluster (signing in to a second cluster in a tab replaces the first; a tab opened from a signed-in tab takes over that sign-in for its own cluster only).
- Safeguards: `allow_custom_urls`, host allowlist, `allow_insecure` (defaults permit everything), hardened response headers and CSP, CSRF protection, login throttling.
- **More ways to sign in and connect securely:** besides LDAP/AD and single sign-on, a login by a trusted reverse proxy (`auth.provider = "proxy"`: the name comes from a header, believed only from listed proxy addresses), local accounts in the config file (`auth.provider = "local"`, Argon2id hashes made by `aperio hash-password`), built-in HTTPS (`server.tls_cert_file`, `tls_key_file`, certificate reload on `SIGHUP`), `server.trusted_proxies` for forwarded headers and HSTS, and a client certificate per cluster (`clusters[].client_cert_file`, `client_key_file`) for Elasticsearch that requires mutual TLS. See `docs/CONFIGURATION.md` and `docs/DEPLOYMENT.md`.
- **Test connection** (Connect page and cluster sign-in): checks the host name, the connection, TLS, HTTP, the account, the Elasticsearch identity and version, and a minimal read, one line each, and says in plain words where it stops and the most probable reason, with how sure it is. The same explanation appears under any error that Aperio recognizes (a refused connection, an untrusted certificate, a proxy answering for the cluster, a wrong password). It honors the safeguards above and never keeps or shows the password.

**Performance.** The web assets are precompressed with Brotli at build time and served as they are (clients without Brotli get decompressed bytes), API answers are gzip- or zstd-compressed, concurrent identical requests share one call to Elasticsearch, and changes travel as deltas. After the first screen the browser warms the cheap list screens at low priority (`[ui] prefetch`; the server refuses it for heavy endpoints and backs off when busy), and the `[cache]` section sets how long slow-changing and fast-changing data stay fresh; stale data is served while it refreshes in the background.

**Kubernetes.** A Helm chart (`charts/aperio`) and Argo CD examples.

The Overview hides what is empty: no Unassigned row in the shard matrix and no unassigned column in the density map when nothing is unassigned, and Relocating shows one sentence when nothing is relocating. A successful sign-in is offered to the browser's password manager.

Not implemented: several requests in one console editor, legacy template writes, translations (the UI is English only); see `docs/SCOPE.md` section 4. Elasticsearch 7 and OpenSearch are not supported.

## Platforms

| Platform | Status |
|---|---|
| Linux x86_64 | Primary target. Runs as the Docker image or the static binary (`scripts/build-linux.sh`, `docs/DEPLOYMENT.md`). Built and run under emulation on Apple Silicon (colima). On a native x86_64 host the `linux/amd64` image and the static binary are used as they are. |
| macOS arm64 | Where Aperio is developed and tested: run it from source or with Docker (for example colima). |
| Linux arm64, Intel Mac | Release binaries and images are not published yet. The code uses no OpenSSL and no OS-specific APIs; build from source with `cargo build --release -p ap-server`. |
| Windows | Not a target. The scripts assume a POSIX shell. To use the Linux image on Windows, run `docker run` from Docker Desktop (WSL2 backend) or from a WSL2 distribution with a Docker engine. |

Commands in this document that mention `brew` or `colima` are the macOS way to get Rust and a Docker engine; on Linux install the tools with your package manager and see `docs/DEPLOYMENT.md` section 2.1.

## Running, developing, and deploying

### Development: mock cluster, server, and Vite

Needs Rust (stable) and Node 24. On macOS with brew's keg-only rustup: `export PATH=/opt/homebrew/opt/rustup/bin:$PATH`. On Linux install Rust with rustup, Node from your distribution or nodejs.org, and a C toolchain (on Debian and Ubuntu: `build-essential`). The end-to-end specs drive the installed Chrome (set `APERIO_E2E_CHANNEL` for another Playwright channel).

```bash
npm --prefix web install
npm --prefix web run build                   # the frontend is embedded in the server binary

# 1. a synthetic Elasticsearch with 50,000 indices and 200 nodes (see crates/ap-mockes/README.md)
cargo run --release -p ap-mockes -- --listen 127.0.0.1:9250 --user elastic --password changeme

# 2. the server, with the mock as a predefined cluster and a development login (any non-empty credentials)
cat > dev.toml <<'EOF'
[[clusters]]
id = "mock"
name = "Mock 50k"
url = "http://127.0.0.1:9250"
EOF
cargo run --release -p ap-server -- --dev-auth --insecure-cookies --listen 127.0.0.1:9100 --config dev.toml
# open http://127.0.0.1:9100 and sign in as elastic / changeme (the mock checks them)

# 3. (optional, for frontend work) Vite with hot reload, proxying /api to the server
APERIO_BACKEND=http://127.0.0.1:9100 npm --prefix web run dev      # http://localhost:5173
```

`--dev-auth` accepts any credentials and must never be used on a reachable server.

### Against real Elasticsearch 8 and 9 and LDAP

A Docker Compose stack with ES 8.19 (one node), ES 9.4 (eight nodes in data tiers; security on, trial license) and an LDAP server (glauth):

```bash
colima start                                          # macOS, once per boot (Linux: sudo sysctl -w vm.max_map_count=262144, once per boot; Elasticsearch needs it)
docker compose -f docker/compose.yaml up -d
docker/setup.sh                                # once: maps the LDAP users to the superuser role
```

ES 8 is on https://localhost:9201, ES 9 on https://localhost:9202 (self-signed certificate, user `elastic`, password `changeme`), LDAP on ldap://localhost:3893 (users `alice` and `bob`, password `secret`). Point a config at them (`insecure = true` for the self-signed certificates) or run the app container on top of the stack: `docs/DEPLOYMENT.md` section 3.2.

Two more single-node stacks put the access control in the ReadonlyREST plugin instead of X-Pack security (`ror8`: Elasticsearch 8.19.26 with ReadonlyREST 1.73.1, `ror9`: 9.4.10 with 1.73.1; `docker/ror/`, built on the vendor's prebuilt ReadonlyREST images). They use the same ports, so only one Elasticsearch cluster runs at a time: `scripts/stack.sh es8|es9|ror8|ror9|down` (`native` starts the native ES 8 and ES 9 together), and `scripts/real-matrix.sh es8 es9 ror8 ror9` runs the real tests one cluster per turn and prints one table (`docs/DEPLOYMENT.md` section 3.2.1). The same two version pairs also run as 10-node, two-zone clusters (`ror8m`, `ror9m`: three masters with a voting-only one, two hot, two warm and two cold nodes, one coordinating node, 1,000 seeded indices; section 3.2.2) for the tests that need tiers, zones and several nodes.

An optional Elasticsearch 8 **without security** (profile `open`, http://localhost:9203) is there to try the no-authentication mode against a real cluster. It does not fit in the Docker VM next to the whole stack, so stop `es8` first; the commands are in the comment of `docker/compose.yaml`.

### Deployment: Docker image, standalone binary, Kubernetes

The published image is `radan16/aperio` on Docker Hub; the commands below build the same image locally as `aperio:dev`. For HTTPS in front of the image with a private CA, a Caddy proxy, and a ready compose file, `scripts/aperio-setup.sh` does the setup; the step-by-step guide, with first-run troubleshooting, is [docs/GETTING-STARTED.md](docs/GETTING-STARTED.md).

```bash
scripts/build-linux.sh                      # image aperio:dev (linux/amd64, distroless) + dist/aperio-linux-x86_64
openssl rand -base64 32 > session_key
docker run -d --name aperio --read-only --cap-drop ALL --user 10001:10001 -p 127.0.0.1:9000:9000 \
  -v "$PWD/aperio.toml:/etc/aperio/aperio.toml:ro" -v "$PWD/session_key:/run/secrets/session_key:ro" \
  --stop-timeout 15 aperio:dev
```

Put it behind a TLS-terminating reverse proxy (the session cookie is `Secure`). The full guide, with the proxy settings for SSE, sub-path hosting, sizing, and key rotation, is [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md). Build without Docker: `npm --prefix web ci && npm --prefix web run build && cargo build --release -p ap-server`.

**Kubernetes and Argo CD.** A Helm chart is in [charts/aperio](charts/aperio/README.md). [deploy/argocd/README.md](deploy/argocd/README.md) has Argo CD examples (a Git source, the chart on `ghcr.io`, an `ApplicationSet`) and describes delivering the chart with Argo CD and a private OCI registry (the route with Harbor as the registry was run in a local kind cluster; its last section lists what was run). The chart was installed and run in a local kind cluster. See [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) section 12.

### Troubleshooting: sign-in works, then every request is 401

If sign-in succeeds but the following requests fail with 401 `cluster_unauthenticated` (the sign-in form then says "The browser did not keep the sign-in cookie"), the browser dropped the `Secure` cookie: Aperio is open over plain http on a name other than `localhost` or `127.0.0.1`. Open it as `http://localhost:...` (an SSH tunnel works) or put HTTPS in front (`scripts/aperio-setup.sh`, see [docs/GETTING-STARTED.md](docs/GETTING-STARTED.md)). `--insecure-cookies` does not help in Docker, because it is honored only for loopback listen addresses.

### Tests

```bash
cargo test --workspace                     # unit and integration tests (real ES and LDAP tests skip when the stack is down)
cargo clippy --all-targets -- -D warnings && cargo fmt --check
npm --prefix web run check && npm --prefix web test
scripts/e2e.sh                              # builds, starts mock + server per group, runs every Playwright spec in Chrome (about 5 minutes)
scripts/e2e.sh --only aliases --skip-build  # one group, reusing the binaries
scripts/e2e.sh --real                       # plus the real-ES specs against the running stack (native, ror8, or ror9)
```

### Troubleshooting: diagnostics

When something fails and the cause is not obvious, switch on the extended debug mode and attach what it collects to the bug report. It is off by default and costs next to nothing while off. Turn it on without a restart with Ctrl+K (Cmd+K on a Mac) and the command **Switch on debug mode**; the **Diagnostics** screen then appears in the navigation (it is hidden while the mode is off, and `#/diagnostics` shows only a hint). Or switch it on at start with `--debug` (`--debug trace` for more), `APERIO_DEBUG=1`, or `[debug] enabled = true` in the config file. It records what each request and each Elasticsearch call did (route, status, timings, sizes), the phases of the snapshot refresh, the authentication steps, error types, the effective configuration, and the errors and API timings of the browser. It **never** records passwords, cookies, `Authorization` headers, session keys, connection tokens, login bodies, document data, or index names in request paths; the events go to stderr (`docker logs`) and into a bounded in-memory buffer, nothing is written to disk. Reproduce the problem, press **Download diagnostic bundle** (or `GET /api/debug/bundle`), skim the JSON, and attach it to the issue. A run-time switch-on ends by itself after 30 minutes. What is and is not collected, the switches, and the overhead are in [docs/CONFIGURATION.md](docs/CONFIGURATION.md) section 4.10 and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) section 5.26.

## License

Aperio is **source-available**, licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE) (copyright IT Bay, s.r.o.). It is free for personal use and for noncommercial organizations (charities, schools, public research, government). Companies get a 14-day free evaluation; continued commercial use needs a license from IT Bay, s.r.o. Details and contact: [COMMERCIAL.md](COMMERCIAL.md). Contributions are welcome under the [CLA](CLA.md); see [CONTRIBUTING.md](CONTRIBUTING.md).

## Support and contact

- **Bugs and feature requests:** open an issue with the [issue templates](https://github.com/radanliska/aperio/issues/new/choose). For a bug, attach the diagnostic bundle (see Troubleshooting: diagnostics above) after skimming it.
- **Questions, ideas, and show-and-tell:** start a thread in [Discussions](https://github.com/radanliska/aperio/discussions) (use Q&A for questions; keep issues for bugs).
- **Support the project:** a voluntary one-time donation through [Stripe](https://donate.stripe.com/8x2cN58pWatV05H3y8fEk00) (details: [Support Aperio](https://radanliska.github.io/aperio/support.html)). A donation does not grant a commercial license. Supporters are listed on the [Supporters](https://radanliska.github.io/aperio/supporters.html) page only with their consent.
- **Security problems:** do not open a public issue; follow [SECURITY.md](SECURITY.md).
- **Commercial licensing and anything else:** write to **aperio@it-bay.cz** ([COMMERCIAL.md](COMMERCIAL.md)).

## Documentation

| Document | Contents |
|---|---|
| [docs/GETTING-STARTED.md](docs/GETTING-STARTED.md) | step by step: Aperio behind HTTPS with `scripts/aperio-setup.sh`, importing the CA, editing `aperio.toml`, first-run troubleshooting |
| [docs/DEPLOYMENT.md](docs/DEPLOYMENT.md) | Docker image and compose, hand-over recipe, test stacks, standalone binary, reverse proxy, sub-path, sizing, key rotation, shutdown |
| [docs/CONFIGURATION.md](docs/CONFIGURATION.md) | every config key, CLI flag, and environment variable; safeguards; LDAP and AD templates |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | design, the API contract (frozen and additive sections), caches and limits, performance numbers, security review |
| [docs/SCOPE.md](docs/SCOPE.md) | scope per screen, what is not built, and the acceptance criteria |
| [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md) | the acceptance criteria with measured values and evidence, and the scope of that evidence |
| [docs/PERFORMANCE.md](docs/PERFORMANCE.md) | the load test with up to 100 users: method, measured latency, memory, CPU, and what it found |
| [docs/CHANGELOG.md](docs/CHANGELOG.md) | what each release added, changed, and fixed |
| [docs/COMPARISON.md](docs/COMPARISON.md) | Aperio next to Kibana Stack Management and Cerebro, a source and access date for every row |
| [docs/PLAN.md](docs/PLAN.md) | stages and their status |
| [deploy/argocd/README.md](deploy/argocd/README.md) | Kubernetes with Argo CD and a private OCI registry (tested with Harbor): the delivery procedure and what was tested |
| [charts/aperio/README.md](charts/aperio/README.md) | the Helm chart and its values |
| [web/README.md](web/README.md) | frontend structure, how to add a screen, the JSON editor, and the end-to-end test recipe |
| [crates/ap-mockes/README.md](crates/ap-mockes/README.md) | the synthetic Elasticsearch used for development and performance tests |
| [config/aperio.example.toml](config/aperio.example.toml) | an annotated example config |

## Repository layout

`crates/` holds the Rust workspace (`ap-api` types, `ap-config`, `ap-debug`, `ap-auth`, `ap-es`, `ap-server`, `ap-mockes`, `ap-loadtest`), `web/` the Svelte frontend, `docker/` the Dockerfile, the dev stack (compose files, test certificates, sample configs), and the ReadonlyREST stacks (`docker/ror/`), `scripts/` the build, end-to-end, stack-switching, and benchmark scripts, `config/` the annotated example config, and `docs/` the documents above. Details: `docs/ARCHITECTURE.md` chapter 2.

## Known limits

LDAP StartTLS is not implemented (use `ldaps://`) and there is one `user_dn_template`; the mock's data is built from documentation, not captured from a real large cluster; the 50k-index measurements are from that synthetic cluster; Active Directory is covered by a unit test of the bind identity and by the LDAP tests against an OpenLDAP-compatible server; the Linux x86_64 binary and image run under emulation; ReadonlyREST was run as 1.59.0 on Elasticsearch 8.15.1 and 1.72.0 on 9.4.8, on single nodes; the browser of the test suite is Chrome (including the CodeMirror editor in its shadow-DOM mode). The complete list, with the reasons, is in [docs/ACCEPTANCE.md](docs/ACCEPTANCE.md) section 3.
