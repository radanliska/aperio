# aperio Functional Scope

Status: the MVP and all later phases of this document are implemented (see section 2 to 4); what is deliberately not built is in section 4. Target Elasticsearch versions: 8.x and 9.x. The UI is English only.

## 1. MVP

The "ES API" column lists the calls each screen is built on. Exact parameters are verified against the ES 8 and 9 documentation during implementation.

| Module | Behavior | ES API |
|---|---|---|
| **Connect and sign-in** | Choose a predefined cluster or type a URL. A "do not verify certificate" toggle (with a warning) and named CA bundles. Authentication is chosen **per cluster**: the application login (LDAP/AD, optional) forwarded to the cluster (`login`), an Elasticsearch account typed for that cluster (`basic`, verified with `_security/_authenticate` or, with `auth_check = "root"`, with `GET /` for ReadonlyREST or a proxy), or none (`none`). With an application login the picker comes first and only `login` clusters need the LDAP sign-in (`[ui] public_cluster_list`, default on). | `GET _security/_authenticate`, `GET /` |
| **Overview, index list** | Virtualized list with filter (name, health, status), sorting, and bulk selection. Filtering, sorting, and paging on the server. | `_cat/indices`, `_cluster/health` |
| **Overview, shards** | Cerebro-style paged matrix: node rows, a page of index columns with arrows to page, every shard a numbered square (primary and replica distinct), index actions menu, tooltip, side panel. The default view. | `_cat/shards`, `_cat/nodes`, `_cat/indices` |
| **Overview, density map** | Index x node grid on a canvas for thousands of indices. Zoom, aggregation when zoomed out, colors by health and shard state, tooltip on hover. The second view of the Overview tab. | `_cat/shards`, `_cat/nodes` |
| **Index operations** | Open, close, delete, refresh, flush, force merge, clear cache. On one index or on a filter. Confirmation for destructive operations, progress for bulk ones. | `_open`, `_close`, `DELETE`, `_refresh`, `_flush`, `_forcemerge`, `_cache/clear` |
| **Shard operations** | Shard stats, manual relocation, enable and disable allocation. | `_cluster/reroute` (`move`), `PUT _cluster/settings` (`cluster.routing.allocation.enable`), `_stats` |
| **Nodes** | Node list: roles, master, heap, RAM, CPU, load, disk, version. Sorting and filtering. Node detail: overview, and an Indices and shards section (the shards or the indices on the node, sorted, filtered, and windowed on the server). | `_cat/nodes`, `_nodes/stats` with `filter_path`, the shard table of the snapshot |
| **Index detail** | Settings, mappings, stats. | `GET {idx}/_settings`, `_mapping`, `_stats` |
| **Index settings** | View and edit dynamic index settings. | `PUT {idx}/_settings` |
| **Cluster settings** | View every setting (defaults, persistent, transient, with the source of each effective value) and edit the dynamic ones, written to **persistent** (default) or **transient**. Changed 2026-08-30: transient was display only before; Elastic no longer recommends transient settings, so the UI warns, but ES 8 and 9 still honor them. A curated catalog (ARCHITECTURE 5.9) tells which settings are dynamic; the others are greyed out and only listed on request. | `GET/PUT _cluster/settings` |
| **Relocating** (added after stage 6) | Shards moving right now with progress, per-node incoming and outgoing counts, the throttling limits, which can be edited in place (staged edits, review, persistent or transient, reset; greyed out when `_security/user/_has_privileges` says the account lacks the cluster privilege `manage`); a sub-tab with the master's planned moves (internal, unsupported desired-balance API, shown with a note and hidden gracefully when missing) with an estimate of the data they move, per row and per target node; the allocation explain of one shard on demand. | `_cat/recovery?active_only=true`, `_internal/desired_balance`, `_cluster/settings` (read and write), `_security/user/_has_privileges`, `_cluster/allocation/explain` |
| **Cat** | Pick an allowed `_cat` API and see a results table, paged and sorted on the server. | `_cat/*` |
| **REST console** (added after stage 6) | One request at a time to the cluster as the signed-in user: method, path, JSON or NDJSON body in a CodeMirror editor that validates while typing (line and column), the response (status, time, size, `Warning` header, pretty JSON or text), history (last 50) and saved requests in the browser, Ctrl/Cmd+Enter, copy as curl. `DELETE` and `_delete_by_query` ask for confirmation, and the server insists on it. Bounded: request 10 MiB, response 8 MiB (cut and marked), 60 s, no redirects, paths cannot leave the cluster. **Not included:** endpoint or field autocomplete, several requests in one editor, cross-device history. | `POST /api/c/{c}/console` (any ES API) |
| **Analysis** (added after stage 6) | Test how text is tokenized: a built-in or index analyzer or normalizer, the analyzer of a field of an index, or a custom chain (tokenizer, token filters, character filters, free text allowed). Result as a table (token, type, position, offsets, position length), a token strip with the source text highlighted by offsets, and with Explain a stage-by-stage view that marks the tokens each stage changed, added, or removed. Ready examples, hints, Ctrl/Cmd+Enter. Bounded: 10 texts and 64 KiB, 10,000 tokens per list (cut and marked). Nothing is stored; the form is kept for the session. **Not included:** several texts in the UI, index templates as a source of analyzers. | `POST /api/c/{c}/analyze`, `GET /api/c/{c}/analysis/{index}` |
| **Aliases** (added after stage 6) | List of all aliases (alias, index, filter, routing, write index, hidden), paged, searched (text or glob), and sorted on the server, kept 5 seconds in memory (tested with 20,000 aliases on the 50,000-index mock). Add, edit, and **remove** an alias; a guided **move** (atomic remove and add, optionally the new write index); a JSON editor for several actions at once; the filter of an alias viewable on demand; an Aliases sub-tab on the index detail. **Every write shows the exact request first** and needs an explicit Send; Elasticsearch's errors are shown word for word. Bounded: 100 actions per request, only `add` and `remove` (`remove_index`, which deletes indices, is refused). | `GET _cat/aliases`, `GET _alias`, `GET {idx}/_alias`, `POST _aliases` |
| **Create index** (added after stage 6) | A form for a new index: a name validated while typing, shards and replicas, typed settings rows, a mappings editor with skeletons, aliases, start from an existing index or from the template that would apply, an "Edit as JSON" mode that stays in step with the form, a review of the exact request, and Elasticsearch's own errors as they come. | `PUT {idx}`, `GET {idx}/_settings` and `_mapping`, `POST _index_template/_simulate_index/{name}` (ARCHITECTURE 5.20) |
| **Templates** (added after stage 6) | Composable and component index templates: paged, searchable, sortable lists, view, edit, clone, create from starter bodies, and delete, all through a review of the exact request. A JSON editor validated while typing next to a read-only summary; a component template shows which composable templates use it, and deleting one that is in use is explained before Elasticsearch refuses it. A simulate panel (which template applies to an index name, and what the body in the editor would give). Legacy templates are listed and shown **read-only**. | `GET /api/c/{c}/templates/{kind}`, `GET`, `PUT`, `DELETE /api/c/{c}/templates/{kind}/{name}`, `POST /api/c/{c}/templates/composable/{name}/simulate`, `POST /api/c/{c}/template-simulate` (ARCHITECTURE 5.21) |
| **ILM** (added after stage 6) | A status bar with the cluster-wide mode (RUNNING, STOPPING, STOPPED) and Start and Stop behind a confirmation that says what stopping means. **Policies:** a paged, searched, and sorted list with phase chips (`min_age`), how long each tier keeps data (a bar with the durations, or Hot, Warm, Cold, Frozen, and Delete after columns), and usage counts (indices, data streams, templates), a read-only JSON view, create, edit, and clone in a JSON editor validated while typing next to a structured phase view, starter policies, and delete with the in-use warning. **Indices:** the lifecycle state of managed indices (policy, phase, action, step, age, document count, primary size, total size, failed marker and reason) paged on the server, with filters (name, policy, phase, only errors, include unmanaged) and a drawer with the full explain and the actions Retry (failed step only), Move to step (current step prefilled), Remove policy, and Assign policy. An ILM section on the index detail. **Every write shows the exact request first** and needs an explicit confirm; Elasticsearch's errors are shown word for word. Bounded: explain table cached 5 seconds, 50,000 rows at most (`truncated`), managed indices only unless asked. **Not included:** SLM (snapshot lifecycle policies), data stream lifecycle. | `GET _ilm/status`, `POST _ilm/start`, `POST _ilm/stop`, `GET`, `PUT`, `DELETE _ilm/policy`, `GET {idx}/_ilm/explain`, `GET _cat/indices/{pattern}` (sizes and document counts), `POST {idx}/_ilm/retry`, `POST _ilm/move/{idx}`, `POST {idx}/_ilm/remove`, `PUT {idx}/_settings` (ARCHITECTURE 5.22) |
| **Repositories and snapshots** (added after stage 6) | Three sub-tabs. **Repositories:** the registered repositories (type, location or bucket), create and edit for `fs` and `s3` (any other type through a JSON editor validated while typing), verify, clean up, and delete (only the registration is removed). Settings that may hold a secret are never shown, in the UI or in any response. **Snapshots:** a paged, searched, sorted list with state chips, a detail drawer (state, size of shards, indices, failures, reason, metadata), create with an index pattern and options, delete of one or many (the confirmation lists the exact names; a wildcard is refused unless the matched names are confirmed), and restore with a preview that warns about an open index of the same name, rename pattern, and the restore options. **Running:** progress of running snapshots and restores. **Every write shows the exact request first** and needs an explicit confirm; Elasticsearch's errors are shown word for word. **Not included:** SLM (snapshot lifecycle policies), searchable snapshots, repository types that need a plugin beyond what the cluster offers (the JSON editor still works for them). An `fs` repository needs `path.repo` on every node. | `GET`, `PUT`, `DELETE _snapshot/{repo}`, `POST _snapshot/{repo}/_verify`, `POST _snapshot/{repo}/_cleanup`, `GET`, `PUT`, `DELETE _snapshot/{repo}/{snap}`, `POST _snapshot/{repo}/{snap}/_restore`, `GET _snapshot/_status`, `GET _cat/recovery?active_only=true` (ARCHITECTURE 5.23) |
| **Cluster changes** | A live list of events: new and deleted indices, joined and left nodes, master change, health changes, and shard relocations. Detected by comparing snapshots, delivered over SSE. | derived from `_cat/*` and `_cluster/health` |

