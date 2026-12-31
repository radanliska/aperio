#!/usr/bin/env bash
# TEST CERTIFICATES AND KEYS ONLY, for the mutual-TLS test stack (compose.pki.yaml). Never use them
# in production. Idempotent; output goes to docker/certs/pki/ (private keys inside, never commit
# them; the directory is git-ignored with the rest of docker/certs):
#   client-ca.pem                 CA that Elasticsearch trusts for client certificates (PKI realm)
#   client.crt, client.key        the certificate Aperio presents (CN=aperio-client), signed by client-ca
#   other-ca.pem                  a second CA that Elasticsearch does NOT trust
#   untrusted.crt, untrusted.key  a client certificate signed by other-ca (Elasticsearch must refuse it)
#   server.crt, server.key        the HTTPS certificate of the Elasticsearch container (signed by client-ca)
#   expired.crt, expired.key      a client certificate signed by client-ca that expired in January 2020
# The keys are PKCS#8 PEM without a passphrase (Aperio does not support passphrases) and mode 0644
# so the Elasticsearch container user can read the ones it needs; they are test keys.
# Set PKI_OUT to write somewhere else (for example a temporary directory to try the script).
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
OUT="${PKI_OUT:-${DIR}/certs/pki}"
mkdir -p "${OUT}"
tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT

make_ca() { # name
  [[ -f "${OUT}/$1-ca.pem" ]] && return
  echo "Generating the CA $1"
  openssl req -x509 -newkey rsa:2048 -nodes -days 825 -subj "/CN=aperio test $1 CA" \
    -keyout "${tmp}/$1-ca.key" -out "${OUT}/$1-ca.pem" -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null
  # Kept (outside the output directory) so later runs can sign more certificates.
  cp "${tmp}/$1-ca.key" "${OUT}/.$1-ca.key"
}

make_client() { # name ca [days]   (a certificate that is valid for 825 days from now)
  local name="$1" ca="$2"
  [[ -f "${OUT}/${name}.crt" ]] && return
  echo "Generating the client certificate ${name} (CA ${ca})"
  printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=clientAuth\n' >"${tmp}/client.ext"
  openssl req -new -newkey rsa:2048 -nodes -subj "/CN=aperio-client" -keyout "${tmp}/${name}.rsa.key" -out "${tmp}/${name}.csr" 2>/dev/null
  openssl pkcs8 -topk8 -nocrypt -in "${tmp}/${name}.rsa.key" -out "${OUT}/${name}.key"
  openssl x509 -req -in "${tmp}/${name}.csr" -CA "${OUT}/${ca}-ca.pem" -CAkey "${OUT}/.${ca}-ca.key" -CAcreateserial \
    -CAserial "${tmp}/ca.srl" -days 825 -extfile "${tmp}/client.ext" -out "${OUT}/${name}.crt" 2>/dev/null
}

make_server() { # ca: the HTTPS certificate of the Elasticsearch container (localhost, 127.0.0.1)
  local ca="$1"
  [[ -f "${OUT}/server.crt" ]] && return
  echo "Generating the server certificate (CA ${ca})"
  printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,DNS:es8-pki,IP:127.0.0.1\n' >"${tmp}/server.ext"
  openssl req -new -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout "${tmp}/server.rsa.key" -out "${tmp}/server.csr" 2>/dev/null
  openssl pkcs8 -topk8 -nocrypt -in "${tmp}/server.rsa.key" -out "${OUT}/server.key"
  openssl x509 -req -in "${tmp}/server.csr" -CA "${OUT}/${ca}-ca.pem" -CAkey "${OUT}/.${ca}-ca.key" -CAcreateserial \
    -CAserial "${tmp}/ca.srl" -days 825 -extfile "${tmp}/server.ext" -out "${OUT}/server.crt" 2>/dev/null
}

make_expired_client() { # name ca: `openssl ca` is the portable way to choose the validity period
  local name="$1" ca="$2"
  [[ -f "${OUT}/${name}.crt" ]] && return
  echo "Generating the expired client certificate ${name} (CA ${ca})"
  mkdir -p "${tmp}/ca-db"
  : >"${tmp}/ca-db/index.txt"
  echo 1000 >"${tmp}/ca-db/serial"
  cat >"${tmp}/ca.cnf" <<CNF
[ca]
default_ca = ca_default
[ca_default]
dir = ${tmp}/ca-db
database = \$dir/index.txt
new_certs_dir = \$dir
serial = \$dir/serial
default_md = sha256
policy = policy_any
unique_subject = no
copy_extensions = none
[policy_any]
commonName = supplied
[ext]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = clientAuth
CNF
  openssl req -new -newkey rsa:2048 -nodes -subj "/CN=aperio-client" -keyout "${tmp}/${name}.rsa.key" -out "${tmp}/${name}.csr" 2>/dev/null
  openssl pkcs8 -topk8 -nocrypt -in "${tmp}/${name}.rsa.key" -out "${OUT}/${name}.key"
  openssl ca -batch -config "${tmp}/ca.cnf" -cert "${OUT}/${ca}-ca.pem" -keyfile "${OUT}/.${ca}-ca.key" \
    -in "${tmp}/${name}.csr" -out "${OUT}/${name}.crt" -startdate 20200101000000Z -enddate 20200102000000Z \
    -extensions ext -notext 2>/dev/null
}

make_ca client
make_ca other
make_client client client
make_client untrusted other
make_server client
make_expired_client expired client

chmod 644 "${OUT}"/*.pem "${OUT}"/*.crt "${OUT}"/*.key # test keys only
chmod 600 "${OUT}"/.*-ca.key
ls -l "${OUT}"
