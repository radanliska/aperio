#!/usr/bin/env bash
# Seeds a multi-node ReadonlyREST stack (docker/ror/compose-multi.yaml), idempotent: creates the
# missing demo-* indices (1000 in total, 1 primary + 1 replica each, 5 small documents each) and
# pins a few of them to the warm and cold tier by tier preference. Test data only.
#   docker/ror/seed-multi.sh <port>     (default 9201)
set -euo pipefail
PORT=${1:-9201}
ES="https://localhost:$PORT"
curl_es() { curl -sk -m 120 -u elastic:changeme -H 'content-type: application/json' "$@"; }

have=$(curl_es "$ES/_cat/indices/demo-*?h=index" | grep -c '^demo-' || true)
if [ "$have" -ge 1000 ]; then
  echo "seed: $have demo-* indices already exist, nothing to do"
  exit 0
fi

settings() { echo "{\"settings\":{\"number_of_shards\":1,\"number_of_replicas\":1$1}}"; }
create() { # name [extra settings json fragment]
  curl_es -o /dev/null -w '' -X PUT "$ES/$1" -d "$(settings "${2:-}")" || echo "seed: creating $1 failed" >&2
}
export -f create curl_es settings
export ES

names=$(for i in $(seq 1 995); do printf 'demo-%04d\n' "$i"; done)
echo "$names" | xargs -P 6 -I{} bash -c 'create {}'
for i in 1 2 3; do create "demo-warm-0$i" ',"index.routing.allocation.include._tier_preference":"data_warm,data_hot"'; done
for i in 1 2; do create "demo-cold-0$i" ',"index.routing.allocation.include._tier_preference":"data_cold,data_warm,data_hot"'; done

# A few documents per index (one bulk request per 200 indices), then flush so the sizes show.
for chunk in $(seq 0 4); do
  {
    for i in $(seq $((chunk * 199 + 1)) $((chunk * 199 + 199))); do
      [ "$i" -le 995 ] || continue
      for d in 1 2 3 4 5; do
        printf '{"index":{"_index":"demo-%04d"}}\n{"n":%d,"msg":"seed document %d of demo-%04d"}\n' "$i" "$d" "$d" "$i"
      done
    done
  } | curl_es -o /dev/null -X POST "$ES/_bulk" --data-binary @-
done
curl_es -o /dev/null -X POST "$ES/demo-*/_flush"
echo "seed: $(curl_es "$ES/_cat/indices/demo-*?h=index" | grep -c '^demo-') demo-* indices"
