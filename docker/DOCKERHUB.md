<p align="center"><img src="https://raw.githubusercontent.com/radanliska/aperio/main/docs/branding/logo-wordmark-on-light.png" alt="Aperio" width="320"></p>

# Aperio

**Aperio is a web admin UI for Elasticsearch 8.x and 9.x. It is not just a replacement for Cerebro: it has a great many features Cerebro never had, and it goes much further and much deeper into what you need to see and do on a large cluster.**

It is built to stay fast on big clusters (measured on 50,000 indices, 329,000 shards, and 200 nodes) and to need nothing else: one small Docker image, no database, no other service.

## What you get

- **Overview** with a shard grid and a density map for thousands of indices (colored by shard state, stored size, or indexing rate), node and index lists with server-side sorting, filtering, and paging.
- **Monitor:** Health check (26 read-only checks), Performance (thread pools, running tasks with a confirmed cancel, master queue, indexing pressure, hot threads), Rates and Hot spots, Search analysis (live query shapes, a profiling inspector, slow-log grouping), and Relocating shards with estimated times.
- **Tools:** Force merge advisor, Capacity planner (analysis only), Analysis, and a Cat browser for the 21 read-only `_cat` APIs.
- **Data:** indices with bulk operations on a whole filter and staged edits with a reviewed diff, aliases, templates, ILM (policies, retention and usage, what-if), data streams, snapshots and restore, create index, and a REST console with examples. Index and cluster settings show the source of every value.
- A cluster switcher in the top bar. Each browser tab is signed in to one cluster; a tab opened from it takes over that sign-in for the same cluster only.
- Accounts with few privileges get a partial view, and a refused request says which Elasticsearch privilege (or ReadonlyREST action) to ask for.
- **Sign-in:** straight into the cluster with an Elasticsearch account (the default; no LDAP and no login to Aperio itself), or optionally through LDAP or Active Directory first. Requests to Elasticsearch run under the signed-in user's own account, so Elasticsearch enforces the permissions.

## Tags

Three kinds of tags are kept: `latest`, the current version, and the one before it, for example `0.8.0` and `0.7.1`. Pin the version in production.

## Run it

The shortest start, for a trial (no configuration file; every cluster asks for its own Elasticsearch account):

```
docker run --rm --name aperio --read-only --cap-drop ALL --user 10001:10001 \
  --add-host host.docker.internal:host-gateway \
  -p 127.0.0.1:9000:9000 radan16/aperio:0.8.0
```

Open http://localhost:9000, type the URL of your Elasticsearch (an Elasticsearch on the machine running Docker is `https://host.docker.internal:9200`; the `--add-host` option makes that name work on Linux too), and sign in with an Elasticsearch account. If the cluster uses a self-signed certificate, tick "Do not verify the TLS certificate" or give Aperio the CA. Without a session key a random one is made at each start, so sign-ins end when the container restarts.

With a configuration file and a stable session key:

```
cat > aperio.toml <<'EOF'
[server]
session_key_file = "/run/secrets/session_key"

[[clusters]]
id = "prod"
name = "Production"
url = "https://es.example.com:9200"
auth = "basic"
EOF
openssl rand -base64 32 > session_key
docker run -d --name aperio -p 127.0.0.1:9000:9000 \
  -v $PWD/aperio.toml:/etc/aperio/aperio.toml:ro \
  -v $PWD/session_key:/run/secrets/session_key:ro \
  radan16/aperio:0.8.0
```

The container listens on port 9000 and reads `/etc/aperio/aperio.toml` (`APERIO_CONFIG`). The session key can also be passed as `-e APERIO_SESSION_KEY=...` (base64, 32 bytes). The image runs as user 10001 (the mounted files must be readable by it) and works with `--read-only --cap-drop ALL`. Sign-ins are kept in `Secure` cookies, which browsers accept over plain http on `localhost` only, so for any other host name put HTTPS in front (the setup script and compose file are in the getting-started guide).

An LDAP or Active Directory login in front of Aperio is optional and configured in the file (`[auth]` and `[auth.ldap]`); see the configuration reference linked below.

Kubernetes: a Helm chart is in https://github.com/radanliska/aperio/tree/main/charts/aperio. It was installed and run in a local kind cluster, and the Argo CD route with a private registry (Harbor) was run in kind too (https://github.com/radanliska/aperio/blob/main/deploy/argocd/README.md); other clusters are not tested.

## Links

- Web site: https://radanliska.github.io/aperio/
- Source and documentation: https://github.com/radanliska/aperio
- Questions and ideas: https://github.com/radanliska/aperio/discussions
- Bugs: https://github.com/radanliska/aperio/issues
- Getting started: https://github.com/radanliska/aperio/blob/main/docs/GETTING-STARTED.md
- Configuration reference: https://github.com/radanliska/aperio/blob/main/docs/CONFIGURATION.md
- Linux x86_64 image. Elasticsearch 8.x and 9.x.
- License: PolyForm Noncommercial 1.0.0; commercial licenses are described in `COMMERCIAL.md` in the repository (https://github.com/radanliska/aperio/blob/main/COMMERCIAL.md).
