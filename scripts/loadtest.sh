#!/usr/bin/env bash
# Load test of ap-server with virtual users against the synthetic cluster (ap-mockes, 50,000
# indices / 200 nodes): builds the release binaries, then for every mode and user count starts a
# FRESH mock and a fresh server, runs the users (crates/ap-loadtest), and prints one comparison
# table at the end. The full report of every run (latency per endpoint, statuses, event streams,
# processes, requests that reached the mock) goes to target/loadtest/<mode>-<users>.md.
# Method and measured numbers: docs/PERFORMANCE.md. Nothing real is touched: no Elasticsearch,
# no Docker, only ports 9900 (mock) and 9901 (server) on 127.0.0.1.
#
# Usage: scripts/loadtest.sh [--quick] [--skip-build] [--modes "none login mix"] [--users "1 10 100"]
#                            [--duration SECONDS] [--ramp SECONDS] [-- extra ap-loadtest arguments]
#   --quick       30 s per run, 1 and 10 users, modes none and login (a smoke run of a few minutes)
#   --skip-build  use the binaries that are there (the web build is skipped too)
#   --modes       none: no application login (auth = "none"); login: --dev-auth, one account per
#                 user; mix: --dev-auth with a cluster in mode login and one in mode none
#   --users       user counts, run one after the other (default "1 10 100")
#   --duration    seconds of steady state per run (default 120); the ramp-up is 0 s for one user,
#                 5 s for up to ten, else --ramp (default 20)
#   anything after `--` goes to ap-loadtest, for example `-- --shared-account` (needs --modes
#   login), `-- --mutations-per-hour 0`, `-- --public-cluster-list false`, `-- --cooldown 75`.
#   `ap-loadtest --help` lists them all.
#
# Memory: with one account per user the server holds one snapshot per user (about 70 MB each
# for 50,000 indices), so 100 users in mode login need about 7 GB of RAM.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$PWD"
export PATH="/opt/homebrew/opt/rustup/bin:${PATH}"

MODES="none login mix"
USERS="1 10 100"
DURATION=120
RAMP=20
BUILD=1
EXTRA=()
while [ $# -gt 0 ]; do
  case "$1" in
    --quick) DURATION=30; USERS="1 10"; MODES="none login"; shift ;;
    --skip-build) BUILD=0; shift ;;
    --modes) MODES="$2"; shift 2 ;;
    --users) USERS="$2"; shift 2 ;;
    --duration) DURATION="$2"; shift 2 ;;
    --ramp) RAMP="$2"; shift 2 ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'; exit 0 ;;
    --) shift; EXTRA=("$@"); break ;;
    *) echo "unknown argument: $1 (see --help)" >&2; exit 2 ;;
  esac
done

MOCK_PORT="${APERIO_LOADTEST_MOCK_PORT:-9900}"
SERVER_PORT="${APERIO_LOADTEST_SERVER_PORT:-9901}"
TARGET="${CARGO_TARGET_DIR:-${ROOT}/target}"
OUT="${APERIO_LOADTEST_OUT:-${ROOT}/target/loadtest}"
mkdir -p "$OUT"

for port in "$MOCK_PORT" "$SERVER_PORT"; do
  if lsof -nP -iTCP:"$port" -sTCP:LISTEN >/dev/null 2>&1; then
    echo "port $port is in use; set APERIO_LOADTEST_MOCK_PORT / APERIO_LOADTEST_SERVER_PORT" >&2
    exit 1
  fi
done

if [ "$BUILD" = 1 ]; then
  # ap-server embeds web/dist (rust-embed): the frontend has to be built first.
  npm --prefix web run build >/dev/null
  cargo build --release -p ap-server -p ap-mockes -p ap-loadtest
fi

BIN="$TARGET/release"
RESULTS="$OUT/results.tsv"
: > "$RESULTS"
for mode in $MODES; do
  for users in $USERS; do
    ramp=$RAMP
    if [ "$users" -le 1 ]; then ramp=0; elif [ "$users" -le 10 ]; then ramp=5; fi
    label="${mode}-${users}"
    echo "== $label: $users users, mode $mode, ramp ${ramp}s, steady ${DURATION}s" >&2
    "$BIN/ap-loadtest" --mode "$mode" --users "$users" --ramp "$ramp" --duration "$DURATION" \
      --mock-port "$MOCK_PORT" --server-port "$SERVER_PORT" --workdir "$OUT/work-$label" \
      --json "$OUT/$label.json" --label "$label" ${EXTRA[@]+"${EXTRA[@]}"} > "$OUT/$label.md"
    grep '^RESULT' "$OUT/$label.md" >> "$RESULTS"
  done
done

echo
echo "| run | mode | users | requests | req/s | p50 ms | p95 ms | p99 ms | failed | server RSS peak MB | server CPU % | open files | users' requests | at the mock | stream problems |"
echo "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
awk -F'\t' '{ printf "| %s | %s | %s | %s | %s | %s | %s | %s | %s | %s | %s | %s | %s | %s | %s |\n", $2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16 }' "$RESULTS"
echo
echo "Full reports: $OUT/<mode>-<users>.md"
