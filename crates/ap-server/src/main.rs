use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use ap_auth::{AuthProvider, LdapProvider, OidcProvider, SessionKey};
use ap_config::{Config, ProviderKind, ThemeSetting};
use ap_server::devauth::DevAuthProvider;
use ap_server::secret::MasterKey;
use ap_server::state::{AppState, StartupError, StateOptions, spawn_background_tasks};
use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser};

/// mimalloc instead of the platform allocator (feature `mimalloc`, off by default: see
/// docs/ARCHITECTURE.md 3.2, "Memory and allocator").
#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The values of `--auth`.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum AuthChoice {
    Ldap,
    Oidc,
    None,
}

#[derive(Parser)]
#[command(version, about = "Web admin UI for Elasticsearch")]
struct Cli {
    /// Path to the TOML configuration file; built-in defaults are used when omitted.
    #[arg(long, short, env = "APERIO_CONFIG")]
    config: Option<PathBuf>,
    /// Overrides `server.listen`.
    #[arg(long, env = "APERIO_LISTEN")]
    listen: Option<String>,
    /// Application login provider: `ldap`, `oidc` (single sign-on, see `[auth.oidc]`), or `none`
    /// (no login screen; clusters then take their credentials themselves, see
    /// `[[clusters]] auth`). Overrides `auth.provider` of the file.
    #[arg(long, env = "APERIO_AUTH", value_enum)]
    auth: Option<AuthChoice>,
    /// DEVELOPMENT ONLY: accept any non-empty username and password instead of LDAP, so the
    /// app can run against ap-mockes. The typed credentials are still forwarded to
    /// Elasticsearch. Never use this on a reachable server.
    #[arg(long, env = "APERIO_DEV_AUTH", value_parser = clap::builder::BoolishValueParser::new())]
    dev_auth: bool,
    /// Omit the `Secure` attribute of the session cookie so http://localhost works. Honored
    /// only when the listen address is a loopback address; otherwise cookies stay `Secure`.
    #[arg(long, env = "APERIO_INSECURE_COOKIES", value_parser = clap::builder::BoolishValueParser::new())]
    insecure_cookies: bool,
    /// Probe a running instance and exit: GET `http://127.0.0.1:<port><base_path>healthz`
    /// (port and base path from `--listen`/config, same env vars as the server), exit code 0
    /// on `{"status":"ok"}`, 1 otherwise. For Docker `HEALTHCHECK` in an image without a shell.
    #[arg(long)]
    healthcheck: bool,
    /// Extended debug mode (structured diagnostics on stderr and in an in-memory buffer): `--debug`
    /// or `--debug debug`, `--debug trace`; the variable also takes 0/false/off to force it off.
    /// Overrides `debug.enabled` and `debug.level` of the file. Never records credentials.
    #[arg(
        long,
        env = "APERIO_DEBUG",
        num_args = 0..=1,
        default_missing_value = "debug",
        value_name = "LEVEL"
    )]
    debug: Option<String>,
    /// Default color theme of browsers whose user has not chosen one: `system`, `light`, or
    /// `dark`. Overrides `ui.theme` of the file.
    #[arg(long, env = "APERIO_UI_THEME", value_name = "THEME")]
    ui_theme: Option<String>,
    /// Whether the cluster names are visible before the application login (`true`, the default)
    /// or only after it (`false`). Overrides `ui.public_cluster_list` of the file.
    #[arg(long, env = "APERIO_UI_PUBLIC_CLUSTER_LIST", value_name = "BOOL")]
    ui_public_cluster_list: Option<bool>,
}