Cross-cutting in the MVP:
- **LDAP/AD login** with a pluggable interface for other providers.
- **A single role** that can do everything is the design target, but **accounts with partial rights are first class**: the application shows everything the account may see, greys out (with a reason) every control the account may not use, never signs the user out or blocks the app because of missing permissions, and says what does not work and why (a "Limited access" indicator and panel, labeled derived figures, explanatory panels for refused reads, capability checks and learned refusals; ARCHITECTURE 5.24 and 5.25, DEPLOYMENT 10.1). Permission errors (403) from ES are shown clearly.
- **Safeguards** `allow_custom_urls`, allowlist, and `allow_insecure` (defaults permit everything).
- **TOML configuration**, no database.
- **Refresh interval selector** at the top right of the UI (Off, 5 s, 10 s, 30 s, 1 min, 5 min) plus a manual refresh button, like in Cerebro.

## 2. Navigation and cross-cutting screens

Screens are grouped in the top bar (ARCHITECTURE chapter 6): Overview, Nodes, **Data inspect** (Indices, Cat, Analysis), **Data work** (Create index, Aliases, Templates, ILM, Snapshots), **Cluster operations** (Relocating), Settings, REST console, Events. Ctrl+K (Cmd+K) opens a quick switcher over all screens. Index detail and node detail are routes below Indices and Nodes.

