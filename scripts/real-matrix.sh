#!/usr/bin/env bash
# Runs the whole real-Elasticsearch test set against one stack after the other and prints one
# result table (rows = tests, columns = stacks: PASS / FAIL / SKIP with the reason).
#
# Usage: scripts/real-matrix.sh [es8] [es9] [ror8] [ror9] [ror8m] [ror9m] [native]   (default: es8 es9 ror8 ror9)
#   Only ONE Elasticsearch cluster runs at a time: es8 and es9 are separate turns (the native ES 8 alone, the
#   native ES 9 alone), as is every ReadonlyREST cluster. A test or spec that needs the other cluster skips with
#   the reason; the coverage is complete across the turns. `native` (ES 8 and ES 9 together, scripts/stack.sh native)
#   stays accepted for the few checks that need both at once, but is not in the default list.
#   ror8m / ror9m are the 10-node, two-zone ReadonlyREST clusters (docker/ror/compose-multi.yaml): the
#   tests for tiers, provoked moves, zones and the voting-only master run only there.
#
# For every stack in turn (never two at once, the Docker VM is small):
#   1. scripts/stack.sh <stack>            stops every other stack, starts this one, waits for it
#   2. cargo test of the real test binaries (real_*, ldap_e2e) with APERIO_REAL_STACK=<stack>
#   3. scripts/e2e.sh --real --skip-build  the real Playwright specs (build once beforehand, or run
#                                          scripts/e2e.sh --real once without --skip-build)
#   4. after the last stack EVERY Elasticsearch container is stopped (scripts/stack.sh down; the small
#      ldap and app containers stay). Nothing is restarted, whatever ran before. `native` (both clusters
#      at once) runs last when it is named.
# Logs and reports: target/real-matrix/<stack>/. APERIO_REAL_WRITE=1 and APERIO_PROVOKE_MOVES=1 are set (the settings round trip
# writes and resets a cluster setting; the move tests push demo-* shards between tiers and undo it); export them as 0 to leave them out. Exit status 1 when
# any test failed.
set -uo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/rustup/bin:${PATH}"

STACKS=("$@")
[[ ${#STACKS[@]} -gt 0 ]] || STACKS=(es8 es9 ror8 ror9)
for s in "${STACKS[@]}"; do
  case "$s" in es8 | es9 | ror8 | ror9 | ror8m | ror9m | native) ;; *) echo "unknown stack: $s (es8, es9, ror8, ror9, ror8m, ror9m, native)" >&2; exit 2 ;; esac
done
# native last, whatever the order of the arguments
ORDERED=()
for s in "${STACKS[@]}"; do [[ "$s" == native ]] || ORDERED+=("$s"); done
for s in "${STACKS[@]}"; do [[ "$s" == native ]] && ORDERED+=("$s"); done

WORK="$PWD/target/real-matrix"
mkdir -p "$WORK"
export APERIO_REAL_WRITE="${APERIO_REAL_WRITE:-1}"
export APERIO_PROVOKE_MOVES="${APERIO_PROVOKE_MOVES:-1}"

ES_TESTS=(--test real_es --test real_catalog)
SERVER_TESTS=(--test real_aliases --test real_analysis --test real_cluster_auth --test real_console
  --test real_create_index --test real_debug --test real_docs --test real_filters --test real_ilm --test real_multinode --test real_relocations --test real_restricted
  --test real_snapshots --test real_stage3 --test real_stage4 --test real_templates --test ldap_e2e)
E2E_ONLY=(--only detail-real --only overview-real --only events --only cluster-auth-real --only real-screens)

for stack in "${ORDERED[@]}"; do
  dir="$WORK/$stack"
  rm -rf "$dir"
  mkdir -p "$dir/e2e"
  echo "================ stack $stack ================"
  if ! scripts/stack.sh "$stack" 2>&1 | tee "$dir/stack.log" | tail -3; then :; fi
  if grep -q "timeout after" "$dir/stack.log"; then
    echo "stack $stack did not come up, its columns stay empty" >&2
    continue
  fi
  echo ">> cargo test (real tests) on $stack"
  APERIO_REAL_STACK="$stack" cargo test --no-fail-fast -p ap-es "${ES_TESTS[@]}" -- --nocapture --test-threads=1 > "$dir/cargo-es.log" 2>&1
  APERIO_REAL_STACK="$stack" cargo test --no-fail-fast -p ap-server "${SERVER_TESTS[@]}" -- --nocapture --test-threads=1 > "$dir/cargo-server.log" 2>&1
  echo ">> Playwright real specs on $stack"
  APERIO_REAL_STACK="$stack" scripts/e2e.sh --real --skip-build "${E2E_ONLY[@]}" > "$dir/e2e.log" 2>&1
  # Only the reports of the real specs (the mock group of events is not part of this table).
  [[ -f target/e2e/summary.tsv ]] && cp target/e2e/summary.tsv "$dir/e2e/"
  for f in target/e2e/results/*real*.json; do
    [[ -f "$f" ]] && cp "$f" "$dir/e2e/"
  done
done

# Nothing keeps running: every Elasticsearch container is stopped, whatever the list was.
scripts/stack.sh down
echo "note: no Elasticsearch container is running now; nothing is restarted (scripts/stack.sh es8 | es9 | native starts one)"

python3 -I scripts/real_matrix_report.py "$WORK" "${ORDERED[@]}"