/// `--debug` / `APERIO_DEBUG`: absent or empty means "not given" (the file decides).
fn debug_switch(cli: &Cli) -> Result<Option<ap_debug::Level>, StartupError> {
    match cli
        .debug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => Ok(None),
        Some(text) => ap_debug::Level::parse_switch(text)
            .map(Some)
            .map_err(|e| StartupError(format!("--debug / APERIO_DEBUG: {e}"))),
    }
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tower_http=warn".into()),
        )
        .init();

    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let mut config = match &cli.config {
        // A path that only the environment named (the Docker image sets one) and that does not
        // exist means "no file": `docker run -e APERIO_AUTH=none ...` needs none. A path
        // given with `--config`, and a file that exists but is bad, are still errors.
        Some(path)
            if matches.value_source("config") == Some(ValueSource::EnvVariable)
                && !path.exists() =>
        {
            tracing::warn!(
                path = %path.display(),
                "the file named by APERIO_CONFIG was not found: the built-in defaults apply, \
                 and ALL safeguards (allow_custom_urls, allow_insecure, the custom_url_allowlist) \
                 are at their permissive defaults"
            );
            Config::default()
        }
        Some(path) => Config::load(path)?,
        None => Config::default(),
    };
    if let Some(text) = cli.ui_theme.as_deref().filter(|s| !s.trim().is_empty()) {
        config.ui.theme = ThemeSetting::parse(text)
            .map_err(|e| StartupError(format!("--ui-theme / APERIO_UI_THEME: {e}")))?;
    }
    if let Some(public) = cli.ui_public_cluster_list {
        config.ui.public_cluster_list = public;
    }
    let listen: SocketAddr = cli
        .listen
        .as_deref()
        .unwrap_or(&config.server.listen)
        .parse()
        .map_err(|e| StartupError(format!("invalid listen address: {e}")))?;

    if cli.healthcheck {
        return healthcheck(listen, &config.server.base_path);
    }

    let master_key = MasterKey::load(config.server.session_key_file.as_deref())?;
    let auth = build_auth(&cli, &config, &master_key.session_key())?;
    if auth.is_none() && config.has_open_cluster(false) {
        warn_no_login(&config);
    }

    let secure_cookies = if cli.insecure_cookies {
        if listen.ip().is_loopback() {
            tracing::warn!("session cookies are not marked Secure (--insecure-cookies, loopback)");
            false
        } else {
            tracing::warn!(
                "--insecure-cookies ignored: it is only honored on a loopback listen address"
            );
            true
        }
    } else {
        true
    };

    let base_path = config.server.base_path.clone();
    let state = Arc::new(AppState::new(
        config,
        auth,
        StateOptions {
            master_key,
            secure_cookies,
        },
    )?);
    {
        let codec = &state.sessions;
        let (idle_never, max_never) = (codec.idle_is_never(), codec.max_age_is_never());
        tracing::info!(
            idle_timeout = %ap_server::secret::describe_limit(codec.idle_timeout(), idle_never),
            max_age = %ap_server::secret::describe_limit(codec.max_age(), max_never),
            "session limits"
        );
        if let Some(text) = ap_server::secret::never_expiring_session_warning(idle_never, max_never)
        {
            tracing::warn!("{text}");
        }
    }
    state.debug.set_fact("listen", listen.to_string());
    state.debug.set_fact(
        "login_provider",
        state.auth.as_ref().map_or("none", |a| a.name()),
    );
    state
        .debug
        .set_fact("insecure_cookies_flag", cli.insecure_cookies);
    ap_server::debug::start(&state, debug_switch(&cli)?);
    spawn_background_tasks(&state);

    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| StartupError(format!("cannot listen on {listen}: {e}")))?;
    tracing::info!(%listen, %base_path, "aperio listening");
    // On SIGTERM or Ctrl-C: stop accepting, end the event streams, let running requests finish,
    // and exit after at most `DEFAULT_GRACE` (axum alone would wait for open streams forever).
    let outcome = ap_server::serve::run(
        listener,
        state,
        shutdown_signal(),
        ap_server::serve::DEFAULT_GRACE,
    )
    .await?;
    if outcome == ap_server::serve::Outcome::TimedOut {
        tracing::warn!("shutdown deadline passed with requests still open; exiting");
    }
    tracing::info!("stopped");
    // Do not wait for the runtime to drain background tasks.
    std::process::exit(0);
}

/// The application login provider: `--dev-auth`, else `--auth` / `APERIO_AUTH`, else
/// `auth.provider` of the file. `None` means no application login.
fn build_auth(
    cli: &Cli,
    config: &Config,
    key: &SessionKey,
) -> Result<Option<Arc<dyn AuthProvider>>, StartupError> {
    if cli.dev_auth {
        if cli.auth == Some(AuthChoice::None) {
            return Err(StartupError(
                "--dev-auth and --auth none contradict each other: dev auth is an application \
                 login, none means there is no application login"
                    .to_owned(),
            ));
        }
        tracing::warn!(
            "*** DEV AUTH ENABLED: ANY NON-EMPTY USERNAME AND PASSWORD IS ACCEPTED. \
             DO NOT USE OUTSIDE LOCAL DEVELOPMENT ***"
        );
        return Ok(Some(Arc::new(DevAuthProvider)));
    }
    let kind = match cli.auth {
        Some(AuthChoice::Ldap) => ProviderKind::Ldap,
        Some(AuthChoice::Oidc) => ProviderKind::Oidc,
        Some(AuthChoice::None) => ProviderKind::None,
        None => config
            .auth
            .kind()
            .map_err(|e| StartupError(e.to_string()))?,
    };
    match kind {
        ProviderKind::None => {
            if config.auth.ldap.is_some() {
                tracing::warn!("auth.provider is \"none\": the [auth.ldap] section is ignored");
            }
            if config.auth.oidc.is_some() {
                tracing::warn!("auth.provider is \"none\": the [auth.oidc] section is ignored");
            }
            Ok(None)
        }
        ProviderKind::Oidc => {
            let oidc = config.auth.oidc.as_ref().ok_or_else(|| {
                StartupError(
                    "no login method configured: provider oidc needs an [auth.oidc] section in \
                     the config file (issuer, client_id, ...)"
                        .to_owned(),
                )
            })?;
            let provider = OidcProvider::new(oidc, &config.server.base_path, key)
                .map_err(|e| StartupError(e.to_string()))?;
            if !provider.public_url_configured() {
                tracing::warn!(
                    "auth.oidc.external_url is not set: the callback URL is taken from each \
                     request (X-Forwarded-Proto, X-Forwarded-Host, Host). Set it when Aperio is \
                     behind a reverse proxy, and register <external URL>/api/auth/oidc/callback \
                     at the identity provider"
                );
            }
            Ok(Some(Arc::new(provider)))
        }
        ProviderKind::Ldap => {
            let ldap = config.auth.ldap.as_ref().ok_or_else(|| {
                StartupError(
                    "no login method configured: provider ldap needs an [auth.ldap] section in the \
                     config file (or pass --dev-auth for local development against ap-mockes; \
                     without an application login, leave auth.provider unset or use --auth none)"
                        .to_owned(),
                )
            })?;
            let provider = LdapProvider::new(ldap).map_err(|e| StartupError(e.to_string()))?;
            Ok(Some(Arc::new(provider)))
        }
    }
}

