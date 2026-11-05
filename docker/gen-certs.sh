#!/usr/bin/env bash
# TEST CERTIFICATES AND KEYS ONLY, for the local dev stack. Never use them in production.
# Prepares certificates for the app overlay (compose.app.yaml). Idempotent; output goes to
# docker/certs/ (private keys inside, never commit them):
#   es8-ca.pem, es9-ca.pem     the auto-generated HTTP CAs of the dev Elasticsearch containers
#                              (copied out of the running containers; run `compose up -d` first)
#   ldaps-ca.pem               a throwaway CA that signed the LDAPS test server's certificate
#   ldaps.pem, ldaps.key       certificate (SAN: ldaps, localhost) and key of the glauth LDAPS service
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
OUT="${DIR}/certs"
mkdir -p "${OUT}"
COMPOSE=(docker compose -f "${DIR}/compose.yaml")

for svc in es8 es9; do
  echo "Exporting the ${svc} HTTP CA"
  "${COMPOSE[@]}" cp "${svc}:/usr/share/elasticsearch/config/certs/http_ca.crt" "${OUT}/${svc}-ca.pem"
done

if [[ ! -f "${OUT}/ldaps.pem" ]]; then
  echo "Generating the LDAPS test CA and server certificate"
  tmp="$(mktemp -d)"
  trap 'rm -rf "${tmp}"' EXIT
  printf 'basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n' >"${tmp}/ca.ext"
  printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:ldaps,DNS:localhost\n' >"${tmp}/leaf.ext"
  openssl req -x509 -newkey rsa:2048 -nodes -days 825 -subj "/CN=aperio test LDAPS CA" \
    -keyout "${tmp}/ca.key" -out "${OUT}/ldaps-ca.pem" -extensions v3_ca -config /dev/stdin <<'CNF' 2>/dev/null
[req]
distinguished_name = dn
x509_extensions = v3_ca
prompt = no
[dn]
CN = aperio test LDAPS CA
[v3_ca]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
CNF
  openssl req -new -newkey rsa:2048 -nodes -subj "/CN=ldaps" -keyout "${OUT}/ldaps.key" -out "${tmp}/leaf.csr" 2>/dev/null
  openssl x509 -req -in "${tmp}/leaf.csr" -CA "${OUT}/ldaps-ca.pem" -CAkey "${tmp}/ca.key" -CAcreateserial -CAserial "${tmp}/ca.srl" \
    -days 825 -extfile "${tmp}/leaf.ext" -out "${OUT}/ldaps.pem" 2>/dev/null
  chmod 644 "${OUT}/ldaps.key" # test key only; the glauth container must be able to read it
fi
chmod 644 "${OUT}"/*.pem # readable by the non-root container user (uid 10001)
ls -l "${OUT}"
