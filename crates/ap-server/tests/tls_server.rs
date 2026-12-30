//! The built-in TLS listener over a real socket: https with a generated certificate, HSTS, the
//! `Secure` cookie flag, the TCP peer reaching the trust rules, plain http refused, and the
//! certificate swap that `SIGHUP` triggers.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ap_auth::local::hash_password;
use ap_auth::{AuthProvider, LocalProvider};
use ap_config::{LocalConfig, LocalUser};
use ap_server::tls::{ServerCerts, TlsListener};
use common::{config, start_mock, state_with};
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use rustls::RootCertStore;
use rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;

struct Pair {
    cert_pem: String,
    key_pem: String,
}

fn self_signed(name: &str) -> Pair {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    params
        .subject_alt_names
        .push(SanType::IpAddress("127.0.0.1".parse().unwrap()));
    params.distinguished_name.push(DnType::CommonName, name);
    let cert = params.self_signed(&key).unwrap();
    Pair {
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
    }
}

fn local_provider() -> Arc<dyn AuthProvider> {
    Arc::new(
        LocalProvider::new(&LocalConfig {
            users: vec![LocalUser {
                name: "bob".to_owned(),
                password_hash: hash_password("pw-bob").unwrap(),
                groups: Vec::new(),
            }],
        })
        .unwrap(),
    )
}

struct Server {
    addr: SocketAddr,
    certs: Arc<ServerCerts>,
    dir: tempfile::TempDir,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Server {
    async fn start(extra: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let pair = self_signed("first");
        std::fs::write(dir.path().join("cert.pem"), &pair.cert_pem).unwrap();
        std::fs::write(dir.path().join("key.pem"), &pair.key_pem).unwrap();
        let (cert, key) = (
            dir.path().join("cert.pem").to_str().unwrap().to_owned(),
            dir.path().join("key.pem").to_str().unwrap().to_owned(),
        );
        let url = start_mock(10, 2, None).await;
        let cfg = config(
            &url,
            &format!("[server]\ntls_cert_file = \"{cert}\"\ntls_key_file = \"{key}\"\n{extra}"),
        );
        let state = state_with(cfg, local_provider());
        let certs = ServerCerts::load(&cert, &key).unwrap();
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let listener = TlsListener::new(tcp, Arc::clone(&certs)).unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = ap_server::serve::run(
                listener,
                state,
                async move {
                    let _ = stopped.await;
                },
                Duration::from_secs(2),
            )
            .await;
        });
        Self {
            addr,
            certs,
            dir,
            stop: Some(stop),
            task: Some(task),
        }
    }

    #[allow(deprecated)]
    fn connector(&self, trust_pem: &str) -> TlsConnector {
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_slice(trust_pem.as_bytes()).unwrap())
            .unwrap();
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        TlsConnector::from(Arc::new(config))
    }

    fn trusted_pem(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("cert.pem")).unwrap()
    }

    /// One request over https; the whole response as text.
    async fn https(&self, trust_pem: &str, request: &str) -> std::io::Result<String> {
        let tcp = tokio::net::TcpStream::connect(self.addr).await?;
        let mut tls = self
            .connector(trust_pem)
            .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
            .await?;
        tls.write_all(request.as_bytes()).await?;
        let mut out = Vec::new();
        let _ = tls.read_to_end(&mut out).await;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn rotate(&self) -> Pair {
        let pair = self_signed("second");
        std::fs::write(self.dir.path().join("cert.pem"), &pair.cert_pem).unwrap();
        std::fs::write(self.dir.path().join("key.pem"), &pair.key_pem).unwrap();
        pair
    }

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        let _ = tokio::time::timeout(Duration::from_secs(5), self.task.take().unwrap()).await;
    }
}

fn get(path: &str, extra: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{extra}\r\n")
}

fn login(user: &str, password: &str, extra: &str) -> String {
    let body = format!("{{\"username\":\"{user}\",\"password\":\"{password}\"}}");
    format!(
        "POST /api/auth/login HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         content-type: application/json\r\nx-requested-with: aperio\r\ncontent-length: {}\r\n{extra}\r\n{body}",
        body.len()
    )
}

