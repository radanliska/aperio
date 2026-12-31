# aperio Configuration Reference

Everything that can be configured: the TOML file, the command line, and the environment. It is written from the code (`crates/ap-config/src/lib.rs`, `crates/ap-server/src/main.rs`, `crates/ap-auth/src/ldap.rs`) and kept honest by tests: `crates/ap-config/tests/docs.rs` fails when a key in a table below does not exist in the config structs, or a struct key is missing here, and `config/aperio.example.toml` is parsed by `crates/ap-server/tests/startup.rs`. An annotated example file is `config/aperio.example.toml`; running it is covered in `DEPLOYMENT.md`.

## 1. The config file

- TOML, given with `--config <file>` or `APERIO_CONFIG`. A path named only by `APERIO_CONFIG` that does not exist is not an error: the built-in defaults apply, with a warning that says the file was not found and that ALL safeguards (`allow_custom_urls`, `allow_insecure`, the allowlist) are at their permissive defaults (the Docker image sets the variable, so a one-line `docker run -e APERIO_AUTH=none ...` needs no file). The flip side: a misspelled mount path is not an error either. A path given with `--config`, and a file that exists but is invalid, always stop the start. Without a file the built-in defaults apply, which is enough only with `--dev-auth` or `--auth none` (there is no login method otherwise).
- **Every section and key is optional**, except the keys marked "required" inside a section that is present. An empty file is valid.
- **Unknown keys are an error** (a typo such as `lisen` stops the start with the offending name), so a misspelled safeguard can never silently mean "off".
- The file is read once at start. Changing anything needs a restart. Files it points to (`session_key_file`, `ca_file`, `[[ca_bundles]] file`) are read at start too: a missing or invalid one stops the start with a message naming it.
- **Durations** are a whole number and one unit: `s`, `m`, `h`, or `d` (`"10s"`, `"30m"`, `"12h"`, `"1d"`). No fractions, no `ms`, no combinations such as `1h30m`; a missing unit, an unknown unit, or a value that overflows is an error.
- Passwords, cookies, and the session key never appear in the file: the key lives in a separate file or in the environment (section 5).

## 2. Command line

| Flag | Environment | Meaning |
|---|---|---|
| `-c`, `--config <file>` | `APERIO_CONFIG` | path of the TOML file (the Docker image sets it to `/etc/aperio/aperio.toml`; when only the variable names a file and it is missing, the defaults are used with a warning) |
| `--listen <addr>` | `APERIO_LISTEN` | `host:port` to listen on; overrides `server.listen` (the flag wins over the variable, the variable over the file) |
| `--auth <ldap\|local\|proxy\|oidc\|none>` | `APERIO_AUTH` | application login provider (`local`, `proxy`, and `oidc` need their sections: 4.5.1, 4.5.2, and 6.2); overrides `auth.provider` of the file (the flag wins over the variable, the variable over the file). `none` means no login screen and no application session: clusters then take their credentials themselves (section 4.8). Works without any config file: `docker run -e APERIO_AUTH=none ...`. Starts with a loud warning when a cluster has `auth = "none"`, because anyone who can reach the server can then use that cluster. Contradicts `--dev-auth` (start error) |
| `--dev-auth` | `APERIO_DEV_AUTH` | DEVELOPMENT ONLY: accept any non-empty username and password instead of LDAP; the typed credentials are still forwarded to Elasticsearch, which validates them. Prints a loud warning at start. Never on a reachable server |
| `--insecure-cookies` | `APERIO_INSECURE_COOKIES` | omit `Secure` from the session cookie so `http://localhost` works; honored only when the listen address is loopback, otherwise ignored with a warning |
| `--debug [level]` | `APERIO_DEBUG` | switch the extended debug mode on at start (section 4.10): `--debug` or `--debug debug`, `--debug trace`; the variable takes `1`, `true`, `yes`, `on`, `debug`, `trace`, and `0`, `false`, `no`, `off` to force it off. Overrides `debug.enabled` and `debug.level` of the file (the flag wins over the variable, the variable over the file). Never ends by itself (`debug.auto_off_minutes` is for run-time switch-ons) |
| `--ui-theme <system\|light\|dark>` | `APERIO_UI_THEME` | default color theme of browsers whose user has not picked one; overrides `ui.theme` of the file (the flag wins over the variable, the variable over the file). Unknown values stop the start |
| `--ui-public-cluster-list <true\|false>` | `APERIO_UI_PUBLIC_CLUSTER_LIST` | overrides `ui.public_cluster_list` of the file: `false` keeps the application login in front of the cluster list and every cluster |
| `--healthcheck` | none | probe a running instance (`GET http://127.0.0.1:<port><base_path>healthz`, 2 s budget), exit code 0 only for `{"status":"ok"}`; port and base path come from `--listen`, `APERIO_LISTEN`, and the config. For the container `HEALTHCHECK` |
| `hash-password` (a subcommand: `aperio hash-password`) | none | prints the Argon2id hash (PHC format) of a password for `[[auth.local.users]]` (section 4.5.2). On a terminal it asks twice without echo; when standard input is piped it reads one line. Only the hash goes to standard output; nothing else is printed, and nothing is logged. Needs no config file and no Elasticsearch account |
| `-V`, `--version`, `-h`, `--help` | | |

