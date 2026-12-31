# Aperio compared with Kibana Stack Management and Cerebro

A table of facts about what each product offers, checked on **2026-12-08**.

A check mark means the product's own documentation or source shows the feature. A cross means we looked in the product's documentation or source for it on 2026-12-08 and found no such feature. The rows without marks (release, behavior on very large clusters, and what each product runs on) show text. AutoOps is a separate Elastic product and is not compared.

A cross for Cerebro usually means "no route": `conf/routes` on Cerebro's `master` has no route for the feature; the Cerebro README does not list features, so the route table and its source files are what we read to see what the application exposes. The scope is Kibana Stack Management, Stack Monitoring, and Dev Tools.

Versions read:

- **Kibana:** the pages of Elastic Docs at `elastic.co/docs` are unversioned ("current"); none of the pages used here states a Kibana version. The latest Kibana release on GitHub (`api.github.com/repos/elastic/kibana/releases/latest`) is v9.6.0, published 2026-12-07. Kibana has many more areas than the ones compared here (dashboards, Discover, alerting, and so on); only the parts that overlap with an Elasticsearch admin UI are in the table.
- **Cerebro:** v0.9.4, the latest release and tag. Its README (`master`), its route table (`conf/routes` on `master`), and a few source files were read.
- **Aperio:** 0.9.1. Statements about Aperio come from this repository: [SCOPE.md](SCOPE.md), [ARCHITECTURE.md](ARCHITECTURE.md), [ACCEPTANCE.md](ACCEPTANCE.md), [CHANGELOG.md](CHANGELOG.md), and the README.

| Topic | Aperio 0.9.1 | Kibana (Stack Management, Stack Monitoring, and Dev Tools) | Cerebro 0.9.4 |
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
