#!/usr/bin/env bash
# Regenerates docs/img/demo.gif, the animation shown in the README: starts a synthetic Elasticsearch
# (ap-mockes, 50,000 indices / 200 nodes, all green with --healthy) and a fresh ap-server without an
# application login (--auth none), drives the real UI with Playwright in the installed Chrome
# (scripts/demo/capture.mjs, 1280x720 viewport rendered at 960x540), and assembles the frames into a
# looping GIF (scripts/demo/assemble.mjs). The recording starts on the Connect screen: it picks a
# predefined cluster, types the cluster account (elastic / changeme), signs in, lands on Overview >
# Shards, and then tours the density map, Indices, Rates, ILM, and Search analysis. The GIF is written
# to docs/img/demo.gif and copied to site/assets/demo.gif.
#
# Usage: scripts/make-demo.sh [--skip-build] [-h]
#   --skip-build  use the existing web/dist and release binaries (otherwise they are rebuilt)
#
# Needs: node and npm, web/node_modules (npm --prefix web ci), Chrome, cargo (brew rustup is keg-only:
# export PATH=/opt/homebrew/opt/rustup/bin:$PATH). The GIF encoder (gifenc, pngjs) is installed into a
# temporary directory outside the repository and removed afterwards.
# Set APERIO_DEMO_FRAMES=<dir> to keep the PNG frames there (for inspection).
# Ports: mock ES 9700 and ap-server 9710 (APERIO_DEMO_MOCK_PORT, APERIO_DEMO_SERVER_PORT).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "${ROOT}"
MOCK_PORT="${APERIO_DEMO_MOCK_PORT:-9700}"
SERVER_PORT="${APERIO_DEMO_SERVER_PORT:-9710}"
BUILD=1
case "${1:-}" in
  --skip-build) BUILD=0 ;;
  -h|--help) sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
  "") ;;
  *) echo "unknown argument: $1 (see --help)" >&2; exit 2 ;;
esac

TMP="$(mktemp -d "${TMPDIR:-/tmp}/aperio-demo.XXXXXX")"
PIDS=()
cleanup() {
  for pid in ${PIDS[@]+"${PIDS[@]}"}; do kill "${pid}" 2>/dev/null || true; done
  rm -rf "${TMP}"
}
trap cleanup EXIT INT TERM

port_free() { ! (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }
for p in "${MOCK_PORT}" "${SERVER_PORT}"; do
  port_free "$p" || { echo "port $p is in use: set APERIO_DEMO_MOCK_PORT / APERIO_DEMO_SERVER_PORT" >&2; exit 1; }
done
wait_http() { # url label [curl args...]
  local url="$1" label="$2" i
  shift 2
  for i in $(seq 1 300); do curl -fsS -o /dev/null "$@" "${url}" 2>/dev/null && return 0; sleep 0.2; done
  echo "${label} did not become ready" >&2; return 1
}

if [[ "${BUILD}" == 1 ]]; then
  [[ -d web/node_modules ]] || npm --prefix web ci
  npm --prefix web run build > "${TMP}/web.log" 2>&1 || { tail -20 "${TMP}/web.log"; exit 1; }
  cargo build --release -p ap-mockes -p ap-server 2> "${TMP}/cargo.log" || { tail -30 "${TMP}/cargo.log"; exit 1; }
fi
[[ -x target/release/ap-mockes && -x target/release/ap-server ]] || { echo "release binaries are missing: run without --skip-build" >&2; exit 1; }

target/release/ap-mockes --listen "127.0.0.1:${MOCK_PORT}" --user elastic --password changeme --healthy > "${TMP}/mock.log" 2>&1 &
PIDS+=($!)
wait_http "http://127.0.0.1:${MOCK_PORT}/" "the mock" -u elastic:changeme

cat > "${TMP}/demo.toml" <<TOML
[server]
listen = "127.0.0.1:${SERVER_PORT}"

[cache]
refresh_interval = "3s"

[auth]
provider = "none"

[[clusters]]
id = "prod"
name = "Production"
url = "http://127.0.0.1:${MOCK_PORT}"
auth = "basic"

[[clusters]]
id = "staging"
name = "Staging"
url = "http://127.0.0.1:${MOCK_PORT}"
auth = "basic"

[[clusters]]
id = "logging"
name = "Logging"
url = "http://127.0.0.1:${MOCK_PORT}"
auth = "basic"
TOML
APERIO_SESSION_KEY="$(printf 'demo-fixed-session-key-32-bytes!' | base64)" \
  target/release/ap-server --insecure-cookies --listen "127.0.0.1:${SERVER_PORT}" --config "${TMP}/demo.toml" > "${TMP}/server.log" 2>&1 &
PIDS+=($!)
wait_http "http://127.0.0.1:${SERVER_PORT}/healthz" "ap-server"

cp scripts/demo/package.json scripts/demo/package-lock.json "${TMP}/"
(cd "${TMP}" && npm ci --silent --no-audit --no-fund > /dev/null)
APERIO_DEMO_URL="http://127.0.0.1:${SERVER_PORT}/" node scripts/demo/capture.mjs "${TMP}/frames"
mkdir -p docs/img
node scripts/demo/assemble.mjs "${TMP}/frames" docs/img/demo.gif "${TMP}/node_modules"
[[ -n "${APERIO_DEMO_FRAMES:-}" ]] && { rm -rf "${APERIO_DEMO_FRAMES}"; cp -R "${TMP}/frames" "${APERIO_DEMO_FRAMES}"; }
mkdir -p site/assets
cp docs/img/demo.gif site/assets/demo.gif
ls -l docs/img/demo.gif site/assets/demo.gif
