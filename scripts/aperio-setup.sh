#!/usr/bin/env bash
# aperio-setup.sh: prepares everything Aperio needs behind HTTPS in the current directory.
#
#   - a private CA and a server certificate (ECDSA P-256, with the host names and IPs you use)
#   - the session key
#   - Caddyfile (TLS 1.3 only by default), a short docker-compose.yaml, and aperio.toml (only if missing)
#
# Existing files are kept. Run it again after a host name change, or with --renew to issue a new
# server certificate. Needs: bash, openssl, docker with the compose plugin (or docker-compose).
#
# Usage: ./aperio-setup.sh [--host NAME] [--port 9000] [--san NAME_OR_IP]... [--tls 1.3|1.2]
#                          [--image IMAGE] [--proxy-image IMAGE] [--renew] [--start]
set -euo pipefail

HOST="$(hostname -f 2>/dev/null || hostname)"
PORT=9000
TLS=1.3
IMAGE="radan16/aperio:0.7.1"
PROXY_IMAGE="caddy:2"
RENEW=0
START=0
EXTRA_SAN=()

usage() { sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit "${1:-0}"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --host) HOST="$2"; shift 2 ;;
    --port) PORT="$2"; shift 2 ;;
    --san) EXTRA_SAN+=("$2"); shift 2 ;;
    --tls) TLS="$2"; shift 2 ;;
    --image) IMAGE="$2"; shift 2 ;;
    --proxy-image) PROXY_IMAGE="$2"; shift 2 ;;
    --renew) RENEW=1; shift ;;
    --start) START=1; shift ;;
    -h|--help) usage 0 ;;
    *) echo "unknown option: $1" >&2; usage 1 ;;
  esac
done

case "$TLS" in 1.3) TLS_LINE="protocols tls1.3" ;; 1.2) TLS_LINE="protocols tls1.2 tls1.3" ;;
  *) echo "--tls must be 1.3 or 1.2" >&2; exit 1 ;; esac
case "$PORT" in ''|*[!0-9]*) echo "--port must be a number" >&2; exit 1 ;; esac

command -v openssl >/dev/null || { echo "openssl is required" >&2; exit 1; }
command -v docker  >/dev/null || { echo "docker is required" >&2; exit 1; }
if docker compose version >/dev/null 2>&1; then COMPOSE="docker compose"
elif command -v docker-compose >/dev/null 2>&1; then COMPOSE="docker-compose"
else echo "docker compose (or docker-compose) is required" >&2; exit 1; fi

mkdir -p certs
umask 022

# ---- Subject alternative names -----------------------------------------------------------
is_ip() { [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ || "$1" == *:* ]]; }
SANS=("$HOST" "$(echo "$HOST" | cut -d. -f1)" "localhost" "127.0.0.1")
if command -v hostname >/dev/null && hostname -I >/dev/null 2>&1; then
  for ip in $(hostname -I); do SANS+=("$ip"); done
fi
SANS+=("${EXTRA_SAN[@]+"${EXTRA_SAN[@]}"}")
SAN_TEXT=""; i_dns=0; i_ip=0; SEEN=" "; UNIQ=()
for s in "${SANS[@]}"; do
  [ -n "$s" ] || continue
  case "$SEEN" in *" $s "*) continue ;; esac
  SEEN="$SEEN$s "
  UNIQ+=("$s")
  if is_ip "$s"; then i_ip=$((i_ip+1)); SAN_TEXT="${SAN_TEXT}IP.${i_ip} = ${s}"$'\n'
  else i_dns=$((i_dns+1)); SAN_TEXT="${SAN_TEXT}DNS.${i_dns} = ${s}"$'\n'; fi
done

# ---- Private CA (kept for ten years) ----------------------------------------------------
if [ ! -s certs/ca.key ] || [ ! -s certs/ca.crt ]; then
  echo ">> creating the private CA (certs/ca.crt)"
  openssl ecparam -name prime256v1 -genkey -noout -out certs/ca.key
  openssl req -new -x509 -key certs/ca.key -sha256 -days 3650 -out certs/ca.crt \
    -subj "/CN=Aperio local CA ($HOST)" \
    -addext "basicConstraints=critical,CA:TRUE,pathlen:0" \
    -addext "keyUsage=critical,keyCertSign,cRLSign"
fi

