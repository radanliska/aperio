# aperio MVP Plan

Status: **all stages 0 to 6 are done**, and the later extensions (per-cluster credentials, the Cerebro-style overview, Relocating, the cluster settings editor, filters, grouped navigation, and the REST console, Aliases, Analysis, Create index, Templates, ILM, and Snapshots screens, plus the ReadonlyREST test stacks) are built. The result is verified as far as `docs/ACCEPTANCE.md` says; what remains is listed there (section 3) and under "Next" below.

## Stages

| # | Stage | Deliverable | Status |
|---|---|---|---|
| 0 | **Skeleton** | Cargo workspace, Svelte and Vite, local development, compose with ES 8 and 9 (and LDAP), `ap-mockes` with a 50k/200 generator, documented build and test commands | done |
| 1 | **Backend core** | Configuration, ES client, LDAP provider, session cookie, snapshot and cache, single-flight, API `summary`, `indices`, `nodes` | done |
| 2 | **Frontend foundation** | Login, Connect, virtualized index and node lists, windowed store, SSE client | done |
| 3 | **Overview and operations** | Canvas shard grid, index and shard operations, allocation, bulk operations | done |
| 4 | **Detail and settings** | Index detail, index settings, cluster settings, Cat | done |
| 5 | **Cluster changes** | Snapshot diff, SSE deltas, event list | done |
| 6 | **Finishing** | Performance and memory tests, E2E, Linux x86_64 cross-build and Docker image (deferred until everything works on the MacBook), documentation (no Kubernetes manifests for now) | done (Docker image and Linux x86_64 binary, hardening review, e2e suite, documentation; Kubernetes manifests stay out of scope) |

**Addition after stage 6:** the Overview tab got a Cerebro-style paged matrix as its default view (node rows, a page of index columns, arrows to page, every shard a numbered square) and the canvas grid became its second view, the "density map", behind a toggle. It added one endpoint, `GET overview` (ARCHITECTURE 5.14), and the frontend files listed in `web/README.md`.

## Definition of done per stage
- Stage 0: `cargo build` and `npm run build` pass, compose starts ES 8 and 9, the mock server returns data for 50k/200.
- Stage 1: integration tests against ES 8 and 9 and the mock pass, the 50k/200 snapshot refreshes within target, without blocking the runtime.
- Stage 2: a list of 50k indices scrolls smoothly and tab memory is within budget.
- Stage 3: the grid is usable both zoomed out and zoomed in, and operations confirm destructive steps.
- Stage 4: all MVP screens work against ES 8 and 9.
- Stage 5: events reach the UI within one refresh interval.
- Stage 6: all acceptance criteria in `docs/SCOPE.md` are met or explicitly marked as unmet. **Result:** `docs/ACCEPTANCE.md` lists every criterion with the measured value and the evidence; nothing is unmet, several rows are marked met, with limits.

## Open questions before stage 0
1. **LDAP:** *answered 2026-07-12*: no service account, direct bind with a DN template under the user's own account, no group filter, `ldaps://` or `ldap://` with an optional custom CA. Still needed: the real server URL and DN template.
2. **Elasticsearch:** *answered*: clusters use an LDAP/AD realm, so credential pass-through works.
3. **Sub-path:** *answered*: root (`/`). `base_path` stays configurable.
4. **Kubernetes:** *answered*: nothing for now, only the Docker image and a standalone binary.
5. **Architectures:** *answered 2026-07-12*: Linux x86_64 (primary, runs in Docker) and a MacBook arm64 for development. Linux arm64, Intel Mac, and Windows are not targets for now. Everything is developed on the MacBook first; the Linux x86_64 build comes in stage 6.

## Next (not planned in detail)
- Verify against a real cluster of realistic size (the mock's data is built from documentation), and run the Linux x86_64 binary on a real x86_64 host.
- LDAP StartTLS and a list of `user_dn_template` candidates; test against a real Active Directory.
- Not implemented, deliberately: see `docs/SCOPE.md` section 4 (SLM, console autocomplete, legacy template writes, translations).
