#!/usr/bin/env bash
# Runs the real-Elasticsearch checks against every test stack, one after the other, and prints
# one table (rows = stacks, columns = suites with passed / failed / skipped). Meant for the gate
# before a public release (see CONTRIBUTING.md); scripts/real-matrix.sh is the broader per-test
# matrix.
#
# Usage: scripts/test-all-stacks.sh [--full] [--dry-run] [stack ...]
#   stack      es8, es9, native (both together), ror8, ror9, ror8m, ror9m; named stacks run in the order given
#   (none)     es8 es9 ror8 ror9
#   --full     also ror8m and ror9m (10-node clusters) when no stack is named
#   --dry-run  print the plan (stacks, commands, log directory) and run nothing
#
# For every stack in turn (never two at once, the Docker VM is small):
#   1. scripts/stack.sh <stack>   stops every other stack, starts this one, waits until it is healthy
#   2. scripts/e2e.sh --real --skip-build --only detail-real --only overview-real --only events
#                                 --only cluster-auth-real --only real-screens
#      (build once beforehand: scripts/e2e.sh --real, or npm run build and cargo build --release)
#   3. cargo test -p ap-server --tests real_ -- --test-threads=1   (APERIO_REAL_STACK=<stack>), then every
#      test file named real_*.rs as a whole (the filter above only matches test function names)
#   cluster-auth-real is left out on the ReadonlyREST stacks (native accounts, see docs/ACCEPTANCE.md)
# The run stops at the first failing step and never switches stacks again after that. Only ONE
# Elasticsearch cluster runs at a time; at the end every ES container is stopped (`stack.sh down`)
# and nothing is restored. Logs: target/test-all-stacks/<stack>/.
# Exit status 0 when every suite of every stack passed, 1 when something failed, 2 for bad usage.
set -uo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/rustup/bin:${PATH}"

FULL=0
DRY=0
NAMED=()
while [ $# -gt 0 ]; do
  case "$1" in
    --full) FULL=1 ;;
    --dry-run) DRY=1 ;;
    -h | --help) sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    es8 | es9 | native | ror8 | ror9 | ror8m | ror9m) NAMED+=("$1") ;;
    *) echo "unknown argument: $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done

