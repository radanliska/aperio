# aperio Deployment

Self-contained guide for running aperio: the Docker image, the standalone binary, configuration, the reverse proxy, and sizing. Every config key, flag, and variable is in `CONFIGURATION.md`; the design background is in `ARCHITECTURE.md` (7 configuration, 8 security, 9 build). Everything in this file marked "verified" was run against the real dev stack (ES 8.19, ES 9.3, glauth) with the image built by `scripts/build-linux.sh`.

## 1. What you get

| Artifact | How | Notes |
|---|---|---|
| Docker image `aperio:dev` (linux/amd64 only) | `scripts/build-linux.sh` | distroless `static-debian12:nonroot` base plus one static binary: 5.7 MB compressed content, 21.5 MB on disk |
| Standalone binary `dist/aperio-linux-x86_64` (+ `.sha256`) | same script | static x86_64 ELF, musl, no dynamic dependencies, 15.5 MB in the 0.9.0 release |

**Release assets.** A release tag builds four binaries in GitHub Actions, each on a runner of its own architecture and started once there before it counts (`.github/workflows/release.yml`): `aperio-linux-x86_64` and `aperio-linux-arm64` (static musl, built by the Dockerfile), `aperio-macos-arm64` and `aperio-macos-x86_64` (built natively), each with a `.sha256` file. The multi-arch image (`linux/amd64`, `linux/arm64`) is pushed only when all four passed and is started on both architectures after the push. The Linux arm64 and macOS builds are made and tested by that workflow only; the local script builds `linux/amd64`.

**Release procedure and what was tested.** The workflow `.github/workflows/release.yml` runs in two modes.

- *Dry run* (Actions, Release, Run workflow, `dry_run` ticked, the default): builds the four binaries on runners of their own architecture (`ubuntu-latest`, `ubuntu-24.04-arm`, `macos-15`, `macos-15-intel`), checks each against the 20 MB size limit, starts each one and requires `/healthz` and the embedded page to answer (`scripts/smoke-binary.sh`), builds the runtime image for `linux/amd64` and `linux/arm64`, and starts each image with `--healthcheck`. The binaries and checksums are uploaded as workflow artifacts. It never logs in to a registry, pushes an image, tags, or creates a release.
- *Release* (a pushed tag `vX.Y.Z` whose version equals the workspace version): the same builds, then the multi-arch image is pushed with only the tags `X.Y.Z` and `latest` (a pre-release tag gets no `latest`), every pushed tag is checked to carry both `linux/amd64` and `linux/arm64` and no other tag name, the pushed image is started on both architectures, `scripts/verify-release-assets.sh` requires all four binaries with matching `.sha256` files (and no other file), and only then the GitHub release is created. A missing binary, checksum, or platform fails the run before anything is published.

Run `scripts/verify-release-assets.sh <dir>` on downloaded assets to repeat the check. The macOS binaries are not signed or notarized, so Gatekeeper warns when a downloaded binary is first opened.

What was tested where: `scripts/smoke-binary.sh` and `scripts/verify-release-assets.sh` were run locally (the first against a macOS arm64 build of the server, the second against fake assets with a missing file); the workflow files were checked for valid YAML only. The workflows themselves were not executed outside GitHub, so the runner labels, the arm64 and Intel macOS builds, the image push, and the manifest check are proven only by the first dry run on GitHub.

Nothing is pushed anywhere by the scripts; section 3.5 shows how to publish the image and hand it to a colleague. The image exists for `linux/amd64` only: on an Apple Silicon Mac Docker runs it emulated (QEMU), which works (health check, login, event streams, shutdown were exercised that way) but is slower. On a native x86_64 host the image and the static binary run without emulation.

## 2. Building

```bash
colima start                 # macOS only, once per boot
scripts/build-linux.sh        # or: scripts/build-linux.sh registry.example.com/aperio:0.9.0
```

The whole build runs inside Docker (BuildKit); nothing is installed on the host. `docker/Dockerfile` has four stages:

1. `web`: `npm ci` and `npm run build` (Node 24 LTS, pinned), producing `web/dist`.
2. `toolchain`: Rust 1.99.1 (Debian bookworm) plus `zig` 0.15.2 (pip `ziglang`) and `cargo-zigbuild` 0.24.0, both pinned.
3. `build`: `cargo zigbuild --release --locked --target x86_64-unknown-linux-musl -p ap-server` with the Brotli copies of `web/dist` (`*.br`, written by `npm run build`) embedded (`rust-embed`). The stage runs natively on the build host (arm64 on an Apple Silicon Mac, so no QEMU for the compile); zig only acts as the cross C compiler and linker for `ring` and `mimalloc`.
4. `runtime`: distroless static, the binary, `USER 10001:10001`, `EXPOSE 9000`, `HEALTHCHECK`, `ENTRYPOINT`.

Dependency caching: the cargo registry, the cargo target directory, and the npm cache are BuildKit cache mounts, and the toolchain is its own layer, so after the first build only the workspace crates are recompiled (about 30 s end to end on an M-series Mac, versus about 2 min 45 s cold). The base images are pinned (the distroless one by digest); update the pins deliberately.

Why distroless static and not `scratch`: the app trusts the platform CA store (`rustls-native-certs` for LDAPS, the rustls platform verifier for Elasticsearch), and `scratch` has none. Distroless static contains `/etc/ssl/certs/ca-certificates.crt` and nothing else useful to an attacker (no shell, no package manager).

Known limit: the binary is not bit-for-bit reproducible. Two builds of the same source differ in 8 bytes, the file creation timestamps that `rust-embed` records for embedded files. Enabling the `deterministic-timestamps` feature of `rust-embed` in `crates/ap-server/Cargo.toml` removes the difference.

Building without Docker (any host with Rust and Node): `npm --prefix web ci && npm --prefix web run build && cargo build --release -p ap-server`, giving a binary for the host platform in `target/release/ap-server`.

### 2.1 Building and developing on Linux

The image build needs only a Docker engine with BuildKit; no `colima` and nothing installed on the host. For a native build or for development you need Rust (stable, via rustup), Node 24 and a C toolchain (Debian and Ubuntu: `build-essential`):

```bash
npm --prefix web ci
npm --prefix web run build              # required first: the frontend is embedded in the binary
cargo build --release --locked -p ap-server    # target/release/ap-server
```

The test stacks (`docker/compose.yaml`, `docker/ror/`) run Elasticsearch, which needs on the Linux host:

- `sudo sysctl -w vm.max_map_count=262144` (add `vm.max_map_count=262144` to `/etc/sysctl.d/99-elasticsearch.conf` to keep it after a reboot); without it the nodes stop at start with a bootstrap check error;
- about 11 GB of free memory for the Docker engine (the stacks are sized for an 11 GB VM; the compose header says how much each needs); only one stack should run at a time;
- `--add-host host.docker.internal:host-gateway` for a container that must reach a service on the host (section 3.1).

`scripts/e2e.sh` runs Playwright in the installed Chrome (`APERIO_E2E_CHANNEL` selects another channel). The Linux x86_64 binary and image were exercised under emulation (section 11).

**Windows** is not a target. To use the Linux image there, run the `docker run` commands of section 3.1 from Docker Desktop (WSL2 backend) or from a WSL2 distribution with a Docker engine. The native build and the scripts (`scripts/*.sh`) assume a POSIX shell.

## 3. Running

For a quick HTTPS setup with a Caddy proxy and a private CA, see [GETTING-STARTED.md](GETTING-STARTED.md) (`scripts/aperio-setup.sh`).

### 3.1 Docker

The commands below are the same on Linux, on macOS (Docker Desktop or colima), and on Windows with Docker Desktop (WSL2 backend) or inside a WSL2 distribution.

```bash
openssl rand -base64 32 > session_key            # see section 5
docker run -d --name aperio \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  --user 10001:10001 \
  -p 127.0.0.1:9000:9000 \
  -v "$PWD/aperio.toml:/etc/aperio/aperio.toml:ro" \
  -v "$PWD/session_key:/run/secrets/session_key:ro" \
  --stop-timeout 15 \
  aperio:dev
```

