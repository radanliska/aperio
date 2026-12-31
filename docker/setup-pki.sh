#!/usr/bin/env bash
# One-time setup for the mutual-TLS test stack (compose.pki.yaml): maps the users of the PKI realm
# `pki1` (the client certificate CN=aperio-client) to the superuser role, as docker/setup.sh does for
# the LDAP realm. The request itself needs the client certificate at the TLS level and the password
# of `elastic` at the HTTP level, because the stack refuses connections without a certificate.
# Run against a live Elasticsearch 8.19.26 (client certificate accepted, untrusted and expired ones refused, none required).
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
PKI="${PKI_OUT:-${DIR}/certs/pki}"
PASSWORD="${ELASTIC_PASSWORD:-changeme}"

echo "Configuring Elasticsearch on port 9204"
curl -sk --cert "${PKI}/client.crt" --key "${PKI}/client.key" -u "elastic:${PASSWORD}" \
  -X PUT "https://localhost:9204/_security/role_mapping/pki-superusers" \
  -H 'Content-Type: application/json' \
  -d '{"enabled":true,"roles":["superuser"],"rules":{"field":{"realm.name":"pki1"}}}'
echo
echo "Check (as the certificate alone, no password; expect username aperio-client, realm pki1):"
curl -sk --cert "${PKI}/client.crt" --key "${PKI}/client.key" "https://localhost:9204/_security/_authenticate"
echo