# ---- Server certificate (re-issued when a name is missing, on --renew, or when expiring) ---
need_cert=0
if [ "$RENEW" = 1 ] || [ ! -s certs/server.crt ] || [ ! -s certs/server.key ]; then need_cert=1
elif ! openssl x509 -in certs/server.crt -noout -checkend $((30*86400)) >/dev/null 2>&1; then need_cert=1
else
  have="$(openssl x509 -in certs/server.crt -noout -text | tr ',' '\n' | sed 's/^ *//')"
  for s in "${UNIQ[@]}"; do
    if is_ip "$s"; then echo "$have" | grep -q "IP Address:$s" || need_cert=1
    else echo "$have" | grep -q "DNS:$s" || need_cert=1; fi
  done
fi
if [ "$need_cert" = 1 ]; then
  echo ">> issuing the server certificate for: ${UNIQ[*]}"
  tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
  openssl ecparam -name prime256v1 -genkey -noout -out certs/server.key
  openssl req -new -key certs/server.key -subj "/CN=$HOST" -out "$tmp/server.csr"
  {
    echo "basicConstraints=CA:FALSE"
    echo "keyUsage=critical,digitalSignature"
    echo "extendedKeyUsage=serverAuth"
    echo "subjectAltName=@alt"
    echo "[alt]"
    printf '%s' "$SAN_TEXT"
  } > "$tmp/ext.cnf"
  openssl x509 -req -in "$tmp/server.csr" -CA certs/ca.crt -CAkey certs/ca.key -CAcreateserial \
    -out certs/server.crt -days 825 -sha256 -extfile "$tmp/ext.cnf" >/dev/null 2>&1
  rm -f certs/ca.srl
else
  echo ">> the server certificate is up to date (use --renew to issue a new one)"
fi
chmod 600 certs/*.key
chmod 644 certs/*.crt

# ---- Session key (never overwritten: a new key logs everyone out) ------------------------
if [ ! -s session_key ]; then
  echo ">> creating session_key"
  openssl rand -base64 32 > session_key
fi
chmod 644 session_key      # the container user 10001 must be able to read it

# ---- Caddyfile and docker-compose.yaml (written every time, they hold no secrets) ----------
cat > Caddyfile <<EOF
{
    auto_https off
}

https://${HOST}:9000, https://:9000 {
    tls /certs/server.crt /certs/server.key {
        ${TLS_LINE}
    }
    reverse_proxy aperio:9000 {
        flush_interval -1
    }
}
EOF

cat > docker-compose.yaml <<EOF
services:
  aperio:
    image: ${IMAGE}
    restart: unless-stopped
    read_only: true
    cap_drop: [ALL]
    user: "10001:10001"
    volumes:
      - ./aperio.toml:/etc/aperio/aperio.toml:ro
      - ./session_key:/run/secrets/session_key:ro
    expose: ["9000"]

  proxy:
    image: ${PROXY_IMAGE}
    restart: unless-stopped
    depends_on: [aperio]
    ports: ["${PORT}:9000"]
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - ./certs:/certs:ro
EOF

# ---- aperio.toml: only a starting point, never overwritten ------------------------------
if [ ! -s aperio.toml ]; then
  cat > aperio.toml <<'EOF'
[server]
session_key_file = "/run/secrets/session_key"

[session]
idle_timeout = "8h"
max_age = "7d"

# No application login: every cluster asks for its own account. Put LDAP here instead
# (provider = "ldap" and an [auth.ldap] section) to require a sign-in to Aperio first.
[auth]
provider = "none"

[[clusters]]
id = "main"
name = "My cluster"
url = "https://elasticsearch.example.com:9200"
auth = "basic"
# auth_check = "root"     # ReadonlyREST or a proxy in front of Elasticsearch
# ca_file = "/etc/aperio/es-ca.pem"
# insecure = true         # only for a self-signed certificate (the UI flags it)
EOF
  echo ">> wrote a starter aperio.toml: edit the cluster URL"
fi

cat <<EOF

Done. Files in $(pwd):
  certs/ca.crt        the CA certificate: import it into the browser/OS once (Authorities)
  certs/server.crt    the server certificate (valid 825 days)
  TLS                 $([ "$TLS" = 1.3 ] && echo '1.3 only' || echo '1.2 and 1.3')
  Caddyfile, docker-compose.yaml, aperio.toml, session_key

Start:   $COMPOSE up -d
Open:    https://${HOST}:${PORT}
Logs:    $COMPOSE logs -f
EOF

if [ "$START" = 1 ]; then
  echo ">> starting"
  $COMPOSE up -d
fi