## 3. Implemented after the first MVP definition

Everything that this document once listed as phase 2 or 3 or as "later" is built and is in the module table above: templates (legacy ones read-only), repositories and snapshots, analysis, the REST console, create index, aliases, ILM, allocation explain (inside Relocating), per-cluster credentials, and the extended cluster settings editor.

## 4. Not implemented (deliberately)
- SLM (snapshot lifecycle policies), data stream lifecycle, searchable snapshots, data streams as a screen of their own, the tasks API.
- REST console: endpoint and field autocomplete, several requests in one editor, history shared across browsers.
- Writing legacy index templates (they are listed and shown read-only).
- Analysis: several texts in the UI, templates as a source of analyzers.
- Language packs and translations: **the UI is English only.**
- LDAP StartTLS and a list of user DN templates (ACCEPTANCE section 3).

## 5. Out of scope
- ES 7.x and OpenSearch.
- Roles and in-app authorization (handled by ES).
- Database, shared team queries, cross-device history, audit log.
- Linux arm64, Windows, and Intel Mac builds (on request only).

## 6. MVP acceptance criteria

The numbers below are **proposals to be confirmed**, except browser memory, which was specified by the user.

| Criterion | Value |
|---|---|
| Memory of one tab at 50,000 indices and 200 nodes | **under 100 MB** (requirement) |
| Server memory | a few GB at most; target tens of MB per snapshot and user |
| First render of the list after login with a warm cache | under 2 s (proposal) |
| Scroll and filter response over 50k indices | smooth, no main-thread stalls longer than 50 ms (proposal) |
| Snapshot refresh on the 50k/200 mock | under 5 s, without blocking other requests (proposal) |
| Release binary size | under 15 MB (proposal) |
| Functional parity | all MVP modules pass integration tests against ES 8 and ES 9 |
| Permission error | a 403 from ES is shown to the user with the missing privilege name when ES provides it |
| Security | no credentials in logs, encrypted cookie, CSRF protection, allowlist enforcement |
