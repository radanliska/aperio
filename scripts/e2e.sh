#!/usr/bin/env bash
# One-command end-to-end run: builds the frontend and the release binaries, starts a FRESH
# synthetic Elasticsearch (ap-mockes) and a fresh ap-server for every spec file (the specs delete,
# close, and change things in the mock), runs every Playwright spec in web/e2e with the installed
# Chrome, and prints a summary table with the key measured numbers. Every child process is stopped on exit.
# The specs that measure or assert the 50,000 index / 200 node scale (memory, grid, overview-perf, ...)
# get the full mock; every other spec gets a SMALL one (2,000 indices, 200 nodes), see `--full-mock`.
# Mock-backed specs run in parallel (`--jobs`, default 3): that many workers, each with its own port
# block (APERIO_E2E_PORT_OFFSET + 100 * worker) and work directory, take the next unclaimed spec.
# The real-Elasticsearch specs (--real) always run afterwards, one at a time.
#
# Usage: scripts/e2e.sh [--real] [--skip-build] [--jobs N] [--full-mock] [--only <spec-name>]... [-h]
#   --jobs N      number of parallel workers for the mock-backed specs (default 3, or $APERIO_E2E_JOBS; 1 = one after
#                 the other, as before). With fewer than two specs selected by --only it is always 1.
#                 Measured peak with 3 workers: about 5.5 GB in total (Chrome and Playwright the most, mocks under 0.5 GB).
#   --scale       give the scale specs a 100,000 index / 250 node mock (ap-mockes --indices 100000 --nodes 250) and
#                 expect that size (APERIO_E2E_MIN_INDICES, APERIO_E2E_NODES); groups with their own --indices stay small
#   --full-mock   give every spec the 50,000 index / 200 node mock (the old behavior), not only the scale specs
#   --real        also run the real-Elasticsearch specs (detail-real, overview-real, events, cluster-auth-real) against
#                 whichever of ES 8 / ES 9 of the docker dev stack is up (https://localhost:9201 / 9202,
#                 elastic/changeme; only one cluster runs at a time, scripts/stack.sh es8 | es9);
#                 the one that is not reachable is skipped with a note. Creates the fixtures
#                 (index apdetail-test, indices ape2e-*, role ap_limited, user aplimited) there.
#   --skip-build  do not rebuild web/dist and the binaries (use the ones that are there)
#   --only NAME   run only the spec file(s) NAME (e.g. `--only grid --only ops`), repeatable;
#                 `cluster-auth` is the authentication-modes spec (mock based, own group),
#                 `cluster-auth-real` its real-ES part (needs --real), and `real-screens` visits every
#                 screen against the real stack on 9201 / 9202 (needs --real; X-Pack security or
#                 ReadonlyREST, found out by probing, see scripts/stack.sh and docs/DEPLOYMENT.md)
#
# A guard runs first (also with --only): it fails with exit code 2 when a web/e2e/*.spec.ts file is neither run by a group nor
# listed in NOT_IN_FULL_RUN (the screenshot generators and the --real specs), or when an --only name is not a spec file.
#
# Several runs at once: set APERIO_E2E_PORT_OFFSET (for example 100, 200, 300) so each run gets its own ports.
# Ports (override with the variables): mock ES 9600 (APERIO_E2E_MOCK_PORT), ap-server 9610
# (APERIO_E2E_SERVER_PORT), ap-server for the real-ES specs 9611 (APERIO_E2E_REAL_SERVER_PORT).
# cluster-auth: four mocks 9620 / 9621 / 9622 / 9623 (APERIO_E2E_AUTH_MOCK_A_PORT, _B_PORT, _C_PORT, _D_PORT: A needs
# elastic/changeme, B other/otherpass, C is open, D is like A but has no _security API, as behind ReadonlyREST), ap-server without an application login 9630
# (APERIO_E2E_AUTH_NOLOGIN_PORT) and with --dev-auth 9631 (APERIO_E2E_AUTH_LOGIN_PORT, cluster list hidden) and 9634 (APERIO_E2E_AUTH_PUBLIC_PORT, public list); cluster-auth-real:
# ap-server 9632 (APERIO_E2E_REAL_AUTH_SERVER_PORT) and, when it answers, an Elasticsearch without
# security on http://localhost:9203 (APERIO_E2E_OPEN_ES_URL); real-screens: ap-server 9633 (APERIO_E2E_REAL_SCREENS_SERVER_PORT).
# oidc: the mock identity provider ap-mockidp on 127.0.0.1:9660 (APERIO_E2E_OIDC_IDP_PORT) and ap-server on 9661 (APERIO_E2E_OIDC_APP_PORT),
# which the browser opens as http://localhost:9661 so the two are different sites (SameSite is real).
# local-login: mock C 9622 and ap-server with a local account 9670; proxy-login: mock C 9622 and two ap-servers 9671 (trusts 127.0.0.1) and 9672 (does not).
# restricted: four mocks of accounts with partial rights (A 9640: no cluster privilege, B 9641: cluster monitor, C 9642: ReadonlyREST-like
# refusals with 401, D 9643: an account whose _cat/nodes and _cluster/health are refused) and ap-server --dev-auth 9650.
#
# The app under test is the one EMBEDDED in ap-server (no Vite involved): the production build,
# which is what the memory and CSP specs must measure. ap-server runs with --dev-auth
# --insecure-cookies (the typed credentials elastic/changeme are still checked by the mock) and a
# fixed APERIO_SESSION_KEY, so the restart test of events.spec.ts keeps its session. The
# cluster-auth groups start their own servers (--auth none, or --dev-auth, see above).
# Scratch files (configs, logs, JSON reports, Playwright output) go to target/e2e/.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$PWD"
WORK="${APERIO_E2E_WORK:-${ROOT}/target/e2e}"
# A run with a port offset keeps its own work directory (results, pids, logs), so runs do not disturb each other.
if [[ "${APERIO_E2E_PORT_OFFSET:-0}" != "0" && -z "${APERIO_E2E_WORK:-}" ]]; then WORK="${WORK}-p${APERIO_E2E_PORT_OFFSET}"; fi
export PATH="/opt/homebrew/opt/rustup/bin:${PATH}"

# APERIO_E2E_PORT_OFFSET shifts every default port, so several runs (workers) can go side by side.
OFF="${APERIO_E2E_PORT_OFFSET:-0}"
MOCK_PORT="${APERIO_E2E_MOCK_PORT:-$((OFF + 9600))}"
SERVER_PORT="${APERIO_E2E_SERVER_PORT:-$((OFF + 9610))}"
REAL_PORT="${APERIO_E2E_REAL_SERVER_PORT:-$((OFF + 9611))}"
OIDC_IDP_PORT="${APERIO_E2E_OIDC_IDP_PORT:-$((OFF + 9660))}"
OIDC_APP_PORT="${APERIO_E2E_OIDC_APP_PORT:-$((OFF + 9661))}"
AUTH_MOCK_A_PORT="${APERIO_E2E_AUTH_MOCK_A_PORT:-$((OFF + 9620))}"
AUTH_MOCK_B_PORT="${APERIO_E2E_AUTH_MOCK_B_PORT:-$((OFF + 9621))}"
AUTH_MOCK_C_PORT="${APERIO_E2E_AUTH_MOCK_C_PORT:-$((OFF + 9622))}"
AUTH_MOCK_D_PORT="${APERIO_E2E_AUTH_MOCK_D_PORT:-$((OFF + 9623))}"
RESTRICTED_MOCK_A_PORT="${APERIO_E2E_RESTRICTED_MOCK_A_PORT:-$((OFF + 9640))}"
RESTRICTED_MOCK_B_PORT="${APERIO_E2E_RESTRICTED_MOCK_B_PORT:-$((OFF + 9641))}"
RESTRICTED_MOCK_C_PORT="${APERIO_E2E_RESTRICTED_MOCK_C_PORT:-$((OFF + 9642))}"
RESTRICTED_MOCK_D_PORT="${APERIO_E2E_RESTRICTED_MOCK_D_PORT:-$((OFF + 9643))}"
RESTRICTED_PORT="${APERIO_E2E_RESTRICTED_SERVER_PORT:-$((OFF + 9650))}"
AUTH_NOLOGIN_PORT="${APERIO_E2E_AUTH_NOLOGIN_PORT:-$((OFF + 9630))}"
AUTH_LOGIN_PORT="${APERIO_E2E_AUTH_LOGIN_PORT:-$((OFF + 9631))}"
AUTH_PUBLIC_PORT="${APERIO_E2E_AUTH_PUBLIC_PORT:-$((OFF + 9634))}"
REAL_AUTH_PORT="${APERIO_E2E_REAL_AUTH_SERVER_PORT:-$((OFF + 9632))}"
REAL_SCREENS_PORT="${APERIO_E2E_REAL_SCREENS_SERVER_PORT:-$((OFF + 9633))}"
OPEN_ES_URL="${APERIO_E2E_OPEN_ES_URL:-http://localhost:9203}"
MOCK_BIN="${ROOT}/target/release/ap-mockes"
MOCKIDP_BIN="${ROOT}/target/release/ap-mockidp"
SERVER_BIN="${ROOT}/target/release/ap-server"
# Exactly 32 bytes, base64: fixed so a restarted ap-server accepts the old session cookie.
SESSION_KEY="$(printf 'e2e-fixed-session-key-32-bytes!!' | base64)"
ES_USER=elastic
ES_PASS="${ELASTIC_PASSWORD:-changeme}"

REAL=0
BUILD=1
FULL_MOCK=0
SCALE_MOCK=
JOBS="${APERIO_E2E_JOBS:-3}"
ONLY=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --real) REAL=1 ;;
    --skip-build) BUILD=0 ;;
    --full-mock) FULL_MOCK=1 ;;
    --scale) SCALE_MOCK="--indices 100000 --nodes 250"; export APERIO_E2E_MIN_INDICES=100000 APERIO_E2E_NODES=250 ;;
    --jobs) shift; JOBS="${1:?--jobs needs a number}" ;;
    --only) shift; ONLY+=("${1:?--only needs a spec name}") ;;
    -h|--help) sed -n '2,50p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown argument: $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done

