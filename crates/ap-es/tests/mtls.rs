//! Mutual TLS against a real TLS listener that requires a client certificate: the identity is
//! presented when the cluster asks for it, and the failure texts of a missing, untrusted, and
//! expired client certificate are the ones the connection doctor classifies.

use std::sync::Arc;
use std::time::Duration;

use ap_es::identity::ClientIdentity;
use ap_es::{BasicAuth, ClientOptions, EsClient, EsTarget};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    SanType, date_time_ymd,
};
use rustls::RootCertStore;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use rustls::server::WebPkiClientVerifier;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

struct Ca {
    cert_pem: String,
    issuer: Issuer<'static, KeyPair>,
}

fn ca(name: &str) -> Ca {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, name);
    let cert = params.self_signed(&key).unwrap();
    Ca {
        cert_pem: cert.pem(),
        issuer: Issuer::new(params, key),
    }
}

struct Leaf {
    cert_pem: String,
    key_pem: String,
}

fn leaf(ca: &Ca, client: bool, expired: bool) -> Leaf {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    params
        .subject_alt_names
        .push(SanType::IpAddress("127.0.0.1".parse().unwrap()));
    params
        .distinguished_name
        .push(DnType::CommonName, "aperio-test");
    params.extended_key_usages = vec![if client {
        ExtendedKeyUsagePurpose::ClientAuth
    } else {
        ExtendedKeyUsagePurpose::ServerAuth
    }];
    if expired {
        params.not_before = date_time_ymd(2020, 1, 1);
        params.not_after = date_time_ymd(2021, 1, 1);
    }
    let cert = params.signed_by(&key, &ca.issuer).unwrap();
    Leaf {
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
    }
}

