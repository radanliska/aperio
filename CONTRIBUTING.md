# Contributing to Aperio

Thank you for helping. Pull requests are welcome.

## Before you start

- Aperio is licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE); commercial terms are in [COMMERCIAL.md](COMMERCIAL.md).
- Every contributor signs the [CLA](CLA.md) (one comment in the first pull request).
- For larger changes, open an issue first and describe the idea. This avoids work that cannot be merged.
- Read `docs/ARCHITECTURE.md`, `docs/SCOPE.md`, and the performance rules there: the target is 50,000 indices and 200 nodes, and the browser never receives the whole snapshot.

## Build and test

```bash
npm --prefix web install
npm --prefix web run build          # required before compiling ap-server
cargo build
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test --workspace
npm --prefix web run check          # svelte-check, 0 warnings required
npm --prefix web test
scripts/e2e.sh                      # Playwright against the synthetic mock, 3 parallel workers (see below)
```

`scripts/e2e.sh` runs the mock-backed specs in parallel (`--jobs N`, default 3), each worker with its own ports and a fresh mock per spec. Only the specs that measure or assert the 50,000 index / 200 node scale get the full mock; every other spec gets a small one (2,000 indices, 200 nodes). `--full-mock` restores the full mock everywhere, `--jobs 1` runs one spec after the other. While developing, run one spec: `scripts/e2e.sh --only <spec> --skip-build`. The real-Elasticsearch specs (`--real`) always run afterwards, one at a time.

Tests against real Elasticsearch need the Docker stacks; see `docs/DEPLOYMENT.md` and `scripts/stack.sh`. They skip themselves when nothing listens.

## Rules

- **Language:** American English in source code, comments, documentation, commit messages, UI strings, and error messages.
- **Security:** never log or return passwords, cookies, Authorization headers, or login bodies. The diagnostics code (`crates/ap-debug`) redacts everything it emits; keep it that way and extend its canary test when you add a data path.
- **Performance:** when the data path changes, measure latency and memory on the 50k/200 mock and put the numbers in the pull request.
- **Permissions:** adding a route, a screen, a button, or a health check requires adding its privilege to the catalog: an entry in `ACTIONS` (`web/src/lib/access.ts`) with the Elasticsearch privilege (`need`) and the ReadonlyREST action (`ror`), a rule in `classifyRequest`, and a row in `web/src/lib/accessRoutes.json` (a health check: a row in `CHECK_CALLS`, `crates/ap-es/src/healthcheck.rs`). `cargo test -p ap-server --test access_coverage` and `npm --prefix web test` fail when one is missing. Take the names from the refusal of a real Elasticsearch (`action [...] is unauthorized ... granted by the ... privileges [...]`), never from memory.
- **Tables:** a new `VirtualTable` needs a unique `tableId` (the key of its stored column widths; include whatever changes its column array), and a new plain `<table>` uses `use:resizableTable={{ id }}` or `data-resize-exempt="<reason>"` (`tableIds.test.ts`, `resizableTables.test.ts`). Every table is sortable by each of its columns. Write a column header with `SortTh.svelte` (or give a `VirtualTable` column a `sort`), never as a raw `<th>`. A table the server windows or limits sends `sort` and `dir` and the server orders it (a missing value last in both directions, ties by name, a number column starting with the largest value); a small table that always arrives whole uses `TableSort` (`lib/tablesort.svelte.ts`) in the browser. Only a column of actions or checkboxes may stay unsortable, with `exempt="<reason>"`. `web/src/lib/sortableHeaders.test.ts` and `web/e2e/sortable-headers.spec.ts` fail when a header is neither sortable nor exempt, so a new table is checked without a new test; add the screen or section to the tour of the spec when it has its own address.
- **Column kinds, loading, and links:** a numeric column declares its kind (`ts.col(key, 'bytes')`, `number`, `duration`, `percent`, `version`, `date`; the server compares `_cat` sizes, durations, IPs, and versions by value too), so 10 never sorts before 2 and `999mb` before `1gb`; `web/src/lib/sortKinds.test.ts` fails for a numeric-sounding column declared as text. A loading state shows the shared indicator (`Loading.svelte`, never a bare "Loading..." text and never a made-up percentage); `web/src/lib/loadingGuard.test.ts` fails for a new bare text. A name in a table that has a detail screen is a link built with `EntityLink.svelte` or `entityHref` (`web/src/lib/entityLinks.ts`), never a hand-built route; add the column of a new table to `NAME_COLUMN_TARGETS` there (a kind, or the reason it opens nothing), which `entityLinks.test.ts` enforces.
- **Tests:** add tests for new behavior; keep clippy and svelte-check at zero warnings.
- **Commits:** small, one logical change each, imperative subject line (for example "Add a zone filter to the nodes list").
- **Dependencies:** permissive licenses only (MIT, Apache-2.0, BSD, ISC, and similar). No OpenSSL, no macOS-only APIs. `deny.toml` holds the allowed licenses and `cargo deny check` enforces them; the `Supply chain` workflow also runs `cargo audit` and `npm audit` on every lock file change and every Monday, and a known vulnerability fails the run.

## Reporting a bug

Turn on diagnostics (see the README, "Troubleshooting: diagnostics"), reproduce the problem, download the diagnostic bundle, and attach it to the issue. The bundle is redacted, but please read it before you attach it.

## Security issues

Do not open a public issue. Write to **aperio@it-bay.cz**.
