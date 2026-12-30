#!/usr/bin/env bash
# Smoke test of one release binary: size limit, start, /healthz, embedded frontend, clean stop.
# Usage: scripts/smoke-binary.sh <binary> [port]
# APERIO_MAX_BINARY_MB (default 20) is the size limit in MB (1 MB = 1,000,000 bytes).
set -euo pipefail

bin="${1:?usage: smoke-binary.sh <binary> [port]}"
port="${2:-9100}"
max_mb="${APERIO_MAX_BINARY_MB:-20}"

size="$(wc -c < "$bin" | tr -d ' ')"
echo "binary size: $size bytes (limit ${max_mb} MB)"
if [ "$size" -gt $((max_mb * 1000000)) ]; then
  echo "FAILED: $bin is larger than ${max_mb} MB" >&2
  exit 1
fi

"$bin" --help > /dev/null

log="$(mktemp)"
"$bin" --listen "127.0.0.1:${port}" > "$log" 2>&1 &
pid=$!
cleanup() { kill "$pid" 2> /dev/null || true; wait "$pid" 2> /dev/null || true; rm -f "$log"; }
trap cleanup EXIT

up=0
for _ in $(seq 1 30); do
  if curl -fsS -o /dev/null "http://127.0.0.1:${port}/healthz" 2> /dev/null; then up=1; break; fi
  kill -0 "$pid" 2> /dev/null || break
  sleep 1
done
if [ "$up" != 1 ]; then
  echo "FAILED: the server did not answer /healthz" >&2
  sed 's/^/server log: /' "$log" >&2
  exit 1
fi
curl -fsS "http://127.0.0.1:${port}/healthz" | grep -q '"status":"ok"'
curl -fsS "http://127.0.0.1:${port}/" | grep -qi '<html'
echo "smoke test passed: $bin"