# ---------------------------------------------------------------- coverage guard
# Every web/e2e/*.spec.ts must be run by some group of this script, or be named here on purpose. A new spec file that
# nobody wired in would otherwise never run in the full run. The check reads this script without its comment lines and
# looks for `group NAME`, `group_variant LABEL NAME`, `wanted NAME`, `wanted_real NAME`, or `NAME.spec.ts`; it does not
# depend on --only, so a partial run fails for the same missing group.
#   NOT_IN_FULL_RUN: spec files that a plain run does not execute, with the reason.
#     readme-screenshots, site-screenshots  image generators, run only with --only (they rewrite docs/img)
#     detail-real, overview-real, cluster-auth-real, real-screens  need the docker dev stack, run only with --real
#     oidc-keycloak  needs the Keycloak of docker/compose.oidc.yaml on 8180, runs with --real (skipped when Keycloak is down) or --only
NOT_IN_FULL_RUN=(readme-screenshots site-screenshots detail-real overview-real cluster-auth-real real-screens oidc-keycloak)
check_spec_coverage() {
  local code f name missing=() x
  code="$(grep -vE '^[[:space:]]*#' "${BASH_SOURCE[0]}")"
  for x in ${NOT_IN_FULL_RUN[@]+"${NOT_IN_FULL_RUN[@]}"}; do
    [[ -f "web/e2e/${x}.spec.ts" ]] || { echo "e2e guard: NOT_IN_FULL_RUN lists ${x}, but web/e2e/${x}.spec.ts does not exist: remove it from scripts/e2e.sh" >&2; return 1; }
  done
  for f in web/e2e/*.spec.ts; do
    name="$(basename "${f}" .spec.ts)"
    case " ${NOT_IN_FULL_RUN[*]} " in *" ${name} "*) continue ;; esac
    if ! grep -qE "(^|[[:space:]])(group|wanted|wanted_real) ${name}([[:space:]]|\$)|group_variant [^[:space:]]+ ${name}[[:space:]]|${name}\.spec\.ts" <<< "${code}"; then
      missing+=("${name}")
    fi
  done
  if [[ ${#missing[@]} -gt 0 ]]; then
    echo "e2e guard: these spec files are not run by any group of scripts/e2e.sh and are not on NOT_IN_FULL_RUN:" >&2
    printf '  web/e2e/%s.spec.ts\n' "${missing[@]}" >&2
    echo "Add a group for each (mock flags and refresh interval as the other groups), or list it in NOT_IN_FULL_RUN with the reason." >&2
    return 1
  fi
  for x in ${ONLY[@]+"${ONLY[@]}"}; do
    [[ -f "web/e2e/${x}.spec.ts" ]] || { echo "e2e guard: --only ${x}: there is no web/e2e/${x}.spec.ts" >&2; return 1; }
  done
}
check_spec_coverage || exit 2

mkdir -p "${WORK}"
rm -rf "${WORK}/results" "${WORK}/test-results"
mkdir -p "${WORK}/results"
: > "${WORK}/pids"

# ---------------------------------------------------------------- process handling
register_pid() { echo "$1" >> "${WORK}/pids"; }

kill_pid() {
  local pid="$1" i
  kill -0 "${pid}" 2>/dev/null || return 0
  kill "${pid}" 2>/dev/null || true
  for i in $(seq 1 50); do
    kill -0 "${pid}" 2>/dev/null || return 0
    sleep 0.1
  done
  kill -9 "${pid}" 2>/dev/null || true
}

kill_tree() { # pid and all its descendants (Playwright, node, Chrome)
  local child
  for child in $(pgrep -P "$1" 2>/dev/null || true); do kill_tree "${child}"; done
  kill "$1" 2>/dev/null || true
}

RUN_PID=""
cleanup() {
  local rc=$?
  trap - EXIT INT TERM
  [[ -n "${RUN_PID}" ]] && kill_tree "${RUN_PID}"
  # The pid files hold the CURRENT server and mock (the restart script replaces the server).
  for f in "${WORK}"/*.pid; do
    [[ -f "$f" ]] && kill_pid "$(cat "$f")"
  done
  if [[ -f "${WORK}/pids" ]]; then
    while read -r pid; do [[ -n "${pid}" ]] && kill_pid "${pid}"; done < "${WORK}/pids"
  fi
  rm -f "${WORK}"/*.pid
  exit "${rc}"
}
trap cleanup EXIT INT TERM

port_free() { ! (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }

require_free() {
  if ! port_free "$1"; then
    echo "port $1 is in use: free it or set ${2} to another port" >&2
    exit 1
  fi
}

wait_http() { # url, label, [curl args...]
  local url="$1" label="$2" i
  shift 2
  for i in $(seq 1 150); do
    if curl -fsS -o /dev/null "$@" "${url}" 2>/dev/null; then return 0; fi
    sleep 0.2
  done
  echo "${label} did not become ready at ${url}" >&2
  return 1
}

start_mock() { # log name
  require_free "${MOCK_PORT}" APERIO_E2E_MOCK_PORT
  # MOCK_EXTRA (word-split on purpose): extra flags of one group, for example "--relocating 300".
  local scale=""
  [[ "${MOCK_EXTRA:-}" != *--indices* ]] && scale="${SCALE_MOCK}"
  # shellcheck disable=SC2086
  "${MOCK_BIN}" --listen "127.0.0.1:${MOCK_PORT}" --user "${ES_USER}" --password "${ES_PASS}" ${scale} ${MOCK_EXTRA:-} \
    > "${WORK}/$1-mock.log" 2>&1 &
  echo $! > "${WORK}/mock.pid"
  wait_http "http://127.0.0.1:${MOCK_PORT}/" "the mock" -u "${ES_USER}:${ES_PASS}"
}

stop_mock() { [[ -f "${WORK}/mock.pid" ]] && kill_pid "$(cat "${WORK}/mock.pid")"; rm -f "${WORK}/mock.pid"; }

# A small mock for the cluster-auth specs: name port env-var [user password] (no credentials = open).
start_auth_mock() {
  local name="$1" port="$2" var="$3" args=()
  [[ $# -ge 5 ]] && args=(--user "$4" --password "$5")
  [[ "${6:-}" == "no-security-api" ]] && args+=(--no-security-api)
  require_free "${port}" "${var}"
  "${MOCK_BIN}" --listen "127.0.0.1:${port}" --indices 200 --nodes 6 ${args[@]+"${args[@]}"} \
    > "${WORK}/auth-mock-${name}.log" 2>&1 &
  echo $! > "${WORK}/auth-mock-${name}.pid"
  if [[ $# -ge 5 ]]; then
    wait_http "http://127.0.0.1:${port}/" "mock ${name}" -u "$4:$5"
  else
    wait_http "http://127.0.0.1:${port}/" "mock ${name}"
  fi
}

stop_auth_mock() { local f="${WORK}/auth-mock-$1.pid"; [[ -f "$f" ]] && kill_pid "$(cat "$f")"; rm -f "$f"; }

# Config of the app under test: the mock as "mock" plus a second entry that only exists so the
# Connect screen shows the INSECURE badge (flow.spec.ts looks for the "insecure flag" card).
write_mock_config() { # refresh-interval
  cat > "${WORK}/mock.toml" <<EOF
[server]
listen = "127.0.0.1:${SERVER_PORT}"

[cache]
refresh_interval = "$1"

# The login screen comes first in the specs that sign in (the cluster list is public by default).
[ui]
public_cluster_list = false

[[clusters]]
id = "mock"
name = "Mock 50k"
url = "http://127.0.0.1:${MOCK_PORT}"

[[clusters]]
id = "mock-insecure"
name = "Mock with insecure flag"
url = "http://127.0.0.1:${MOCK_PORT}"
insecure = true
EOF
}

write_real_config() {
  cat > "${WORK}/real.toml" <<EOF
[server]
listen = "127.0.0.1:${REAL_PORT}"

[cache]
refresh_interval = "1s"

# The login screen comes first (the cluster list is public by default).
[ui]
public_cluster_list = false

[[clusters]]
id = "es8"
name = "Elasticsearch 8 (dev stack)"
url = "https://localhost:9201"
insecure = true

[[clusters]]
id = "es9"
name = "Elasticsearch 9 (dev stack)"
url = "https://localhost:9202"
insecure = true
EOF
}

# The start command is also written to a script, so a spec can restart ap-server (events.spec.ts
# APERIO_E2E_RESTART_CMD) with the same key and config. The new process replaces the one in the pid file.
make_server_script() { # config port name [flags, default: --dev-auth --insecure-cookies]
  local flags="${4---dev-auth --insecure-cookies}"
  cat > "${WORK}/$3-server.sh" <<EOF
#!/usr/bin/env bash
# Starts ap-server in the background and records its pid; restarts it when one is running.
set -e
PIDFILE="${WORK}/$3.pid"
if [[ -f "\${PIDFILE}" ]]; then
  old="\$(cat "\${PIDFILE}")"
  kill "\${old}" 2>/dev/null || true
  for i in \$(seq 1 100); do kill -0 "\${old}" 2>/dev/null || break; sleep 0.1; done
  kill -9 "\${old}" 2>/dev/null || true
fi
APERIO_SESSION_KEY="${SESSION_KEY}" nohup "${SERVER_BIN}" ${flags} \\
  --listen 127.0.0.1:$2 --config "$1" >> "${WORK}/$3-server.log" 2>&1 < /dev/null &
echo \$! > "\${PIDFILE}"
for i in \$(seq 1 100); do
  curl -fsS -o /dev/null "http://127.0.0.1:$2/healthz" 2>/dev/null && exit 0
  sleep 0.1
done
echo "ap-server did not come up" >&2
exit 1
EOF
  chmod +x "${WORK}/$3-server.sh"
}

start_server() { # config port name [flags]
  local var=APERIO_E2E_SERVER_PORT
  case "$3" in
    real) var=APERIO_E2E_REAL_SERVER_PORT ;;
    auth-nologin) var=APERIO_E2E_AUTH_NOLOGIN_PORT ;;
    auth-login) var=APERIO_E2E_AUTH_LOGIN_PORT ;;
    restricted) var=APERIO_E2E_RESTRICTED_SERVER_PORT ;;
    real-auth) var=APERIO_E2E_REAL_AUTH_SERVER_PORT ;;
    real-screens) var=APERIO_E2E_REAL_SCREENS_SERVER_PORT ;;
  esac
  require_free "$2" "${var}"
  : > "${WORK}/$3-server.log"
  make_server_script "$1" "$2" "$3" ${4+"$4"}
  rm -f "${WORK}/$3.pid"
  "${WORK}/$3-server.sh"
}

stop_server() { [[ -f "${WORK}/$1.pid" ]] && kill_pid "$(cat "${WORK}/$1.pid")"; rm -f "${WORK}/$1.pid"; }

# ---------------------------------------------------------------- build
if [[ "${BUILD}" == 1 ]]; then
  echo ">> building the frontend (web/dist)"
  [[ -d web/node_modules ]] || npm --prefix web ci
  npm --prefix web run build > "${WORK}/build-web.log" 2>&1 || { tail -20 "${WORK}/build-web.log"; exit 1; }
  echo ">> building ap-mockes, ap-server and ap-mockidp (release, embeds web/dist)"
  cargo build --release -p ap-mockes -p ap-server -p ap-mockidp 2> "${WORK}/build-cargo.log" || { tail -30 "${WORK}/build-cargo.log"; exit 1; }
fi
[[ -x "${MOCK_BIN}" && -x "${SERVER_BIN}" ]] || { echo "release binaries are missing: run without --skip-build" >&2; exit 1; }

# ---------------------------------------------------------------- spec runner
SUMMARY="${WORK}/summary.tsv"
: > "${SUMMARY}"
FAILED=0

# run_spec <label> <spec file> [env assignments...]: runs one spec file with the environment given.
run_spec() {
  local label="$1" spec="$2" t0 rc=0 json log
  shift 2
  json="${WORK}/results/${label}.json"
  log="${WORK}/results/${label}.log"
  t0=$(date +%s)
  # Run in the background and `wait`, so a signal reaches the trap at once (bash would otherwise
  # hold it back until Playwright is done).
  (
    cd "${ROOT}/web"
    exec env "$@" PLAYWRIGHT_JSON_OUTPUT_NAME="${json}" \
      npx playwright test "e2e/${spec}" --reporter=list,json --output="${WORK}/test-results"
  ) > "${log}" 2>&1 &
  RUN_PID=$!
  wait "${RUN_PID}" || rc=$?
  RUN_PID=""
  local secs=$(( $(date +%s) - t0 ))
  local counts
  counts=$(node -e '
    try {
      const s = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).stats;
      console.log([s.expected, s.unexpected, s.skipped, s.flaky].join(" "));
    } catch { console.log("0 1 0 0"); }' "${json}")
  local passed failed skipped flaky
  read -r passed failed skipped flaky <<< "${counts}"
  local verdict=PASS
  if [[ "${rc}" != 0 || "${failed}" != 0 ]]; then verdict=FAIL; FAILED=1; elif [[ "${flaky}" != 0 ]]; then verdict='PASS*'; fi
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "${label}" "${verdict}" "${passed}" "${failed}" "${skipped}" "${flaky}" "${secs}" >> "${SUMMARY}"
  echo "   ${label}: ${verdict} (${passed} passed, ${failed} failed, ${skipped} skipped, ${flaky} flaky, ${secs} s)"
  if [[ "${verdict}" == FAIL ]]; then grep -E "^\s+[0-9]+\) |Error:|expect\(" "${log}" | head -12 | sed 's/^/      /' || true; fi
}

wanted_real() { # spec base name: the --only filter (the real-Elasticsearch specs, never run in parallel)
  [[ ${#ONLY[@]} -eq 0 ]] && return 0
  local o
  for o in "${ONLY[@]}"; do [[ "$o" == "$1" ]] && return 0; done
  return 1
}

# Mock-backed specs: the --only filter, then (in a parallel worker) the claim of the spec. A claim is a directory in the
# queue shared by the workers (mkdir is atomic), so every spec is taken by exactly one worker, which also keeps all
# groups of one spec name (variants, restricted runs) together. The parent of a parallel run runs none of them.
CLAIMED=" "
wanted() { # spec base name
  [[ "${APERIO_E2E_REAL_ONLY:-0}" == 1 ]] && return 1
  wanted_real "$1" || return 1
  [[ -z "${APERIO_E2E_QUEUE:-}" ]] && return 0
  [[ "${CLAIMED}" == *" $1 "* ]] && return 0
  mkdir "${APERIO_E2E_QUEUE}/$1" 2>/dev/null || return 1
  CLAIMED="${CLAIMED}$1 "
  return 0
}

# ---------------------------------------------------------------- parallel workers
# The workers are this script again (--skip-build, own ports and work directory, the shared queue, no real specs); their
# results are merged here. Afterwards this process continues with the real-Elasticsearch part only.
if [[ "${JOBS}" -gt 1 && -z "${APERIO_E2E_QUEUE:-}" && "${APERIO_E2E_REAL_ONLY:-0}" != 1 ]] \
   && { [[ ${#ONLY[@]} -eq 0 ]] || [[ ${#ONLY[@]} -gt 1 ]]; }; then
  QUEUE="${WORK}/queue"
  rm -rf "${QUEUE}"; mkdir -p "${QUEUE}"
  ARGS=(--skip-build --jobs 1)
  [[ "${FULL_MOCK}" == 1 ]] && ARGS+=(--full-mock)
  [[ -n "${SCALE_MOCK}" ]] && ARGS+=(--scale)
  for o in ${ONLY[@]+"${ONLY[@]}"}; do ARGS+=(--only "$o"); done
  WPIDS=()
  echo ">> ${JOBS} parallel workers (ports ${OFF}+100*k, logs ${WORK}/job-k.log)"
  for k in $(seq 0 $((JOBS - 1))); do
    (
      export APERIO_E2E_QUEUE="${QUEUE}" APERIO_E2E_PORT_OFFSET=$((OFF + 100 * k)) APERIO_E2E_WORK="${WORK}/job-${k}"
      unset APERIO_E2E_MOCK_PORT APERIO_E2E_SERVER_PORT
      exec "${ROOT}/scripts/e2e.sh" "${ARGS[@]}" > "${WORK}/job-${k}.log" 2>&1
    ) &
    WPIDS+=($!)
    register_pid "$!"
    sleep 1
  done
  # Follow the workers' progress lines (the spec results), prefixed with the worker number.
  ( tail -n +1 -F "${WORK}"/job-*.log 2>/dev/null | grep --line-buffered -E '^   [A-Za-z0-9-]+: (PASS|FAIL)' ) &
  TAIL_PID=$!
  register_pid "${TAIL_PID}"
  for pid in "${WPIDS[@]}"; do wait "${pid}" || FAILED=1; done
  kill_tree "${TAIL_PID}"
  for k in $(seq 0 $((JOBS - 1))); do
    cat "${WORK}/job-${k}/summary.tsv" >> "${SUMMARY}" 2>/dev/null || true
    cp "${WORK}/job-${k}/results/"* "${WORK}/results/" 2>/dev/null || true
  done
  # A worker that died before reporting a spec shows up as unclaimed work: say so.
  if [[ "${FAILED}" != 0 ]]; then echo ">> a worker failed: see ${WORK}/job-*.log"; fi
  APERIO_E2E_REAL_ONLY=1
fi

# Mock-backed spec groups. Every spec file gets a fresh mock and a fresh ap-server.
#   refresh = ap-server's cache.refresh_interval for that group
MOCK_URL="http://127.0.0.1:${MOCK_PORT}"
# The mock of the specs that do not measure or assert the 50,000 index scale: 2,000 indices (the 200 nodes stay).
SMALL="--indices 2000"
[[ "${FULL_MOCK}" == 1 ]] && SMALL=""
SERVER_URL="http://127.0.0.1:${SERVER_PORT}/"
group() { # name refresh [extra env...]
  local name="$1" refresh="$2"
  shift 2
  wanted "${name}" || return 0
  echo ">> ${name}.spec.ts (fresh mock + ap-server, refresh ${refresh})"
  start_mock "${name}"
  write_mock_config "${refresh}"
  start_server "${WORK}/mock.toml" "${SERVER_PORT}" app
  run_spec "${name}" "${name}.spec.ts" APERIO_E2E_URL="${SERVER_URL}" "$@"
  stop_server app
  stop_mock
}

# Like `group`, for one spec file run several times with other mock flags: label, spec name, refresh.
group_variant() { # label spec refresh [extra env...]
  local label="$1" spec="$2" refresh="$3"
  shift 3
  wanted "${spec}" || return 0
  echo ">> ${label} (${spec}.spec.ts, fresh mock + ap-server, refresh ${refresh})"
  start_mock "${label}"
  write_mock_config "${refresh}"
  start_server "${WORK}/mock.toml" "${SERVER_PORT}" app
  run_spec "${label}" "${spec}.spec.ts" APERIO_E2E_URL="${SERVER_URL}" "$@"
  stop_server app
  stop_mock
}

# The pristine-count and measuring specs first, then the ones that mutate the mock.
MOCK_EXTRA="${SMALL}" group csp 10s
MOCK_EXTRA="${SMALL}" group static-br 10s
group flow 10s
MOCK_EXTRA="${SMALL}" group session-return 10s
MOCK_EXTRA="${SMALL}" group credential-save 10s
group memory 10s
group grid-memory 10s
group overview-perf 10s
group console-perf 10s
group grid 10s
group overview 10s
group overview-filters 10s
group index-chips 10s
group ops 10s
group detail 10s
group firstrender 10s
MOCK_EXTRA="${SMALL}" group nodes-roles 10s
MOCK_EXTRA="${SMALL}" group nodes-units 10s
MOCK_EXTRA="${SMALL}" group nodes-uptime 10s
# Node-type filter on the density map and the shard matrix (backlog items 11 and 16); the perf spec needs the pristine 50k / 200 mock.
group node-type-filter 10s
MOCK_EXTRA="${SMALL} --mixed-nodes" group filter-all-columns 10s
MOCK_EXTRA="${SMALL}" group zone-filter 10s
group node-type-perf 10s
MOCK_EXTRA="${SMALL}" group cat-recovery 10s
# Numbers, IPs and versions of the generic Cat tables sort by value, not as text.
MOCK_EXTRA="${SMALL}" group typed-sort 10s
# Cluster settings editor (backlog item 5): a small mock is enough (it lists about 900 settings regardless).
MOCK_EXTRA="--indices 300 --nodes 12" group cluster-settings 10s
MOCK_EXTRA="--indices 300 --nodes 12" group cluster-settings-perf 10s
# First load of the Overview on a slow cluster: the mock holds back `_cat/shards` for 4 s.
APERIO_MOCK_READ_DELAY_MS="_cat/shards=4000" MOCK_EXTRA="--indices 300 --nodes 12" group load-progress 10s
# Stale-while-revalidate: a snapshot refresh takes 2.5 s; a later visit shows the old data at once and swaps in the new.
APERIO_MOCK_READ_DELAY_MS="_cat/shards=2500" MOCK_EXTRA="--indices 300 --nodes 12" group stale-while-revalidate 2s
# Honest progress of the slow reads: the health check runs its checks in groups (each held back a little), the force merge advisor waits on the ILM explain, the search statistics on the node statistics.
APERIO_MOCK_READ_DELAY_MS="_cluster/pending_tasks=700,_license=700,_migration/deprecations=700,_ilm/explain=2500,_nodes/stats/indices/search=1800" MOCK_EXTRA="--indices 300 --nodes 12" group work-progress 10s
APERIO_MOCK_READ_DELAY_MS="_cluster/pending_tasks=700,_license=700,_migration/deprecations=700,_ilm/explain=2500,_nodes/stats/indices/search=1800" MOCK_EXTRA="--indices 300 --nodes 12" group axe 10s
# The Relocating tab: the mock has shards moving (progress advances with the clock) and planned moves.
MOCK_EXTRA="${SMALL} --relocating 300 --planned 400" group relocating 10s
MOCK_EXTRA="--relocating 3000 --planned 4000" group relocating-perf 10s
MOCK_EXTRA="--relocating 300 --planned 400" group summary-strip 10s
MOCK_EXTRA="--indices 300 --nodes 12" group nav 10s
# Test connection on the Connect page (stages, the connection doctor's cause and its certainty badge); needs the mock's base URL.
MOCK_EXTRA="--indices 300 --nodes 12" group connection-test 10s APERIO_E2E_MOCK="${MOCK_URL}"
MOCK_EXTRA="--indices 300 --nodes 12" group ui-polish 10s
# The theme switch: default `system`, then the same spec against a server started with --ui-theme dark.
MOCK_EXTRA="--indices 300 --nodes 12" group theme 10s
group_theme_dark() {
  wanted theme || return 0
  echo ">> theme.spec.ts (server default dark: --ui-theme dark)"
  local MOCK_EXTRA="--indices 300 --nodes 12"
  start_mock theme-dark
  write_mock_config 10s
  start_server "${WORK}/mock.toml" "${SERVER_PORT}" app "--dev-auth --insecure-cookies --ui-theme dark"
  run_spec theme-dark theme.spec.ts APERIO_E2E_URL="${SERVER_URL}" APERIO_E2E_THEME_DEFAULT=dark
  stop_server app
  stop_mock
}
group_theme_dark
# The Diagnostics screen (extended debug mode): off at start-up, switched on and off from the screen, then the bundle is downloaded.
MOCK_EXTRA="--indices 300 --nodes 12" group diagnostics 10s
# The REST console (backlog item 17): the mock answers the console helpers (echo, sizes, statuses, warnings).
MOCK_EXTRA="--indices 300 --nodes 12" group console 10s
# Autocomplete in the REST console: path names, body keys from the catalog, field names from the mock mapping of explorer-demo.
MOCK_EXTRA="--indices 300 --nodes 12" group console-complete 10s
# Aliases (backlog item 19): 250 synthetic aliases, two indices each (the first is the write index).
MOCK_EXTRA="--indices 300 --nodes 12 --aliases 250" group aliases 10s
# The Analysis screen (backlog item 22): the mock implements _analyze and the analysis settings of logs-* indices.
MOCK_EXTRA="--indices 300 --nodes 12" group analysis 10s
# The ILM screen (backlog item 23): 60 managed indices (five failed), and a stop that stays STOPPING for 1.5 s.
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60 --ilm-stop-delay-ms 1500" group ilm 10s
# The size and document columns of the ILM index table and the retention view of the policy table.
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60" group ilm-columns 10s
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60" group ilm-usage 10s
# Resizable table columns: drag, keyboard, persistence, storage failures.
MOCK_EXTRA="--indices 300 --nodes 12" group resizable-columns 10s
# Create index (backlog item 18): the mock implements PUT /{index}, the index definition reads, and _simulate_index over three fixed templates.
MOCK_EXTRA="--indices 300 --nodes 12" group create-index 10s
# Templates (backlog item 20): the mock keeps composable, component, and legacy templates in memory (seeded with a few, fresh per group).
MOCK_EXTRA="--indices 300 --nodes 12" group templates 10s
# Data streams: the mock derives the streams from the .ds- backing indices (about one stream per ten indices).
MOCK_EXTRA="--indices 300 --nodes 12" group datastreams 10s
# Assign indices to a data stream (the mock serves _data_stream/_modify) and the ILM policy field of the index settings editor.
MOCK_EXTRA="--indices 300 --nodes 12" group datastreams-assign 10s
# Cross-links: a name in a table opens the detail of that item (data stream backing indices, template, ILM policy).
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60" group cross-links 10s
# The Data explorer: the mock serves 1,000 deterministic documents for every explorer-* index (in memory, fresh per group).
MOCK_EXTRA="--indices 300 --nodes 12" group data-explorer 10s
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60" group ilm-settings-edit 10s
# ILM > Indices "only unmanaged", roll over and delete of a data stream, and the bulk ILM policy change with its impact preview.
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60" group ilm-only-unmanaged 10s
MOCK_EXTRA="--indices 300 --nodes 12" group datastreams-rollover-delete 10s
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60 --ilm-by-age" group ilm-bulk 10s
# Capacity planner: the mock's nodes are tiered by default; the ILM-managed indices get a phase that follows their age.
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60 --ilm-by-age" group capacity 10s
MOCK_EXTRA="--indices 300 --nodes 12" group nodes-watermarks 10s
# Indices and shards of the node detail on the pristine 50,000 / 200 mock (windows of the busiest node, latency, heap).
group node-shards 10s
# Repositories and snapshots (backlog item 21): the mock seeds the repositories ap-fs (14 snapshots) and ap-s3; a snapshot or restore started in the test runs 30 s.
MOCK_EXTRA="--indices 300 --nodes 12" group snapshots 10s
# Snapshot lifecycle policies (the Policies tab of Snapshots): the mock seeds nightly, hourly-logs, and weekly-archive; writes change its state.
MOCK_EXTRA="--indices 300 --nodes 12" group slm 10s
MOCK_EXTRA="${SMALL} --relocating 300 --planned 400" group relocating-hints 10s
MOCK_EXTRA="--indices 300 --nodes 12 --relocating 0 --desired-balance not-found" group relocating-states 10s
# Browser notifications when a long action ends: the Notification API is a recording stub, the end of a relocation is the mock's answer with no active recovery.
MOCK_EXTRA="--indices 300 --nodes 12 --relocating 30" group notifications 10s
# Editable limits (backlog item 12): the permission pre-check answers granted, denied, no _security API, or fails;
# a write of the outgoing-recoveries limit is refused with a 403. The size estimate of the planned moves
# (item 14) on the full 50,000 / 200 cluster with more planned moves than the 5,000 the list keeps.
MOCK_EXTRA="--indices 300 --nodes 12 --relocating 0 --forbid-setting node_concurrent_outgoing_recoveries" group relocating-edit 10s
for mode in denied no-security broken; do
  MOCK_EXTRA="--indices 300 --nodes 12 --relocating 0 --privileges ${mode} --forbid-setting node_concurrent_outgoing_recoveries" \
    group_variant "relocating-edit-perm-${mode}" relocating-edit-perm 10s APERIO_E2E_PERM="${mode}"
done
MOCK_EXTRA="--relocating 0 --planned 5500" group relocating-planned-size 10s
# The time to balance of the planned moves: a range from the recovery limits, and the refused desired balance naming the privilege.
MOCK_EXTRA="--indices 300 --nodes 12 --relocating 0 --planned 300" group relocating-planned-eta 10s
MOCK_EXTRA="--indices 300 --nodes 12 --relocating 0 --desired-balance forbidden" group relocating-planned-forbidden 10s
# Why a planned move has not started: the explain of the moves on screen (reasons, badge, setting link, notice), and the refused explain API.
MOCK_EXTRA="--indices 300 --nodes 12 --relocating 0 --planned 300" group relocating-planned-reasons 10s
MOCK_EXTRA="--indices 300 --nodes 12 --relocating 0 --planned 300 --refuse-paths /_cluster/allocation/explain" group relocating-planned-reasons-denied 10s
# The Allocation screen (Monitor > Allocation): the default mock has unassigned shards and answers the allocation explain API.
MOCK_EXTRA="--indices 300 --nodes 12 --planned 100" group allocation 10s
# The same screen for an account that may not explain shards (403 from POST _cluster/allocation/explain and from the desired balance): the notices name the privileges.
MOCK_EXTRA="--indices 300 --nodes 12 --planned 100 --desired-balance forbidden --refuse-paths /_cluster/allocation/explain" group allocation-denied 10s
# The Performance screen: the broken mock has queues, rejections and a long master queue, so every findings source reports something.
MOCK_EXTRA="--indices 300 --nodes 12 --broken" group performance 2s
# Rates and Hot spots, the rate chips, and the density map layers: growing counters, 12 nodes, 600 indices.
MOCK_EXTRA="--indices 600 --nodes 12" group rates-hotspots 2s
# The Health check: the default mock, plus a second server with `[health_check] disabled` (the restricted runs are in group_ops_restricted).
group_healthcheck() {
  wanted healthcheck || return 0
  local port2=$((OFF + 9662)) MOCK_EXTRA="--indices 300 --nodes 12"
  echo ">> healthcheck.spec.ts (fresh mock, ap-server without and with disabled checks)"
  start_mock healthcheck
  write_mock_config 10s
  sed "s/^listen = .*/listen = \"127.0.0.1:${port2}\"/" "${WORK}/mock.toml" > "${WORK}/mock-hc-disabled.toml"
  printf '\n[health_check]\ndisabled = ["tiny_shards", "cpu"]\ndated_ds_ignore = ["legacy-dated-"]\n' >> "${WORK}/mock-hc-disabled.toml"
  start_server "${WORK}/mock.toml" "${SERVER_PORT}" app
  start_server "${WORK}/mock-hc-disabled.toml" "${port2}" hc-disabled
  run_spec healthcheck healthcheck.spec.ts APERIO_E2E_URL="${SERVER_URL}" APERIO_E2E_DISABLED_URL="http://127.0.0.1:${port2}/"
  stop_server hc-disabled
  stop_server app
  stop_mock
}
group_healthcheck