with `server.session_key_file = "/run/secrets/session_key"` in the config (or pass `-e APERIO_SESSION_KEY=...` instead). The image already sets `APERIO_CONFIG=/etc/aperio/aperio.toml`, so mounting the file there is all that is needed. The container needs no writable path, no capabilities, and no volumes besides the read-only config, key, and CA files; `--read-only --cap-drop ALL --user 10001:10001` was verified.

The image sets `APERIO_CONFIG`; when the file is not mounted the defaults are used, with a warning that says the file was not found and that ALL safeguards (`allow_custom_urls`, `allow_insecure`, the allowlist) are at their permissive defaults. **A misspelled mount path is therefore not an error**: the server starts without your config and without your safeguards; check the log for that warning (a path given with `--config` must exist, and a file that exists must be valid). The defaults have no application login (`auth.provider` unset and no `[auth.ldap]` section mean provider `none`), so the container starts without any flag or variable, and every cluster takes an Elasticsearch account typed for it. Only an explicit `provider = "ldap"` without an `[auth.ldap]` section (and without `--dev-auth`) exits with "no login method configured". The shortest start is therefore one line, for a trial against clusters with native Elasticsearch accounts (each cluster signs in on its own; see `CONFIGURATION.md` section 4.8):

```bash
docker run --rm -p 127.0.0.1:9000:9000 aperio:dev
```

In the image it logs three warnings: that the config file named by `APERIO_CONFIG` was not found (defaults and permissive safeguards apply), that nobody has to log in to the application itself (with a cluster of mode `none`, anyone who can reach the port can use it; the warning appears only then), and that the session key is random (sessions end at restart and replicas do not share them). Mount a config file, a session key, and safeguards for anything beyond a trial. With an application login (LDAP) that login gates every request, so a `basic` cluster means signing in twice (application, then cluster) and a `none` cluster is protected by the LDAP login; with `--auth none` there is no gate at all and a `none` cluster is open to every visitor. Verified with the image: a mounted `[server]` file plus `--dev-auth` answers `/healthz` and `docker stop` takes 0.1 s with exit code 0. The one-line start without a file is covered by tests of the binary (`crates/ap-server/tests/binary_auth.rs`); the same start from the Docker Hub image is the README quick start.

Compose snippet:

```yaml
services:
  aperio:
    image: aperio:dev
    ports: ["127.0.0.1:9000:9000"]
    environment:
      APERIO_SESSION_KEY: ${APERIO_SESSION_KEY:?generate with: openssl rand -base64 32}
    volumes:
      - ./aperio.toml:/etc/aperio/aperio.toml:ro
      - ./certs:/etc/aperio/certs:ro        # ca_file / [[ca_bundles]] targets
    user: "10001:10001"
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    stop_grace_period: 15s                      # the app needs up to 10 s, see section 9
    restart: unless-stopped
```

**A cluster on the host machine or behind an SSH tunnel.** Inside the container `localhost` is the container itself. Two ways to reach an Elasticsearch that runs on the Docker host, or that the host reaches through a tunnel (`ssh -L ... jump-host`):

- *A typed URL:* `https://host.docker.internal:9200` in the Connect form. Docker Desktop resolves that name to the host; where it does not (plain Linux Docker) add `--add-host host.docker.internal:host-gateway`. With colima on macOS the name was verified to reach a service on the Mac with `--add-host host.docker.internal:host-gateway` (a TCP connection from a container to `host.docker.internal:9200` succeeded). The certificate is issued for the cluster's real name, so tick "do not verify the certificate" (flagged in the UI) or use a CA whose certificate lists that name.
- *A predefined cluster with its real name:* keep `url = "https://es.example.com:9200"` in the config (so the certificate matches) and map that name to the host with `extra_hosts` in a **git-ignored compose override**, for example `docker/compose.local.yaml` next to a git-ignored `docker/aperio.local.toml`:

```yaml
# docker/compose.local.yaml (not committed: it names your own clusters)
services:
  app:
    extra_hosts:
      - "es.example.com:host-gateway"   # the Docker host, where the SSH tunnel listens
```

```bash
docker compose -f docker/compose.yaml -f docker/compose.app.yaml -f docker/compose.local.yaml \
  --profile app up -d app                 # with APERIO_CONFIG=./aperio.local.toml in docker/.env
```

With colima on macOS a tunnel that listens only on `127.0.0.1` of the Mac was verified to be reachable from a container through the host gateway (`ssh -L 9200:es.example.com:9200 jump-host`). On plain Linux Docker, where the container reaches the host over the bridge network, a loopback-only listener is not reachable: bind it to an address the bridge can reach (`ssh -L 0.0.0.0:9200:es.example.com:9200 jump-host`; mind who else can reach that port). `.gitignore` already excludes `docker/compose.local.yaml`, `docker/.env`, and `*.local.toml`.

**A stable session key.** With no key the container makes a random one at every start, so every restart logs everybody out and the log says "no session key configured". Make one key once and keep it outside the repository: `echo "APERIO_SESSION_KEY=$(openssl rand -base64 32)" > docker/.env` (compose reads `docker/.env` next to the first `-f` file, and it is git-ignored), or `docker run --env-file`, or a mounted key file (`server.session_key_file`).

### 3.2 Against the dev stack (ES 8, ES 9, glauth)

`docker/compose.app.yaml` adds the app to the project of `docker/compose.yaml` behind the profiles `app` and `ldaps`, so the existing compose usage is unchanged:

```bash
docker compose -f docker/compose.yaml up -d
docker/setup.sh                 # once: maps LDAP users to the superuser role in ES
docker/gen-certs.sh             # once: exports the ES CAs, makes LDAPS test certificates
scripts/build-linux.sh
export APERIO_SESSION_KEY=$(openssl rand -base64 32)
docker compose -f docker/compose.yaml -f docker/compose.app.yaml --profile app up -d app
# http://localhost:9100, log in as alice / secret
docker compose -f docker/compose.yaml -f docker/compose.app.yaml --profile app down app   # remove it again
```

The sample config is `docker/aperio.docker.toml`. Notes from running it:

- **Snapshot repositories (type `fs`) need `path.repo`.** `docker/compose.yaml` sets `path.repo: /usr/share/elasticsearch/backups` on every Elasticsearch node and mounts the volumes `es8-backups` (ES 8) and `es9-backups` (shared by all ES 9 nodes, because an `fs` repository must be one shared location); the one-shot service `es-backups-init` gives the volumes to the Elasticsearch user. `path.repo` is read at node start, so a stack that was started before this change must be recreated, not restarted: `docker compose -f docker/compose.yaml up -d` recreates the containers whose definition changed (the data volumes stay). Afterwards register a repository with the location `/usr/share/elasticsearch/backups/<name>` in the Repositories tab. Until then Elasticsearch answers that the location does not match `path.repo`, which the screen shows word for word, and the real-ES tests `real_snapshots` print `SKIPPED` and pass. Production clusters set `path.repo` (or use `s3`, `gcs`, or `azure`) themselves.
- Only `alice` can log in: glauth derives the DN from the primary group (`ou=admins` for alice, `ou=users` for bob) and `auth.ldap.user_dn_template` is a single template. The ES realm of the dev stack lists both templates.
- The ES HTTP certificates of the dev stack are self-signed and their SANs are the container id, `localhost`, and the container IP, not the compose service names. `https://es8:9200` with `ca_file` therefore fails on the host name (`NotValidForName`), so the sample uses `insecure = true` for both clusters (flagged in the UI). Verification itself was proven separately: with the exported CA and the URL `https://localhost:9200` (a container sharing the network namespace of ES 8) `ca_file` works, no CA gives `UnknownIssuer`, the wrong CA gives `BadSignature`, and a manual `POST /api/connect {"url":"https://localhost:9200","ca_bundle":"es8"}` works while the same without `ca_bundle` fails.
- LDAPS: `APERIO_CONFIG=./aperio.docker-ldaps.toml docker compose ... --profile app --profile ldaps up -d app ldaps` runs a second glauth with TLS (certificate from `gen-certs.sh`, SAN `ldaps`) and the app with `url = "ldaps://ldaps:3894"` and `ca_file`. Verified: login succeeds, a wrong password is 401, and without `ca_file` the login is 503 `authentication backend unavailable` (`UnknownIssuer` in the log). LDAP `StartTLS` is not implemented (only `ldap://` and `ldaps://`).

