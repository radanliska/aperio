# Getting started: Aperio behind HTTPS

Aperio keeps its sign-ins in `Secure` cookies, so for anything other than `localhost` it must be opened over HTTPS. `scripts/aperio-setup.sh` prepares everything for that in one directory: a private CA, a server certificate, a session key, a Caddy reverse proxy, a `docker-compose.yaml`, and a starter `aperio.toml`.

By default there is no login to Aperio itself: you open it, pick a cluster, and sign in with an Elasticsearch account. Elasticsearch decides what that account may do. An LDAP or Active Directory login in front of Aperio is an advanced option (`[auth]` and `[auth.ldap]`, see [CONFIGURATION.md](CONFIGURATION.md)); nothing in this guide needs it. To try Aperio on one machine first, without HTTPS and without the setup script, use the README quick start: one `docker run` of `radan16/aperio:latest` (with `--add-host host.docker.internal:host-gateway` when your Elasticsearch runs on the same machine as Docker), open http://localhost:9000, and type the URL of your Elasticsearch; it also has the variant with a config file and a session key. Both variants were run against a real Elasticsearch 8 and 9 for this guide.

## 1. Prerequisites

- A Linux host (or any machine) with Docker and the compose plugin (`docker compose`) or `docker-compose`.
- `bash` and `openssl`.
- Network access from that host to your Elasticsearch (8.x or 9.x).
- The script and nothing else: get `scripts/aperio-setup.sh` from this repository.

## 2. Run the script

Create an empty directory, then run the script from it:

```bash
mkdir aperio && cd aperio
/path/to/aperio-setup.sh --host aperio.example.com
```

Options:

| Option | Meaning |
|---|---|
| `--host NAME` | The name users type in the browser. Default: the machine's FQDN. |
| `--port N` | The HTTPS port published on the host. Default 9000. |
| `--san NAME_OR_IP` | An extra name or IP for the certificate; repeatable. Host name, short name, `localhost`, `127.0.0.1`, and the host's own IPs are always included. |
| `--tls 1.3\|1.2` | Minimum TLS version of the proxy. Default 1.3 only; `1.2` allows 1.2 and 1.3. |
| `--image IMAGE` | The Aperio image. Default `radan16/aperio:0.9.1`. |
| `--proxy-image IMAGE` | The proxy image. Default `caddy:2`. |
| `--renew` | Issue a new server certificate (the CA is kept). |
| `--start` | Run `docker compose up -d` at the end. |

Existing files are kept. `Caddyfile` and `docker-compose.yaml` are rewritten every time (they hold no secrets); `aperio.toml`, `session_key`, and the CA are never overwritten. Running the script again after a host name change re-issues the certificate when a name is missing. Never replace `session_key` on a running installation: a new key signs everyone out.

The result in the directory: `certs/ca.crt`, `certs/server.crt`, `certs/*.key`, `session_key`, `Caddyfile`, `docker-compose.yaml`, `aperio.toml`. `docker/compose.example.yaml` in this repository shows the same compose file with comments.

## 3. Trust the CA in your browser

The certificate is signed by a private CA, so browsers warn until they trust it. Import `certs/ca.crt` once on each client machine, as an authority:

- **macOS:** open the file in Keychain Access (System keychain), open its Trust section, and set "Always Trust".
- **Windows:** `certutil -addstore -f Root ca.crt`, or the Certificate Manager, Trusted Root Certification Authorities.
- **Linux (system):** copy it to `/usr/local/share/ca-certificates/aperio-ca.crt` and run `update-ca-certificates`. Chrome and Firefox keep their own stores: import it under Settings, Privacy and security, Certificates, Authorities.

Keep `certs/ca.key` private; anyone holding it can mint certificates your clients trust.

## 4. Edit aperio.toml

The starter file has one cluster and no application login. No LDAP is needed to start: without an `[auth]` section Aperio has no login screen of its own and each cluster asks for an Elasticsearch account:

