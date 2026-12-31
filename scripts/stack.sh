#!/usr/bin/env bash
# Switch the real Elasticsearch test stack. Only ONE complete ES stack may run at a time (the
# Docker VM is small): every other stack is stopped first, then the wanted one is started and
# awaited. Containers and volumes are kept (never removed).
#   scripts/stack.sh es8      ES 8.19 alone (single node, LDAP), https://localhost:9201
#   scripts/stack.sh es9      ES 9.4 alone (8 nodes in hot/warm/cold tiers, LDAP), https://localhost:9202
#   scripts/stack.sh native   both of the above together (the dev stack of docker/compose.yaml; needs about 10 GB of the Docker VM)
#   scripts/stack.sh ror8     Elasticsearch 8.19.26 + ReadonlyREST 1.73.1 on https://localhost:9201
#   scripts/stack.sh ror9     Elasticsearch 9.4.10 + ReadonlyREST 1.73.1 on https://localhost:9202
#   scripts/stack.sh ror8m    ror8 as a 10-node cluster (3 masters, one voting-only; 2 hot, 2 warm, 2 cold in zones dc1/dc2; coordinating node), https://localhost:9201
#   scripts/stack.sh ror9m    ror9 as the same 10-node cluster, https://localhost:9202
#   scripts/stack.sh down     stop every ES container (the small ldap and app containers stay)
#   scripts/stack.sh status   show what runs
set -euo pipefail
cd "$(dirname "$0")/.."

NATIVE=(-f docker/compose.yaml)
ROR=(-f docker/ror/compose.yaml)
WAIT_SECS=${STACK_WAIT_SECS:-600}

native_es() { docker compose "${NATIVE[@]}" ps -a --format '{{.Service}}' 2>/dev/null | grep '^es' || true; }

stop_native() {
  local svc
  svc=$(native_es | tr '\n' ' ')
  # The mutual-TLS stack (docker/compose.pki.yaml) is part of the same project, so name its file too.
  # shellcheck disable=SC2086
  [ -z "$svc" ] || docker compose "${NATIVE[@]}" -f docker/compose.pki.yaml --profile pki stop $svc >/dev/null
}

stop_ror() {
  docker compose "${ROR[@]}" --profile ror8 --profile ror9 stop >/dev/null 2>&1 || true
  local v
  for v in 8 9; do
    V=$v docker compose -p "aperio-ror${v}m" -f docker/ror/compose-multi.yaml stop >/dev/null 2>&1 || true
  done
}

# Multi-node variants (docker/ror/compose-multi.yaml): ror8m (V=8) and ror9m (V=9).
multi_env() {
  if [ "$1" = ror8m ]; then
    export V=8 BASE_IMAGE=beshultd/elasticsearch-readonlyrest:8.19.26-ror-1.73.1 HOST_PORT=9201
  else
    export V=9 BASE_IMAGE=beshultd/elasticsearch-readonlyrest:9.4.10-ror-1.73.1 HOST_PORT=9202
  fi
}

# wait_multi <port> <label> <green|yellow>: all 10 nodes joined and the status reached
wait_multi() {
  local port=$1 label=$2 want=$3 deadline body status nodes
  deadline=$((SECONDS + WAIT_SECS))
  while [ $SECONDS -lt $deadline ]; do
    body=$(curl -sk -m 5 -u elastic:changeme "https://localhost:$port/_cluster/health" || true)
    status=$(echo "$body" | grep -oE '"status":"[a-z]+"' | cut -d'"' -f4 || true)
    nodes=$(echo "$body" | grep -oE '"number_of_nodes":[0-9]+' | cut -d: -f2 || true)
    if [ "${nodes:-0}" = 10 ] && { [ "$status" = green ] || { [ "$want" = yellow ] && [ "$status" = yellow ]; }; }; then
      echo "$label is up: https://localhost:$port (status $status, $nodes nodes)"
      return 0
    fi
    sleep 5
  done
  echo "timeout after ${WAIT_SECS}s waiting for $label on port $port (want $want, 10 nodes)" >&2
  return 1
}

# wait_http <port> <label> [<jq-ish grep pattern>]
wait_es() {
  local port=$1 label=$2 want=$3 deadline body
  deadline=$((SECONDS + WAIT_SECS))
  while [ $SECONDS -lt $deadline ]; do
    body=$(curl -sk -m 5 -u elastic:changeme "https://localhost:$port/_cluster/health" || true)
    if echo "$body" | grep -qE "$want"; then
      echo "$label is up: https://localhost:$port ($(echo "$body" | grep -oE '"status":"[a-z]+"|"number_of_nodes":[0-9]+' | tr '\n' ' '))"
      return 0
    fi
    sleep 5
  done
  echo "timeout after ${WAIT_SECS}s waiting for $label on port $port" >&2
  return 1
}

case "${1:-}" in
  ror8 | ror9)
    stack=$1
    stop_native
    stop_ror
    # STACK_NO_BUILD=1 starts the image that already exists (no registry access is needed).
    build_flag=--build
    [ -z "${STACK_NO_BUILD:-}" ] || build_flag=--no-build
    docker compose "${ROR[@]}" --profile "$stack" up -d "$build_flag" "$stack"
    wait_es "$([ "$stack" = ror8 ] && echo 9201 || echo 9202)" "$stack" '"status":"(green|yellow)"'
    echo "Accounts: elastic/changeme (all), reader/secret (read only), limited/secret (aplimited-* only), dataadmin/secret (apda-a-* and apda-b-* only)"
    ;;
  ror8m | ror9m)
    stack=$1
    stop_native
    stop_ror
    multi_env "$stack"
    [ -n "${STACK_NO_BUILD:-}" ] || docker compose -p "aperio-${stack}" -f docker/ror/compose-multi.yaml build master-1
    docker compose -p "aperio-${stack}" -f docker/ror/compose-multi.yaml up -d
    port=$HOST_PORT
    wait_multi "$port" "$stack" green
    docker/ror/seed-multi.sh "$port"
    wait_multi "$port" "$stack" green
    echo "Accounts: elastic/changeme (all), reader/secret (read only), limited/secret (aplimited-* only), dataadmin/secret (apda-a-* and apda-b-* only)"
    ;;
  es8)
    # ES 8 alone: every other Elasticsearch container is stopped first.
    stop_ror
    stop_native
    docker compose "${NATIVE[@]}" up -d es8
    wait_es 9201 "ES 8 (native)" '"status":"(green|yellow)"'
    ;;
  es9)
    # ES 9 alone (the 8 nodes of the tiered cluster).
    stop_ror
    stop_native
    docker compose "${NATIVE[@]}" up -d es9 es9b es9c es9d es9warm1 es9warm2 es9cold1 es9cold2
    wait_es 9202 "ES 9 (native)" '"status":"green".*"number_of_nodes":8|"number_of_nodes":8.*"status":"green"'
    ;;
  native)
    stop_ror
    docker compose "${NATIVE[@]}" up -d
    wait_es 9201 "ES 8 (native)" '"status":"(green|yellow)"'
    wait_es 9202 "ES 9 (native)" '"status":"green".*"number_of_nodes":8|"number_of_nodes":8.*"status":"green"'
    ;;
  down)
    stop_native
    stop_ror
    echo "all Elasticsearch containers stopped"
    ;;
  status)
    docker ps --format 'table {{.Names}}\t{{.Status}}\t{{.Ports}}'
    ;;
  *)
    echo "usage: scripts/stack.sh <es8|es9|native|ror8|ror9|ror8m|ror9m|down|status>" >&2
    exit 2
    ;;
esac
