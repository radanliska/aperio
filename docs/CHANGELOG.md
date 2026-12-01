# Changelog

What changed in each release of Aperio, newest first. The versions follow [Semantic Versioning](https://semver.org/); a release is a git tag `vX.Y.Z` that matches the workspace version. The configuration keys, flags, and environment variables mentioned here are described in [CONFIGURATION.md](CONFIGURATION.md).

## Unreleased

### Added
- **Branding:** the application icon replaces the text in the top bar, the full Aperio logo is shown on the login and Connect pages, both with light and dark variants that follow the application theme, plus a favicon set (ICO, SVG for light and dark systems, Apple touch icon).
- **Performance** (Monitor; first called Tasks and thread pools): thread pools per node and pool with queue, rejections and completions per second, an approximate queue wait (labeled approximate, since Elasticsearch does not expose it), per-pool skew and sparklines; running tasks with presets, filters, summaries, parent and child grouping and a confirmed *Cancel*; the master pending-task queue; indexing pressure per node; hot threads on demand; a findings strip over all of it. A small server-side sampler keeps recent counters only while someone watches (request-driven, nothing stored on disk, nothing kept for idle users).
- **Rates:** indexing and search rates for the cluster, nodes, the busiest indices and data streams, and one index, shown on the new *Rates* section, the Overview, the node detail and the index detail.
- **Hot spots:** hot nodes against the tier average, hot shards among a bounded set of sampled candidates, skew of the shards of one index, and an uneven shard placement check, with findings.
- **Health check** (Monitor): about twenty read-only checks of the cluster with severity, offenders, links to the screen that fixes them, and thresholds in the new `[health_check]` section. A check that is not allowed or cannot be read is shown as not checked, never as healthy.
- **Force merge advisor** (Tools): a verdict for each index (recommended, optional, not useful, write index), with segments per shard, deleted share, estimated reclaimed space and transient disk need; an ILM view with ready-to-paste policy snippets; the action runs through the existing force merge flow. Thresholds are in the new `[force_merge]` section.
- **Search analysis** (Monitor): live query shapes from running searches (literals masked, memory only), search statistics per index and node, an inspector that profiles a pasted query, and checks for common query anti-patterns.
- **Cluster switcher:** the cluster name in the top bar opens a list of the configured clusters; the current section is kept when the target has it.
- **Snapshots:** the name of a repository opens its snapshots.
- **ILM policies:** the index count of a policy links to the ILM indices filtered by that policy.
- **Prefetch and cache:** after the first screen the browser warms the cheap list screens at low priority (`[ui] prefetch`, and `prefetch` per cluster); the server refuses prefetch for heavy endpoints and backs off when busy. The new `[cache]` section sets the freshness of slow-changing and fast-changing data; stale data is served while it is refreshed in the background, and responses carry `X-Aperio-Data-Age`.
- **Kubernetes:** a Helm chart (`charts/aperio`), Argo CD examples, and a chart workflow.
- **Inherit endpoint:** `POST /api/c/{c}/session/inherit` lets a tab opened from a signed-in tab take over that tab's sign-in for that one cluster, with the same absolute end of life (a different cluster, an expired, corrupt or missing origin cookie, and equal tab ids are refused). New error kind `invalid_tab_id` (400).

### Fixed
- The processor counts read from `_nodes/os` were cached per cluster only, so counts fetched under one account could be reused for another. They are now cached per cluster and account.

### Changed
- **One signed-in cluster per browser tab.** The credentials of a cluster in mode `basic` are now kept in one encrypted cookie per browser tab (`ap_t_<tab id>`, `Path` the API root) instead of one cookie per cluster (`ap_c_<hash>`). The SPA names its tab with a random id sent in the header `X-Aperio-Tab` (the event stream: the query parameter `tab`); the cookie is bound to that tab id and to one cluster, so signing in to a second cluster in a tab replaces the first (the Back button to the first cluster asks for a sign-in again), other tabs are unaffected, and a request without a valid tab id never gets cluster credentials (401 on data routes, 400 `invalid_tab_id` on sign-in). `GET /c/{c}/session` reports signed in only when the tab's cookie is for that cluster; `DELETE` clears only that tab's cookie and only when it is for that cluster. The server expires the oldest tab cookies when a browser holds more than 16. Cookies of earlier releases are no longer read (`POST /c/{c}/session` expires the one of its cluster), so everyone signs in to `basic` clusters once more after the upgrade. Clients of the API (scripts, curl) must send `X-Aperio-Tab` with the sign-in and keep the cookie jar. This isolates tabs from each other; it does not defend against script running in the page. The web UI names each tab with a random id in `sessionStorage`, lets a tab opened from another tab (new-tab link, duplicate tab) take over that tab's sign-in for its own cluster only (a `BroadcastChannel` handshake, the origin must have been used within the last 10 seconds), and asks for a sign-in again on Back to a cluster the tab has left.
- **The default application login is now none.** Without `auth.provider` and without an `[auth.ldap]` section there is no login screen and every cluster defaults to `auth = "basic"` (an Elasticsearch account typed per cluster); no LDAP is needed to start. Compatibility: when an `[auth.ldap]` section exists and `auth.provider` is not set, the provider stays `ldap`, so existing files keep their login. A config with neither `[auth]` nor `[auth.ldap]` used to refuse to start and now starts with provider `none`; an explicit `provider = "ldap"` without `[auth.ldap]` still refuses. The start warning about a server without an application login now appears only when a cluster has `auth = "none"`. The example config and the docs show the simple setup first and the LDAP login (with `auth = "login"` or `auth = "basic"` clusters) as an advanced option; the Helm chart renders no `[auth]` section unless a provider or an `ldap` block is set.
- Slow-changing lists (aliases, templates, ILM policies, data streams, repositories) stay fresh for 30 seconds instead of 5 (`[cache] ttl_static_secs`).
- The top menu is organized by task: **Data** (Aliases, Create index, Data Streams, ILM, Indices, Snapshots, Templates), **Monitor** (Health check, Performance, Relocating, Search analysis) and **Tools** (Analysis, Capacity planner, Cat, Force merge advisor). The screen formerly called Tasks and thread pools is now called Performance; its address is unchanged.

## 0.4.0 (2026-11-11)

### Added
- **Indices:** an *Edit* action on every row opens the index settings editor, and the index detail has an *Edit settings* button. The editor has an *ILM policy* field with a picker over the policy list that stages `index.lifecycle.name` (or its removal), reviewed and confirmed like any other setting, so a policy no longer has to be typed as a raw key.
- **Data Streams:** an *Assign indices* action (list row and detail) adds existing indices to a stream as backing indices (`_data_stream/_modify`). A picker searches the indices on the server (hidden indices and indices that already back a stream are not offered), a review step lists exactly which indices will be added, and the stream's ILM policy can be written to them too (on by default; off with a reason when the stream has none; the dialog notes that a stream's policy normally lives in its index template and that changing it affects only new backing indices). Each index is its own request, and the result lists which indices were added, which failed and why, and which lack the policy. New endpoints `GET /api/c/{c}/data-streams/{name}/candidates` and `POST /api/c/{c}/data-streams/{name}/assign`. The index detail now names the data stream of any backing index, not only of those named `.ds-...`.
- The mock Elasticsearch serves `POST _data_stream/_modify` (`add_backing_index`).
- **Node detail:** a tab strip with *Overview* and *Indices and shards*, addressed by the route (`#/c/<cluster>/node/<name>/shards`). The new section lists the shard copies the node holds (index, shard, primary or replica, state, documents, size, relocation target) or, in a second view, the indices on it with their shard, primary, and replica counts and size. Both views are sortable and filterable by index name (the shards view also by state and by primary or replica), come in server-paged windows from the cluster snapshot (`GET /api/c/{c}/nodes/{name}/shards`, no extra Elasticsearch request), and link to the index detail and to the shards of that index. A detail route can now name a section as its last segment; the index detail opens the section it is given.
- **ILM policies:** a *Retention / Usage* switch (remembered). Usage shows the number of indices, data streams, and templates that use each policy and a sortable **Data** column with the total size of the indices that use it, taken from the cluster snapshot and loaded only while the Usage view is open. The Retention view no longer carries the usage counts, and both views fit a 1366 px window without horizontal scrolling.
- **Nodes:** the Disk column marks the cluster's disk watermarks (low, high, flood stage) on the bar, and a sortable *To watermark* column shows the room left to the next mark (`12 GB to low`, `over low, 3 GB to high`, `over flood stage`). The values are read once a minute from the cluster settings (percentages, the ratio form, free-space sizes, `max_headroom`, and `threshold_enabled`); an account that may not read them gets the defaults, labeled as such.
- **Nodes:** a sortable *Shards* column with the number of shard copies on each node (the tooltip shows primaries and replicas), counted from the cluster snapshot without an extra Elasticsearch request.
- **Relocating (Active):** an *Estimated* column next to *Elapsed* shows the time left of each recovery (`~`, extrapolated from the bytes copied so far, a dash for recoveries that have copied nothing or are younger than 5 seconds), and the totals line shows an approximate time for the whole list from the speed observed between refreshes.
- **Capacity planner** (Data inspect), analysis only: *Move between tiers* estimates a move of indices to another data tier (the selection by name, data stream, or ILM policy as an exact name, prefix, glob, or regular expression, plus age and size): shards and primary and replica data to move, the disk of each tier before and after, indices whose copies cannot be placed, and a rough duration from the speed of the recoveries running now (the configured limit only as a weaker fallback). *ILM what-if* edits a copy of a policy (nothing is saved) and shows how many indices and how much data change tier or are deleted, a steady-state estimate from the daily ingest, and warnings about what the estimate does not model. *Switch policy* takes a selection of indices (by name, data stream, or current policy, as an exact name, prefix, glob, or regular expression) and a stored or ad-hoc policy, and shows the same calculation as if the selection were assigned that policy, with a breakdown by current policy and the indices that have none.
- **REST console:** examples for PUT and POST requests (create an index with mappings, `_settings` for replicas, `refresh_interval` and the ILM policy, an index template, cluster settings, aliases, reindex, a document, a data stream modification, force merge, and a search).
- **Data Streams:** the headers of the backing-indices table sort the table (index, generation, tier, policy, health, size, documents), and the table has a generation column.
- The mock Elasticsearch option `--ilm-by-age` puts managed indices into the phase their age implies.