### 3.2.1 Test stacks with ReadonlyREST

Two more real test stacks put the access control in the ReadonlyREST plugin instead of X-Pack security (`docker/ror/`), to prove that the application does not depend on one security product or one version:

| Stack | Elasticsearch | ReadonlyREST | URL |
|---|---|---|---|
| `ror8` | 8.15.1 | 1.59.0 | `https://localhost:9201` |
| `ror9` | 9.4.8 | 1.72.0 | `https://localhost:9202` |

Each is one node (1 GB heap, HTTPS with a self-signed certificate made at image build, the `fs` repository path `/usr/share/elasticsearch/backups` on a volume) on the **same host ports and with the same `elastic` / `changeme` account** as the native dev stack, so the real tests run unchanged. Test accounts (`docker/ror/readonlyrest.yml`, plain text on purpose): `elastic` / `changeme` (everything), `reader` / `secret` (reads and searches, no writes), `limited` / `secret` (indices `aplimited-*` only; cluster, node, ILM and snapshot actions are refused), `dataadmin` / `secret` (a data administrator: broad index actions on `apda-a-*` and `apda-b-*`, and of the cluster actions only `cluster:monitor/main`). ReadonlyREST answers a refused action with the status it uses for a wrong password (401 in 1.59, 403 in 1.72), which the application tells apart (`docs/CONFIGURATION.md` 4.8, `auth_check = "root"`). The application was verified with exactly these two version pairs on single nodes.

The plugin archives are not in the repository (`docker/ror/zips/` is git-ignored): download `readonlyrest-1.59.0_es8.15.1.zip` and `readonlyrest-1.72.0_es9.4.8.zip` from the vendor into it. The Dockerfile installs the plugin, applies the patch the plugin needs in the Elasticsearch libraries (`ror-tools patch`, checked with `verify`; the confirmation is given as an option or on stdin, depending on the plugin version), and enables HTTPS (`http.type: ssl_netty4`, the keystore settings must be in `elasticsearch.yml`; X-Pack security is switched off there too).

**Only one Elasticsearch cluster runs at a time** (the Docker VM has 11 GB): the native ES 8 and the native ES 9 are separate turns (`es8`, `es9`), as is every ReadonlyREST cluster; `native` starts both together and is not part of the normal sequence. `scripts/stack.sh` stops every other stack's Elasticsearch containers (containers and volumes stay) before it starts the wanted one and waits until it answers:

```bash
scripts/stack.sh ror8        # or ror9; builds the image on the first start
scripts/stack.sh es8         # the native ES 8 alone (https://localhost:9201)
scripts/stack.sh es9         # the native ES 9 alone (https://localhost:9202; needs a few minutes to allocate its shards)
scripts/stack.sh native      # both native clusters together (about 10 GB of the Docker VM; only for checks that need both)
scripts/stack.sh down        # stop every Elasticsearch container (ldap and app stay)
scripts/stack.sh status
scripts/real-matrix.sh [es8 es9 ror8 ror9] [ror8m ror9m] [native]   # the whole real test set, one stack (cluster) per turn, one result table; ends with no ES container running
```

`scripts/test-all-stacks.sh [--full] [--dry-run] [stack ...]` is the short pre-release gate: for `es8`, `es9`, `ror8`, `ror9` (plus `ror8m`, `ror9m` with `--full`, or the stacks named as arguments) it switches with `scripts/stack.sh`, waits until the stack is healthy, runs the real Playwright specs (`detail-real`, `overview-real`, `events`, `cluster-auth-real`, `real-screens`, with `scripts/e2e.sh --real --skip-build`, so build once before) and the real Rust tests (`cargo test -p ap-server --tests real_ -- --test-threads=1`), and prints one table of passed / failed / skipped per stack and suite. It never runs two stacks at once, stops at the first failure without switching again, and stops every Elasticsearch container at the end (it restores nothing). `--dry-run` prints the plan only. Logs are in `target/test-all-stacks/<stack>/`.

`scripts/real-matrix.sh` runs, per stack, the real Rust tests (`APERIO_REAL_STACK` is set for the messages) and the real Playwright specs (`scripts/e2e.sh --real`, including `real-screens`, which visits every screen), and prints rows = tests, columns = stacks. It takes `es8`, `es9`, `ror8`, `ror9`, `ror8m`, `ror9m` and `native`; its default is `es8 es9 ror8 ror9`, one cluster per turn, and every ES container is stopped at the end. A test or spec that needs the cluster that is not running (or something the stack does not have: several nodes or tiers, the `_security` API, an LDAP realm, the 1,000 `demo-*` indices) prints `SKIPPED: <reason>` and is shown as SKIP.

### 3.2.2 Multi-node ReadonlyREST stacks (two zones)

The two ReadonlyREST version pairs also exist as **10-node clusters that mirror a typical production layout** (`docker/ror/compose-multi.yaml`), so that everything which needs several nodes can be tested under ReadonlyREST: tier filters, role filters, provoked shard moves, the desired balance, ILM moves between tiers, the relocation views, restricted accounts on many nodes, and a whole zone going away.

| Stack | Elasticsearch | ReadonlyREST | URL (the coordinating node) |
|---|---|---|---|
| `ror8m` | 8.15.1 | 1.59.0 | `https://localhost:9201` |
| `ror9m` | 9.4.8 | 1.72.0 | `https://localhost:9202` |

Topology (the same for both):

| Node | Roles (`_cat/nodes`) | `zone` | Heap |
|---|---|---|---|
| `master-1` | master (`m`) | dc1 | 256 MB |
| `master-2` | master (`m`) | dc2 | 256 MB |
| `master-3` | master + voting-only (`mv`) | dc1 | 256 MB |
| `hot-1`, `hot-2` | `data_hot` + `data_content` (`hs`) | dc1, dc2 | 512 MB |
| `warm-1`, `warm-2` | `data_warm` (`w`) | dc1, dc2 | 512 MB |
| `cold-1`, `cold-2` | `data_cold` (`c`) | dc1, dc2 | 512 MB |
| `coord-1` | no roles (coordinating only, `-`), no zone | - | 384 MB |

The node attribute `zone` is `dc1` or `dc2`, with one node of every data tier in each zone, and `cluster.routing.allocation.awareness.attributes: zone` with forced awareness (`cluster.routing.allocation.awareness.force.zone.values: dc1,dc2`): every replica lands in the other zone than its primary. The transport between the nodes is plain (test data only); the plugin and its patch are on every node, with the same `readonlyrest.yml` and accounts as above. Only `coord-1` publishes the host port; the other nodes are internal. Not included: ingest-only, transform, ml and frozen nodes (memory; frozen needs a license that allows it). The cluster is seeded by `docker/ror/seed-multi.sh` (idempotent): 1,000 `demo-*` indices of one primary and one replica each with five small documents (995 in the default tier, `demo-warm-01..03` and `demo-cold-01..02` pinned by tier preference).

```bash
scripts/stack.sh ror8m          # or ror9m: stops every other stack, builds on the first start (the image of ror8/ror9 is reused),
                                # waits for 10 nodes and green, seeds, waits for green again (about 7 minutes the first time)
scripts/stack.sh status
scripts/stack.sh down           # stop every Elasticsearch container (volumes stay)
scripts/real-matrix.sh ror8m ror9m   # one stack after the other, ends with no Elasticsearch container running
```