/// The loud warning of a server without an application login, shown only when a predefined
/// cluster really takes no credentials (mode `none`): a `basic` cluster needs an account.
fn warn_no_login(config: &Config) {
    let safeguards = &config.safeguards;
    if safeguards.allow_custom_urls {
        if safeguards.custom_url_allowlist.is_empty() {
            tracing::warn!(
                "no application login: anyone who can reach this server can use it (a cluster \
                 has auth = \"none\"), and safeguards.allow_custom_urls is true with an empty \
                 custom_url_allowlist, so anyone can make this server connect to any URL it can \
                 reach"
            );
        } else {
            tracing::warn!(
                "no application login: anyone who can reach this server can use it (a cluster \
                 has auth = \"none\"), and safeguards.allow_custom_urls is true: anyone can \
                 make this server connect to the hosts matched by safeguards.custom_url_allowlist"
            );
        }
    } else {
        tracing::warn!(
            "no application login: anyone who can reach this server can use it (a cluster has \
             auth = \"none\"; only the predefined clusters can be reached: \
             safeguards.allow_custom_urls is false)"
        );
    }
}

/// Plain-http probe of `/healthz` on the loopback (or the specific listen address) with a
/// 2 s budget. No HTTP client or TLS stack: one request over a std socket.
fn healthcheck(listen: SocketAddr, base_path: &str) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, TcpStream};
    use std::time::{Duration, Instant};

    let timeout = Duration::from_secs(2);
    let deadline = Instant::now() + timeout;
    let ip = if listen.ip().is_unspecified() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        listen.ip()
    };
    let target = SocketAddr::new(ip, listen.port());
    let path = format!("{}/healthz", base_path.trim_end_matches('/'));

    let mut stream = TcpStream::connect_timeout(&target, timeout)?;
    stream.set_write_timeout(Some(timeout))?;
    // One write: several small writes can arrive as separate segments.
    let request = format!("GET {path} HTTP/1.0\r\nHost: {target}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes())?;
    let mut response = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("health check timed out".into());
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                response.extend_from_slice(&chunk[..n]);
                if response.len() > 16 * 1024 {
                    break;
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
    let text = String::from_utf8_lossy(&response);
    let status_ok = text
        .lines()
        .next()
        .is_some_and(|line| line.split_whitespace().nth(1) == Some("200"));
    let body = text.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    let body_ok = serde_json::from_str::<serde_json::Value>(body)
        .is_ok_and(|v| v.get("status").and_then(|s| s.as_str()) == Some("ok"));
    if status_ok && body_ok {
        Ok(())
    } else {
        Err(format!("unhealthy response from {target}{path}").into())
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::healthcheck;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener};

    /// Serves one canned response on a free loopback port and returns the address.
    fn serve_once(response: &'static str) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                // Read the whole request head first: closing with unread data resets the connection.
                let mut head = Vec::new();
                let mut buf = [0u8; 512];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = stream.write_all(response.as_bytes());
            }
        });
        addr
    }

    #[test]
    fn healthcheck_accepts_ok_status() {
        let addr = serve_once(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"status\":\"ok\",\"version\":\"0.1.0\"}",
        );
        healthcheck(addr, "/").unwrap();
    }

    #[test]
    fn healthcheck_rejects_bad_body_and_status() {
        let addr = serve_once("HTTP/1.1 200 OK\r\n\r\n{\"status\":\"degraded\"}");
        assert!(healthcheck(addr, "/aperio/").is_err());
        let addr = serve_once("HTTP/1.1 503 Service Unavailable\r\n\r\n{\"status\":\"ok\"}");
        assert!(healthcheck(addr, "/").is_err());
    }

    #[test]
    fn healthcheck_fails_when_nothing_listens() {
        let addr = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap()
        };
        assert!(healthcheck(addr, "/").is_err());
    }
}