fn header<'a>(response: &'a str, name: &str) -> Option<&'a str> {
    response.lines().find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

#[tokio::test]
async fn https_works_with_hsts_and_secure_cookies() {
    let s = Server::start("").await;
    let trust = s.trusted_pem();
    let r = s.https(&trust, &get("/healthz", "")).await.unwrap();
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    assert_eq!(
        header(&r, "strict-transport-security"),
        Some("max-age=31536000")
    );
    // The app itself (SPA index) is served too.
    let r = s.https(&trust, &get("/", "")).await.unwrap();
    assert!(r.starts_with("HTTP/1.1 200"), "{}", &r[..r.len().min(200)]);
    // A login over https sets a Secure cookie.
    let r = s.https(&trust, &login("bob", "pw-bob", "")).await.unwrap();
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    let cookie = header(&r, "set-cookie").expect("cookie");
    assert!(
        cookie.contains("Secure") && cookie.contains("HttpOnly"),
        "{cookie}"
    );
    s.stop().await;
}

#[tokio::test]
async fn hsts_age_and_the_off_switch_apply_to_own_tls() {
    let s = Server::start("hsts_max_age_secs = 3600\n").await;
    let r = s
        .https(&s.trusted_pem(), &get("/healthz", ""))
        .await
        .unwrap();
    assert_eq!(
        header(&r, "strict-transport-security"),
        Some("max-age=3600")
    );
    s.stop().await;
    let s = Server::start("hsts = false\n").await;
    let r = s
        .https(&s.trusted_pem(), &get("/healthz", ""))
        .await
        .unwrap();
    assert!(header(&r, "strict-transport-security").is_none(), "{r}");
    s.stop().await;
}

#[tokio::test]
async fn plain_http_to_the_https_port_gets_no_answer() {
    let s = Server::start("").await;
    let mut tcp = tokio::net::TcpStream::connect(s.addr).await.unwrap();
    tcp.write_all(get("/healthz", "").as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), tcp.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out);
    assert!(
        !text.contains("200 OK") && !text.contains("healthz"),
        "{text}"
    );
    // The server is still fine afterwards.
    let r = s
        .https(&s.trusted_pem(), &get("/healthz", ""))
        .await
        .unwrap();
    assert!(r.starts_with("HTTP/1.1 200"));
    s.stop().await;
}

#[tokio::test]
async fn a_stalled_handshake_does_not_block_others() {
    let s = Server::start("").await;
    // Open a connection and say nothing.
    let _idle = tokio::net::TcpStream::connect(s.addr).await.unwrap();
    let r = tokio::time::timeout(
        Duration::from_secs(5),
        s.https(&s.trusted_pem(), &get("/healthz", "")),
    )
    .await
    .expect("not blocked")
    .unwrap();
    assert!(r.starts_with("HTTP/1.1 200"));
    s.stop().await;
}