**Memory** (measured on the 10.7 GB Docker VM, cluster green with the 1,000 seed indices, `docker stats`): the ten containers use about 9.6 GB together (masters about 0.79 GB, data nodes 1.0 to 1.1 GB, the coordinating node 0.9 GB) and the VM has about 0.6 GB left (`free`), so this is the largest stack the VM holds: nothing else Elasticsearch-sized may run next to it, and the heaps are set by `HEAP_MASTER`, `HEAP_DATA` and `HEAP_COORD` (see the header of the compose file) if a smaller VM needs a fallback (first smaller heaps, then one master instead of three).

The tests that need this shape (`crates/ap-server/tests/real_multinode.rs`, plus the capability-based tier checks in `real_ilm`, `real_filters` and `real_relocations`) decide by what the cluster reports (dedicated data tiers, a voting-only master, the `zone` attribute on every data node with two values), never by the stack name, and print `SKIPPED` elsewhere. They check: the two copies of every shard are in different zones (cluster and application), a provoked move into the zone of the other copy is refused by the awareness rule and a move within its own zone is accepted, active and planned moves stay inside their zone while 30 indices are pushed from hot to warm, the ILM move from hot to warm keeps the zone rule, the voting-only master shows as `mv` and matches the `master` role filter, the role filters of the tiers, the restricted accounts `reader` and `limited` on ten nodes, and, behind `APERIO_REAL_WRITE=1`, stopping the data nodes of `dc2` (the application shows yellow and the unassigned shards, the cluster recovers to green after they start again; the zone is always brought back).

### 3.2.3 Single sign-on test stack (Keycloak)

`docker/compose.oidc.yaml` starts a Keycloak 26 with a realm for the single sign-on login (CONFIGURATION 6.2) on `http://localhost:8180` (host port 8180 only; its own Docker network; it does not touch the dev stacks or the ports 9100, 9200, 9400):

```bash
docker compose -f docker/compose.oidc.yaml up -d
cargo build --release -p ap-server        # after `npm --prefix web run build`
target/release/ap-server --config docker/oidc/aperio.oidc.toml --insecure-cookies    # http://localhost:9110
docker compose -f docker/compose.oidc.yaml down
```

The realm `aperio` has the client `aperio` (secret `aperio-dev-secret`, PKCE `S256`, redirect URIs for `http://localhost:9110` and `http://localhost:9100`), the users `alice` and `bob` (password `secret`), and the group `aperio-admins` (alice only), which a mapper on the client puts into the `groups` claim of the ID token. `docker/oidc/aperio.oidc.toml` lets only that group in, so `bob` is refused with `not_in_allowed_groups`. Run Aperio on the host, as shown: the issuer is `http://localhost:8180/realms/aperio` for the browser, and Aperio must reach it under the same name (`KC_HOSTNAME` fixes the issuer; a container would need another name for Keycloak and would then see `issuer_mismatch`). The realm and the secret are test data only. Which identity providers the login was tried with is in CONFIGURATION 6.2.

### 3.3 Standalone binary

```bash
sha256sum -c dist/aperio-linux-x86_64.sha256
install -m 755 dist/aperio-linux-x86_64 /usr/local/bin/aperio
APERIO_SESSION_KEY=$(cat /etc/aperio/session_key) \
  aperio --config /etc/aperio/aperio.toml --listen 127.0.0.1:9000
```

The binary is static, so it runs on any x86_64 Linux kernel (`aperio-linux-arm64` is the same for arm64; on macOS use `aperio-macos-arm64` or `aperio-macos-x86_64` with `shasum -a 256 -c`). It needs a CA bundle at the usual place (`/etc/ssl/certs/ca-certificates.crt` and friends, or `SSL_CERT_FILE` / `SSL_CERT_DIR`) to trust public CAs; with only private CAs, `ca_file` / `ca_bundles` is enough. A minimal systemd unit:

```ini
[Service]
User=aperio
ExecStart=/usr/local/bin/aperio --config /etc/aperio/aperio.toml
EnvironmentFile=/etc/aperio/env        # APERIO_SESSION_KEY=...
Restart=on-failure
TimeoutStopSec=15
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
```

### 3.4 Command line

| Flag | Env | Meaning |
|---|---|---|
| `-c`, `--config <file>` | `APERIO_CONFIG` | TOML config (chapter 7 of `ARCHITECTURE.md`, annotated example in `config/aperio.example.toml`) |
| `--listen <addr>` | `APERIO_LISTEN` | overrides `server.listen` (default `0.0.0.0:9000`) |
| `--auth <ldap\|local\|proxy\|oidc\|none>` | `APERIO_AUTH` | application login provider (`local`, `proxy`, and `oidc` need their config sections, section 7.1 and 7.2 for the first two and CONFIGURATION 6 for `oidc`); `none` has no login screen (every cluster takes its own credentials), for a trial or a private machine |
| `--dev-auth` | `APERIO_DEV_AUTH` | accept any non-empty credentials; never on a reachable server |
| `--insecure-cookies` | `APERIO_INSECURE_COOKIES` | drop `Secure` from the cookie, honored only for a loopback listen address |
| `--debug [level]` | `APERIO_DEBUG` | the extended debug mode at start: `debug` (default) or `trace`; the variable also takes `0`/`off`. Events go to stderr, so `docker logs` shows them; `CONFIGURATION.md` 4.10 |
| `--healthcheck` | none | probe a running instance, section 9 |
| `--version`, `--help` | | |

### 3.5 Publishing the image and handing it to a colleague

```bash
scripts/build-linux.sh registry.example.com/team/aperio:0.9.0     # builds and tags the image
docker push registry.example.com/team/aperio:0.9.0                # after `docker login registry.example.com`
```

A colleague then needs Docker, a config file, and a session key. A minimal `aperio.toml` for one cluster whose users type their own Elasticsearch account (no LDAP):

```toml
[server]
session_key_file = "/run/secrets/session_key"

# No [auth] section: there is no application login and no LDAP is needed. Publish the port on
# 127.0.0.1 only, or put a TLS proxy in front.

[session]
idle_timeout = "24h"               # a sleeping laptop or tab does not log you out within a day
max_age = "7d"

[[clusters]]
id = "prod"
name = "Production"
url = "https://es.example.com:9200"
auth = "basic"
# auth_check = "root"              # ReadonlyREST or a proxy in front, no _security API
# ca_file = "/etc/aperio/certs/ca.pem"     # a private CA (mount the file)
# insecure = true                  # self-signed certificate, flagged in the UI
```

```bash
docker pull registry.example.com/team/aperio:0.9.0
openssl rand -base64 32 > session_key
docker run -d --name aperio --restart unless-stopped --read-only --cap-drop ALL --user 10001:10001 \
  -p 127.0.0.1:9000:9000 --stop-timeout 15 \
  -v "$PWD/aperio.toml:/etc/aperio/aperio.toml:ro" -v "$PWD/session_key:/run/secrets/session_key:ro" \
  registry.example.com/team/aperio:0.9.0
# open http://localhost:9000 and sign in to the cluster with your Elasticsearch account
```

Notes for the colleague: on a Linux host the mounted key file must be readable by user 10001 (or pass the key with `-e APERIO_SESSION_KEY=...` instead of a file); an Elasticsearch on the colleague's own machine is `https://host.docker.internal:9200` (section 3.1), and a cluster behind a tunnel needs the `extra_hosts` mapping of section 3.1; `auth_check = "root"` is only for clusters whose access control is not X-Pack (verifying the account with `GET /`); on a shared server consider the optional LDAP login (`provider = "ldap"`, CONFIGURATION 4.5 and 4.8) and put a TLS proxy in front (section 7). If the container exits at once, `docker logs aperio` names the config problem.

## 4. Environment variables