### Changed
- The release workflow pushes only two image tags, the version and `latest`; it no longer builds on a push to main and no longer adds `major.minor`, `edge`, or commit-hash tags.
- **Capacity planner:** the disk figures of *Move between tiers* use the watermarks configured in the cluster instead of fixed 85 and 90 percent (the defaults, labeled, when they cannot be read), add an *over flood stage* mark, and the warnings name the source.
- **Cat browser:** size columns (for example `size` of `fielddata` and `segments`, `store` of `shards`, the store and memory columns of `indices` and `nodes`, the disk columns of `allocation`, and the byte columns of `recovery`) show a unit instead of bare bytes, with the exact bytes in the tooltip; sorting still uses the bytes.
- The tabs of **Data inspect** are in alphabetical order (Analysis, Capacity planner, Cat, Data Streams, Indices).

## 0.3.0 (2026-11-11)

### Added
- **Data Streams** (Data inspect): a server-paged, sortable, searchable list of the data streams with status, generation, number of backing indices, the total size and the document count (summed from the cluster snapshot, so they cost no extra Elasticsearch request), template, and retention (the ILM policy or the data stream lifecycle with its `data_retention`). Hidden and system streams are off by default, and the time of the last write (from `_data_stream/_stats`, which can be slow on big clusters) is loaded only while its switch is on. The detail shows the backing indices, oldest first, with the write index, tier, policy, health, size, and documents; each links to the index detail, and the detail of a backing index links back to its data stream.
- The mock Elasticsearch serves `_data_stream` and `_data_stream/_stats` (with `APERIO_MOCK_DS_STATS_DELAY_MS` for a slow statistics call).