#[tokio::test]
async fn the_tcp_peer_reaches_the_trust_rules_over_tls() {
    // 127.0.0.1 is the peer here, and it is not a trusted proxy: rotating X-Forwarded-For does
    // not escape the per-address login counter.
    let s = Server::start("trusted_proxies = [\"10.0.0.0/8\"]\n").await;
    let trust = s.trusted_pem();
    for i in 0..20 {
        let xff = format!("x-forwarded-for: 198.51.100.{i}\r\n");
        let r = s
            .https(&trust, &login(&format!("g{i}"), "nope", &xff))
            .await
            .unwrap();
        assert!(r.starts_with("HTTP/1.1 401"), "{i}: {r}");
    }
    let r = s
        .https(
            &trust,
            &login("bob", "pw-bob", "x-forwarded-for: 198.51.100.99\r\n"),
        )
        .await
        .unwrap();
    assert!(r.starts_with("HTTP/1.1 429"), "{r}");
    s.stop().await;
    // With the peer trusted, the forwarded address is the client's.
    let s = Server::start("trusted_proxies = [\"127.0.0.1\"]\n").await;
    let trust = s.trusted_pem();
    for i in 0..20 {
        let r = s
            .https(
                &trust,
                &login(
                    &format!("g{i}"),
                    "nope",
                    "x-forwarded-for: 198.51.100.1\r\n",
                ),
            )
            .await
            .unwrap();
        assert!(r.starts_with("HTTP/1.1 401"), "{i}: {r}");
    }
    let r = s
        .https(
            &trust,
            &login("bob", "pw-bob", "x-forwarded-for: 198.51.100.1\r\n"),
        )
        .await
        .unwrap();
    assert!(r.starts_with("HTTP/1.1 429"), "{r}");
    let r = s
        .https(
            &trust,
            &login("bob", "pw-bob", "x-forwarded-for: 198.51.100.2\r\n"),
        )
        .await
        .unwrap();
    assert!(
        r.starts_with("HTTP/1.1 200"),
        "another client behind the proxy: {r}"
    );
    s.stop().await;
}

#[tokio::test]
async fn reload_swaps_the_certificate_for_new_connections_and_keeps_the_old_on_error() {
    let s = Server::start("").await;
    let first = s.trusted_pem();
    assert!(
        s.https(&first, &get("/healthz", ""))
            .await
            .unwrap()
            .starts_with("HTTP/1.1 200")
    );
    // A new pair on disk is not used until the reload.
    let second = s.rotate();
    assert!(s.https(&first, &get("/healthz", "")).await.is_ok());
    assert!(
        s.https(&second.cert_pem, &get("/healthz", ""))
            .await
            .is_err()
    );
    s.certs.reload().unwrap();
    assert!(
        s.https(&second.cert_pem, &get("/healthz", ""))
            .await
            .unwrap()
            .starts_with("HTTP/1.1 200")
    );
    assert!(
        s.https(&first, &get("/healthz", "")).await.is_err(),
        "the old certificate is gone"
    );
    // A broken file: the reload reports it and the current certificate stays.
    std::fs::write(s.dir.path().join("cert.pem"), "garbage").unwrap();
    let err = s.certs.reload().unwrap_err();
    assert!(err.contains("cert.pem"), "{err}");
    assert!(
        s.https(&second.cert_pem, &get("/healthz", ""))
            .await
            .unwrap()
            .starts_with("HTTP/1.1 200")
    );
    // A key that does not belong to the certificate is refused too.
    let third = self_signed("third");
    std::fs::write(s.dir.path().join("cert.pem"), &third.cert_pem).unwrap();
    let err = s.certs.reload().unwrap_err();
    assert!(err.contains("does not match"), "{err}");
    s.stop().await;
}

#[test]
fn the_pair_is_checked_with_clear_errors() {
    let a = self_signed("a");
    let b = self_signed("b");
    assert!(ap_server::tls::server_config(a.cert_pem.as_bytes(), a.key_pem.as_bytes()).is_ok());
    let err = ap_server::tls::server_config(a.cert_pem.as_bytes(), b.key_pem.as_bytes())
        .err()
        .unwrap();
    assert!(err.contains("does not match"), "{err}");
    let err = ap_server::tls::server_config(b"x", a.key_pem.as_bytes())
        .err()
        .unwrap();
    assert!(err.contains("no certificate"), "{err}");
    let err = ap_server::tls::server_config(a.cert_pem.as_bytes(), b"x")
        .err()
        .unwrap();
    assert!(err.contains("no usable private key"), "{err}");
    let enc = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n";
    let err = ap_server::tls::server_config(a.cert_pem.as_bytes(), enc.as_bytes())
        .err()
        .unwrap();
    assert!(err.contains("passphrase"), "{err}");
    let err = ServerCerts::load("/nonexistent/c.pem", "/nonexistent/k.pem")
        .err()
        .unwrap();
    assert!(
        err.contains("tls_cert_file") && err.contains("/nonexistent/c.pem"),
        "{err}"
    );
}