| Variable | Meaning |
|---|---|
| `APERIO_SESSION_KEY` | session key, base64 (also accepts URL-safe and unpadded base64), 32 bytes; takes precedence over `server.session_key_file` |
| `APERIO_CONFIG` | config file path; set to `/etc/aperio/aperio.toml` in the image |
| `APERIO_LISTEN` | listen address; not set in the image, so `server.listen` applies (an env value wins over the config file) |
| `APERIO_AUTH` | `ldap`, `local`, `proxy`, `oidc`, or `none`; optional, the default is `none` unless the config has an `[auth.ldap]` section (see 3.1) |
| `APERIO_OIDC_CLIENT_SECRET` | the client secret of the single sign-on login (CONFIGURATION 6.2); wins over `auth.oidc.client_secret_file` and `auth.oidc.client_secret` |
| `APERIO_DEV_AUTH` | `1`, `true`, `yes`, `on` (or `0`, `false`, `no`, `off`) |
| `APERIO_INSECURE_COOKIES` | same values |
| `APERIO_DEBUG` | `1`, `true`, `yes`, `on`, `debug`, `trace` switch the extended debug mode on at that level; `0`, `false`, `no`, `off` force it off. For troubleshooting a deployment (`docker run -e APERIO_DEBUG=1 ...`, then `docker logs`, or download the bundle from the Diagnostics screen); it records no credentials |
| `RUST_LOG` | log filter (`tracing` EnvFilter syntax); default `info,tower_http=warn`; logs go to stdout |
| `SSL_CERT_FILE`, `SSL_CERT_DIR` | alternative platform trust store location (read by `rustls-native-certs`) |

There is no variable for LDAP or cluster settings: those live in the TOML file. Passwords and cookies are never logged.

## 5. Session key

The key encrypts the session cookie and, through derived sub-keys, signs manual-connection tokens (`m.<token>`) and keys the per-user caches. Generate 32 random bytes:

```bash
openssl rand -base64 32                       # for APERIO_SESSION_KEY
openssl rand -out session_key 32              # raw 32-byte file for session_key_file
```

Accepted inputs: the environment variable (base64), or `session_key_file` containing either exactly 32 raw bytes or base64 text. A malformed key stops the start. Without any key a random one is generated at start with a warning: sessions then end at every restart and cannot be shared between replicas.

All replicas must use the same key. Treat it like a password (secret store, file mode 0400, not in the image or the repository).

Rotation: there is one key and no overlap. After you change it and restart, every existing cookie is rejected with 401 (verified), so all users land on the login screen and must sign in again, and all `m.<token>` manual connections become invalid (the UI re-creates them from the Connect screen). Nothing else is lost: there is no server-side session store. Rotate by changing the secret and restarting; with several replicas, do a rolling restart and expect users hitting an old replica to be logged out once when they switch replicas, or restart all at once for a clean cut. Rotate after any suspected leak and, as hygiene, once a year. A restart with the same key keeps sessions (verified).

Long sessions and sleeping tabs. A hidden or sleeping tab sends no requests, so the sliding idle window (`session.idle_timeout`, 30 minutes by default) is not renewed while the laptop sleeps; the first request after waking then ends in the sign-in screen (the app returns to the same page afterwards). Two settings cover it: a stable session key (above: with a random key every restart is a logout) and longer limits such as `idle_timeout = "24h"` and `max_age = "7d"` (`"never"` is possible; the trade-offs are in `CONFIGURATION.md` 4.3). If sessions end for no visible reason, the log shows why: `session cookie rejected reason=expired|idle_timeout|invalid`, or the warning about a random key at every start (`docker inspect -f '{{.State.StartedAt}}' aperio` shows whether the container restarted).

## 6. Config file, TLS trust, and credentials

Mount the TOML file read-only at `/etc/aperio/aperio.toml`. Everything it references must be mounted as well: `session_key_file`, `auth.ldap.ca_file`, each cluster's `ca_file`, and each `[[ca_bundles]] file`. CA bundles named in `[[ca_bundles]]` are read at startup, so a missing file stops the start with a clear message (verified); config changes need a restart.

Trust: public CAs come from the image's CA bundle. Private CAs: `ca_file` per cluster, `auth.ldap.ca_file` for LDAPS, `[[ca_bundles]]` for manually typed URLs. `insecure = true` disables verification for that cluster and is flagged in the UI. `safeguards.allow_insecure = false` forbids it everywhere. Plain `ldap://` sends passwords unencrypted (the app logs a warning at start); use `ldaps://` outside a lab.

Elasticsearch requests run under the user's own credentials, taken from the login. The app holds the password only inside the encrypted cookie.

## 7. Reverse proxy and ingress

Put the app behind a TLS-terminating proxy; it speaks plain http itself.

- **TLS and the cookie.** The session cookie is always `HttpOnly; SameSite=Strict; Secure` (behind a proxy the app cannot know the original scheme, so `Secure` is never dropped except with `--insecure-cookies` on a loopback listener). Browsers refuse to store a `Secure` cookie from a plain http origin except on `localhost`/`127.0.0.1` in Chrome and Firefox (Safari is stricter), so users must reach the app over `https://` (otherwise sign-in works but every following request is 401 `cluster_unauthenticated`; see [GETTING-STARTED.md](GETTING-STARTED.md) section 6). `scripts/aperio-setup.sh` sets up such a proxy.
- **Forwarded headers and `server.trusted_proxies`.** The app believes `X-Forwarded-For`, `X-Forwarded-Proto`, `X-Forwarded-Host`, and `Forwarded` only from a TCP peer listed in `server.trusted_proxies` (IP addresses and CIDR ranges; the peer address decides, never a header). Without the list (the default) they are ignored: the client address is the proxy's, and no HSTS is sent. With the proxy listed, the effective client address (the first one from the right that is not itself a trusted proxy) feeds the login throttle and the debug events, and `X-Forwarded-Proto: https` makes the request count as https: `Strict-Transport-Security: max-age=31536000` (set `server.hsts_max_age_secs`, or `server.hsts = false` to switch it off; before 0.9.0 it was off unless `server.hsts = true`). Make the proxy overwrite these headers on every request, and list every hop that connects to the app. Behind such a proxy plain http to the app keeps working as before; keep the app's port reachable only from the proxy.
- **Single sign-on behind the proxy.** Set `auth.oidc.external_url` to the address of the browser's address bar (with the sub-path, if any) and register `<external_url>/api/auth/oidc/callback` at the identity provider. Without it Aperio derives the address from the request: the scheme and host that a proxy listed in `server.trusted_proxies` reports (`X-Forwarded-Proto`, `X-Forwarded-Host`), else the `Host` header, so list the proxy and let it send them (the nginx example below sends `Host` and `X-Forwarded-Proto`; add `X-Forwarded-Host` when the `Host` it passes on differs); a warning at start says when it is not set. The cookie of a sign-in in progress is `SameSite=Lax` and limited to `<prefix>/api/auth/oidc/`, the session cookie stays `Strict` (CONFIGURATION 6.2).
- **SSE and streaming responses.** The event stream (`/api/c/<id>/events`) and the NDJSON progress of bulk operations must not be buffered. The app already sends `X-Accel-Buffering: no` and `Cache-Control: no-store` on them, which nginx honors per response, but set it explicitly anyway. The server sends a keepalive comment every 15 s, so any idle timeout longer than that (for example 60 s) keeps the stream open; a proxy that closes idle upstream connections earlier makes the browser reconnect with `Last-Event-ID` and costs a refresh. Use a read timeout of at least several minutes (an hour is fine).
- **Compression.** The app gzips/zstd-compresses API answers except SSE and NDJSON, and serves its web files precompressed with Brotli (`Content-Encoding: br`, `Vary: Accept-Encoding`; plain bytes for clients without Brotli); do not compress again at the proxy for `text/event-stream`.
- **Limits.** `axum` sets no header read timeout, so the proxy should apply client timeouts and connection limits (ARCHITECTURE chapter 8, review finding 15). Request bodies are small (8 KiB for login and connect, up to 8 MiB for the JSON of templates and create index, 10 MiB for the console, whose limit is configurable); the console envelope is twice `console.max_request_bytes` plus 8 KiB (about 20 MiB by default), so the example sets `client_max_body_size 32m`; raise it with that setting.
- **Several replicas.** Same session key everywhere; no sticky sessions needed, but each replica keeps its own snapshot cache (so with sticky routing the load on ES is lower).

