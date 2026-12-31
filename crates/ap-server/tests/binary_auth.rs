//! The compiled `ap-server` and its choice of application login: `--auth` / `APERIO_AUTH`,
//! `auth.provider`, a one-line start without a config file or a session key, and the startup
//! warnings and errors.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ap-server");

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("probe")
        .local_addr()
        .expect("addr")
        .port()
}

/// The binary with a clean environment of ours: nothing inherited that changes its behavior.
fn command() -> Command {
    let mut cmd = Command::new(BIN);
    for var in [
        "APERIO_CONFIG",
        "APERIO_LISTEN",
        "APERIO_AUTH",
        "APERIO_DEV_AUTH",
        "APERIO_INSECURE_COOKIES",
        "APERIO_SESSION_KEY",
        "RUST_LOG",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

/// Runs a command that must end by itself (a startup error).
fn run_to_exit(mut cmd: Command) -> Output {
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    child.wait_with_output().expect("output")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// One attempt; `None` when the connection or the read failed or the answer had no status line
/// (a server that is busy starting, or a machine under load).
fn try_get(addr: SocketAddr, path: &str) -> Option<(u16, String)> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .ok()?;
    write!(
        stream,
        "GET {path} HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut response = Vec::new();
    let read = stream.read_to_end(&mut response);
    let response = text(&response);
    let status: u16 = response
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())?;
    if read.is_err() && !response.contains("\r\n\r\n") {
        return None;
    }
    let body = response
        .split_once("\r\n\r\n")
        .map_or(String::new(), |(_, b)| b.to_owned());
    Some((status, body))
}

/// A GET that is retried while the server gives no answer at all (an answer, whatever its status,
/// is returned as it is, so what the tests assert is unchanged).
fn http_get(addr: SocketAddr, path: &str) -> (u16, String) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(answer) = try_get(addr, path) {
            return answer;
        }
        assert!(Instant::now() < deadline, "no answer to GET {path}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Starts the server, waits until it answers, runs `check`, stops it, and returns its stdout.
fn serve_and_check(mut cmd: Command, check: impl FnOnce(SocketAddr)) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("stdout.log");
    let port = free_port();
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let mut child = cmd
        .arg("--listen")
        .arg(addr.to_string())
        .stdout(std::fs::File::create(&log).expect("log"))
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn ap-server");
    let up = Instant::now();
    // Ready means it answers HTTP, not only that the port accepts a connection.
    while try_get(addr, "/healthz").is_none() {
        if let Some(exit) = child.try_wait().expect("wait") {
            panic!(
                "ap-server exited early: {exit:?}\n{}",
                text(&std::fs::read(&log).unwrap_or_default())
            );
        }
        assert!(
            up.elapsed() < Duration::from_secs(90),
            "server did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    check(addr);
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let _ = child.wait();
    text(&std::fs::read(&log).expect("read log"))
}

#[test]
fn the_env_variable_starts_a_server_without_login_config_file_or_session_key() {
    let mut cmd = command();
    cmd.env("APERIO_AUTH", "none");
    let logs = serve_and_check(cmd, |addr| {
        let (status, body) = http_get(addr, "/api/auth/me");
        assert_eq!(status, 200, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"username": null, "login_required": false})
        );
        let (status, body) = http_get(addr, "/api/clusters");
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("\"login_required\":false"), "{body}");
        let (status, _) = http_get(addr, "/healthz");
        assert_eq!(status, 200);
    });
    // No cluster takes mode none, so there is nothing to warn about.
    assert!(!logs.contains("no application login"), "{logs}");
    assert!(
        logs.contains(
            "no session key configured: using a random key; sessions end at restart and \
             replicas will not share them"
        ),
        "{logs}"
    );
}

#[test]
fn the_flag_works_too_and_a_closed_server_says_so_in_the_warning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("ap.toml");
    std::fs::write(
        &config,
        "[safeguards]\nallow_custom_urls = false\n\n[[clusters]]\nid = \"open\"\nname = \"Open\"\n\
         url = \"http://es:9200\"\nauth = \"none\"\n",
    )
    .unwrap();
    let mut cmd = command();
    cmd.args(["--auth", "none", "--config"]).arg(&config);
    let logs = serve_and_check(cmd, |addr| {
        assert_eq!(http_get(addr, "/api/auth/me").0, 200);
    });
    assert!(logs.contains("no application login"), "{logs}");
    assert!(logs.contains("allow_custom_urls is false"), "{logs}");
}