```toml
[server]
session_key_file = "/run/secrets/session_key"

[[clusters]]
id = "main"
name = "Production"
url = "https://es-prod.example.com:9200"
auth = "basic"
# auth_check = "root"
# ca_file = "/etc/aperio/es-ca.pem"
# insecure = true

[[clusters]]
id = "test"
name = "Test (no security)"
url = "http://es-test.example.com:9200"
auth = "none"
```

Add one `[[clusters]]` block per cluster. Per cluster:

- `auth` is how users authenticate to Elasticsearch:
  - `login`: users sign in to Aperio with LDAP or AD and the same account is used toward the cluster. It needs the optional application login (`provider = "ldap"` with an `[auth.ldap]` section, see docs/CONFIGURATION.md); without one Aperio refuses to start.
  - `basic` (the default): each user types an Elasticsearch username and password for that cluster at sign-in.
  - `none`: no credentials are sent (Elasticsearch without security); anyone who can open Aperio can use that cluster.
- `auth_check = "root"` (only with `auth = "basic"`) checks the sign-in with `GET /` instead of the `_security` API. Use it with ReadonlyREST or a proxy in front of Elasticsearch, where `_security/_authenticate` is not available.
- `ca_file` trusts a private CA for that cluster. Mount the PEM file into the container (the commented volume in the compose file) and point `ca_file` at the path inside the container.
- `insecure = true` skips certificate verification for that cluster, like `curl --insecure`. The UI flags it. Prefer `ca_file`.

Every key is described in [CONFIGURATION.md](CONFIGURATION.md). Restart after editing: `docker compose restart aperio`.

## 5. Start

```bash
docker compose up -d
docker compose logs -f
```

Open `https://aperio.example.com:9000` (the name and port you chose), pick a cluster, and sign in with your Elasticsearch account. `--start` does the first step for you. Proxy settings for other proxies (nginx, Traefik, ingress) and sub-path hosting are in [DEPLOYMENT.md](DEPLOYMENT.md) section 7.

**Tip, tables.** Click a column header to sort by it. Drag the right edge of a header to resize a column (the arrow keys work on the same handle: 10 px a step, Shift for 50 px; Home or a double click restores the default width). Widths are remembered per table in the browser, and a *Reset column widths* bar appears above a table whose widths were changed.

## 6. First-run troubleshooting

| Symptom | Cause and fix |
|---|---|
| Sign-in succeeds, but every following request is 401 `cluster_unauthenticated`; the sign-in form shows "The browser did not keep the sign-in cookie" | The browser dropped the `Secure` session cookie because Aperio is opened over plain `http` on a name other than `localhost` or `127.0.0.1`. Open it as `http://localhost:...` (for example through an SSH tunnel) or behind HTTPS (use this script). `--insecure-cookies` does not help in Docker: it is honored only for loopback listen addresses, and inside a container Aperio listens on `0.0.0.0`. |
| The browser shows a certificate warning | `certs/ca.crt` is not imported on that machine, or you opened a name that is not in the certificate. Import the CA (section 3), and for another name or IP rerun the script with `--host` or `--san`. |
| "Cannot reach Elasticsearch", timeouts, or DNS errors | The `aperio` container cannot reach the URL in `aperio.toml`. Check the name resolves and the port is open from the Docker host. For an Elasticsearch on the host itself use `host.docker.internal` (or the host IP), not `localhost`. |
| TLS handshake or "unknown issuer" errors toward Elasticsearch | Elasticsearch uses a private or self-signed certificate. Mount its CA and set `ca_file`, or as a last resort `insecure = true`. Also check the URL scheme is `https`. |
| 403 from Elasticsearch | The account is signed in but lacks privileges for that screen. Elasticsearch enforces permissions; ask for the missing privilege. Partial views for restricted accounts are listed in [DEPLOYMENT.md](DEPLOYMENT.md) section 10.1. |
| Everyone is signed out after a restart | `session_key` changed or is not mounted, so a random key was generated. Keep the same `session_key` file and the volume line in the compose file. |
| `docker compose logs` shows a permission error reading `session_key` or `aperio.toml` | The container runs as user 10001; make the files world-readable (`chmod 644 session_key aperio.toml`). |