nginx (verified through to a sub-path app, SSE events arrived unbuffered, HSTS header present when the proxy address is in `server.trusted_proxies`):

```nginx
server {
    listen 443 ssl;
    http2 on;
    server_name ap.example.com;
    ssl_certificate     /etc/nginx/tls/ap.crt;
    ssl_certificate_key /etc/nginx/tls/ap.key;

    location / {                                  # or "location /aperio/" for a sub-path
        proxy_pass http://aperio:9000;        # NO URI part: pass the path through unchanged
        proxy_http_version 1.1;
        proxy_set_header Connection "";           # keep-alive to the upstream
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_buffering off;                      # SSE and NDJSON
        proxy_cache off;
        proxy_read_timeout 1h;
        proxy_send_timeout 1h;
        client_max_body_size 32m;
    }
}
```

Generic checklist for any proxy (Caddy, Traefik, HAProxy, cloud load balancers, Kubernetes ingress): terminate TLS; forward to `http://<app>:9000` without rewriting the path (with a sub-path, do NOT strip the prefix, the app serves under it); set `X-Forwarded-Proto`; disable response buffering; idle/read timeout above 15 s, ideally an hour; HTTP/1.1 to the upstream; websocket upgrade is not needed. For ingress-nginx the equivalents are the annotations `nginx.ingress.kubernetes.io/proxy-buffering: "off"` and `nginx.ingress.kubernetes.io/proxy-read-timeout: "3600"` (the Helm chart in section 12 sets the same ones in its examples, and the generated nginx configuration of the kind run showed `proxy_buffering off` and the 3600 s timeouts). Probes: `GET <base_path>healthz` (plain http, 200 with `{"status":"ok"}`).

### 7.1 Own TLS, without a proxy

For a small setup that has no proxy, the server can serve https itself: `server.tls_cert_file` (PEM chain, leaf first) and `server.tls_key_file` (PEM key, no passphrase, `chmod 600`). Both are checked at start; `kill -HUP <pid>` (or `docker kill -s HUP <container>`) re-reads them for new connections, so a renewed certificate needs no restart, and a bad pair on reload is logged while the old certificate stays. The cookie is `Secure` and HSTS is sent. `aperio --healthcheck` (the image `HEALTHCHECK`) probes over TLS and does not verify the certificate. Only rustls, TLS 1.2 and 1.3, HTTP/1.1; there is no ACME client (use a proxy such as Caddy for automatic certificates). See `config/aperio.example.toml`.

### 7.2 Login by the proxy (`auth.provider = "proxy"`)

An authenticating proxy (oauth2-proxy, Authelia, nginx `auth_request`, an ingress with external auth) passes the signed-in user in a header and Aperio takes that as the application login: no login screen, no password, no session cookie (the identity is read from the headers of every request).

```toml
[auth]
provider = "proxy"

[auth.proxy]
trusted_proxies = ["10.0.0.5"]       # required: the address that connects to Aperio
user_header = "X-Forwarded-User"
logout_url = "/oauth2/sign_out"      # optional

[[clusters]]
id = "prod"
name = "Production"
url = "https://es-prod.example.com:9200"
auth = "basic"                       # an account typed per cluster; "login" is refused (no password to forward)
```

Security rules that make this safe, and that you must keep: Aperio believes the header only from a TCP peer in `trusted_proxies` and removes it from every other request; nothing else may reach the port (firewall, network policy, `listen = "127.0.0.1:9000"`, a compose network without a published port); and the proxy must **overwrite** the user header (not append, and never copy one from the client), for example `proxy_set_header X-Forwarded-User $user;` in nginx, which replaces any value the client sent. With nginx `auth_request`, the `auth_request_set $user $upstream_http_x_auth_request_user;` pattern of oauth2-proxy gives the variable. `docker/compose.proxy-login.yaml` is a ready sample (nginx in front of the app on host port 9180, a static account check standing in for the identity provider); it has been written but **not yet run against a real nginx**, so treat it as a starting point.

### 7.3 Local accounts (`auth.provider = "local"`)

For a few people, with no directory or proxy: accounts in the config file, hashes made by `aperio hash-password` (Argon2id; it asks for the password twice without echo, or reads a single line from a pipe: `printf '%s\n' "$PASSWORD" | aperio hash-password`). Failed logins are throttled in memory (5 per user name and 20 per client address in 5 minutes, per replica, so with several replicas the effective limit is that many times higher). There is no UI to change a password and no lockout beyond the throttle, no MFA; edit the file and restart. Clusters must be `basic` or `none`. See CONFIGURATION 4.5.2.

### 7.4 A cluster that requires a client certificate

`clusters[].client_cert_file` and `client_key_file` (PEM, no passphrase) make Aperio present a client certificate to that cluster (`xpack.security.http.ssl.client_authentication: required`, usually with a PKI realm). Mount both files read-only in the container, readable by user 10001; the key warns at start when group or others can read it. Typed URLs never get one. Aperio reads the validity dates of the certificate itself (Elasticsearch 8.19 answers an expired and an untrusted client certificate with the same TLS alert): an expired or not yet valid certificate logs a warning at start (dates only), and the connection test names it as `client_cert_expired` or `client_cert_not_yet_valid` with the `notAfter` or `notBefore` date. To try it, `docker/gen-pki-certs.sh` makes test certificates (a trusted client certificate, one from an unknown CA, an expired one), `docker/compose.pki.yaml` describes a single Elasticsearch 8 on port 9204 with `client_authentication: required` and a PKI realm, `docker/setup-pki.sh` maps the certificate to a role, and `docker/aperio.docker-pki.toml` has clusters for each certificate. Only the certificate script and the Aperio file have been run (the certificates verify with `openssl`, and Aperio starts with the good pair and refuses a mismatched one); the compose file and the realm settings have **not yet been run against a live Elasticsearch**.

## 8. Sub-path hosting (`base_path`)

`[server] base_path = "/aperio/"` (must start and end with `/`). Verified end to end with the image in Chrome (login, connect screen, cluster overview, live event stream) and with curl:

- the SPA's assets are relative (`./assets/...`) and the API base comes from `document.baseURI`, so everything resolves under the prefix; the router is hash based (`#/c/<cluster>/...`), so no deep links need server support;
- `/aperio` answers a 308 redirect to `/aperio/`; `/aperio/healthz` and `/aperio/api/...` work; paths outside the prefix, including `/healthz` and `/assets/...`, are 404, so liveness probes must use the prefixed path;
- the session cookie gets `Path=/aperio/`, so several apps on one host name do not share it;
- `--healthcheck` honors `base_path`.

The proxy must forward the full path (`/aperio/...`) unchanged.

## 9. Healthcheck and graceful shutdown

`aperio --healthcheck` issues `GET http://127.0.0.1:<port><base_path>healthz` (https with the certificate not verified when `server.tls_cert_file` is set) with a 2 s budget and exits 0 only for HTTP 200 with `{"status":"ok"}`. Port and base path come from `--listen` / `APERIO_LISTEN` / the config (`APERIO_CONFIG`), so the image `HEALTHCHECK` (every 15 s, 3 s timeout, 10 s start period, 3 retries) needs no shell. The probe does not touch Elasticsearch or LDAP: it says the process serves requests, not that the clusters are reachable.

On SIGTERM or Ctrl-C (`docker stop`) the server stops accepting connections, closes every event stream, lets running requests finish, lets a bulk operation stop after its running batches, and exits after at most 10 s even if a request is stuck. Verified: `docker stop` with an open event stream took 0.14 s and exit code 0. Set the stop grace period above 10 s (`--stop-timeout 15`, `stop_grace_period: 15s`, systemd `TimeoutStopSec=15`) so the supervisor never needs SIGKILL. Clients reconnect to the replacement process, notice the new epoch, and reload.

