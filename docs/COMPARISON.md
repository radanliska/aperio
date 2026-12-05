# Aperio compared with Kibana Stack Management and Cerebro

A table of facts, each with the public source it came from. All sources were opened on **2026-12-04**. Where a source does not say, the cell says "not documented" or "not checked here"; a gap in this table is not a claim that the feature is missing.

Versions read:

- **Kibana:** the pages of Elastic Docs at `elastic.co/docs` are unversioned ("current"); none of the pages used here states a Kibana version. On the access date the latest Kibana release on GitHub (`api.github.com/repos/elastic/kibana/releases/latest`) was v9.5.7, published 2026-11-23. Kibana has many more areas than the ones compared here (dashboards, Discover, alerting, and so on); only the parts that overlap with an Elasticsearch admin UI are in the table.
- **Cerebro:** v0.9.4, the latest release and tag. Its README (`master`) and its route table (`conf/routes` on `master`) were read. "No route" below means that `conf/routes` on `master` has no route for the feature; the README does not list features, so the route table is the source for what the application exposes.
- **Aperio:** 0.6.1. Statements about Aperio come from this repository: [SCOPE.md](SCOPE.md), [ACCEPTANCE.md](ACCEPTANCE.md), [CHANGELOG.md](CHANGELOG.md), and the README.

| Topic | Aperio 0.6.1 | Kibana (Stack Management and Dev Tools) | Cerebro 0.9.4 |
|---|---|---|---|
| License | PolyForm Noncommercial 1.0.0, source-available; commercial use by agreement ([LICENSE](../LICENSE), [COMMERCIAL.md](../COMMERCIAL.md)) | The default for the source tree is a triple license: AGPL v3 only, SSPL v1, and Elastic License 2.0; code under `x-pack` is Elastic License 2.0 only | MIT |
| Latest release | 0.6.1 (2026-12-05) | v9.5.7 (2026-11-23) | v0.9.4 (2021-04-10); the latest commit on `master` is from 2021-07-03 |
| Index operations (open, close, force merge, refresh, clear cache, flush, delete) | Yes, on a selection or on a whole filter, with confirmation of destructive steps | Yes, from the Manage index menu on one or more selected indices | Yes (a route for each) |
| Shard allocation view and shard relocation | A shard matrix (nodes by indices) and a density map; a shard can be relocated from the side panel; a Relocating screen lists moves in progress | Not checked here | Yes: an overview with shard stats, and routes to relocate a shard and to enable or disable shard allocation |
| Data streams | List and detail, with an Assign indices action; editing the index template and removing backing indices are not included | Yes: "Kibana can create, monitor, and manage data streams and their backing indices" | No route |
| Index lifecycle management (ILM) | Status, policies (JSON editor with a phase view), and the lifecycle state of managed indices with Retry, Move to step, Remove policy, Assign policy | An Index Lifecycle Policies page; creating a policy is documented | No route |
| Snapshots and restore | Repositories, snapshot list, create, delete, restore with a preview | The Snapshot and Restore feature: repositories, snapshots, restore | Routes for repositories and for snapshot list, create, delete, restore |
| Snapshot lifecycle policies (SLM) | Not included | Yes: Policies tab, create policy | No route |
| REST console | One request at a time; history and saved requests in the browser; no autocomplete | Console: context-sensitive suggestions, several requests run one by one, history of the last 500 requests, copy as curl, JavaScript, or Python | Routes for sending a request and for history; details not read |
| Search query profiling | A profiling inspector for a pasted query, live query shapes, search statistics, anti-pattern checks | Search Profiler (visualizes Profile API output) | No route |
| Analyzer testing (`_analyze`) | Yes, with a stage-by-stage explain | Not documented in the pages read | Yes (analysis routes by analyzer and by field) |
| Behavior on very large clusters | Measured only against a synthetic Elasticsearch of 50,000 indices, 329,150 shards, and 200 nodes on one laptop; no run against a real cluster of that size ([ACCEPTANCE.md](ACCEPTANCE.md)) | Not documented. The one related figure found: the Index Management docs state that an Elastic Cloud Serverless project supports up to 15,000 indices | Not documented in the README |
| What it runs on | One static binary (10.3 MB for Linux x86_64) or one Docker image; no database | Not compared | Needs Java 11 or newer; a Docker image is linked from the README |

## Sources per row

Kibana source pages are on `www.elastic.co/docs`; Cerebro files are in `github.com/lmenezes/cerebro` (`master`), and its release data is from the GitHub API.

