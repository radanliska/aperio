#!/usr/bin/env bash
# Verifies the REST console catalog (web/src/lib/consolecatalog.json, generated from the
# Elasticsearch specification by scripts/gen-console-catalog.mjs) against a RUNNING cluster, and
# prints the entries that fail. Run it once against Elasticsearch 8 and once against 9: an entry
# the catalog tags for that major (or both) that the cluster does not know is a FAIL; an entry the
# catalog tags "8 only" or "9 only" that the other major accepts is a MASK mismatch.
#
#   ES_URL=https://localhost:9201 ES_USER=elastic ES_PASSWORD=changeme INSECURE=1 \
#     scripts/verify-console-catalog.sh
#
# Variables
#   ES_URL            base URL of the cluster (required)
#   ES_USER, ES_PASSWORD   basic authentication, or ES_API_KEY (the encoded key)
#   INSECURE=1        accept a self-signed certificate (like curl --insecure)
#   RESTART_CMD       a command that brings the cluster back when a probe makes it exit (an Elasticsearch bug seen
#                     on 8.19.12 with a null value in a script query), e.g. "scripts/stack.sh es8". Such probes are
#                     listed as CRASH and skipped.
#   PROBE_WRITES=1    also probe POST, PUT, and DELETE routes and write bodies (default: GET routes and
#                     read bodies only). See the safety note below.
#   PROBE_DEPTH       how deep body keys are probed (default 3), MAX_PROBES (default 10000),
#                     CONCURRENCY (default 4), SHOW_UNSURE=1 lists what could not be decided,
#                     DRY_RUN=1 only counts the probes (no network).
#
# Safety. Every request carries the unknown query parameter aperio_catalog_probe=1. Elasticsearch
# parses the path and the body and rejects an unknown parameter before the handler runs, so a
# probe tells whether a route and a body key exist without executing anything. That is the
# documented behavior of the REST layer but it has not been checked against every handler here:
# the first run with PROBE_WRITES=1 belongs on a throwaway cluster. With security enabled the
# account needs no special privilege for a probe that is refused before execution, but a 401 or
# 403 is reported as "could not tell".
#
# Exit code: 0 when nothing failed, 1 when an entry failed, 2 on a usage or connection error.
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v node >/dev/null 2>&1; then
  echo "node is required (it is already needed for the web build)" >&2
  exit 2
fi
if [[ "${INSECURE:-0}" == "1" ]]; then export NODE_TLS_REJECT_UNAUTHORIZED=0; fi
exec node scripts/verify-console-catalog.mjs