## 10. Sizing and security notes

Measured container memory (`docker stats`, image run under amd64 emulation on an Apple Silicon Mac, mimalloc, mock ES with 50,000 indices and 200 nodes on the host, one logged-in user): 16 MiB idle, 41 MiB after the first snapshot refresh, 46 MiB after a few refreshes with one open event stream. Earlier measurements on macOS arm64 (system allocator): 115 MB RSS after the first request (`ARCHITECTURE.md` 5.12), and about 135 to 245 MB RSS for 50,000 indices per snapshot in the stage 1 mock runs. The first snapshot of a 50,000-index cluster took about 2.3 s to appear through the emulated container. Rule of thumb (an estimate, not a measurement): snapshots are cached per user and cluster, so plan 50 to 100 MB per concurrently active user for a 50,000-index cluster, a 256 MB base, and set the container limit accordingly (for example 1 GiB for about ten simultaneous users). Every user costs one snapshot; snapshots are never shared between users (ARCHITECTURE 3.3). CPU use is low and bursty (parsing a snapshot on the blocking pool); one to two cores are plenty. The load on Elasticsearch is governed by `cache.refresh_interval` (10 s default, and a refresh never starts sooner than twice the duration of the previous one) and `cache.max_inflight_per_cluster` (4). Tune the refresh interval up for very large production clusters.

Security notes:

- The image has no shell and no package manager; the app writes nothing, so a read-only root filesystem works (`--read-only`, no tmpfs needed). Run non-root with all capabilities dropped; it listens on an unprivileged port.
- Keep `--dev-auth` out of every real configuration; it accepts any credentials and the app prints a warning at start.
- The session key, LDAP URL with `ldaps://`, and CA files are the sensitive inputs; mount them read-only.
- Responses carry a strict CSP, `X-Frame-Options: DENY`, `nosniff`, `Referrer-Policy: same-origin` and related headers (ARCHITECTURE 8). Mutating requests need `X-Requested-With: aperio` plus the `SameSite=Strict` cookie.
- Restrict manual URLs for production: `safeguards.allow_custom_urls = false`, or `custom_url_allowlist`, and `allow_insecure = false`. The default is permissive on purpose.
- Publish the container port on a private interface or only to the proxy, not to the Internet.

### 10.1 Restricted accounts: what each screen needs

Accounts do not have to be administrators. The application runs every request as the signed-in account and shows what that account may see (ARCHITECTURE 5.24 and 5.25); this table says what each screen needs, for native Elasticsearch security and for ReadonlyREST. A control the account may not use is shown disabled with this information; a read that is refused shows a panel with the path, Elasticsearch's words, and the privilege. Nothing here is a setting of aperio: it is what to grant in Elasticsearch or in `readonlyrest.yml`.

| Screen or function | Native privilege | ReadonlyREST action |
|---|---|---|
| Signing in | any account (`GET /_security/_authenticate`); with `auth_check = "root"`, `GET /` needs the cluster privilege `monitor` (or `_security/_authenticate` answers) | `cluster:monitor/main` |
| Summary strip, Indices, Overview, Nodes (names and counts) | cluster `monitor`, plus index `view_index_metadata` or `monitor` on the indices to list (`_cat/indices`, `_cat/shards`, `_cat/nodes` need `cluster:monitor/state`) | `cluster:monitor/state`, `indices:monitor/*` |
| Cluster health, node totals, node capacity (heap, RAM, CPU, disk), node detail | cluster `monitor` (`_cluster/health`, `_nodes/stats`) | `cluster:monitor/health`, `cluster:monitor/nodes/*` |
| Index detail by name (settings, mappings, stats, aliases, ILM state) | index `view_index_metadata` (settings, mappings, aliases), `monitor` (stats); the shards section needs `_cat/shards` (cluster `monitor`) | `indices:admin/get`, `indices:admin/mappings/get*`, `indices:monitor/*`, `indices:admin/aliases/get` |
| Index operations: open, close | index `manage` | `indices:admin/open`, `indices:admin/close` |
| Delete index | index `delete_index` (or `manage`) | `indices:admin/delete` |
| Refresh, flush, force merge, clear cache | index `manage` (or `maintenance`) | `indices:admin/refresh*`, `indices:admin/flush*`, `indices:admin/forcemerge`, `indices:admin/cache/clear` |
| Index settings editing, replicas | index `manage` | `indices:admin/settings/update` |
| Create index | index `create_index` on the name | `indices:admin/create` |
| Aliases (list; add, edit, remove, move) | index `view_index_metadata`; writes index `manage` on every index touched | `indices:admin/aliases/get`; `indices:admin/aliases` |
| Analysis | index `read` or `view_index_metadata` for an index analyzer; the cluster-level analyzer test needs cluster `monitor` (`cluster:admin/analyze`) | `indices:admin/analyze` |
| Relocating (active moves, planned moves, explain) | cluster `monitor` (`_cat/recovery` also works with index `monitor`) | `cluster:monitor/*`, `indices:monitor/recovery` |
| Planned moves: why a move has not started | cluster `monitor` | `cluster:monitor/allocation/explain` |
| Allocation screen | cluster `monitor` and index `monitor` (`_cluster/allocation/explain`, the snapshot reads); the shards the master wants to move also need cluster `manage` (`_internal/desired_balance`), and without it only unassigned shards are listed | `cluster:monitor/allocation/explain`, `cluster:monitor/health`, `cluster:monitor/state`, `indices:monitor/settings/get`, `indices:monitor/stats`; for the moves `cluster:admin/desired_balance/get` |
| Network traffic per node, Disk full in | cluster `monitor` (`_nodes/stats/transport`, `http`, `fs`) | `cluster:monitor/nodes/stats` |
| Running force merges | cluster `monitor` and index `monitor` (`_tasks`, `_stats`) | `cluster:monitor/tasks/lists`, `indices:monitor/stats` |
| Test connection | none for the name, connection, TLS, and HTTP stages; cluster `monitor` for the identity and the minimal read | `cluster:monitor/main`, `cluster:monitor/health` |
| Relocating limits, Settings editing, allocation, shard relocation | cluster `manage` | `cluster:admin/settings/update`, `cluster:admin/reroute` |
| Cat (each API) | cluster `monitor` for most; the API's own privilege for the others | `cluster:monitor/*`, `indices:monitor/*` |
| Settings (read) | cluster `monitor` | `cluster:monitor/settings` |
| Templates (read; create, edit, delete) | cluster `monitor`; `manage_index_templates` | `indices:admin/index_template/get`; `.../put`, `.../delete` |
| ILM (read; policies and Start/Stop; per index Retry, Move, Remove, Assign) | `read_ilm`; `manage_ilm`; index `manage_ilm` (Assign also index `manage`) | `cluster:admin/ilm/get`; `cluster:admin/ilm/*`; `indices:admin/ilm/*` |
| Snapshots (read; create; delete and restore; repository changes) | `monitor_snapshot`; `create_snapshot`; `manage`; `manage` | `cluster:admin/repository/get`, `cluster:admin/snapshot/get`; `.../snapshot/create`; `.../snapshot/delete`, `.../snapshot/restore`; `cluster:admin/repository/*` |
| REST console | whatever the request needs; the console is never disabled | the action of the request |
| Events | the same reads as the summary (the stream still opens, with nothing to report, when they are refused) | |

**What works with index rights only** (no cluster privilege at all; the role `apda_a` of the real tests: `read`, `view_index_metadata`, `monitor`, `manage`, `create_index`, `delete_index`, `write` on `apda-a-*` and `apda-b-*`): the account signs in (`_security/_authenticate`); every list that comes from `_cat` is refused (they need `cluster:monitor/state`), so the Indices, Overview and Nodes screens explain it (Indices offers "Open an index by its name"); an index opens by name and shows its settings, mappings, stats and aliases; index operations, Create index and aliases work on the visible prefixes and are greyed out for names outside them; Templates, ILM, Snapshots, Settings and Relocating limits are greyed out or explain the refusal; the REST console works. Adding the cluster privilege `monitor` (the role `apda_b`) turns on the lists (only the indices the account may see are listed, the strip says "Counts for the indices you can see"), the nodes, the health, the cluster settings and templates (read), and Relocating (read).