if [ ${#NAMED[@]} -gt 0 ]; then
  STACKS=("${NAMED[@]}")
else
  STACKS=(es8 es9 ror8 ror9)
  if [ "$FULL" = 1 ]; then STACKS+=(ror8m ror9m); fi
fi

E2E_CMD=(scripts/e2e.sh --real --skip-build --only detail-real --only overview-real --only events
  --only cluster-auth-real --only real-screens)
RUST_CMD=(cargo test -p ap-server --tests real_ -- --test-threads=1)
RUST_FILES=()
for f in crates/ap-server/tests/real_*.rs; do RUST_FILES+=(--test "$(basename "$f" .rs)"); done
RUST_CMD2=(cargo test -p ap-server "${RUST_FILES[@]}" -- --test-threads=1)
WORK="$PWD/target/test-all-stacks"

if [ "$DRY" = 1 ]; then
  echo "Plan (dry run, nothing is started):"
  for s in "${STACKS[@]}"; do
    echo "  stack $s"
    echo "    1. scripts/stack.sh $s"
    echo "    2. ${E2E_CMD[*]}   (log: target/test-all-stacks/$s/e2e.log)"
    echo "    3. APERIO_REAL_STACK=$s ${RUST_CMD[*]}   (log: target/test-all-stacks/$s/rust.log)"
  done
  echo "Stops at the first failure; every ES container is stopped at the end."
  exit 0
fi

# Results, one entry per stack (parallel arrays; bash 3.2 has no associative arrays).
R_STACK=()
R_E2E=()
R_RUST=()
R_NOTE=()
STOP=0

# counts_rust <log>: "passed/failed/skipped" summed over every test binary of the log. A test that
# prints "SKIPPED:" (a capability the stack lacks) counts as skipped, like an #[ignore]d one.
counts_rust() {
  awk '
    /^test result:/ {
      for (i = 1; i <= NF; i++) {
        if ($i == "passed;") p += $(i - 1)
        if ($i == "failed;") f += $(i - 1)
        if ($i == "ignored;") s += $(i - 1)
      }
    }
    /SKIPPED:/ { s++ }
    END { printf "%d/%d/%d", p, f, s }
  ' "$1"
}

# counts_e2e <summary.tsv>: the same from the summary table of scripts/e2e.sh (a spec that was
# skipped as a whole, e.g. its stack was not reachable, counts as one skipped).
counts_e2e() {
  if [ ! -s "$1" ]; then printf '0/0/0'; return; fi
  awk -F'\t' '
    { p += $3; f += $4; s += $5; if ($2 == "SKIP") s++; if ($2 == "FAIL" && $4 == 0) f++ }
    END { printf "%d/%d/%d", p, f, s }
  ' "$1"
}

failed_of() { echo "$1" | cut -d/ -f2; }

for stack in "${STACKS[@]}"; do
  if [ "$STOP" = 1 ]; then
    R_STACK+=("$stack"); R_E2E+=("-"); R_RUST+=("-"); R_NOTE+=("not run")
    continue
  fi
  dir="$WORK/$stack"
  rm -rf "$dir"
  mkdir -p "$dir"
  R_STACK+=("$stack")
  echo "================ $stack ================"

  echo ">> scripts/stack.sh $stack"
  scripts/stack.sh "$stack" 2>&1 | tee "$dir/stack.log"
  stack_rc=${PIPESTATUS[0]}
  if [ "$stack_rc" != 0 ]; then
    R_E2E+=("-"); R_RUST+=("-"); R_NOTE+=("stack did not start"); STOP=1
    continue
  fi

  # cluster-auth-real signs in with native Elasticsearch accounts: not applicable to ReadonlyREST.
  E2E_RUN=("${E2E_CMD[@]}")
  case "$stack" in
    ror*)
      E2E_RUN=(scripts/e2e.sh --real --skip-build --only detail-real --only overview-real --only events --only real-screens)
      ;;
  esac
  echo ">> ${E2E_RUN[*]}"
  APERIO_E2E_WORK="$dir/e2e" "${E2E_RUN[@]}" > "$dir/e2e.log" 2>&1
  e2e_rc=$?
  e2e=$(counts_e2e "$dir/e2e/summary.tsv")
  if [ "$e2e_rc" != 0 ] && [ "$(failed_of "$e2e")" = 0 ]; then e2e="$e2e (exit $e2e_rc)"; fi
  R_E2E+=("$e2e")
  echo "   e2e: $e2e (log: $dir/e2e.log)"

  echo ">> ${RUST_CMD[*]}"
  APERIO_REAL_STACK="$stack" "${RUST_CMD[@]}" > "$dir/rust.log" 2>&1
  rust_rc=$?
  echo ">> ${RUST_CMD2[*]}"
  APERIO_REAL_STACK="$stack" "${RUST_CMD2[@]}" >> "$dir/rust.log" 2>&1
  [ $? = 0 ] || rust_rc=1
  rust=$(counts_rust "$dir/rust.log")
  if [ "$rust_rc" != 0 ] && [ "$(failed_of "$rust")" = 0 ]; then rust="$rust (exit $rust_rc)"; fi
  R_RUST+=("$rust")
  echo "   rust: $rust (log: $dir/rust.log)"

  if [ "$e2e_rc" != 0 ] || [ "$rust_rc" != 0 ]; then
    R_NOTE+=("FAILED"); STOP=1
  else
    R_NOTE+=("ok")
  fi
done

echo
echo "=========== real stacks: passed/failed/skipped ==========="
printf '%-8s %-22s %-22s %s\n' stack e2e rust result
i=0
FAIL=0
while [ $i -lt ${#R_STACK[@]} ]; do
  printf '%-8s %-22s %-22s %s\n' "${R_STACK[$i]}" "${R_E2E[$i]}" "${R_RUST[$i]}" "${R_NOTE[$i]}"
  case "${R_NOTE[$i]}" in ok | "not run") ;; *) FAIL=1 ;; esac
  i=$((i + 1))
done
echo "=========================================================="
if [ "$STOP" = 1 ]; then FAIL=1; fi
scripts/stack.sh down >/dev/null 2>&1 || true
echo "Every Elasticsearch container is stopped (scripts/stack.sh status)."
if [ "$FAIL" = 1 ]; then echo "RESULT: FAILED"; exit 1; fi
echo "RESULT: ALL GREEN"