| Row | Source URLs (accessed 2026-12-04) |
|---|---|
| License | Kibana: `https://raw.githubusercontent.com/elastic/kibana/main/LICENSE.txt` (first paragraph). Cerebro: `https://github.com/lmenezes/cerebro/blob/master/README.md` ("open source(MIT License)") and `https://api.github.com/repos/lmenezes/cerebro` (`license.spdx_id` is `MIT`). Aperio: `LICENSE`, `COMMERCIAL.md` |
| Latest release | Kibana: `https://api.github.com/repos/elastic/kibana/releases/latest`. Cerebro: `https://api.github.com/repos/lmenezes/cerebro/releases/latest` (v0.9.4, 2021-04-10), `https://api.github.com/repos/lmenezes/cerebro/tags` (newest tag v0.9.4), `https://api.github.com/repos/lmenezes/cerebro/commits?per_page=3` (newest commit 2021-07-03). Aperio: `CHANGELOG.md` |
| Index operations | Kibana: `https://www.elastic.co/docs/manage-data/data-store/index-operations-reference` (the list: Close, Open, Force merge, Refresh, Clear index cache, Flush, Delete, and others; "select one or more indices"). Cerebro: `https://api.github.com/repos/lmenezes/cerebro/contents/conf/routes` (`/overview/close_indices`, `open_indices`, `force_merge`, `clear_indices_cache`, `refresh_indices`, `flush_indices`, `delete_indices`). Aperio: `README.md` (Features, Indices), `SCOPE.md` |
| Shard allocation view and relocation | Kibana: not checked. Cerebro: `conf/routes` (`/overview`, `/overview/get_shard_stats`, `/overview/relocate_shard`, `/overview/enable_shard_allocation`, `/overview/disable_shard_allocation`). Aperio: `README.md` (Screens, Overview, Relocating), `SCOPE.md` |
| Data streams | Kibana: `https://www.elastic.co/docs/manage-data/lifecycle/index-lifecycle-management/index-management-in-kibana` (the data streams paragraph). Cerebro: `conf/routes` has no data stream route. Aperio: `SCOPE.md` (Data Streams) |
| ILM | Kibana: `https://www.elastic.co/docs/manage-data/lifecycle/index-lifecycle-management/configure-lifecycle-policy` ("Go to the Index Lifecycle Policies management page", creating a policy). Cerebro: `conf/routes` has no ILM route. Aperio: `SCOPE.md` (ILM) |
| Snapshots and restore | Kibana: `https://www.elastic.co/docs/deploy-manage/tools/snapshot-and-restore/restore-snapshot` ("You can restore a snapshot using Kibana's Snapshot and Restore feature or the restore snapshot API"). Cerebro: `conf/routes` (`/repositories`, `/repositories/create`, `/repositories/delete`, `/snapshots`, `/snapshots/load`, `/snapshots/create`, `/snapshots/delete`, `/snapshots/restore`). Aperio: `SCOPE.md` (Repositories and snapshots) |
| SLM | Kibana: `https://www.elastic.co/docs/deploy-manage/tools/snapshot-and-restore/create-snapshots` (the Policies tab, "Create policy"). Cerebro: `conf/routes` has no SLM route. Aperio: `SCOPE.md` ("Not included: SLM") |
| REST console | Kibana: `https://www.elastic.co/docs/explore-analyze/query-filter/tools/console`. Cerebro: `conf/routes` (`/rest`, `/rest/request`, `/rest/history`). Aperio: `README.md` (Features, REST console) and `SCOPE.md` (console autocomplete is listed as not implemented) |
| Search query profiling | Kibana: `https://www.elastic.co/docs/explore-analyze/query-filter/tools/search-profiler`. Cerebro: `conf/routes` has no profiling route. Aperio: `SCOPE.md` (Search analysis) |
| Analyzer testing | Kibana: not documented in the pages read (the Grok Debugger at `https://www.elastic.co/docs/explore-analyze/query-filter/tools/grok-debugger` is a different tool). Cerebro: `conf/routes` (`/analysis/analyze/analyzer`, `/analysis/analyze/field`). Aperio: `SCOPE.md` (Analysis) |
| Very large clusters | Kibana: `https://www.elastic.co/docs/manage-data/lifecycle/index-lifecycle-management/index-management-in-kibana` (the 15,000 indices figure is stated for Elastic Cloud Serverless only). Cerebro: `README.md` has no statement. Aperio: `ACCEPTANCE.md` (the first paragraph and the criteria table), `PERFORMANCE.md` |
| What it runs on | Cerebro: `README.md` ("cerebro needs Java 11 or newer to run", the Docker section). Aperio: `README.md`, `ACCEPTANCE.md` (release binary size row), `DEPLOYMENT.md` |