**ReadonlyREST.** A rule that lists `actions` refuses everything else, so grant `cluster:monitor/main` for the sign-in at least, and the `cluster:monitor/*` actions of the screens the account should have. A refused action is answered with 401 (1.59) or 403 (1.72); with `auth_check = "root"` the application tells that from wrong credentials (CONFIGURATION 4.8). There is no `_security/user/_has_privileges`, so nothing is greyed out in advance: a control is disabled after the first refusal in the browser session, with Elasticsearch's own reason. The rule `dataadmin` of `docker/ror/readonlyrest.yml` is the test account: indices `apda-a-*` and `apda-b-*` with `indices:data/read/*`, `indices:data/write/*`, `indices:admin/*` and `indices:monitor/*`, and of the cluster actions only `cluster:monitor/main`. Measured on ReadonlyREST 1.59 (ES 8.15.1): `_cat/indices` answers for such an account (ReadonlyREST filters the list to its two prefixes itself), while `_cat/shards`, `_cat/nodes` and `_cluster/health` are refused with 401; the application then lists the account's indices, derives the health from them (labeled), and shows an explanatory panel on the Overview (which needs the shard list) and on Nodes.

## 11. Known limits

- `auth.ldap.user_dn_template` is one template, while an LDAP tree with users in different OUs (glauth groups, many AD layouts) needs several candidates; ES's own realm accepts a list. On Active Directory a UPN template (`{username}@example.com`) avoids the problem (CONFIGURATION section 6; the form is covered by a unit test, a bind against a real AD has not been tried).
- LDAP StartTLS is not available; use `ldaps://`.
- A client certificate key with a passphrase is not supported (decrypt it first), a changed client certificate needs a restart, and a typed URL never gets a client certificate.
- Local accounts have no password change in the UI and no MFA; the login throttle is in memory per replica. The proxy login trusts the proxy completely: whoever can send a request from a trusted address can be anyone.
- Builds are not bit-reproducible until `rust-embed` gets `deterministic-timestamps` (section 2).
- The Linux x86_64 binary and image have been run under QEMU emulation on an Apple Silicon Mac.
- Windows is not a target. The Linux arm64, macOS arm64, and macOS x86_64 builds are made and started only by the release workflow on GitHub; they have not been run by hand from this repository's tooling.

## 12. Kubernetes and Argo CD

The Helm chart is in `charts/aperio` (values reference: `charts/aperio/README.md`), Argo CD examples in `deploy/argocd/`. **Tested in kind only** (kind v0.33.0, Kubernetes v1.37.0, macOS arm64): the chart passed `helm lint --strict` and `helm template | kubeconform -strict` (kubeconform v0.6.7) with Helm 4.3.2, both with the defaults and with `charts/aperio/ci/full-values.yaml`, and was installed by Argo CD v3.6.4; the running pod loaded the rendered `aperio.toml` (`GET /api/clusters` listed the configured cluster) and answered `GET /healthz` with an unreachable Elasticsearch host configured. The `chart` workflow (`.github/workflows/chart.yml`) runs the same lint, template, and kubeconform commands on pull requests that touch the chart. The private OCI registry route (`application-registry.yaml` and the private registry section of `deploy/argocd/README.md`) was run in kind with Argo CD v3.6.4 and Harbor 2.15.4 (chart 1.19.4) behind a private CA: chart and image pushed to a private project, node trust, repository and CA registered in Argo CD (manifests and CLI), install, a chart upgrade, and the failure symptoms listed there; that README's "What was verified" section has the details and the Harbor registry substitution made for the arm64 machine. The run used kind with containerd 2.3.4 on an arm64 host.

What the chart does:

- One Deployment (1 replica by default, raised with `replicaCount`; each replica keeps its own in-memory snapshot cache of every cluster, and all replicas must share the session key, which the Secret guarantees). The pod runs as uid/gid 10001 like the image, with a read-only root filesystem, all capabilities dropped, `RuntimeDefault` seccomp, and no service account token. Liveness and readiness probes call `GET <base_path>healthz` (section 9), which does not depend on Elasticsearch or LDAP. The termination grace period is 15 s (section 9).
- The ConfigMap holds `aperio.toml`, rendered from the `config` values with exactly the keys of `CONFIGURATION.md`, mounted read-only at `/etc/aperio/config/`. A changed ConfigMap rolls the pods.
- The session key is `APERIO_SESSION_KEY` from a Secret (section 5). There is no default key: use `secret.existingSecret` (required with Argo CD, whose offline rendering cannot use Helm `lookup`), or let a plain `helm install` generate one and keep it across upgrades (under Argo CD the generated key changed on every refresh). LDAP login is a bind as the typed user, so there is no LDAP password to store.
- Single sign-on: `config.auth.provider: oidc` with the keys of `[auth.oidc]` under `config.auth.oidc` (`CONFIGURATION.md` 4.5 and 6.2). The client secret is not written to the ConfigMap: it comes from `secret.oidc.existingSecret` (key `secret.oidc.existingSecretKey`) or `secret.oidc.clientSecret` (stored in the Secret `<release>-oidc`) and reaches the pod as `APERIO_OIDC_CLIENT_SECRET`. A private CA of the provider is mounted with `extraCA` and named in `config.auth.oidc.ca_file`. The render stops without issuer, client id, or secret, and when a cluster has `auth: login`. Checked by rendering `charts/aperio/ci/oidc-values.yaml` (`helm lint --strict`, `kubeconform -strict`) and loading the rendered `aperio.toml` with the app's own configuration parser; not yet run in a cluster against a real provider.
- Private CAs: mount a Secret (`extraCA.secretName`, tested) or a ConfigMap (`extraCA.configMapName`, rendered only) and point `ca_file` / `[[ca_bundles]]` at `/etc/aperio/ca/<file>`.
- Optional Ingress (https is required because of the Secure cookie; add the unbuffered-SSE annotations of section 7; the Ingress with the annotations was applied by Argo CD), PodDisruptionBudget, and NetworkPolicy (the last two were rendered and passed kubeconform). There is no ServiceMonitor because Aperio exposes no Prometheus metrics.

```bash
kubectl create namespace aperio
kubectl -n aperio create secret generic aperio-session --from-literal=session-key="$(openssl rand -base64 32)"
helm install aperio charts/aperio -n aperio -f my-values.yaml --set secret.existingSecret=aperio-session
```

Releases: a tag `vX.Y.Z` also pushes (as defined in `.github/workflows/chart.yml`) the chart as an OCI artifact to `ghcr.io/<owner>/charts/aperio` with chart version and app version both `X.Y.Z`. The image tag defaults to the app version (`radan16/aperio:<appVersion>`). The Argo CD `Application` examples (Git source, OCI source) and the `ApplicationSet` are in `deploy/argocd/`, with notes on sealed-secrets and external-secrets in its README. Without access to GitHub (a private repository), push the packaged chart to a project of a private OCI registry (tested with Harbor) and use `application-registry.yaml`; the steps are in that README. Keep the chart (`<project>/charts/aperio`) and the image (`<project>/aperio`) in different repositories, or the second push overwrites the first. With a private CA, helm (`--ca-file`), the Docker daemon (`/etc/docker/certs.d/<host>/ca.crt`), the Kubernetes nodes (containerd 2.3.4: `/etc/containerd/certs.d/<host>/ca.crt`, optionally with a `hosts.toml`), and Argo CD (`argocd-tls-certs-cm`) must each trust it. Argo CD renders the chart offline, so without `secret.existingSecret` the generated session key changes on every refresh (verified); always point it at a Secret you manage.