# The Force merge advisor: 2,000 indices (a few fragmented ones at fixed places), ILM-managed indices that follow their age, and a
# second server with lowered [force_merge] thresholds so that the cold-tier policy without a forcemerge action shows segments_pile_up.
group_forcemerge() {
  wanted forcemerge || return 0
  local port2=$((OFF + 9663)) MOCK_EXTRA="--indices 2000 --nodes 12 --ilm-managed 300 --ilm-by-age"
  echo ">> forcemerge.spec.ts (fresh mock, ap-server with default and with lowered force_merge thresholds)"
  start_mock forcemerge
  write_mock_config 10s
  sed "s/^listen = .*/listen = \"127.0.0.1:${port2}\"/" "${WORK}/mock.toml" > "${WORK}/mock-fm-ilm.toml"
  printf '\n[force_merge]\nmin_segments_per_shard = 2\nilm_pile_up_min_indices = 1\nmin_remaining_lifetime_days = 0\nmin_shard_gb = 0\nmin_age_days = 0\n' >> "${WORK}/mock-fm-ilm.toml"
  start_server "${WORK}/mock.toml" "${SERVER_PORT}" app
  start_server "${WORK}/mock-fm-ilm.toml" "${port2}" fm-ilm
  run_spec forcemerge forcemerge.spec.ts APERIO_E2E_URL="${SERVER_URL}" APERIO_E2E_ILM_URL="http://127.0.0.1:${port2}/"
  stop_server fm-ilm
  stop_server app
  stop_mock
}
group_forcemerge
# README screenshots (docs/img): an all-green mock (--healthy), a --broken mock for the three Health check images, and a calm
# green mock for the Force merge advisor; writes the images only with APERIO_E2E_SCREENSHOTS=1.
# Only when selected with --only, so a full run never rewrites the images.
if [[ ${#ONLY[@]} -gt 0 ]]; then
  MOCK_EXTRA="--indices 2000 --nodes 12 --ilm-managed 300 --ilm-by-age --healthy" group_variant readme-screenshots-main readme-screenshots 2s \
    APERIO_E2E_SCREENSHOTS=1 APERIO_E2E_SHOTS_SET=main APERIO_E2E_MOCK="${MOCK_URL}"
  MOCK_EXTRA="--indices 2000 --nodes 12 --ilm-managed 300 --ilm-by-age --broken" group_variant readme-screenshots-broken readme-screenshots 2s \
    APERIO_E2E_SCREENSHOTS=1 APERIO_E2E_SHOTS_SET=broken APERIO_E2E_MOCK="${MOCK_URL}"
  MOCK_EXTRA="--indices 2000 --nodes 12 --ilm-managed 300 --ilm-by-age --healthy" group_variant readme-screenshots-fm readme-screenshots 10s \
    APERIO_E2E_SCREENSHOTS=1 APERIO_E2E_SHOTS_SET=fm APERIO_E2E_MOCK="${MOCK_URL}"
fi
# Landing page screenshots (docs/img): tiered nodes, ILM-managed indices, shards moving and planned to move; same rule as above.
if [[ ${#ONLY[@]} -gt 0 ]]; then
  MOCK_EXTRA="--indices 2000 --nodes 12 --ilm-managed 300 --ilm-by-age --healthy --relocating 40 --planned 60" group site-screenshots 2s \
    APERIO_E2E_SCREENSHOTS=1
fi
group events 1s \
  APERIO_E2E_MOCK="${MOCK_URL}" APERIO_E2E_BACKEND="http://127.0.0.1:${SERVER_PORT}" \
  APERIO_E2E_RESTART_CMD="${WORK}/app-server.sh"

group events-kinds 5s

# ---------------------------------------------------------------- authentication modes per cluster
# Three small mocks (A: elastic/changeme, B: other/otherpass, C: open) and two fresh servers:
# one without an application login (--auth none) and one with it (--dev-auth). The spec signs in
# and out of clusters (cookies, throttle counters), hence fresh processes like every other group.
write_auth_configs() {
  cat > "${WORK}/auth-nologin.toml" <<EOF
[server]
listen = "127.0.0.1:${AUTH_NOLOGIN_PORT}"

[cache]
refresh_interval = "2s"

[[clusters]]
id = "basic-a"
name = "Basic A"
url = "http://127.0.0.1:${AUTH_MOCK_A_PORT}"
auth = "basic"

[[clusters]]
id = "basic-b"
name = "Basic B"
url = "http://127.0.0.1:${AUTH_MOCK_B_PORT}"
auth = "basic"

[[clusters]]
id = "open-c"
name = "Open C"
url = "http://127.0.0.1:${AUTH_MOCK_C_PORT}"
auth = "none"

[[clusters]]
id = "wrong-none"
name = "Wrong none"
url = "http://127.0.0.1:${AUTH_MOCK_A_PORT}"
auth = "none"
EOF
  cat > "${WORK}/auth-login.toml" <<EOF
[server]
listen = "127.0.0.1:${AUTH_LOGIN_PORT}"

[cache]
refresh_interval = "2s"

[ui]
public_cluster_list = false

[[clusters]]
id = "dbl-basic"
name = "Double sign-in"
url = "http://127.0.0.1:${AUTH_MOCK_A_PORT}"
auth = "basic"

[[clusters]]
id = "login-a"
name = "Login forwarded"
url = "http://127.0.0.1:${AUTH_MOCK_A_PORT}"
EOF
  # The default: an application login and a public cluster list (the picker is the first screen).
  cat > "${WORK}/auth-public.toml" <<EOF
[server]
listen = "127.0.0.1:${AUTH_PUBLIC_PORT}"

[cache]
refresh_interval = "2s"

[[clusters]]
id = "pub-basic"
name = "Public basic"
url = "http://127.0.0.1:${AUTH_MOCK_A_PORT}"
auth = "basic"

[[clusters]]
id = "pub-open"
name = "Public open"
url = "http://127.0.0.1:${AUTH_MOCK_C_PORT}"
auth = "none"

[[clusters]]
id = "pub-login"
name = "Public login"
url = "http://127.0.0.1:${AUTH_MOCK_A_PORT}"
EOF
}

group_cluster_auth() {
  wanted cluster-auth || return 0
  echo ">> cluster-auth.spec.ts (fresh mocks A/B/C, ap-server --auth none and --dev-auth)"
  start_auth_mock a "${AUTH_MOCK_A_PORT}" APERIO_E2E_AUTH_MOCK_A_PORT elastic changeme
  start_auth_mock b "${AUTH_MOCK_B_PORT}" APERIO_E2E_AUTH_MOCK_B_PORT other otherpass
  start_auth_mock c "${AUTH_MOCK_C_PORT}" APERIO_E2E_AUTH_MOCK_C_PORT
  start_auth_mock d "${AUTH_MOCK_D_PORT}" APERIO_E2E_AUTH_MOCK_D_PORT elastic changeme no-security-api
  write_auth_configs
  start_server "${WORK}/auth-nologin.toml" "${AUTH_NOLOGIN_PORT}" auth-nologin "--auth none --insecure-cookies"
  start_server "${WORK}/auth-login.toml" "${AUTH_LOGIN_PORT}" auth-login "--dev-auth --insecure-cookies"
  start_server "${WORK}/auth-public.toml" "${AUTH_PUBLIC_PORT}" auth-public "--dev-auth --insecure-cookies"
  run_spec cluster-auth cluster-auth.spec.ts \
    APERIO_E2E_URL="http://127.0.0.1:${AUTH_NOLOGIN_PORT}/" APERIO_E2E_APP_LOGIN_URL="http://127.0.0.1:${AUTH_LOGIN_PORT}/" \
    APERIO_E2E_APP_PUBLIC_URL="http://127.0.0.1:${AUTH_PUBLIC_PORT}/" \
    APERIO_E2E_MOCK_A="http://127.0.0.1:${AUTH_MOCK_A_PORT}" APERIO_E2E_MOCK_B="http://127.0.0.1:${AUTH_MOCK_B_PORT}" \
    APERIO_E2E_MOCK_C="http://127.0.0.1:${AUTH_MOCK_C_PORT}" APERIO_E2E_MOCK_D="http://127.0.0.1:${AUTH_MOCK_D_PORT}"
  stop_server auth-nologin
  stop_server auth-login
  stop_server auth-public
  stop_auth_mock a
  stop_auth_mock b
  stop_auth_mock c
  stop_auth_mock d
}
group_cluster_auth

# OpenID Connect sign-in: the mock identity provider on 127.0.0.1 and ap-server (opened as localhost, so another site) with one mock ES.
group_oidc() {
  wanted oidc || return 0
  echo ">> oidc.spec.ts (ap-mockidp on 127.0.0.1:${OIDC_IDP_PORT}, ap-server opened as localhost:${OIDC_APP_PORT})"
  [[ -x "${MOCKIDP_BIN}" ]] || { echo "ap-mockidp is missing: run without --skip-build" >&2; return 1; }
  MOCK_EXTRA="--indices 200 --nodes 6" start_mock oidc
  require_free "${OIDC_IDP_PORT}" APERIO_E2E_OIDC_IDP_PORT
  "${MOCKIDP_BIN}" --listen "127.0.0.1:${OIDC_IDP_PORT}" --public-host 127.0.0.1 --client-id aperio --client-secret e2e-secret \
    --redirect-uri "http://localhost:${OIDC_APP_PORT}/api/auth/oidc/callback" > "${WORK}/oidc-idp.log" 2>&1 &
  echo $! > "${WORK}/oidc-idp.pid"
  wait_http "http://127.0.0.1:${OIDC_IDP_PORT}/.well-known/openid-configuration" "the mock identity provider"
  cat > "${WORK}/oidc.toml" <<EOF
[server]
listen = "127.0.0.1:${OIDC_APP_PORT}"

# The login screen comes first (the cluster list is public by default).
[ui]
public_cluster_list = false

[auth]
provider = "oidc"

[auth.oidc]
issuer = "http://127.0.0.1:${OIDC_IDP_PORT}"
client_id = "aperio"
client_secret = "e2e-secret"
external_url = "http://localhost:${OIDC_APP_PORT}"
display_name = "Mock IdP"
logout_redirect = true

[[clusters]]
id = "mock"
name = "Mock"
url = "http://127.0.0.1:${MOCK_PORT}"
auth = "basic"
EOF
  start_server "${WORK}/oidc.toml" "${OIDC_APP_PORT}" oidc "--insecure-cookies"
  run_spec oidc oidc.spec.ts APERIO_E2E_URL="http://localhost:${OIDC_APP_PORT}/" APERIO_E2E_IDP="http://127.0.0.1:${OIDC_IDP_PORT}"
  stop_server oidc
  if [[ -f "${WORK}/oidc-idp.pid" ]]; then kill_pid "$(cat "${WORK}/oidc-idp.pid")"; fi
  rm -f "${WORK}/oidc-idp.pid"
  stop_mock
}
group_oidc


# oidc-keycloak: the OpenID Connect sign-in against a REAL Keycloak (docker/compose.oidc.yaml) in a real browser. Runs with --real
# when Keycloak answers on 8180, or on request with --only oidc-keycloak. The application is on the fixed port 9110 of
# docker/oidc/aperio.oidc.toml (the realm registers that redirect address).
group_oidc_keycloak() {
  if [[ ${#ONLY[@]} -gt 0 ]]; then wanted_real oidc-keycloak || return 0; else [[ "${REAL}" == 1 ]] || return 0; fi
  local kc="${APERIO_E2E_KEYCLOAK_URL:-http://localhost:8180}"
  if ! curl -fsS -m 5 -o /dev/null "${kc}/realms/aperio/.well-known/openid-configuration" 2>/dev/null; then
    echo ">> oidc-keycloak: ${kc} is not reachable (docker compose -f docker/compose.oidc.yaml up -d), skipped"
    printf '%s\t%s\t0\t0\t0\t0\t0\n' "oidc-keycloak" "SKIP" >> "${SUMMARY}"
    return 0
  fi
  echo ">> oidc-keycloak.spec.ts (Keycloak ${kc}, ap-server on localhost:9110)"
  start_server "${ROOT}/docker/oidc/aperio.oidc.toml" 9110 oidc-keycloak "--insecure-cookies"
  run_spec oidc-keycloak oidc-keycloak.spec.ts APERIO_E2E_URL="http://localhost:9110/" APERIO_E2E_KEYCLOAK="${kc}"
  stop_server oidc-keycloak
}
group_oidc_keycloak


# ---------------------------------------------------------------- Application login: local accounts, trusted proxy
# Local accounts: `[auth] provider = "local"` with one account whose Argon2id hash `ap-server hash-password` made just now.
group_local_login() {
  wanted local-login || return 0
  local port=$((OFF + 9670)) pass="e2e-local-secret" hash
  echo ">> local-login.spec.ts (fresh mock, ap-server with a local account)"
  start_auth_mock c "${AUTH_MOCK_C_PORT}" APERIO_E2E_AUTH_MOCK_C_PORT
  hash="$(printf '%s\n' "${pass}" | "${SERVER_BIN}" hash-password)"
  cat > "${WORK}/local-login.toml" <<EOF
[server]
listen = "127.0.0.1:${port}"

[cache]
refresh_interval = "2s"

[ui]
public_cluster_list = false

[auth]
provider = "local"

[[auth.local.users]]
name = "erin"
password_hash = "${hash}"

[[clusters]]
id = "open"
name = "Open mock"
url = "http://127.0.0.1:${AUTH_MOCK_C_PORT}"
auth = "none"
EOF
  start_server "${WORK}/local-login.toml" "${port}" local-login "--insecure-cookies"
  run_spec local-login local-login.spec.ts APERIO_E2E_URL="http://127.0.0.1:${port}/" \
    APERIO_E2E_LOCAL_USER=erin APERIO_E2E_LOCAL_PASS="${pass}"
  stop_server local-login
  stop_auth_mock c
}
group_local_login

# Trusted proxy: the browser plays the proxy (the peer is 127.0.0.1, listed in trusted_proxies); a second server lists only
# 192.0.2.1, so the same header reaches it from a peer it does not trust.
write_proxy_login_config() { # port trusted-peer
  cat > "${WORK}/proxy-login-$1.toml" <<EOF
[server]
listen = "127.0.0.1:$1"

[cache]
refresh_interval = "2s"

[ui]
public_cluster_list = false

[auth]
provider = "proxy"

[auth.proxy]
trusted_proxies = ["$2"]
logout_url = "/oauth2/sign_out"

[[clusters]]
id = "open"
name = "Open mock"
url = "http://127.0.0.1:${AUTH_MOCK_C_PORT}"
auth = "none"
EOF
}
group_proxy_login() {
  wanted proxy-login || return 0
  local port=$((OFF + 9671)) port2=$((OFF + 9672))
  echo ">> proxy-login.spec.ts (fresh mock, two ap-servers with the proxy provider)"
  start_auth_mock c "${AUTH_MOCK_C_PORT}" APERIO_E2E_AUTH_MOCK_C_PORT
  write_proxy_login_config "${port}" 127.0.0.1
  write_proxy_login_config "${port2}" 192.0.2.1
  start_server "${WORK}/proxy-login-${port}.toml" "${port}" proxy-login "--insecure-cookies"
  start_server "${WORK}/proxy-login-${port2}.toml" "${port2}" proxy-login-distrusted "--insecure-cookies"
  run_spec proxy-login proxy-login.spec.ts APERIO_E2E_URL="http://127.0.0.1:${port}/" \
    APERIO_E2E_DISTRUSTED_URL="http://127.0.0.1:${port2}/"
  stop_server proxy-login
  stop_server proxy-login-distrusted
  stop_auth_mock c
}
group_proxy_login

# ---------------------------------------------------------------- Search analysis, cluster switcher, tab sessions, branding, menu groups
# Search analysis: one fresh mock and two servers, one without and one with `[search_analysis] slowlog_index = "slowlog-demo"`.
group_search_analysis() {
  wanted search-analysis || return 0
  local port2=$((OFF + 9660)) MOCK_EXTRA="--indices 300 --nodes 12"
  echo ">> search-analysis.spec.ts (fresh mock, ap-server without and with a slow-log source)"
  start_mock search-analysis
  write_mock_config 10s
  sed "s/^listen = .*/listen = \"127.0.0.1:${port2}\"/" "${WORK}/mock.toml" > "${WORK}/mock-slowlog.toml"
  printf '\n[search_analysis]\nslowlog_index = "slowlog-demo"\n' >> "${WORK}/mock-slowlog.toml"
  start_server "${WORK}/mock.toml" "${SERVER_PORT}" app
  start_server "${WORK}/mock-slowlog.toml" "${port2}" sa-slowlog
  run_spec search-analysis search-analysis.spec.ts APERIO_E2E_URL="${SERVER_URL}" APERIO_E2E_SLOWLOG_URL="http://127.0.0.1:${port2}/"
  stop_server sa-slowlog
  stop_server app
  stop_mock
}
group_search_analysis

# Cluster switcher: a server with two clusters (the default config) and one with nine (the filter appears from eight).
group_switcher() {
  wanted switcher || return 0
  local port2=$((OFF + 9661)) MOCK_EXTRA="--indices 300 --nodes 12" i
  echo ">> switcher.spec.ts (fresh mock, ap-server with 2 and with 9 clusters)"
  start_mock switcher
  write_mock_config 10s
  {
    printf '[server]\nlisten = "127.0.0.1:%s"\n\n[cache]\nrefresh_interval = "10s"\n\n[ui]\npublic_cluster_list = false\n' "${port2}"
    i=0
    for name in Alpha Bravo Charlie Delta Echo Foxtrot Golf Hotel India; do
      i=$((i + 1))
      printf '\n[[clusters]]\nid = "c%s"\nname = "%s"\nurl = "http://127.0.0.1:%s"\n' "${i}" "${name}" "${MOCK_PORT}"
    done
  } > "${WORK}/switcher-many.toml"
  start_server "${WORK}/mock.toml" "${SERVER_PORT}" app
  start_server "${WORK}/switcher-many.toml" "${port2}" sw-many
  run_spec switcher switcher.spec.ts APERIO_E2E_URL="${SERVER_URL}" APERIO_E2E_MANY_URL="http://127.0.0.1:${port2}/"
  stop_server sw-many
  stop_server app
  stop_mock
}
group_switcher

# Tab sessions: the cluster-auth mocks A (elastic / changeme) and B (other / otherpass) behind a server without an application login.
group_tab_sessions() {
  wanted tab-sessions || return 0
  echo ">> tab-sessions.spec.ts (fresh mocks A/B, ap-server --auth none)"
  start_auth_mock a "${AUTH_MOCK_A_PORT}" APERIO_E2E_AUTH_MOCK_A_PORT elastic changeme
  start_auth_mock b "${AUTH_MOCK_B_PORT}" APERIO_E2E_AUTH_MOCK_B_PORT other otherpass
  write_auth_configs
  start_server "${WORK}/auth-nologin.toml" "${AUTH_NOLOGIN_PORT}" auth-nologin "--auth none --insecure-cookies"
  run_spec tab-sessions tab-sessions.spec.ts APERIO_E2E_URL="http://127.0.0.1:${AUTH_NOLOGIN_PORT}/"
  stop_server auth-nologin
  stop_auth_mock a
  stop_auth_mock b
}
group_tab_sessions

# Branding (favicons, wordmark) and the menu groups with the tour of every screen: read-only, a small mock is enough.
MOCK_EXTRA="--indices 300 --nodes 12" group branding 10s
MOCK_EXTRA="--indices 300 --nodes 12" group menu-groups 10s
# Every table of every screen has sortable headers or an explicit exemption (needs ILM-managed indices and moving shards for those tables).
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60 --relocating 50 --planned 60" group sortable-headers 10s
# No data cell of the windowed tables is cut (numbers, chips, the widest role set), light and dark, 1440 and 1000 px.
MOCK_EXTRA="--indices 300 --nodes 12 --ilm-managed 60 --relocating 50 --planned 60" group clipped-cells 10s

# ---------------------------------------------------------------- accounts with partial rights (ARCHITECTURE 5.24, 5.25)
# Four small mocks model the accounts of the restricted.spec.ts clusters (the first three see only the
# indices logs-app-* and logs-nginx-*):
#   native-a  no cluster privilege (every cluster-level API is refused with 403; _security/_authenticate works)
#   native-b  the cluster privilege monitor (reads of the cluster work; writes, ILM, snapshots, templates do not)
#   ror       ReadonlyREST 1.59: refusals are 401, no _security API, only GET / is allowed
#   partial   an account that may do everything except that _cat/nodes and _cluster/health are refused (401), and
#             a cluster settings write of node_concurrent_outgoing_recoveries is refused (403): a refusal to learn
VISIBLE=logs-app-,logs-nginx-
start_restricted_mock() { # name port env-var ready-path flags...
  local name="$1" port="$2" var="$3" ready="$4"
  shift 4
  require_free "${port}" "${var}"
  "${MOCK_BIN}" --listen "127.0.0.1:${port}" --indices 600 --nodes 12 --user "${ES_USER}" --password "${ES_PASS}" "$@" \
    > "${WORK}/restricted-mock-${name}.log" 2>&1 &
  echo $! > "${WORK}/restricted-mock-${name}.pid"
  wait_http "http://127.0.0.1:${port}${ready}" "restricted mock ${name}" -u "${ES_USER}:${ES_PASS}"
}

stop_restricted_mock() { local f="${WORK}/restricted-mock-$1.pid"; [[ -f "$f" ]] && kill_pid "$(cat "$f")"; rm -f "$f"; }

write_restricted_config() {
  cat > "${WORK}/restricted.toml" <<EOF
[server]
listen = "127.0.0.1:${RESTRICTED_PORT}"

[cache]
refresh_interval = "2s"

[ui]
public_cluster_list = false

[[clusters]]
id = "native-a"
name = "Native A"
url = "http://127.0.0.1:${RESTRICTED_MOCK_A_PORT}"

[[clusters]]
id = "native-b"
name = "Native B"
url = "http://127.0.0.1:${RESTRICTED_MOCK_B_PORT}"

[[clusters]]
id = "ror"
name = "ReadonlyREST"
url = "http://127.0.0.1:${RESTRICTED_MOCK_C_PORT}"
auth = "basic"
auth_check = "root"

[[clusters]]
id = "partial"
name = "Partial"
url = "http://127.0.0.1:${RESTRICTED_MOCK_D_PORT}"
EOF
}

group_restricted() {
  wanted restricted || return 0
  echo ">> restricted.spec.ts (fresh mocks A/B/C/D, ap-server --dev-auth)"
  start_restricted_mock a "${RESTRICTED_MOCK_A_PORT}" APERIO_E2E_RESTRICTED_MOCK_A_PORT /_security/_authenticate --restrict-cluster --visible-prefixes "${VISIBLE}"
  start_restricted_mock b "${RESTRICTED_MOCK_B_PORT}" APERIO_E2E_RESTRICTED_MOCK_B_PORT /_security/_authenticate --grant-cluster monitor --visible-prefixes "${VISIBLE}"
  start_restricted_mock c "${RESTRICTED_MOCK_C_PORT}" APERIO_E2E_RESTRICTED_MOCK_C_PORT / --restrict-style ror159 --restrict-cluster --no-security-api --visible-prefixes "${VISIBLE}"
  start_restricted_mock d "${RESTRICTED_MOCK_D_PORT}" APERIO_E2E_RESTRICTED_MOCK_D_PORT / --refuse-paths /_cat/nodes,/_cluster/health --forbid-setting node_concurrent_outgoing_recoveries
  write_restricted_config
  start_server "${WORK}/restricted.toml" "${RESTRICTED_PORT}" restricted "--dev-auth --insecure-cookies"
  run_spec restricted restricted.spec.ts APERIO_E2E_URL="http://127.0.0.1:${RESTRICTED_PORT}/" \
    APERIO_E2E_RESTRICTED_MOCK_A="http://127.0.0.1:${RESTRICTED_MOCK_A_PORT}"
  stop_server restricted
  stop_restricted_mock a
  stop_restricted_mock b
  stop_restricted_mock c
  stop_restricted_mock d
}
group_restricted

# The Health check and Performance screens on accounts with partial rights: the restricted mocks and server of the group above,
# the same spec files run with APERIO_E2E_VARIANT=restricted (clusters native-a and partial).
group_ops_restricted() {
  wanted healthcheck || wanted performance || return 0
  echo ">> healthcheck / performance on accounts with partial rights (fresh mocks A/D, ap-server --dev-auth)"
  start_restricted_mock a "${RESTRICTED_MOCK_A_PORT}" APERIO_E2E_RESTRICTED_MOCK_A_PORT /_security/_authenticate --restrict-cluster --visible-prefixes "${VISIBLE}"
  start_restricted_mock b "${RESTRICTED_MOCK_B_PORT}" APERIO_E2E_RESTRICTED_MOCK_B_PORT /_security/_authenticate --grant-cluster monitor --visible-prefixes "${VISIBLE}"
  start_restricted_mock c "${RESTRICTED_MOCK_C_PORT}" APERIO_E2E_RESTRICTED_MOCK_C_PORT / --restrict-style ror159 --restrict-cluster --no-security-api --visible-prefixes "${VISIBLE}"
  start_restricted_mock d "${RESTRICTED_MOCK_D_PORT}" APERIO_E2E_RESTRICTED_MOCK_D_PORT / --refuse-paths /_cat/nodes,/_cluster/health --forbid-setting node_concurrent_outgoing_recoveries
  write_restricted_config
  start_server "${WORK}/restricted.toml" "${RESTRICTED_PORT}" restricted "--dev-auth --insecure-cookies"
  if wanted healthcheck; then
    run_spec healthcheck-restricted healthcheck.spec.ts APERIO_E2E_URL="http://127.0.0.1:${RESTRICTED_PORT}/" APERIO_E2E_VARIANT=restricted
  fi
  if wanted performance; then
    run_spec performance-restricted performance.spec.ts APERIO_E2E_URL="http://127.0.0.1:${RESTRICTED_PORT}/" APERIO_E2E_VARIANT=restricted
  fi
  stop_server restricted
  stop_restricted_mock a
  stop_restricted_mock b
  stop_restricted_mock c
  stop_restricted_mock d
}
group_ops_restricted

# ---------------------------------------------------------------- real Elasticsearch (--real)
es_curl() { curl -sk -u "${ES_USER}:${ES_PASS}" -H 'Content-Type: application/json' "$@"; }

real_fixtures() { # port
  local p="$1" i
  # A fixed starting point every run: the detail spec expects exactly one document.
  es_curl -o /dev/null -X DELETE "https://localhost:${p}/apdetail-test" || true
  es_curl -o /dev/null -X PUT "https://localhost:${p}/apdetail-test" -d '{"settings":{"number_of_shards":1,"number_of_replicas":0,"analysis":{"analyzer":{"my_an":{"type":"custom","tokenizer":"standard","filter":["lowercase"]}}}},"mappings":{"properties":{"title":{"type":"text","analyzer":"my_an","fields":{"raw":{"type":"keyword","ignore_above":256}}},"when":{"type":"date"},"user":{"properties":{"name":{"type":"keyword"},"age":{"type":"integer"}}},"tags":{"type":"nested","properties":{"k":{"type":"keyword"}}}},"runtime":{"day_of_week":{"type":"keyword","script":{"source":"emit(doc[\"when\"].value.dayOfWeekEnum.toString())"}}}}}' || true
  es_curl -o /dev/null -X POST "https://localhost:${p}/apdetail-test/_doc?refresh=true" -d '{"title":"Hello World","when":"2026-10-29T10:00:00Z"}' || true
  es_curl -o /dev/null -X POST "https://localhost:${p}/_security/role/ap_limited" -d '{"cluster":["monitor"],"indices":[{"names":["apdetail-*"],"privileges":["view_index_metadata"]}]}' || true
  es_curl -o /dev/null -X POST "https://localhost:${p}/_security/user/aplimited" -d '{"password":"limited-pass-1","roles":["ap_limited"]}' || true
  # The events specs delete and close indices with this prefix: a fresh set every run.
  es_curl -o /dev/null -X DELETE "https://localhost:${p}/ape2e-*" || true
  for i in $(seq -w 1 20); do
    es_curl -o /dev/null -X PUT "https://localhost:${p}/ape2e-${i}" -d '{"settings":{"number_of_shards":1,"number_of_replicas":0}}' || true
  done
}

run_real() { # id port
  local id="$1" port="$2"
  echo ">> real ${id} (https://localhost:${port})"
  real_fixtures "${port}"
  : > "${WORK}/real-server.log"
  write_real_config
  start_server "${WORK}/real.toml" "${REAL_PORT}" real
  local url="http://127.0.0.1:${REAL_PORT}/"
  if wanted_real detail-real; then
    # The low-privilege account is a native X-Pack user (_security API): a ReadonlyREST stack has
    # none, so its 403 check is left out there (the real-screens spec covers its refusals).
    local limited=(APERIO_E2E_REAL_LIMITED_USER=aplimited APERIO_E2E_REAL_LIMITED_PASS=limited-pass-1)
    if [[ "$(es_curl -o /dev/null -w '%{http_code}' --max-time 10 "https://localhost:${port}/_security/_authenticate" || true)" != 200 ]]; then
      echo "   detail-real ${id}: no _security API on this stack, the limited-account check is skipped"
      limited=()
    fi
    run_spec "detail-real-${id}" detail-real.spec.ts APERIO_E2E_URL="${url}" APERIO_E2E_REAL_CLUSTER="${id}" ${limited[@]+"${limited[@]}"}
  fi
  if wanted_real overview-real; then
    run_spec "overview-real-${id}" overview-real.spec.ts APERIO_E2E_URL="${url}" APERIO_E2E_REAL_CLUSTER="${id}" \
      APERIO_E2E_REAL_PREFIX=ape2e-
  fi
  if wanted_real events; then
    run_spec "events-real-${id}" events.spec.ts APERIO_E2E_URL="${url}" APERIO_E2E_CLUSTER="${id}" \
      APERIO_E2E_MOCK="https://localhost:${port}" APERIO_E2E_INDEX_PREFIX=ape2e- NODE_TLS_REJECT_UNAUTHORIZED=0 \
      APERIO_E2E_BACKEND="http://127.0.0.1:${REAL_PORT}" APERIO_E2E_RESTART_CMD="${WORK}/real-server.sh"
  fi
  stop_server real
}

if [[ "${REAL}" == 1 ]]; then
  for pair in "es8 9201" "es9 9202"; do
    read -r id port <<< "${pair}"
    # Nothing to run for this cluster when --only names none of its specs.
    if ! { wanted_real detail-real || wanted_real overview-real || wanted_real events; }; then continue; fi
    if curl -sk -o /dev/null -u "${ES_USER}:${ES_PASS}" --max-time 5 "https://localhost:${port}/"; then
      run_real "${id}" "${port}"
    else
      echo ">> real ${id}: https://localhost:${port} is not reachable (colima start; docker compose -f docker/compose.yaml up -d), skipped"
      printf '%s\t%s\t0\t0\t0\t0\t0\n' "real-${id}" "SKIP" >> "${SUMMARY}"
    fi
  done
fi

# cluster-auth-real: native Elasticsearch accounts on the dev stack WITHOUT any LDAP (the server runs
# with --auth none, every cluster signs in on its own). es8-open (an Elasticsearch without security
# on ${OPEN_ES_URL}, started by hand) is only configured when it answers.
write_real_auth_config() { # with-open (0|1), then the ids of the reachable basic clusters (es8 and/or es9)
  local with_open="$1"
  shift
  cat > "${WORK}/real-auth.toml" <<EOF
[server]
listen = "127.0.0.1:${REAL_AUTH_PORT}"

[cache]
refresh_interval = "2s"
EOF
  local id check=""
  # ReadonlyREST has no _security API, so its accounts are verified with GET / (auth_check = "root").
  case "${APERIO_REAL_STACK:-}" in ror*) check='auth_check = "root"' ;; esac
  for id in "$@"; do
    case "${id}" in
      es8) cat >> "${WORK}/real-auth.toml" <<EOF

[[clusters]]
id = "es8-basic"
name = "ES 8 basic"
url = "https://localhost:9201"
insecure = true
auth = "basic"
${check}
EOF
        ;;
      es9) cat >> "${WORK}/real-auth.toml" <<EOF

[[clusters]]
id = "es9-basic"
name = "ES 9 basic"
url = "https://localhost:9202"
insecure = true
auth = "basic"
${check}
EOF
        ;;
    esac
  done
  if [[ "${with_open}" == 1 ]]; then
    cat >> "${WORK}/real-auth.toml" <<EOF

[[clusters]]
id = "es8-open"
name = "ES 8 open"
url = "${OPEN_ES_URL}"
auth = "none"
EOF
  fi
}

# Only one Elasticsearch cluster runs at a time (scripts/stack.sh es8 | es9 | ror8 | ...), so the
# config holds just the reachable ones and the spec skips the tests of the others with the reason.
run_real_auth() {
  wanted_real cluster-auth-real || return 0
  local pair id p open=0 up=() ids=()
  for pair in "es8 9201" "es9 9202"; do
    read -r id p <<< "${pair}"
    if curl -sk -o /dev/null -u "${ES_USER}:${ES_PASS}" --max-time 5 "https://localhost:${p}/"; then
      up+=("${id}")
      ids+=("${id}-basic")
    else
      echo ">> cluster-auth-real: https://localhost:${p} (${id}) is not reachable in this turn, its tests are skipped"
    fi
  done
  if [[ ${#up[@]} -eq 0 ]]; then
    echo ">> cluster-auth-real: no cluster of the dev stack is reachable (scripts/stack.sh es8 | es9), skipped"
    printf '%s\t%s\t0\t0\t0\t0\t0\n' "cluster-auth-real" "SKIP" >> "${SUMMARY}"
    return 0
  fi
  if curl -fsS -o /dev/null --max-time 5 "${OPEN_ES_URL}/" 2>/dev/null; then
    open=1
  else
    echo ">> cluster-auth-real: no Elasticsearch without security at ${OPEN_ES_URL} (start it by hand; set APERIO_E2E_OPEN_ES_URL), the es8-open tests are skipped"
  fi
  local idlist
  idlist=$(IFS=,; echo "${ids[*]}")
  echo ">> cluster-auth-real.spec.ts (ap-server --auth none; ${idlist}$([[ ${open} == 1 ]] && echo ', es8-open'))"
  write_real_auth_config "${open}" "${up[@]}"
  start_server "${WORK}/real-auth.toml" "${REAL_AUTH_PORT}" real-auth "--auth none --insecure-cookies"
  run_spec cluster-auth-real cluster-auth-real.spec.ts APERIO_E2E_URL="http://127.0.0.1:${REAL_AUTH_PORT}/" \
    APERIO_E2E_OPEN_ES="${open}" APERIO_E2E_REAL_CLUSTERS="${idlist}" APERIO_E2E_REAL_USER="${ES_USER}" APERIO_E2E_REAL_PASS="${ES_PASS}"
  stop_server real-auth
}

if [[ "${REAL}" == 1 ]]; then run_real_auth; fi

# real-screens: every screen against the real stack (the native dev stack, or a ReadonlyREST stack:
# scripts/stack.sh). Every cluster signs in on its own (--auth none, auth = "basic"); a stack without
# the _security API (ReadonlyREST) checks the account with GET / (auth_check = "root"). The second
# pass of the spec signs in as a restricted account: reader/secret and limited/secret on a
# ReadonlyREST stack (docker/ror/readonlyrest.yml), aplimited/limited-pass-1 on the native one.
write_real_screens_config() { # id url auth_check
  cat > "${WORK}/real-screens.toml" <<EOF
[server]
listen = "127.0.0.1:${REAL_SCREENS_PORT}"

[cache]
refresh_interval = "2s"

[[clusters]]
id = "$1"
name = "$1"
url = "$2"
insecure = true
auth = "basic"
auth_check = "$3"
EOF
}

run_real_screens() {
  wanted_real real-screens || return 0
  local pair id port code kind check reader limited dataadmin
  for pair in "es8 9201" "es9 9202"; do
    read -r id port <<< "${pair}"
    if ! curl -sk -o /dev/null -u "${ES_USER}:${ES_PASS}" --max-time 5 "https://localhost:${port}/"; then
      echo ">> real-screens ${id}: https://localhost:${port} is not reachable (scripts/stack.sh), skipped"
      printf '%s\t%s\t0\t0\t0\t0\t0\n' "real-screens-${id}" "SKIP" >> "${SUMMARY}"
      continue
    fi
    code=$(curl -sk -o /dev/null -w '%{http_code}' -u "${ES_USER}:${ES_PASS}" --max-time 10 "https://localhost:${port}/_security/_authenticate" || true)
    if [[ "${code}" == 200 ]]; then
      kind=native; check=authenticate; reader=""; limited="aplimited:limited-pass-1"
      dataadmin="A=apda_a:apda-ui-pw-1,B=apda_b:apda-ui-pw-1"
      real_fixtures "${port}"
    else
      kind=ror; check=root; reader="reader:secret"; limited="limited:secret"
      dataadmin="dataadmin=dataadmin:secret"
    fi
    echo ">> real-screens.spec.ts ${id} (https://localhost:${port}, ${kind} security)"
    write_real_screens_config "${id}" "https://localhost:${port}" "${check}"
    start_server "${WORK}/real-screens.toml" "${REAL_SCREENS_PORT}" real-screens "--auth none --insecure-cookies"
    run_spec "real-screens-${id}" real-screens.spec.ts APERIO_E2E_URL="http://127.0.0.1:${REAL_SCREENS_PORT}/" \
      APERIO_E2E_REAL_CLUSTER="${id}" APERIO_E2E_REAL_STACK="${kind}" APERIO_E2E_ES="https://localhost:${port}" \
      APERIO_E2E_REAL_USER="${ES_USER}" APERIO_E2E_REAL_PASS="${ES_PASS}" \
      APERIO_E2E_REAL_READER="${reader}" APERIO_E2E_REAL_LIMITED="${limited}" APERIO_E2E_REAL_DATAADMIN="${dataadmin}" NODE_TLS_REJECT_UNAUTHORIZED=0
    stop_server real-screens
  done
}

if [[ "${REAL}" == 1 ]]; then run_real_screens; fi

# ---------------------------------------------------------------- summary
echo
echo "================================ E2E summary ================================"
printf '%-22s %-5s %6s %6s %7s %6s %6s\n' spec result passed failed skipped flaky secs
while IFS=$'\t' read -r label verdict passed failed skipped flaky secs; do
  printf '%-22s %-5s %6s %6s %7s %6s %6s\n' "${label}" "${verdict}" "${passed}" "${failed}" "${skipped}" "${flaky}" "${secs}"
done < "${SUMMARY}"

# Key numbers: the lines the measuring specs print (kept in target/e2e/results/<spec>.log).
key() { # label, pattern, title
  local f="${WORK}/results/$1.log"
  [[ -f "$f" ]] && grep -E "$2" "$f" | head -12 | sed "s/^ *//; s/^/  [$1] /" || true
}
echo
echo "Key numbers (JS heap, long tasks, frame times, latencies):"
key memory 'JS heap:|frame time while scrolling|long tasks|time to first rows|DOM nodes'
key overview-perf 'overview '
key console-perf 'console-perf'
key grid-memory 'JS heap:|frame time during pan|canvas draw cost|long tasks \(>50 ms\) during zoom|time to first complete paint|held data peak'
key node-type-perf 'grid request latency|slice, |aggregate K|JS heap after|long tasks'
key node-shards 'node shards '
key relocating-perf 'relocating '
key relocating-planned-size 'planned sizes'
key cluster-settings-perf 'cluster settings perf'
key firstrender 'first render'
key flow 'time to first rows'
key events 'mutation ->'
if grep -q 'PASS\*' "${SUMMARY}"; then echo "PASS* = passed only after a retry (see the log of that spec in ${WORK}/results/)"; fi
echo "Logs and JSON reports: ${WORK}/results/"
echo "============================================================================="
if [[ "${FAILED}" != 0 ]]; then echo "RESULT: FAILED"; exit 1; fi
echo "RESULT: ALL GREEN"