### Changed
- The tabs of **Data inspect** are in alphabetical order (Analysis, Cat, Data Streams, Indices); the group menu still opens on Indices.
- The example compose file and the setup script use the image `radan16/aperio:0.3.0`.

## 0.2.0 (2026-11-10)

### Added
- **ILM indices:** columns for the document count, the size of the primary shards, and the size of the whole index with its replicas (from `_cat/indices`), all sortable on the server.
- **ILM policies:** a *Retention* column that shows how long a policy keeps data in each tier, as a proportional bar (with the `7d -> 23d -> 30d -> 365d` text) or as separate Hot, Warm, Cold, Frozen, and Delete columns. Sortable by the total time until delete; a policy without a delete phase shows "forever".
- **Overview:** a "Show only affected indices" toggle that keeps the indices with an unassigned, relocating, or initializing shard, in both the Shards view and the Density map. A node zone filter (`attr=zone:...`) on the density map and the shard matrix.
- **Theme switch:** light, dark, or system in the top bar, remembered per browser. The default for new visitors is `[ui] theme` (`light`, `dark`, or `system`), served by the public `GET /api/ui`.
- **Cluster picker before the application login:** new key `[ui] public_cluster_list` (default `true`; flag `--ui-public-cluster-list`, variable `APERIO_UI_PUBLIC_CLUSTER_LIST`). With an application login configured, the cluster names (never URLs) are visible first and each cluster is gated by its own authentication mode: a `login` cluster asks for the application sign-in, a `basic` cluster for its own Elasticsearch account (failed sign-ins are throttled per cluster address and user), a `none` cluster is open. `POST /connect` and the debug routes always need the application session. Set `public_cluster_list = false` to put the application login in front of everything, as in 0.1.0.
- **Cookie hint:** when a cluster sign-in succeeds but the browser drops the `Secure` cookie (plain http on a name other than `localhost`), the sign-in form says so and points to the fix.
- **`scripts/aperio-setup.sh`:** prepares Aperio behind HTTPS in the current directory (a private CA, a server certificate, the session key, a Caddyfile, a compose file, a starter `aperio.toml`). New [GETTING-STARTED.md](GETTING-STARTED.md) guide with a first-run troubleshooting table, and `docker/compose.example.yaml`.
- **Load test:** the `ap-loadtest` driver (virtual users, a realistic mix of reads, event streams, and a few writes), `scripts/loadtest.sh`, `GET /_ap_mock/stats` on the mock, and [PERFORMANCE.md](PERFORMANCE.md) with the measured latency, memory, and CPU for up to 100 users and the open findings.

