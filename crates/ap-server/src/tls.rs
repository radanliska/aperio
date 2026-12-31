//! The built-in TLS listener (`server.tls_cert_file`, `server.tls_key_file`).
//!
//! rustls with the ring provider, never OpenSSL. [`ServerCerts`] holds the certificate that new
//! connections use and swaps it on `SIGHUP` ([`ServerCerts::reload`]); a pair that fails to load
//! on reload is logged and the old certificate stays. [`TlsListener`] plugs into `axum::serve`:
//! a background task accepts TCP connections and finishes each handshake on its own task (with a
//! deadline), so a client that stalls its handshake cannot hold up the others, and hands the
//! encrypted stream over once it is ready.

use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

use crate::edge::PeerAddr;

/// Time a client has to finish the TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Handshakes in progress at the same time; the accept loop waits when they are all taken.
const MAX_HANDSHAKES: usize = 256;

/// Reads and checks a certificate chain and its key and builds the rustls server config.
pub fn load_server_config(
    cert_file: &str,
    key_file: &str,
) -> Result<Arc<rustls::ServerConfig>, String> {
    let cert_pem = std::fs::read(cert_file)
        .map_err(|e| format!("cannot read server.tls_cert_file {cert_file}: {e}"))?;
    let key_pem = std::fs::read(key_file)
        .map_err(|e| format!("cannot read server.tls_key_file {key_file}: {e}"))?;
    ap_es::identity::warn_if_key_is_shared(key_file);
    server_config(&cert_pem, &key_pem).map_err(|e| {
        format!("{e} (server.tls_cert_file {cert_file}, server.tls_key_file {key_file})")
    })
}

/// The server config of a PEM chain (leaf first) and key.
pub fn server_config(cert_pem: &[u8], key_pem: &[u8]) -> Result<Arc<rustls::ServerConfig>, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem)
        .collect::<Result<_, _>>()
        .map_err(|_| "the certificate file is not valid PEM".to_owned())?;
    if certs.is_empty() {
        return Err("the certificate file contains no certificate".to_owned());
    }
    if ap_es::identity::is_encrypted_key(key_pem) {
        return Err(
            "the TLS key is passphrase-protected, which is not supported: decrypt it first \
             (openssl pkey -in encrypted.key -out server.key)"
                .to_owned(),
        );
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem)
        .map_err(|_| "the key file contains no usable private key".to_owned())?;
    // The ring provider is deprecated only because it has no post-quantum key exchange; switching to aws-lc-rs would add a C build.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS is not available: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| match e {
            rustls::Error::InconsistentKeys(_) => {
                "the private key does not match the certificate".to_owned()
            }
            other => format!("the certificate and key cannot be used: {other}"),
        })?;
    // axum here speaks HTTP/1.1 only.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// The certificate new connections use, replaceable at run time.
pub struct ServerCerts {
    cert_file: String,
    key_file: String,
    current: RwLock<Arc<rustls::ServerConfig>>,
}

impl ServerCerts {
    /// Loads the pair; an error stops the start.
    pub fn load(cert_file: &str, key_file: &str) -> Result<Arc<Self>, String> {
        Ok(Arc::new(Self {
            cert_file: cert_file.to_owned(),
            key_file: key_file.to_owned(),
            current: RwLock::new(load_server_config(cert_file, key_file)?),
        }))
    }

    pub fn current(&self) -> Arc<rustls::ServerConfig> {
        self.current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Re-reads both files. On an error the old certificate stays in use.
    pub fn reload(&self) -> Result<(), String> {
        let fresh = load_server_config(&self.cert_file, &self.key_file)?;
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = fresh;
        Ok(())
    }
}

/// Accepts TCP connections, completes their TLS handshakes in the background, and yields the
/// encrypted streams.
pub struct TlsListener {
    ready: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, certs: Arc<ServerCerts>) -> std::io::Result<Self> {
        let local = tcp.local_addr()?;
        let (tx, ready) = mpsc::channel(64);
        let slots = Arc::new(Semaphore::new(MAX_HANDSHAKES));
        let task = tokio::spawn(async move {
            loop {
                let Ok(permit) = slots.clone().acquire_owned().await else {
                    return;
                };
                let (stream, peer) = match tcp.accept().await {
                    Ok(accepted) => accepted,
                    Err(e) => {
                        // Out of file descriptors or a connection reset before accept: back off.
                        tracing::warn!(error = %e, "accept failed");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let acceptor = TlsAcceptor::from(certs.current());
                let tx = tx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                        Ok(Ok(tls)) => {
                            let _ = tx.send((tls, peer)).await;
                        }
                        // A failed or stalled handshake is the client's problem (a port scan, a
                        // plain-http request to the https port, a stale client); nothing to log
                        // above debug and nothing from the peer is echoed.
                        Ok(Err(e)) => tracing::debug!(error = %e, "TLS handshake failed"),
                        Err(_) => tracing::debug!("TLS handshake timed out"),
                    }
                });
            }
        });
        Ok(Self { ready, local, task })
    }
}

impl Drop for TlsListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(ready) => ready,
            // The accept task ended (it only does when its channel closes): nothing more comes.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}

impl Connected<IncomingStream<'_, TlsListener>> for PeerAddr {
    fn connect_info(stream: IncomingStream<'_, TlsListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

/// The TLS client config of `--healthcheck` against a server that speaks https: it accepts any
/// certificate, because the probe only asks the server on the loopback whether it is up (nothing
/// secret is sent or trusted), and the certificate may be for another name than `localhost`.
pub fn healthcheck_client_config() -> Result<Arc<rustls::ClientConfig>, String> {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::CryptoProvider;
    use rustls::pki_types::{ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, SignatureScheme};

    #[derive(Debug)]
    struct AcceptAny(Arc<CryptoProvider>);

    impl ServerCertVerifier for AcceptAny {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp_response: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.0.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    // The ring provider is deprecated only because it has no post-quantum key exchange; switching to aws-lc-rs would add a C build.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny(provider)))
        .with_no_client_auth();
    Ok(Arc::new(config))
}
