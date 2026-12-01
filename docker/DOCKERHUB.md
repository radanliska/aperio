# Aperio

**Aperio is a web admin UI for Elasticsearch 8.x and 9.x. It is not just a replacement for Cerebro: it has a great many features Cerebro never had, and it goes much further and much deeper into what you need to see and do on a large cluster.**

It is built to stay fast on big clusters (measured on 50,000 indices, 329,000 shards, and 200 nodes) and to need nothing else: one small Docker image, no database, no other service.

## What you get

- Overview with a shard grid and a density map for thousands of indices, node and index lists with server-side sorting, filtering, and paging.
- Bulk operations on a whole filter, and staged edits with a reviewed diff before anything is written.
- Index and cluster settings with the source of every value, templates, aliases, snapshots and restore, a REST console with examples.
- ILM: policies with retention and usage, indices, a what-if of a policy, and assigning a policy to indices or data streams.
- Data Streams, with sizes and assignment of indices.
- Capacity planner (analysis only): moving data between tiers, ILM what-if, and switching a selection to another policy.
- Nodes with shard counts, disk watermarks, and a list of the indices and shards on a node; relocating shards with estimated times.
- Sign-in straight into the cluster with an Elasticsearch account (the default; no LDAP needed), or optionally through LDAP or Active Directory first; requests to Elasticsearch run under the signed-in user's own account.

## Tags

Only two tags are published: `latest` and the version, for example `0.4.0`. Pin the version in production.

## Run it

```
docker run -d --name aperio -p 9000:9000 \
  -v $PWD/aperio.toml:/etc/aperio/aperio.toml:ro \
  -v $PWD/session_key:/run/secrets/session_key:ro \
  radan16/aperio:0.4.0
```

The configuration lists your clusters (`aperio.toml`), the session key is a file made with `openssl rand -base64 32 > session_key` (readable by uid 10001). The image runs as a non-root user and works with a read-only root filesystem. For HTTPS in front of it, use the compose file and the setup script described in the getting-started guide.

## Links

- Source, documentation, and the getting-started guide: https://github.com/radanliska/aperio
- Linux x86_64 image. Elasticsearch 8.x and 9.x.
- License: PolyForm Noncommercial 1.0.0; commercial licenses are described in `COMMERCIAL.md` in the repository.