#[test]
fn the_provider_can_come_from_the_file_and_the_flag_overrides_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("ap.toml");
    std::fs::write(&config, "[auth]\nprovider = \"none\"\n").unwrap();
    let mut cmd = command();
    cmd.arg("--config").arg(&config);
    serve_and_check(cmd, |addr| {
        let (status, body) = http_get(addr, "/api/auth/me");
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("\"login_required\":false"));
    });
    // The flag beats the file: `--auth ldap` without an [auth.ldap] section cannot start.
    let mut cmd = command();
    cmd.args(["--auth", "ldap", "--config"]).arg(&config);
    let out = run_to_exit(cmd);
    assert!(!out.status.success());
    assert!(
        text(&out.stderr).contains("no login method configured"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn without_a_provider_the_default_is_none_unless_an_ldap_section_exists() {
    // No provider key and no LDAP section: no application login, the server starts.
    let logs = serve_and_check(command(), |addr| {
        let (status, body) = http_get(addr, "/api/auth/me");
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("\"login_required\":false"), "{body}");
    });
    assert!(!logs.contains("no application login"), "{logs}");
    // Explicit ldap without an [auth.ldap] section is still refused.
    let mut cmd = command();
    cmd.args(["--auth", "ldap"]);
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("no login method configured"),
        "{}",
        text(&out.stderr)
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("ap.toml");
    std::fs::write(&config, "[auth]\nprovider = \"ldap\"\n").unwrap();
    let mut cmd = command();
    cmd.arg("--config").arg(&config);
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("no login method configured"),
        "{}",
        text(&out.stderr)
    );
    // An [auth.ldap] section without a provider keeps LDAP: the login screen stays.
    std::fs::write(
        &config,
        "[auth.ldap]\nurl = \"ldap://127.0.0.1:1\"\nuser_dn_template = \"uid={username},dc=x\"\n",
    )
    .unwrap();
    let mut cmd = command();
    cmd.arg("--config").arg(&config);
    serve_and_check(cmd, |addr| {
        let (status, body) = http_get(addr, "/api/auth/me");
        assert_eq!(status, 401, "{body}");
    });
    // A provider this program does not know is still refused.
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("ap.toml");
    std::fs::write(&config, "[auth]\nprovider = \"saml\"\n").unwrap();
    let mut cmd = command();
    cmd.arg("--config").arg(&config);
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("unsupported auth.provider"),
        "{}",
        text(&out.stderr)
    );
    // OpenID Connect without its section is a startup error that names the section.
    std::fs::write(&config, "[auth]\nprovider = \"oidc\"\n").unwrap();
    let mut cmd = command();
    cmd.arg("--config").arg(&config);
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("[auth.oidc]"),
        "{}",
        text(&out.stderr)
    );
    // ... except with --dev-auth, which never looked at it.
    std::fs::write(&config, "[auth]\nprovider = \"saml\"\n").unwrap();
    let mut cmd = command();
    cmd.args(["--dev-auth", "--config"]).arg(&config);
    serve_and_check(cmd, |addr| {
        let (status, body) = http_get(addr, "/api/auth/me");
        assert_eq!(status, 401, "{body}");
    });
}

#[test]
fn contradicting_or_unusable_settings_are_startup_errors() {
    // Dev auth is a login; "none" says there is none.
    let mut cmd = command();
    cmd.args(["--dev-auth", "--auth", "none"]);
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("contradict"),
        "{}",
        text(&out.stderr)
    );

    // A cluster that wants the application login on a server without one.
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("ap.toml");
    std::fs::write(
        &config,
        "[[clusters]]\nid = \"prod\"\nname = \"P\"\nurl = \"https://es:9200\"\nauth = \"login\"\n",
    )
    .unwrap();
    let mut cmd = command();
    cmd.args(["--auth", "none", "--config"]).arg(&config);
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("\"prod\"") && stderr.contains("auth = \"login\""),
        "{stderr}"
    );

    // Anything but ldap or none for --auth.
    let mut cmd = command();
    cmd.args(["--auth", "oidc"]);
    assert!(!run_to_exit(cmd).status.success());

    // A configured but malformed session key stays a hard error.
    let mut cmd = command();
    cmd.args(["--auth", "none"])
        .env("APERIO_SESSION_KEY", "not-a-key");
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("APERIO_SESSION_KEY"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_config_path_from_the_environment_alone_may_point_nowhere() {
    // The Docker image sets APERIO_CONFIG; a one-line `docker run -e APERIO_AUTH=none`
    // mounts no file.
    let mut cmd = command();
    cmd.env("APERIO_CONFIG", "/nonexistent/aperio.toml")
        .env("APERIO_AUTH", "none");
    let logs = serve_and_check(cmd, |addr| {
        assert_eq!(http_get(addr, "/api/auth/me").0, 200);
    });
    assert!(
        logs.contains("the file named by APERIO_CONFIG was not found"),
        "{logs}"
    );
    assert!(
        logs.contains("built-in defaults apply") && logs.contains("ALL safeguards"),
        "{logs}"
    );
    assert!(
        logs.contains("allow_custom_urls")
            && logs.contains("allow_insecure")
            && logs.contains("custom_url_allowlist"),
        "{logs}"
    );

    // Asking for LDAP without any LDAP configuration is still refused.
    let mut cmd = command();
    cmd.env("APERIO_CONFIG", "/nonexistent/aperio.toml")
        .env("APERIO_AUTH", "ldap");
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("no login method configured"),
        "{}",
        text(&out.stderr)
    );

    // A path given on the command line must exist, and a bad file is an error either way.
    let mut cmd = command();
    cmd.args(["--auth", "none", "--config", "/nonexistent/aperio.toml"]);
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("cannot read config file"),
        "{}",
        text(&out.stderr)
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let bad = dir.path().join("bad.toml");
    std::fs::write(&bad, "[server]\nlisen = \"x\"\n").unwrap();
    let mut cmd = command();
    cmd.env("APERIO_CONFIG", &bad).env("APERIO_AUTH", "none");
    let out = run_to_exit(cmd);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("invalid config"),
        "{}",
        text(&out.stderr)
    );
}
