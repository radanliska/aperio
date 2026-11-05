#!/usr/bin/env bash
# One-time setup for the local dev stack: maps every user of the LDAP realm to the superuser role
# on both Elasticsearch instances (the app expects "a single role that can do everything").
set -euo pipefail

PASSWORD="${ELASTIC_PASSWORD:-changeme}"

for port in 9201 9202; do
  echo "Configuring Elasticsearch on port ${port}"
  curl -sk -u "elastic:${PASSWORD}" -X PUT "https://localhost:${port}/_security/role_mapping/ldap-superusers" \
    -H 'Content-Type: application/json' \
    -d '{"enabled":true,"roles":["superuser"],"rules":{"field":{"realm.name":"ldap1"}}}'
  echo
done