Boolean variables accept `1`, `0`, `true`, `false`, `yes`, `no`, `on`, `off` (clap's "boolish" parser), so `APERIO_DEV_AUTH=1` works. A flag given on the command line without a value means true.

## 3. Environment variables

| Variable | Meaning |
|---|---|
| `APERIO_CONFIG`, `APERIO_LISTEN`, `APERIO_AUTH`, `APERIO_DEV_AUTH`, `APERIO_INSECURE_COOKIES`, `APERIO_DEBUG`, `APERIO_UI_THEME`, `APERIO_UI_PUBLIC_CLUSTER_LIST` | the flag equivalents of section 2 |
| `APERIO_SESSION_KEY` | the session key, base64, 32 bytes; takes precedence over `server.session_key_file`. Without any key a random one is used (section 5) |
| `APERIO_OIDC_CLIENT_SECRET` | the client secret of the single sign-on client (section 6.2); takes precedence over `auth.oidc.client_secret_file` and `auth.oidc.client_secret`. Never logged |
| `RUST_LOG` | log filter in `tracing` `EnvFilter` syntax; default `info,tower_http=warn`. Logs go to stdout, never contain passwords, cookies, authorization headers, request bodies, or index names. The extended debug mode writes its events to stderr (section 4.10) |
| `SSL_CERT_FILE`, `SSL_CERT_DIR` | alternative location of the platform trust store (read by `rustls-native-certs`) |

There is no variable for LDAP, cluster, safeguard, or cache settings, and none for the other single sign-on keys: those live in the file.

## 4. Keys

Each table row is one key; the first column is `section.key`. Tables of arrays (`[[clusters]]`, `[[ca_bundles]]`) are written `clusters[].key`.

### 4.1 `[server]`

| Key | Type, default | Meaning |
|---|---|---|
| `server.listen` | string, `"0.0.0.0:9000"` | listen address, `ip:port` (a host name is not accepted). Overridden by `--listen` / `APERIO_LISTEN` |
| `server.base_path` | string, `"/"` | URL prefix to serve under, for example `"/aperio/"`. Must start and end with `/`. Assets are relative and the API base comes from `document.baseURI`, so the proxy must pass the full path through unchanged (`DEPLOYMENT.md` section 8) |
| `server.session_key_file` | string, unset | file with the session key: exactly 32 raw bytes, or base64 text (standard or URL-safe, padded or not). Used only when `APERIO_SESSION_KEY` is not set. Without any key a random one is generated at start with a warning: sessions then end at every restart and cannot be shared between replicas |
| `server.tls_cert_file` | string, `""` | PEM certificate chain (leaf first) of the built-in TLS listener. Set together with `server.tls_key_file`; both empty (the default) serves plain http, for use behind a TLS-terminating proxy. Read at start and again on `SIGHUP` (section 4.1.1) |
| `server.tls_key_file` | string, `""` | PEM private key (PKCS#8, PKCS#1, or SEC1) of the certificate. A passphrase-protected key is refused with a message that shows how to decrypt it. A key file readable by group or others (anything beyond `0600`/`0400`) starts with a warning; the key is never logged |
| `server.hsts` | bool, unset (on) | `Strict-Transport-Security` on responses to requests that arrived over https: through the server's own TLS, or through a trusted proxy (`server.trusted_proxies`) that reports `https`. Unset means on, `false` never sends it. Before 0.9.0 the default was off and `X-Forwarded-Proto` was believed from any client; now it is believed only from a trusted proxy |
| `server.hsts_max_age_secs` | integer seconds, `31536000` | the `max-age` of the header (one year). Never `includeSubDomains`, never `preload` |
| `server.trusted_proxies` | array of strings, `[]` | reverse proxies whose `X-Forwarded-For`, `X-Forwarded-Proto`, `X-Forwarded-Host`, and `Forwarded` headers are believed: IP addresses and CIDR ranges (`"10.0.0.0/8"`, `"192.168.1.5"`, `"fd00::/8"`). The match is against the **TCP peer address** of the connection, never against a header. Empty: the headers are ignored. `0.0.0.0/0` and `::/0` are refused (they would trust every client). Section 4.1.1 |

#### 4.1.1 Built-in TLS, HSTS, and trusted proxies

**Own TLS.** With `tls_cert_file` and `tls_key_file` the server speaks https itself (rustls, TLS 1.2 and 1.3, HTTP/1.1; no OpenSSL). Both files are checked at start (readable, a certificate chain, a key that matches the leaf), and a failure stops the start with a message naming the file. `SIGHUP` re-reads both files and replaces the certificate for new connections (running ones keep theirs); a bad pair on reload is logged and the old certificate stays. With TLS on, the `Secure` cookie flag is always set (`--insecure-cookies` is ignored) and `--healthcheck` probes over TLS (the certificate is not verified: it only asks the server on the loopback whether it is up). Plain http behind a proxy keeps working exactly as before when no certificate is configured.

**Trusted proxies.** `server.trusted_proxies` decides when the forwarded headers count: only when the TCP peer address of the connection is in the list. The peer address, not `X-Forwarded-For`, decides trust, so a client cannot make itself trusted by writing a header, and with several proxies in a chain every hop that connects to Aperio must be listed (the last one is the peer). For a trusted peer:

- the **client address** is the first address of `X-Forwarded-For` (or the `for=` values of `Forwarded`) read from the right that is not itself a trusted proxy, or the leftmost one when every address is trusted. It is used in the failed-login throttle (`[auth.local]`) and in the debug events. A value that is not an IP address is ignored;
- the **scheme** is the first value of `X-Forwarded-Proto` (or `proto=` of `Forwarded`); `https` makes the request count as https for HSTS and for the `Secure` flag of cookies;
- the **host** is `X-Forwarded-Host` (or `host=`), used to build external URLs.

From any other peer these headers are ignored. HSTS is sent when the request is https this way and `server.hsts` is not `false`.

### 4.2 `[safeguards]` (defaults permit everything)

| Key | Type, default | Meaning |
|---|---|---|
| `safeguards.allow_custom_urls` | bool, `true` | `false`: the "Connect to a URL" form is disabled and `POST /api/connect` and a typed address in `POST /api/connection-test` are refused (403); only the predefined `[[clusters]]` can be used and tested |
| `features.data_explorer_write` | bool, `true` | `false`: the Data explorer is read-only; insert, edit, and delete answer 403 and the UI shows a read-only banner with the reason (ARCHITECTURE 5.38). Reading is always available and Elasticsearch enforces the user's own permissions either way. The switch covers the Data explorer's routes only: the REST console still sends any `PUT`, `DELETE`, or `_bulk`, so it does not protect documents there |
| `safeguards.allow_insecure` | bool, `true` | `false`: certificate verification can never be disabled: manual connections and connection tests with the toggle are refused, and a predefined cluster with `insecure = true` stops the start |
| `safeguards.custom_url_allowlist` | array of strings, `[]` | patterns a manually typed URL's host must match, for connecting and for the connection test (a denied host is never contacted); empty means no restriction. Does not apply to predefined clusters |

Allowlist semantics (`crates/ap-server/src/allowlist.rs`, edge cases in `tests/security.rs`):

- **No DNS is resolved.** A host *name* is matched only against name patterns: `es.example.com` (exact, case-insensitive) or `*.example.com` (names below the domain, not the domain itself). An *IP literal* in the URL is matched only against CIDR ranges (`10.0.0.0/8`, `fd00::/8`) and exact IPs (`192.168.1.5`); IPv4-mapped IPv6 counts as IPv4, and the decimal, octal, and hex spellings of an address are normalized before matching. A host name never matches a CIDR.
- Because a name is not resolved, an allowlisted *name* can be re-pointed at another address by whoever controls its DNS (rebinding). For a hard boundary use CIDR patterns (IP literals cannot be re-pointed) together with an egress policy on the host. See `ARCHITECTURE.md` chapter 8 finding 14.
- The safeguards are checked again every time a manual-connection token is used, so tightening them invalidates tokens that were issued before the restart.
- The defaults (`true`, `true`, empty list) let any logged-in user make the server connect to any http(s) address it can reach, including loopback, private ranges, and cloud metadata addresses, and to turn certificate checks off. That is deliberate for a first deployment. For production set `allow_custom_urls = false`, or an allowlist of CIDR ranges, and `allow_insecure = false`.

### 4.3 `[session]`

| Key | Type, default | Meaning |
|---|---|---|
| `session.idle_timeout` | duration or `"never"`, `"30m"` | sliding idle timeout: the cookie is re-issued (same absolute end) when the last refresh is older than a quarter of it. Must be greater than zero. `"never"` (any case): no idle check and no sliding refresh. Does not apply to an open event stream (the cookie cannot be renewed on it) |
| `session.max_age` | duration or `"never"`, `"12h"` | absolute lifetime from login; an open event stream is ended with `session_expired` when it passes. Must be greater than zero. `"never"` (any case): the session has no absolute end |

Sessions are stateless (an encrypted cookie holding the user's credentials), so they cannot be revoked server-side: shorten `max_age` where that matters.

Durations take the units `s`, `m`, `h`, `d`; the keyword `never` (both keys, case-insensitive) means no limit of that kind. Long windows are fine, for example `idle_timeout = "24h"` with `max_age = "7d"`, or `max_age = "never"`. While a tab is open the sliding idle window keeps renewing, so the practical limit is `max_age`; the idle window bites after the tab was closed or the computer slept longer than it. The cookie `Max-Age` is the time left until `max_age`, never more than 10 years (so `never` writes `Max-Age=315360000`, and a limit of 100 years or more counts as `never`). With `idle_timeout = "never"` the cookie is not re-issued on activity, and with both set to `never` it effectively never expires: the cookie holds the user's encrypted credentials, cannot be revoked (only a new session key invalidates all cookies), and stays valid until Elasticsearch rejects the credentials (changed password, removed account). The server prints a loud warning at startup in that case, and it needs a fixed session key (`APERIO_SESSION_KEY` or `server.session_key_file`), otherwise every restart ends all sessions. The startup log also shows the effective limits (`session limits`).

When a presented cookie is rejected the server logs one `info` line per reason per minute: `session cookie rejected reason=expired|idle_timeout|invalid age_secs=...` (never the cookie, the user name, or credentials). `invalid` means undecryptable, for example after the session key changed. The same two values apply to the per-tab cookie of clusters with their own credentials (section 4.8).

### 4.4 `[cache]`

| Key | Type, default | Meaning |
|---|---|---|
| `cache.refresh_interval` | duration, `"10s"` | how often a cluster snapshot is refreshed while somebody uses it. Minimum `1s`. A refresh never starts sooner than twice the duration of the previous one, so a slow cluster is not hammered. It is also the latency of live events (a change shows up within about one interval). Raise it for very large production clusters |
| `cache.max_inflight_per_cluster` | integer, `4` | cap on concurrent requests to one cluster (shared by refreshes, detail reads, and bulk-operation batches; the snapshot refreshes together never take the last slot, so with 4 they use at most 3 and one stays for everything else). Allowed range 1 to 256 |
| `cache.ttl_static_secs` | integer seconds, `30` | how long slow-changing list data (aliases, templates, ILM policies, repositories, data streams) is served as fresh per user and cluster. After that it is still served at once for up to four times this long while one background refresh runs (stale-while-revalidate, ARCHITECTURE 3.7); the answer's `X-Aperio-Data-Age` header says how old it is. Writes through Aperio drop it at once. Allowed range 1 to 3600 |
| `cache.ttl_dynamic_secs` | integer seconds, `5` | the same for fast-changing data (ILM explain tables, snapshot lists); the hard limit is twice this, so such data is never older than twice the value. The sampled screens (tasks, rates, hot spots, search analysis, health check) and the snapshot refresh (`cache.refresh_interval`) are not affected. Allowed range 1 to 300 |
| `cache.max_entries` | integer, `64` | entries (one per cluster and account) each of those caches holds; the least recently used is dropped first. Allowed range 8 to 4096 |
| `cache.cat_max_bytes` | integer bytes, `268435456` (256 MiB) | cap on the estimated memory of all cached `_cat` tables (the Indices, Shards, and Nodes tables behind the windowed screens; each column set a user picks is one table, about 25 MB for `_cat/shards` at 50,000 indices). When a fetch pushes the total over the cap, the least recently used tables are dropped first (a table that alone exceeds the cap is served but not kept). The size is estimated from the allocated cell and offset buffers. Allowed range 16777216 (16 MiB) to 68719476736 (64 GiB) |
| `cache.cat_max_entries_per_user` | integer, `16` | cap on the `_cat` tables one account holds per cluster (every API and column set is one); the least recently used is dropped first. Allowed range 1 to 32 |
| `cache.max_stale_secs` | integer seconds, `120` | the hard limit of stale-while-revalidate for the cluster snapshot (Overview, Indices, Nodes, shard matrix, density map, summary) and the `_cat` tables (Cat browser). A read past `cache.refresh_interval` (snapshot) or 5 s (`_cat` table) is answered at once from the held data while ONE background task refreshes it; the answer carries `X-Aperio-Data-State` and `X-Aperio-Data-Age`, and the screen shows the age. Data older than this is never served: the read waits for a fresh answer. While Elasticsearch cannot be reached the old data keeps being served, marked as unreachable, until this age. A change made through Aperio always makes the next read wait for fresh data, and an account that Elasticsearch refuses is never served old data. The snapshot is also kept in memory at least this long when nobody asks for it, so a larger value holds more memory for idle users. `0` turns it off (a read past the interval waits for the refresh, and a failed refresh is covered for three intervals, as before 0.9.0). Allowed: `0`, or 10 to 86400 |

### 4.5 `[auth]`, `[auth.ldap]`, `[auth.oidc]`, `[auth.proxy]`, and `[auth.local]`

| Key | Type, default | Meaning |
|---|---|---|
| `auth.provider` | string, unset (see below) | application login provider: `"ldap"`, `"local"`, `"proxy"`, `"oidc"` (single sign-on, section 6.2), or `"none"`; anything else stops the start. Unset means `"none"`, except that an `[auth.ldap]` section makes it `"ldap"` (compatibility, see below). `"local"` and `"proxy"` are never implied: an `[auth.local]` or `[auth.proxy]` section without the provider stops the start, so a login is never switched off by a forgotten line (section 4.5.1 and 4.5.2). A bare `[auth.oidc]` section does not switch single sign-on on either: name `"oidc"` explicitly. `"none"` is no application login at all (no login screen, `GET /api/auth/me` always answers 200 with `login_required: false`, the login endpoints answer 404), for deployments where every cluster has its own credentials (section 4.8). Overridden by `--auth` / `APERIO_AUTH`; `--dev-auth` replaces the provider for local development |
| `auth.ldap.url` | string, required in `[auth.ldap]` | `ldaps://host:port` or `ldap://host:port`; any other scheme stops the start. Plain `ldap://` sends passwords unencrypted (a warning is logged at start). **StartTLS is not implemented** |
| `auth.ldap.user_dn_template` | string, required in `[auth.ldap]` | the bind identity, with `{username}` replaced by the typed name (see 6). Must contain `{username}` |
| `auth.ldap.ca_file` | string, `""` | PEM file with extra CA certificates for `ldaps://`, added to the platform trust store. Ignored (with a warning) for `ldap://` |
| `auth.oidc.issuer` | string, required in `[auth.oidc]` | the issuer URL of the identity provider; `<issuer>/.well-known/openid-configuration` is read to find the endpoints. `https://` (plain `http://` only for `localhost`, `127.0.0.1`, `::1`). The `iss` claim of every ID token must equal the issuer the provider announces, and that must equal this value exactly (a trailing slash counts) |
| `auth.oidc.client_id` | string, required in `[auth.oidc]` | the client registered for Aperio at the provider; also the `aud` every ID token must carry |
| `auth.oidc.client_secret` | string, unset | the client secret written into the file. Prefer the next key or the environment variable (a warning is logged at start when this key is used). Never logged, never shown (the debug bundle only says whether one is set) |
| `auth.oidc.client_secret_file` | string, unset | path of a file whose trimmed content is the client secret (a mounted secret). Precedence: `APERIO_OIDC_CLIENT_SECRET`, this file, `auth.oidc.client_secret`. With none of the three the client is a public client (PKCE only, no secret) |
| `auth.oidc.client_auth` | `"basic"` or `"post"`, `"basic"` | how the secret goes to the token endpoint: HTTP basic (`client_secret_basic`) or in the form body (`client_secret_post`) |
| `auth.oidc.scopes` | list of strings, unset | scopes to request. Unset: `openid profile email`, plus `groups` when `groups_claim` is set. `openid` is always requested. Set it when the provider rejects an unknown scope (Entra ID has no `groups` scope) |
| `auth.oidc.username_claim` | string, unset | the ID token claim that is the user's name in Aperio. Unset: `preferred_username`, else `email`, else `sub`. Set: exactly this claim, no fallback; a token without it is refused (`missing_username_claim`). Names with control characters or `:` are refused |
| `auth.oidc.groups_claim` | string, unset | the claim that lists the user's groups (an array of strings, or one string). A dotted name such as `realm_access.roles` walks into nested objects; an exact member name wins over the dotted reading |
| `auth.oidc.allowed_groups` | list of strings, `[]` | when not empty, only users in at least one of these groups may sign in (exact, case-sensitive match); needs `groups_claim`. Checked at sign-in only: the session carries no groups, so a change of membership applies at the next sign-in (at the latest when `session.max_age` ends the session) |
| `auth.oidc.external_url` | string, unset | the address of Aperio as the browser sees it, with scheme, host, and the path prefix of a reverse proxy (`https://aperio.example.com/aperio`). The callback is this plus `/api/auth/oidc/callback`; register exactly that as a redirect URI. Unset (and without `redirect_url`): the address is taken from each request: the scheme and host a proxy in `server.trusted_proxies` reports (`X-Forwarded-Proto`, `X-Forwarded-Host`, section 4.1), else the `Host` header (https unless `--insecure-cookies`). That is fine for a first try and logged as a warning at start; set it behind a proxy. Forwarded headers from any other peer are ignored |
| `auth.oidc.redirect_url` | string, unset | the full callback URL, for the rare case it cannot be written as `external_url` plus the fixed path. Must end with `/api/auth/oidc/callback`. Setting both is allowed only when they agree |
| `auth.oidc.display_name` | string, `"OpenID Connect"` | the name on the button of the login screen: "Sign in with <display_name>". 1 to 64 characters |
| `auth.oidc.ca_file` | string, `""` | PEM file with the CA certificate(s) that sign the provider's TLS certificate, added to the platform trust store (for a company CA) |
| `auth.oidc.clock_skew_secs` | integer, `60` | how many seconds `exp`, `nbf`, and `iat` of a token may be off because of a clock difference (at most 600) |
| `auth.oidc.logout_redirect` | boolean, `false` | on sign-out also end the session at the provider: the browser is sent to its `end_session_endpoint` with `client_id` and `post_logout_redirect_uri` (the application address, which has to be registered at the provider). No `id_token_hint` is sent, see 6.2 |
| `auth.proxy.user_header` | string, `"X-Forwarded-User"` | header that carries the user name (section 4.5.1). Names are case-insensitive |
| `auth.proxy.groups_header` | string, `""` | header that carries the user's groups; empty ignores groups. Informational: Elasticsearch decides access |
| `auth.proxy.groups_separator` | string, `","` | separator of the values in `groups_header` |
| `auth.proxy.email_header` | string, `""` | header that carries the e-mail address; empty ignores it. Informational |
| `auth.proxy.trusted_proxies` | array of strings, `[]` | the proxies whose connection is believed (IP addresses and CIDR ranges, matched against the TCP peer). Empty: `server.trusted_proxies` applies. Both empty stops the start: an empty list would let any client sign in as anyone |
| `auth.proxy.logout_url` | string, `""` | where "Sign out" leads: the proxy's sign-out address (`https://...` or a path such as `/oauth2/sign_out`). Empty: no sign-out entry in the user menu |
| `auth.local.users[].name` | string, required | the login name: 1 to 256 characters, no control characters, no `:`, unique without regard to case (section 4.5.2) |
| `auth.local.users[].password_hash` | string, required | Argon2id hash in PHC format (`$argon2id$v=19$m=19456,t=2,p=1$...`), made with `aperio hash-password`. Other Argon2 variants and plain text are refused at start |
| `auth.local.users[].groups` | array of strings, `[]` | informational groups of the user |

#### 4.5.1 `auth.provider = "proxy"` (login by a trusted reverse proxy)

An authenticating proxy (oauth2-proxy, Authelia, an Apache or nginx module, an ingress with external auth) signs the user in and passes the name on in a header. Aperio then has no login screen and no password.

- **Trust.** The headers are believed only when the TCP peer address of the connection is in the trusted list (`auth.proxy.trusted_proxies`, else `server.trusted_proxies`). The peer address decides, not `X-Forwarded-For`: list the address of the proxy that connects to Aperio. From any other peer the configured headers are removed from the request before anything else sees them, and the request is treated as not signed in (`401`). An empty list stops the start.
- **No session cookie.** The identity is taken from the headers of every request. There is nothing to expire or revoke in Aperio: when the proxy stops sending the header, or sends another user, the next request is that. (A browser tab open in an event stream is ended with the session after `session.max_age`.) A leftover `ap_session` cookie is ignored and deleted.
- **Header values** must be one occurrence, at most 256 bytes for the name, without control characters and without `:`; a duplicate or invalid header counts as not signed in. A group list is split on the separator and each entry is trimmed; empty entries are dropped.
- **Clusters** must be `basic` or `none`: there is no Elasticsearch password to forward, so a cluster with `auth = "login"` stops the start. Unset means `basic`.
- `/api/auth/login` answers 404; `GET /api/auth/me` answers 200 with `username: null` when the request carries no trusted identity, and the UI then says that sign-in is done by the proxy. With `logout_url` set, the user menu leads there.
- Do not expose Aperio's own port to clients: only the proxy may reach it (firewall, network policy, or `listen = "127.0.0.1:..."`), and the proxy must overwrite the user header on every request.

#### 4.5.2 `auth.provider = "local"` (accounts in the config file)

```toml
[auth]
provider = "local"

[[auth.local.users]]
name = "alice"
password_hash = "$argon2id$v=19$m=19456,t=2,p=1$..."   # aperio hash-password
groups = ["ops"]
```

Make the hash with `aperio hash-password`: it reads the password from the terminal without echo (twice), or one line from standard input when piped, and prints the PHC string. Defaults are Argon2id with 19 MiB, 2 passes, 1 lane. The check is constant time per account, an unknown name runs a dummy verification of the same cost (no user enumeration by timing), and the answer for a wrong password, an unknown name, and a missing user is the same `401`. Failed logins are throttled in memory, per replica: 5 per user name per 5 minutes (as with LDAP) and 20 per client address per 5 minutes (the effective address, see `server.trusted_proxies`); beyond that the answer is `429` with `Retry-After` and no hash is computed. A success hands its attempt back to the per-address counter, so only failures count against an address. Passwords and hashes are never logged. Clusters must be `basic` or `none` (the local password is not an Elasticsearch password).

**The default.** Nothing needs to be configured to start: without `auth.provider` and without an `[auth.ldap]` section the provider is `none`, there is no login screen, and every cluster takes an Elasticsearch account typed for it (cluster mode `basic`, section 4.8). **Compatibility rule:** when an `[auth.ldap]` section exists and `auth.provider` is not set, the provider stays `ldap`, so a file written for an earlier version keeps its login screen. Before, a file with neither `[auth]` nor `[auth.ldap]` refused to start ("no login method configured"); now it starts with provider `none`. With an explicit `provider = "ldap"`, without an `[auth.ldap]` section and without `--dev-auth`, the server still refuses to start ("no login method configured"). With provider `none` an `[auth.ldap]` section is ignored (with a warning). `--auth` / `APERIO_AUTH` and `--dev-auth` keep their precedence over the file. The start warns about a server without an application login only when a predefined cluster has mode `none` (no credentials at all); a `basic` cluster needs an account, so there is nothing to warn about. LDAP timeouts are fixed: 10 s to connect, 15 s for a whole login. The LDAP login is the advanced option, see section 6 and the examples in section 4.8.

### 4.6 `[[clusters]]` (predefined clusters, any number)

| Key | Type, default | Meaning |
|---|---|---|
| `clusters[].id` | string, required | identifier used in URLs (`#/c/<id>/...`): non-empty, letters, digits, `-` and `_`, unique |
| `clusters[].name` | string, required | display name |
| `clusters[].url` | string, required | base URL of Elasticsearch, `http` or `https`, no user info, a path prefix is allowed (`https://es.example.com:9200`) |
| `clusters[].insecure` | bool, `false` | do not verify the certificate, like `curl --insecure`; flagged visibly in the UI. Conflicts with `safeguards.allow_insecure = false` (start fails) |
| `clusters[].ca_file` | string, `""` | PEM file with the CA(s) to trust for this cluster (added to the platform store, which stays trusted) |
| `clusters[].client_cert_file` | string, `""` | PEM client certificate (chain, leaf first) for **mutual TLS**: presented to the cluster when it asks for one (`xpack.security.http.ssl.client_authentication: required` or `optional`). Set together with `client_key_file`; the url must be `https`. Works with `insecure` and with `ca_file`. Only predefined clusters get one: a typed URL never does (the files are on the server, and a user must not be able to send the server's identity to a host of their choice) |
| `clusters[].client_key_file` | string, `""` | PEM private key (PKCS#8, PKCS#1, or SEC1) of the client certificate. **A passphrase-protected key is not supported** (decrypt it first: `openssl pkey -in encrypted.key -out client.key`, then `chmod 600`). Both files are read once at start and checked (readable, certificate and key match); a key readable by group or others starts with a warning; the key is never logged |
| `clusters[].auth` | string, unset | where the cluster's credentials come from: `"login"`, `"basic"`, or `"none"` (section 4.8). Unset: `basic` without an application login (the default setup), `login` when an application login exists (LDAP or `--dev-auth`). `login` without an application login stops the start, naming the cluster |
| `clusters[].auth_check` | string, `"authenticate"` | how the account typed for a `basic` cluster is verified at sign-in: `"authenticate"` calls `GET /_security/_authenticate` (Elasticsearch's own security); `"root"` calls `GET /` and treats a 200 as accepted and a 401 as refused, for a cluster whose access control sits in front of Elasticsearch (the ReadonlyREST plugin or a proxy) and that has no `_security` API. Any other value, or `"root"` on a cluster whose mode is not `basic`, stops the start. A typed URL chooses the same check in the Connect form ("Account check", sent as `auth_check` in `POST /api/connect`) |
| `clusters[].prefetch` | bool, unset | `false` turns the browser's background prefetch off for this cluster (a fragile production cluster); unset follows `ui.prefetch`. `true` does not override `ui.prefetch = false` |

There is no cluster-level service account: requests run under a person's own Elasticsearch account (the application login's, or one typed for the cluster), and Elasticsearch enforces permissions; the UI shows a 403 with the missing privilege.

### 4.7 `[[ca_bundles]]` (named CAs for manually typed URLs, any number)

| Key | Type, default | Meaning |
|---|---|---|
| `ca_bundles[].name` | string, required | name the Connect form offers; non-empty, unique |
| `ca_bundles[].file` | string, required | PEM file; read and validated at start |

A CA bundle cannot be uploaded from the browser: a manual URL can only reference a bundle declared here, by name. The connection token carries just the name.

### 4.8 Cluster authentication

Credentials belong to the cluster, not to the application. Each cluster, predefined (`clusters[].auth`) or typed on the Connect form (the form's authentication choice, carried in the signed connection token), has one of three modes:

| Mode | Where the credentials come from | Requests to Elasticsearch |
|---|---|---|
| `login` | the application login: the username and password typed at the login screen are forwarded to the cluster. Needs an application login (LDAP, or `--dev-auth`) | basic auth with the login's credentials |
| `basic` | the user types an Elasticsearch account for this cluster. It is checked at sign-in (with `GET /_security/_authenticate`, or with `GET /` when the cluster sets `auth_check = "root"`, section 4.6) and kept in an encrypted cookie of the browser tab (name `ap_t_` plus the tab's random id, `Path` the API root, bound to the tab and to this cluster so it cannot be replayed under another tab or on another cluster, same `session.*` lifetimes as the application cookie). A tab holds one cluster's credentials at a time: signing in to another cluster in the same tab replaces them, and the Back button to the first needs a new sign-in. A tab opened from a signed-in tab inherits that cluster only. The browser keeps at most 16 such cookies; the server expires the oldest when it issues one | basic auth with that account |
| `none` | nobody: Elasticsearch runs without security | no `Authorization` header at all |

**What the application login gates.** With an application login (LDAP or `--dev-auth`) and the default `ui.public_cluster_list = true`, the cluster names (never URLs) are visible before sign-in and each cluster is gated by its own mode: a `login` cluster needs the application session (the LDAP form appears when it is picked), a `basic` cluster asks for an account of its own and is protected by that account only, and a `none` cluster is open to everybody who can reach Aperio. This is intended: it makes a cluster picker the first screen. Failed sign-ins to a `basic` cluster are throttled per cluster address and user name. Typing an address (the manual connection) still needs the application session. With `ui.public_cluster_list = false` the application login gates every request again, whatever the mode, the cluster list stays hidden until sign-in, and a `basic` cluster behind LDAP means signing in twice. Only with `auth.provider = "none"` is a `none` cluster open to every visitor whatever this key says. If a `none` cluster must be protected by the LDAP login, set `ui.public_cluster_list = false`.

A typed URL is never probed: the user picks the mode explicitly, and for mode `basic` also the account check (`authenticate` by default, or `root` as `auth_check` above does; the form shows the select only for `basic`, and the server refuses `root` with another mode). The browser remembers the account check with the rest of the Connect form (`localStorage`, one choice for all typed URLs, not per cluster). Without a choice it is `login` when an application login exists, otherwise `basic`; `login` without an application login is refused. The snapshot cache of a `none` cluster is shared by all visitors (no identity is involved); `login` and `basic` keep one snapshot per account.

**Valid combinations** of the application login (`auth.provider`) and the cluster mode (`clusters[].auth`):

| `auth.provider` | cluster `auth` | Result |
|---|---|---|
| `none` (the default) | `basic` (the default then) | no login screen; each cluster asks for an Elasticsearch account. What most deployments want |
| `none` | `none` | Elasticsearch without security; anyone who reaches Aperio can use that cluster (the start warns) |
| `none` | `login` | refused at start: there is no application login to take credentials from |
| `ldap` | `login` (the default then) | LDAP sign-in first; the same username and password are forwarded to Elasticsearch, so the account must exist there too |
| `ldap` | `basic` | LDAP admits the user to Aperio, then an Elasticsearch account is typed per cluster (two sign-ins) |
| `ldap` | `none` | open cluster behind the LDAP screen (see `ui.public_cluster_list` above) |

Native Elasticsearch accounts without LDAP (the default: every cluster signs in on its own, the server has no login screen):

```toml
# No [auth] section needed. Spelled out: provider = "none", or --auth none / APERIO_AUTH=none
# with no config file at all.

[[clusters]]
id = "prod"
name = "Production"
url = "https://es-prod.example.com:9200"
auth = "basic"             # the default here; spelled out for clarity

[[clusters]]
id = "lab"
name = "Lab (no security)"
url = "http://es-lab.example.com:9200"
auth = "none"
```

A cluster with its access control in ReadonlyREST (or behind a proxy) reports `security.enabled: false` and answers 405 on `_security/_authenticate`, so the default check cannot sign in to it, and mode `none` sends no credentials at all. For such a cluster use `auth = "basic"` with `auth_check = "root"`: the account is verified by `GET /`, which the access control answers with 401 for a wrong password. On a cluster with no access control at all that check accepts any password, because nothing there looks at one; use mode `none` for that.

An account that `GET /` refuses but that Elasticsearch's own security knows (a native role without any cluster privilege is refused `cluster:monitor/main`) still signs in on such a cluster: when `GET /` answers 401 or 403, the sign-in asks `GET /_security/_authenticate` too and accepts the account when that answers (a ReadonlyREST cluster has no such API, so there a refused `GET /` stays a wrong password). A refusal of the data endpoints after sign-in never signs the user out: the screens show it (ARCHITECTURE 5.24).

ReadonlyREST also refuses an action that no rule allows with the status it uses for a wrong password: 401 up to version 1.59 (verified), 403 `forbidden_response` in 1.72 (verified; unknown and missing credentials get that 403 too, so at sign-in a 403 of `GET /` is "wrong username or password", and an account must be allowed `GET /`, the action `cluster:monitor/main`, to sign in at all). So for a cluster with `auth_check = "root"` a 401, and a 403 of Elasticsearch, on a data request is tested again with the same `GET /` and the stored account: when the account still passes, the request was refused and the account was not, and the answer is a 403 (the user stays signed in and the UI shows the refusal, with the cluster's own message for a 403); when it is rejected, the UI asks for the credentials again as below. The extra `GET /` happens only for a refusal on a `root` cluster.

Advanced: LDAP application login. (a) The LDAP credentials are forwarded to Elasticsearch, so the account must exist there too:

```toml
[auth]
provider = "ldap"

[auth.ldap]
url = "ldaps://ldap.example.com:636"
user_dn_template = "uid={username},ou=people,dc=example,dc=com"   # Active Directory: "{username}@corp.example.com"
ca_file = "/etc/aperio/ldap-ca.pem"

[[clusters]]
id = "prod"
name = "Production"
url = "https://es-prod.example.com:9200"
auth = "login"             # the default when an application login exists
```

(b) LDAP admits the user to Aperio, then an Elasticsearch account is typed per cluster: the same provider block with `auth = "basic"` on the clusters. Prefer (a) when the directory accounts also exist in Elasticsearch (one sign-in); prefer (b) when Elasticsearch has its own native accounts and the directory only decides who may open Aperio. `config/aperio.example.toml` has both as commented, complete examples.

With `provider = "none"` and a cluster of mode `none`, anyone who can reach the server can use that cluster (a warning says so at start, and also whether `allow_custom_urls` and the allowlist let it connect anywhere): put it behind something that decides who may open it, or keep `allow_custom_urls = false`. An Elasticsearch that answers 401 to the stored credentials of a `basic` or `none` cluster (a changed password, a disabled account) makes the UI ask for them again.

### 4.9 `[console]`

Limits of the REST console (`ARCHITECTURE.md` 5.17); the console is one proxy endpoint, `POST /api/c/{c}/console`, that runs under the signed-in user's own account.

| Key | Type, default | Meaning |
|---|---|---|
| `console.max_request_bytes` | integer, `10485760` (10 MiB) | largest request body the console forwards to Elasticsearch, in bytes; a larger one is refused with 413 before anything is sent. Allowed range 1024 to 268435456. The JSON envelope the browser sends (the body is a string inside it) is limited to twice this value plus 8 KiB |
| `console.max_response_bytes` | integer, `8388608` (8 MiB) | largest response body the console returns, in bytes. Longer bodies are cut at this size (the response says `truncated: true`) and the rest of the answer is never read. Allowed range 1024 to 268435456 |
| `console.timeout` | duration, `"60s"` | total time one console request may take, including waiting for a free connection (the per-cluster cap `cache.max_inflight_per_cluster` applies to the console too) and reading the body. At least `1s`, at most `1h`. A request that runs out of time is answered with 503 `unavailable` |

Everything else about the console is fixed: methods `GET`, `POST`, `PUT`, `DELETE`, `HEAD`; a path of at most 8 KiB that stays on the cluster; redirects are never followed.

### 4.10 `[debug]`

The extended debug mode (`ARCHITECTURE.md` 5.26): structured diagnostics for troubleshooting, **off by default**. While it is on, the server writes one JSON object per event to **stderr** (so `docker logs` shows them next to the normal log on stdout) and keeps the newest ones in a bounded in-memory ring buffer; the Diagnostics screen (listed while the mode is on; or `GET /api/debug/bundle`) downloads them as one redacted JSON document to attach to a bug report. It never records passwords, cookies, `Authorization` headers, session keys, connection tokens, login bodies, Elasticsearch response bodies (beyond a truncated error reason), or document data, and nothing is written to disk. Switches, strongest first: the run-time toggle (`PUT /api/debug`, the Ctrl+K command "Switch on debug mode"), `--debug` / `APERIO_DEBUG`, `debug.enabled`.

| Key | Type, default | Meaning |
|---|---|---|
| `debug.enabled` | bool, `false` | start with the debug mode on. Overridden by `--debug` / `APERIO_DEBUG` (which can also force it off) |
| `debug.level` | string, `"debug"` | `"debug"`: one event per API request, Elasticsearch call, snapshot phase, authentication step, and stream connection. `"trace"`: also the sanitized query strings and header names of requests, the processing steps of every call, and every message of the event streams. Anything else stops the start. Used when the mode is switched on without naming a level |
| `debug.allow_runtime_toggle` | bool, `true` | whether `PUT /api/debug` (and so the Ctrl+K command) may switch the mode on and off. `false` refuses with 403 `forbidden`; only this file, the flag, or the variable then decide. Reading the status and downloading the bundle stay possible |
| `debug.auto_off_minutes` | integer, `30` | a switch-on made at run time (`PUT /api/debug`) ends by itself after this many minutes and drops the buffers; `0` means never. At most 10080 (one week). Does not apply to `debug.enabled`, `--debug`, or `APERIO_DEBUG` |
| `debug.buffer_mb` | integer, `8` | size of the ring buffer of server events, in MiB, between 1 and 256. Allocated when the mode goes on and dropped when it goes off; the browser events the Diagnostics screen posts get a second buffer of a quarter of this size (at least 256 KiB). A full buffer drops its oldest events and counts them |

The effective configuration (secrets, host names, and paths removed) is the first event after the switch-on and a section of the bundle. With the mode off the only costs are one relaxed atomic load at each call site and an unused code path in the browser.

### 4.11 `[ui]`

Defaults of the browser UI. The section is read by the browser through `GET /api/ui`, which needs **no session** (the login screen uses it before anybody has signed in), so a key of this section is never a secret.

| Key | Type, default | Meaning |
|---|---|---|
| `ui.public_cluster_list` | bool, `true` | with an application login: `true` shows the cluster names before sign-in and lets `basic` and `none` clusters be used without the application session (see "What the application login gates" in section 4); `false` keeps the application login in front of everything and hides the list until sign-in. No effect without an application login. Overridden by `--ui-public-cluster-list` / `APERIO_UI_PUBLIC_CLUSTER_LIST`. Not sent to the browser: the browser learns it by asking for the list |
| `ui.theme` | string, `"system"` | the color theme of a browser whose user has not picked one: `"system"` follows the operating system (light or dark, and it changes with it), `"light"`, or `"dark"`. Anything else stops the start. Overridden by `--ui-theme` / `APERIO_UI_THEME`. Each user can change it with the switch at the right end of the top bar; that choice is kept in the browser (`localStorage`) and wins over this default |
| `ui.prefetch` | bool, `true` | the browser may load the screens a user has not opened yet in the background, at low priority, so that they open instantly (ARCHITECTURE 3.7). Prefetch requests only reach the cheap list endpoints and are refused with 429 while the cluster is busy. `false` turns it off for every cluster (the server then refuses such requests); a single cluster can opt out with `clusters[].prefetch = false`

### 4.12 `[health_check]`

Thresholds of the Health check screen (`GET /api/c/{c}/healthcheck`). Every key is optional; the defaults are the values shown. Each warning / critical pair needs warning not above critical (for the license days, critical not above warning), and every value must be at least 1. An unusable range stops the start.

| Key | Type, default | Meaning |
|---|---|---|
| `health_check.pending_tasks_warning` | integer, `10` | master queue length (`_cluster/pending_tasks`) at which the check warns |
| `health_check.pending_tasks_critical` | integer, `100` | master queue length at which the check is critical |
| `health_check.shards_per_node_warning` | integer, `800` | shard copies on one data node at which the check warns (frozen-only nodes get three times the limits) |
| `health_check.shards_per_node_critical` | integer, `1000` | shard copies on one data node at which the check is critical |
| `health_check.shards_per_gb_heap_warning` | integer, `20` | shard copies per GB of heap on a data node: warning |
| `health_check.shards_per_gb_heap_critical` | integer, `40` | shard copies per GB of heap on a data node: critical |
| `health_check.tiny_shard_mb` | integer, `10` | primary shards below this size (MB) count as tiny |
| `health_check.tiny_shards_warning` | integer, `1000` | warning once this many tiny primary shards exist |
| `health_check.huge_shard_gb_warning` | integer, `50` | size of one primary shard in GB: warning |
| `health_check.huge_shard_gb_critical` | integer, `100` | size of one primary shard in GB: critical |
| `health_check.heap_warning_percent` | integer, `85` | JVM heap in use per node: warning |
| `health_check.heap_critical_percent` | integer, `95` | JVM heap in use per node: critical |
| `health_check.cpu_warning_percent` | integer, `90` | CPU use per node (`_cat/nodes`, a momentary value): warning |
| `health_check.cpu_critical_percent` | integer, `98` | CPU use per node: critical |
| `health_check.file_descriptors_warning_percent` | integer, `80` | open file descriptors of the Elasticsearch process against its limit: warning |
| `health_check.file_descriptors_critical_percent` | integer, `95` | open file descriptors against the limit: critical |
| `health_check.rejections_warning` | integer, `1` | thread pool (and indexing pressure) rejections of one node since it started: warning |
| `health_check.rejections_critical` | integer, `1000` | rejections of one node since it started: critical |
| `health_check.license_warning_days` | integer, `30` | days left before the license expires: warning (an expired license is always critical) |
| `health_check.license_critical_days` | integer, `7` | days left before the license expires: critical; must not exceed the warning value |
| `health_check.slm_max_snapshot_age_hours` | integer, `48` | a snapshot policy whose last success is older than this many hours is a warning |
| `health_check.ilm_unmanaged_warning` | integer, `100` | the "Indices without an ILM policy" check is informational (OK with a note) up to this many indices and warns above it; it runs only when some policy is in use |
| `health_check.total_fields_max_indices` | integer, `50` | the field limit check examines only this many of the largest indices by document count (1 to 1000), with one `_mapping` and one `_settings` call per 20 names; reading every mapping would be too heavy on a big cluster |
| `health_check.total_fields_warning_percent` | integer, `80` | share of `index.mapping.total_fields.limit` (default 1000, read from the index settings) that an index may use before the check warns |
| `health_check.total_fields_critical_percent` | integer, `95` | share of the field limit at which the check is critical |
| `health_check.dated_ds_warning` | integer, `5` | the "Dated data stream names" check warns when this many data streams in one group differ only by a time token in their names (`logs-app-2026.12.01`, `logs-app-2026.12.02`, ...); at least 2 |
| `health_check.dated_ds_critical` | integer, `20` | the check is critical from this many streams in one group; at least 2 and not below `dated_ds_warning` |
| `health_check.dated_ds_ignore` | list of strings, empty | prefixes of dated data stream groups the check never reports, matched against the name before the date (`logs-legacy-` hides `logs-legacy-2026.12.01` and its siblings); they are also left out of the list of all groups and of the counts. Entries must not be empty. A user can additionally ignore a group in the browser (kept in `localStorage`, per browser); that only changes what that browser lists |
| `health_check.disabled` | array of strings, `[]` | ids of checks that are not run at all (no call to Elasticsearch); each id must be one of the ids listed below, an unknown id stops the start and the message lists the valid ones. The screen shows the disabled checks under its hint ("Disabled by configuration"), greyed, and a browser cannot switch them on |

The check ids, for `health_check.disabled`: `cluster_status`, `unassigned_shards`, `disk_watermarks`, `shards_per_node`, `shards_per_heap`, `tiny_shards`, `huge_shards`, `zero_replicas`, `heap`, `cpu`, `master_nodes`, `versions`, `pending_tasks`, `thread_pool_rejections`, `indexing_pressure`, `file_descriptors`, `circuit_breakers`, `read_only_blocks`, `allocation_settings`, `ilm`, `ilm_unmanaged`, `slm`, `license`, `total_fields_limit`, `upgrade_deprecations`, `datastream_dated_names`. Example: `disabled = ["tiny_shards", "cpu"]`. A user can also hide a check in the browser (kept in `localStorage`, per browser); that does not stop the server from running it.

The check results are cached for 15 seconds per cluster and user, so several browser tabs share one run. A check that the account may not run (403) or that fails is shown as "Not checked", never as OK. Unused features (ILM, snapshots) are shown as "Not used".

### 4.13 `[force_merge]`

Thresholds of the Force merge advisor (`GET /api/c/{c}/forcemerge/advice`). Every key is optional; the defaults are the values shown. An out-of-range value stops the start.

| Key | Type, default | Meaning |
|---|---|---|
| `force_merge.min_segments_per_shard` | integer, `5` | average number of segments per primary shard from which a merge is recommended (2 to 1000) |
| `force_merge.min_deleted_percent` | integer, `10` | share of deleted documents (of all documents in the segments) from which a merge is recommended because it reclaims space (1 to 100) |
| `force_merge.min_age_days` | integer, `2` | an index younger than this many days since rollover (ILM) or creation is skipped; `0` switches the check off |
| `force_merge.min_remaining_lifetime_days` | integer, `7` | an index that ILM (delete `min_age` minus the age of the index) or the data stream retention deletes sooner is skipped; `0` switches the check off |
| `force_merge.min_shard_gb` | integer, `1` | indices whose average primary shard is smaller than this many GB are skipped; `0` switches the check off |
| `force_merge.max_candidates` | integer, `100` | the most indices whose segments are read for one request (1 to 200); only candidates of the requested page are read; in the ILM view it is also the sample size per policy |
| `force_merge.ilm_pile_up_min_indices` | integer, `3` | ILM view: a policy without a forcemerge action gets the `segments_pile_up` finding when at least this many of its sampled indices in the warm or cold phase have `min_segments_per_shard` segments per shard or more (1 to 10000) |

The advice is cached for 10 seconds per cluster, user, and query. Nothing is merged by the advisor itself: "Force merge selected" opens the same confirmation as the Indices screen.

### 4.14 `[search_analysis]`

The optional slow-log source of the Search analysis screen (`GET /api/c/{c}/searchanalysis/slowlog`). Elasticsearch writes the search slow log to files, so Aperio can only read it when something ships those lines into an index (the Filebeat `elasticsearch` module or the Elastic Agent Elasticsearch integration). Every key is optional; without `slowlog_index` the "Slow log" sub-tab only explains how to switch it on. The field names default to what the Filebeat module writes (dotted names; documents with nested objects work too). A bad value stops the start.

| Key | Type, default | Meaning |
|---|---|---|
| `search_analysis.slowlog_index` | string, unset | index name or pattern (comma separated allowed) that holds the slow-log documents, for example `filebeat-*`; empty or unset switches the source off |
| `search_analysis.slowlog_time_field` | string, `"@timestamp"` | the date field of a document; the window and the order of the most recent documents use it |
| `search_analysis.slowlog_source_field` | string, `"elasticsearch.slowlog.source"` | the field with the request body (JSON text) of the slow search |
| `search_analysis.slowlog_took_field` | string, `"elasticsearch.slowlog.took"` | the time the search took: a number in `slowlog_took_unit`, or text such as `12.3ms`, `1.5s`, `800micros` |
| `search_analysis.slowlog_took_unit` | string, `"ms"` | unit of a plain number in the took field: `ns`, `us`, `ms`, or `s`; text with its own unit ignores it |
| `search_analysis.slowlog_index_field` | string, `"elasticsearch.index.name"` | the field with the name of the index that was searched |
| `search_analysis.slowlog_node_field` | string, `"elasticsearch.node.name"` | the field with the name of the node that logged the search |

One request reads at most the 1,000 most recent slow-log documents of the chosen window (1 to 720 hours), with `_source` limited to these six fields and `track_total_hits: false`, and groups them in server memory by the same query shape as the live shapes (all literal values masked). The slow-log query text is never logged and never stored. A 403 or 404 for the pattern is shown as "Slow log not readable", not as an error; when the window held more than 1,000 documents the screen says it was capped.

## 5. The session key

A 32-byte secret that encrypts the session cookie and the tab cookies (XChaCha20-Poly1305) and, through derived sub-keys, signs manual-connection tokens and keys the per-user caches. Generate it with `openssl rand -base64 32`. Sources, first match wins: `APERIO_SESSION_KEY`, then `server.session_key_file`, then **a random key generated in memory at start, with a warning** ("no session key configured: using a random key; sessions end at restart and replicas will not share them"): fine for a one-line `docker run` or a single process, not for replicas or a service that restarts. A configured but malformed key stops the start. All replicas must share it; rotating it logs every user out once and invalidates tab cookies and connection tokens (`DEPLOYMENT.md` section 5).

## 6. Application login: LDAP, Active Directory, and OpenID Connect

### 6.1 LDAP and Active Directory login

Login is a **simple bind as the user**: the server builds the identity from `auth.ldap.user_dn_template` by replacing `{username}` with the typed name and binds with the typed password. A successful bind is the whole login check. There is no service account, no search, and no group filter; authorization is Elasticsearch's job, so the same credentials must be valid there (an LDAP/AD realm in Elasticsearch). An empty password is refused before the directory is asked (a bind with an empty password is an anonymous bind that "succeeds"). Wrong password and unknown user are indistinguishable to the client (same 401), a directory outage is a 503, and failed logins are throttled (5 per user per 5 minutes).

What the code does with the template (`LdapProvider::user_dn`):

- It is **plain string substitution**; the template is not parsed as a DN. The only requirement is that it contains `{username}`.
- The username is **escaped** for DN use (RFC 4514: `, + " \ < > ; =` and NUL are backslash-escaped, a leading space or `#` and a trailing space too, control characters become `\XX`), so a typed name cannot add RDNs or change the identity (`alice,ou=admins` becomes `alice\,ou\=admins`). Usernames that are empty, longer than 256 bytes, or contain control characters or `:` are refused.
- The login throttle folds case and ignores characters directories ignore when comparing, so `Alice` and `alice` share one failure counter.

Templates:

| Directory | `user_dn_template` | Notes |
|---|---|---|
| OpenLDAP, 389-ds, glauth with users in one OU | `"uid={username},ou=people,dc=example,dc=com"` | |
| Active Directory, user DNs under one OU | `"cn={username},ou=users,dc=example,dc=com"` | the `cn` of AD users is the display name ("Alice Smith"), not the login name, so this only works if your accounts are named that way |
| Active Directory, UPN | `"{username}@example.com"` | AD accepts a UserPrincipalName as the bind identity, and this avoids knowing where the account lives in the tree. The users then type `alice`, not `alice@example.com` (that would produce `alice@example.com@example.com`). |
| Active Directory, down-level name | `"EXAMPLE\\{username}"` | in TOML basic strings the backslash is doubled; a literal string `'EXAMPLE\{username}'` also works |

Verified: the unit test `the_template_need_not_be_a_dn_so_upn_and_down_level_forms_pass_through` shows the UPN and down-level forms are passed to the bind unchanged, and the integration tests (`crates/ap-auth/tests/ldap.rs`, `crates/ap-server/tests/ldap_e2e.rs`) bind against glauth with a DN template, over `ldap://` and `ldaps://` with `ca_file`. To sign in against an Active Directory, use one of the two AD templates in the table above: the bind identity is the template with `{username}` replaced, and AD accepts a UserPrincipalName or a down-level name as a simple-bind identity.

Known limits:

- **One template only.** All users must fit a single pattern. If users live in different OUs (glauth groups, some AD layouts) only one OU's users can log in; the UPN form is the usual way around it on AD. A list of candidate templates (tried in order) is not implemented.
- **No StartTLS.** Use `ldaps://`. Plain `ldap://` is for labs.
- **Certificates:** `ldaps://` verifies the server certificate against the platform trust store plus `ca_file`; there is no option to skip verification for LDAP.
- No referral following, no paged search, no attribute lookup (group names are not shown anywhere).

### 6.2 Single sign-on with OpenID Connect

`auth.provider = "oidc"` signs users in at an OpenID Connect identity provider (Keycloak, Microsoft Entra ID, Okta, Google, dex, and others) instead of asking for a password. The flow is the authorization code flow with PKCE (`S256`), `state`, and `nonce`, always; the ID token is verified with the provider's published keys (`ARCHITECTURE.md` 4.1.3 has the steps and the cookie handling).

**What it does and does not give you.** It decides **who may open Aperio** (and, with `allowed_groups`, which of them). It does **not** give Aperio an Elasticsearch password: requests to Elasticsearch run under an Elasticsearch account, so the clusters use `auth = "basic"` (the user types an Elasticsearch account for the cluster) or `auth = "none"`. A cluster with `auth = "login"` cannot work, because there is no password to forward: the server refuses to start with a message that names the cluster, and `POST /api/connect` refuses a typed URL that asks for it. A cluster that names no mode is `basic`.

```toml
[auth]
provider = "oidc"

[auth.oidc]
issuer = "https://keycloak.example.com/realms/aperio"
client_id = "aperio"
client_secret_file = "/run/secrets/aperio_oidc_secret"     # or APERIO_OIDC_CLIENT_SECRET
external_url = "https://aperio.example.com"                 # how the browser reaches Aperio
display_name = "Company SSO"
groups_claim = "groups"
allowed_groups = ["aperio-admins"]

[[clusters]]
id = "prod"
name = "Production"
url = "https://es-prod.example.com:9200"
auth = "basic"
```

**At the provider** register a confidential client (a public client works with PKCE and no secret) of the type "web application / authorization code" with:

- the redirect URI `<external_url>/api/auth/oidc/callback` exactly (scheme, host, port, path prefix);
- with `logout_redirect = true`, the post-logout redirect URI `<external_url>/`;
- the scopes `openid profile email` (and the one that carries groups, if used).

**Behind a reverse proxy** set `external_url` to the address in the browser's address bar, with the path prefix if there is one. The callback, the post-login redirect, and the `Path` of the sign-in cookie all follow it. When the proxy passes the path through unchanged (the rule of `DEPLOYMENT.md` section 7) nothing else is needed.

**The cookies.** Two cookies are involved, and they differ on purpose:

| Cookie | Lives | Attributes | Content |
|---|---|---|---|
| `ap_oidc` (sign-in in progress) | 10 minutes, deleted by the callback | `HttpOnly`, `Secure` (as the session cookie), **`SameSite=Lax`**, `Path` = the directory of the callback (`<prefix>/api/auth/oidc/`) | `state`, `nonce`, the PKCE verifier, the callback URL, and the return page, encrypted (XChaCha20-Poly1305, key derived from the server secret, associated data of its own) |
| `ap_session` | `session.idle_timeout` and `session.max_age` | `HttpOnly`, `Secure`, `SameSite=Strict` (unchanged) | the user name, an empty password; no groups, no tokens |

The identity provider sends the browser back with a **cross-site top-level GET**, and a `SameSite=Strict` cookie is not sent on that request; that is why the short-lived cookie is `Lax`. It carries nothing the application trusts after the callback: the callback checks `state` against it, trades the code for tokens, verifies the ID token, and answers with the normal `Strict` session cookie. The ID token, access token, and authorization code are used inside that one request and discarded; nothing is stored on the server.

**Return page.** `GET /api/auth/oidc/login?next=%23%2Fc%2Fprod%2Findices` remembers the page (the login screen passes it). Only an in-app route (`#/...`, printable ASCII, no `#/login`) is kept; anything else, an absolute URL included, is dropped, so the redirect after sign-in cannot leave the application.

**Sign-out** ends the Aperio session (the cookie is deleted). With `logout_redirect = true` and a provider that advertises an `end_session_endpoint`, the browser is then sent there with `client_id` and `post_logout_redirect_uri`. **No `id_token_hint` is sent:** keeping the ID token would put a kilobyte or more into the session cookie of every request (against the 4 KiB limit) or require server-side state, and OpenID Connect RP-Initiated Logout 1.0 only recommends the hint. Some providers then ask the user to confirm the sign-out; that is the provider's choice.

**Startup check.** At start the discovery document and the key set are fetched once; a failure is logged as a warning with its code and hint (the server starts anyway, and the login retries). The documents are cached for an hour; the key set is fetched again at once when a token names a `kid` it does not have (at most every 30 seconds), so key rotation needs no restart.

**Sign-in errors.** A failed sign-in redirects to `#/login?error=<code>`; the login screen shows the message for the code, and the server log has the same code with the detail that is not safe to show (`single sign-on failed: ...`). The log never contains a token, an authorization code, the state, or the secret.

#### Single sign-on error codes

| Code | Meaning and what to check |
|---|---|
| `discovery_failed` | the discovery document or the key set could not be read or is incomplete: check `issuer` and that `<issuer>/.well-known/openid-configuration` answers from the Aperio server |
| `issuer_mismatch` | the issuer announced by the provider, or the `iss` of the token, is not `auth.oidc.issuer`: copy it exactly (Entra ID v1 versus v2, trailing slash) |
| `token_exchange_failed` | the provider refused the authorization code or the client: check `client_id`, the secret, and that the client allows PKCE; a code works once |
| `invalid_signature` | the signature did not verify against the provider's keys, or no key matches the token |
| `invalid_token` | the ID token is malformed, uses an algorithm that is not accepted (`none`, HMAC), or lacks `sub`, `exp`, `iss`, or `aud` |
| `audience_mismatch` | the token was issued for another client: `aud` (and `azp`) must be `client_id` |
| `nonce_mismatch` | the `nonce` of the token is not the one of this sign-in |
| `state_mismatch` | the sign-in could not be matched to this browser: the `ap_oidc` cookie is missing, expired (10 minutes), or another one; cookies must be on, and one address must be used from start to end |
| `expired_token` | the token has expired: the sign-in took too long, or the Aperio server's clock is ahead |
| `clock_skew` | the clocks of the server and the provider differ by more than `clock_skew_secs` (the `Date` of the provider's answer, `nbf`, or `iat` says so) |
| `missing_username_claim` | the token has no usable user name: set `username_claim` or the scopes |
| `missing_groups_claim` | `allowed_groups` is set and the provider announces a groups overage (too many groups for the token, Entra ID): assign groups to the application or use app roles |
| `not_in_allowed_groups` | the user is in none of `allowed_groups`; a token without the groups claim counts as no groups (Keycloak leaves the claim out for a user without groups), the log line then says so: if every user is refused, check `groups_claim` and the groups mapper |
| `redirect_uri_mismatch` | the provider does not accept the callback URL: register `<external_url>/api/auth/oidc/callback` exactly |
| `idp_unreachable_tls` | the TLS certificate of the provider is not trusted: add its CA with `auth.oidc.ca_file` |
| `idp_unreachable` | the provider could not be reached (network, proxy, timeout, 10 s) |
| `access_denied` | the user cancelled, or the provider denied the sign-in |
| `idp_error` | the provider answered `error=...` for another reason (its code is in the server log) |
| `bad_callback` | the callback has no code or is malformed |

#### Identity providers

**Tested here: to be completed after the live test.**

| Provider | Status |
|---|---|
| Keycloak | |
| Microsoft Entra ID | not tested |
| Okta | not tested |
| Google | not tested |

**Not tested here.** The notes on Entra ID, Okta, and Google below come from the providers' documentation and have not been tried against those providers; treat them as the first things to look at when a sign-in fails, not as verified facts.

- **Microsoft Entra ID.** There are two issuer forms: `https://login.microsoftonline.com/<tenant>/v2.0` (v2.0 endpoints, the one to use) and `https://sts.windows.net/<tenant>/` (v1.0 tokens). The `iss` of the token follows the version of the *endpoint and the app registration's `accessTokenAcceptedVersion`*, so a v2.0 issuer with a manifest that issues v1.0 tokens gives `issuer_mismatch`; set the app registration to issue v2.0 tokens. Groups: the `groups` claim holds object IDs, not names, and a user in more than about 200 groups gets no `groups` claim but `_claim_names` (a *groups overage*, `missing_groups_claim`); assign groups to the application or use app roles (the `roles` claim) with `groups_claim = "roles"`. Entra ID has no `groups` scope: set `scopes = ["openid", "profile", "email"]`. `preferred_username` is the UPN.
- **Okta.** Use the issuer of the authorization server (`https://<org>.okta.com/oauth2/default`, not the org URL) for a custom authorization server. A `groups` claim has to be added to the ID token (a claim of type "Groups" with a filter), and the scope `groups` has to exist; Okta limits the number of groups in a token.
- **Google.** Issuer `https://accounts.google.com`. Google sends no groups and `preferred_username` is absent: set `username_claim = "email"` and do not set `allowed_groups`. Restrict who may sign in by the OAuth consent screen's user type, or with `allowed_groups` on another provider in front.
- **Keycloak** (the one provider with a ready test setup in `docker/oidc/`; the details of this bullet are to be confirmed by the live test). The issuer is `https://<host>/realms/<realm>` (a Keycloak behind a proxy announces the address it was reached at: start it with `KC_HOSTNAME` set so the issuer is the same for the browser and for Aperio). Groups need a "Group Membership" mapper on the client with "Add to ID token" on (and "Full group path" off to get `aperio-admins` rather than `/aperio-admins`); roles are in `realm_access.roles`.

`docker/oidc/` has a Keycloak 26 realm for trying the login on a workstation: see `docs/DEPLOYMENT.md` section 3.2.3.

## 7. Clusters, TLS trust, and the CA settings

- **Public CAs** come from the platform store (the image's `/etc/ssl/certs/ca-certificates.crt`, or the OS store on a workstation).
- **A private CA for one cluster:** `clusters[].ca_file`. It must contain the CA that signed the cluster's HTTP certificate, and the certificate's names must match the host in `url` (a hostname mismatch fails verification even with the right CA; `insecure = true` is the escape hatch and is flagged in the UI).
- **A private CA for LDAPS:** `auth.ldap.ca_file`.
- **A private CA for the single sign-on provider:** `auth.oidc.ca_file`.
- **A private CA for manually typed URLs:** declare it in `[[ca_bundles]]`; the Connect form then offers it by name.
- **`insecure`:** per cluster in the file, or the checkbox on the Connect form for a manual URL. It disables certificate and host name checks for that connection only. `safeguards.allow_insecure = false` forbids it everywhere.
- **A client certificate (mutual TLS) for one cluster:** `clusters[].client_cert_file` and `clusters[].client_key_file` (PEM, no passphrase). Use it when the cluster's HTTP layer asks for one (`xpack.security.http.ssl.client_authentication: required`, typically with a PKI realm that maps the certificate to a role). The identity is built once at start from the two files, so a changed certificate needs a restart. It works together with `ca_file` and with `insecure = true`. A typed URL never gets one. The Test connection button and the connection doctor include the certificate and say "the server requires a client certificate", "the server rejected the client certificate", or "the client certificate has expired" (hints in `ARCHITECTURE.md` 5.42). The certificate is sent at the TLS level for every request to that cluster; the cluster's `auth` mode is a separate choice (with a PKI realm that maps the certificate to a role it is usually `none`; this combination is not yet tested against a live Elasticsearch).

  ```toml
  [[clusters]]
  id = "prod"
  name = "Production (mutual TLS)"
  url = "https://es.example.com:9200"
  ca_file = "/etc/aperio/es-ca.pem"
  client_cert_file = "/etc/aperio/client.crt"
  client_key_file = "/etc/aperio/client.key"     # unencrypted PKCS#8 / PKCS#1 / SEC1 PEM, chmod 600
  auth = "none"
  ```
- Redirects from a cluster are never followed (a 3xx becomes a 502 for the client).

## 8. Startup errors you may meet

| Message (shortened) | Cause |
|---|---|
| `invalid config: unknown field ...` | a misspelled or unsupported key |
| `server.base_path must start and end with '/'` | `base_path = "aperio"` |
| `cache.refresh_interval must be at least 1s`, `cache.max_inflight_per_cluster must be between 1 and 256`, `session.idle_timeout and session.max_age must be greater than zero` | degenerate values |
| `cluster id ... must be non-empty and contain only letters, digits, '-' and '_'`, `duplicate cluster id` | bad `clusters[].id` |
| `cluster ... sets insecure = true but safeguards.allow_insecure is false` | contradictory settings |
| `cannot read ca_file ... of cluster`, `cannot read CA bundle ...` | a referenced file is missing, or has no valid certificate |
| `no login method configured` | provider `ldap` (set explicitly or by `--auth ldap`) without an `[auth.ldap]` section and without `--dev-auth` |
| `cluster ... sets auth = "login" but there is no application login`, `--dev-auth and --auth none contradict each other`, `unsupported auth.provider ...` | cluster credentials without an application login to forward, contradicting flags, an unknown provider name |
| `auth.ldap.url must start with ldap:// or ldaps://`, `auth.ldap.user_dn_template must contain {username}` | LDAP section mistakes |
| `no login method configured: provider oidc needs an [auth.oidc] section`, `auth.oidc.issuer is required`, `auth.oidc.issuer must be an https:// URL`, `auth.oidc.client_id is required`, `auth.oidc.allowed_groups needs auth.oidc.groups_claim`, `auth.oidc.redirect_url must end with /api/auth/oidc/callback`, `cannot read auth.oidc.ca_file ...`, `cannot read auth.oidc.client_secret_file ...` | single sign-on section mistakes |
| `cluster ... sets auth = "login" but auth.provider is "oidc"` (or `"local"`, `"proxy"`) | a cluster asks to forward a password the login does not have (single sign-on, a local account, or a proxy login): use `basic` or `none` |
| `cannot read client_cert_file ...`, `cannot read client_key_file ...`, `... (client_cert_file ..., client_key_file ...)` | a client certificate or key file is missing, holds no certificate or no usable key (a passphrase-protected key is not supported), or the key does not belong to the certificate |
| `the client certificate expired on <date> (notAfter)`, `... is not valid before <date> (notBefore)` (a warning at start, never fatal) | the validity dates of the leaf client certificate, read by Aperio itself; Elasticsearch 8.19 sends the same TLS alert for an expired and an untrusted client certificate, so the connection test and the connection doctor report `client_cert_expired` or `client_cert_not_yet_valid` with the date instead of `client_cert_rejected` |
| `cannot read server.tls_cert_file ...`, `... (server.tls_cert_file ..., server.tls_key_file ...)`, `cannot start the TLS listener` | the built-in TLS files are missing, unusable, or do not match |
| `auth.proxy ... trusted_proxies`, `server.trusted_proxies ...` | the proxy provider without any trusted proxy, an entry that is not an IP address or CIDR range, or a range that matches everything |
| `auth.provider "proxy" needs an [auth.proxy] section`, `[auth.proxy] is present but auth.provider is not set` | the sections of the proxy and local providers need the provider named explicitly |
| `... password_hash ...` | a local account whose hash is not an Argon2id PHC string (make one with `aperio hash-password`) |
| `invalid listen address`, `cannot listen on ...` | bad `server.listen` / `--listen`, or the port is taken |
| `... key ...` | `APERIO_SESSION_KEY` or the key file is not 32 bytes of base64 or raw data |