### Changed
- The **Diagnostics** screen is hidden while debug mode is off (switch it on with Ctrl+K, `--debug`, `APERIO_DEBUG=1`, or `[debug] enabled`; `allow_runtime_toggle = false` forbids the run-time switch). `#/diagnostics` shows only a hint while it is off.
- The **Connect** form remembers the "Account check" choice.
- Hint bubbles stay inside the window and are no longer clipped by scrolling boxes; the cluster settings rows stack at phone width.
- The example compose file and the setup script use the image `radan16/aperio:0.2.0`.

### Fixed
- The event stream limit of 16 per client no longer applies to the visitors of an open cluster: they share a larger limit (512), so many users of a `none` cluster can watch changes at once.
- Snapshot refreshes keep one in-flight slot per cluster free, so a refresh storm no longer starves the interactive requests.
- The cluster authentication examples in the getting-started guide.

### Known limits (see [PERFORMANCE.md](PERFORMANCE.md) section 4)
- A read waits for the refresh of a stale snapshot, and a change invalidates the snapshots of all users.
- One snapshot per user bounds the number of users by RAM (about 3 to 3.6 GB at 100 distinct users on the 50k/200 mock).
- Not verified: the LDAP login cap under load, a real Elasticsearch under load, a native Linux x86_64 host, TLS, and browsers other than Chrome.

## 0.1.0 (release candidate 1, 2026-11-09)

The first complete version, tagged `v0.1.0-rc.1`.

### Added
- **Server** (Rust: axum, reqwest with rustls, ldap3): the application login with a pluggable provider (LDAP/AD or none), encrypted stateless session cookies, a per-cluster authentication mode (`login`, `basic`, or `none`), requests that run under the user's own account, CSRF protection, login throttling, hardened response headers and CSP, and the safeguards `allow_custom_urls`, host allowlist, and `allow_insecure`.
- **Performance design:** an in-memory columnar snapshot of the cluster refreshed from `_cat` and `_nodes/stats` (no `_cluster/state`), server-side filtering, sorting, and paging, single-flight coalescing with a per-cluster request cap, deltas over SSE with replay and reconnect, precompressed web assets. Measured on a synthetic cluster of 50,000 indices and 200 nodes.
- **Screens** (Svelte 5 single-page app embedded in the binary): Overview (Shards and Density map), Indices with bulk actions and an index detail (settings, mappings, stats, shards, aliases, ILM), Nodes with a node detail, Relocating (with the planned moves), Cat (21 read-only `_cat` APIs), cluster Settings, Events, REST console, Create index, Aliases, Templates, Analysis, ILM, Snapshots, and a quick switcher (Ctrl+K).
- **Restricted accounts:** a partial view with disabled controls and a "Limited access" indicator instead of errors.
- **Diagnostics:** an opt-in debug mode and a downloadable diagnostic bundle that never contains secrets.
- **Connecting:** predefined clusters from the config or a typed URL, optional skipping of certificate verification with a visible warning, named custom CA bundles.
- **Tooling:** the synthetic Elasticsearch server `ap-mockes`, unit, integration, and end-to-end tests (including real Elasticsearch 8 and 9 and ReadonlyREST stacks), a Docker image (`linux/amd64`, distroless), the Linux x86_64 binary, a CI workflow and a release workflow.
- **Documentation and license:** README, scope, architecture, configuration, deployment, acceptance report, and plan; the PolyForm Noncommercial License 1.0.0 with commercial terms, a CLA, contribution rules, and a security policy.