/// A TLS server that requires a client certificate signed by `client_ca` and answers every
/// request like the root of Elasticsearch. Returns its address.
async fn start_server(server: &Leaf, client_ca: &Ca) -> std::net::SocketAddr {
    ap_es::client::install_crypto_provider_for_tests();
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(client_ca.cert_pem.as_bytes()).unwrap())
        .unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .unwrap();
    let certs = CertificateDer::pem_slice_iter(server.cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let key = PrivateKeyDer::from_pem_slice(server.key_pem.as_bytes()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(certs, key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut buf = [0u8; 2048];
                let _ = tls.read(&mut buf).await;
                let body = r#"{"cluster_name":"mtls","version":{"number":"8.15.0"}}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.write_all(reply.as_bytes()).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    addr
}

fn client(addr: std::net::SocketAddr, ca_pem: &str, identity: Option<ClientIdentity>) -> EsClient {
    EsClient::new(
        &EsTarget {
            base_url: format!("https://127.0.0.1:{}", addr.port()),
            insecure: false,
            ca_pem: Some(ca_pem.as_bytes().to_vec()),
            client_identity: identity,
        },
        ClientOptions::default(),
    )
    .unwrap()
}

async fn root(client: &EsClient) -> Result<u16, String> {
    client
        .probe_get(&BasicAuth::anonymous(), "/", Duration::from_secs(5), 4096)
        .await
        .map(|r| r.status)
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn the_client_certificate_is_presented_and_accepted() {
    let pki = ca("pki");
    let server = leaf(&pki, false, false);
    let addr = start_server(&server, &pki).await;
    let ok = leaf(&pki, true, false);
    let identity = ClientIdentity::from_pem(ok.cert_pem.as_bytes(), ok.key_pem.as_bytes()).unwrap();
    let c = client(addr, &pki.cert_pem, Some(identity));
    assert!(c.has_client_identity());
    assert_eq!(root(&c).await, Ok(200));
    // A fresh client (the connection test makes one) keeps the identity.
    assert_eq!(root(&c.fresh().unwrap()).await, Ok(200));
}

#[tokio::test]
async fn failure_texts_of_a_missing_untrusted_and_expired_certificate() {
    let pki = ca("pki");
    let server = leaf(&pki, false, false);
    let addr = start_server(&server, &pki).await;

    let missing = root(&client(addr, &pki.cert_pem, None)).await;
    eprintln!("MISSING: {missing:?}");
    let other = ca("other");
    let stranger = leaf(&other, true, false);
    let identity =
        ClientIdentity::from_pem(stranger.cert_pem.as_bytes(), stranger.key_pem.as_bytes())
            .unwrap();
    let untrusted = root(&client(addr, &pki.cert_pem, Some(identity))).await;
    eprintln!("UNTRUSTED: {untrusted:?}");
    let old = leaf(&pki, true, true);
    let identity =
        ClientIdentity::from_pem(old.cert_pem.as_bytes(), old.key_pem.as_bytes()).unwrap();
    let expired = root(&client(addr, &pki.cert_pem, Some(identity))).await;
    eprintln!("EXPIRED: {expired:?}");
    // The doctor reads these texts (the same ones are in fixtures/connection/transport_texts.txt).
    let code = |r: Result<u16, String>, client_cert: bool| {
        let text = r.unwrap_err();
        let text = text.trim_start_matches("Elasticsearch is unavailable: ");
        ap_es::diagnosis::diagnose_transport_with(text, Some(true), client_cert)
            .primary
            .code
    };
    assert_eq!(code(missing, false), "client_cert_required");
    assert_eq!(code(untrusted, true), "client_cert_rejected");
    assert_eq!(code(expired, true), "client_cert_expired");
}

#[tokio::test]
async fn the_identity_also_works_with_certificate_verification_off() {
    let pki = ca("pki");
    let server = leaf(&pki, false, false);
    let addr = start_server(&server, &pki).await;
    let ok = leaf(&pki, true, false);
    let identity = ClientIdentity::from_pem(ok.cert_pem.as_bytes(), ok.key_pem.as_bytes()).unwrap();
    // No CA given and verification off, like `insecure = true`: the client certificate is still sent.
    let c = EsClient::new(
        &EsTarget {
            base_url: format!("https://127.0.0.1:{}", addr.port()),
            insecure: true,
            ca_pem: None,
            client_identity: Some(identity),
        },
        ClientOptions::default(),
    )
    .unwrap();
    assert_eq!(root(&c).await, Ok(200));
}

#[test]
fn the_pair_is_validated_with_clear_errors() {
    let pki = ca("pki");
    let a = leaf(&pki, true, false);
    let b = leaf(&pki, true, false);
    // Matching pair.
    assert!(ClientIdentity::from_pem(a.cert_pem.as_bytes(), a.key_pem.as_bytes()).is_ok());
    // The key of another certificate.
    let err = ClientIdentity::from_pem(a.cert_pem.as_bytes(), b.key_pem.as_bytes()).unwrap_err();
    assert!(err.contains("does not match"), "{err}");
    // Not a certificate, not a key.
    let err = ClientIdentity::from_pem(b"hello", a.key_pem.as_bytes()).unwrap_err();
    assert!(err.contains("no certificate"), "{err}");
    let err = ClientIdentity::from_pem(a.cert_pem.as_bytes(), b"hello").unwrap_err();
    assert!(err.contains("no usable private key"), "{err}");
    // A key file that holds the certificate instead of the key.
    assert!(ClientIdentity::from_pem(a.cert_pem.as_bytes(), a.cert_pem.as_bytes()).is_err());
    // A passphrase-protected key says so (and how to fix it) instead of "no key".
    let encrypted = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIFHDBOBgkqhkiG9w0BBQ0wQTApBgkqhkiG9w0BBQwwHAQI\n-----END ENCRYPTED PRIVATE KEY-----\n";
    let err = ClientIdentity::from_pem(a.cert_pem.as_bytes(), encrypted.as_bytes()).unwrap_err();
    assert!(
        err.contains("passphrase") && err.contains("openssl pkey"),
        "{err}"
    );
    let legacy = "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----\n";
    assert!(
        ClientIdentity::from_pem(a.cert_pem.as_bytes(), legacy.as_bytes())
            .unwrap_err()
            .contains("passphrase")
    );
}

#[test]
fn load_names_the_file_that_cannot_be_read_and_never_prints_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let pki = ca("pki");
    let a = leaf(&pki, true, false);
    let cert = dir.path().join("client.pem");
    let key = dir.path().join("client.key");
    std::fs::write(&cert, &a.cert_pem).unwrap();
    std::fs::write(&key, &a.key_pem).unwrap();
    let (c, k) = (cert.to_str().unwrap(), key.to_str().unwrap());
    let identity = ClientIdentity::load(c, k).unwrap();
    let shown = format!("{identity:?}");
    assert!(
        !shown.contains("PRIVATE") && !shown.contains("BEGIN"),
        "{shown}"
    );
    let err = ClientIdentity::load("/nonexistent/client.pem", k).unwrap_err();
    assert!(
        err.contains("client_cert_file") && err.contains("/nonexistent/client.pem"),
        "{err}"
    );
    let err = ClientIdentity::load(c, "/nonexistent/client.key").unwrap_err();
    assert!(err.contains("client_key_file"), "{err}");
    // A mismatch names both files and says nothing of the contents.
    let other = leaf(&pki, true, false);
    std::fs::write(&key, &other.key_pem).unwrap();
    let err = ClientIdentity::load(c, k).unwrap_err();
    assert!(
        err.contains("does not match") && err.contains(c) && err.contains(k),
        "{err}"
    );
    assert!(!err.contains("PRIVATE KEY"), "{err}");
}
