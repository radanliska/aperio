//! The client certificate of a cluster that requires mutual TLS (`clusters[].client_cert_file`
//! and `client_key_file`).
//!
//! The pair is read and checked once, when the server starts: the files are readable, the
//! certificate file holds a chain, the key is not passphrase-protected, and the key belongs to the
//! leaf certificate (rustls refuses an inconsistent pair). Nothing here ever prints key material:
//! [`ClientIdentity`]'s `Debug` is opaque and errors name files, never contents.

use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

/// A validated client certificate chain and its private key, as the PEM reqwest takes.
#[derive(Clone)]
pub struct ClientIdentity {
    /// Certificate chain followed by the key.
    pem: Arc<Vec<u8>>,
    /// Validity window of the leaf certificate as Unix seconds (`not_before`, `not_after`), when
    /// the certificate could be parsed. Elasticsearch 8.19 sends the same TLS alert for an
    /// expired and for an untrusted client certificate, so Aperio checks the dates itself.
    validity: Option<(i64, i64)>,
}

/// A client certificate that is outside its validity window. The value is Unix seconds of the
/// date that matters (`notAfter` for an expired certificate, `notBefore` for one not valid yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertDateProblem {
    Expired(i64),
    NotYetValid(i64),
}

impl CertDateProblem {
    /// The stable diagnosis code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Expired(_) => "client_cert_expired",
            Self::NotYetValid(_) => "client_cert_not_yet_valid",
        }
    }

    /// The date that matters, as `YYYY-MM-DD HH:MM:SS UTC`.
    pub fn date(self) -> String {
        match self {
            Self::Expired(t) | Self::NotYetValid(t) => format_utc(t),
        }
    }

    /// A one-line message for logs and errors (dates only, no key material).
    pub fn message(self) -> String {
        match self {
            Self::Expired(_) => format!(
                "the client certificate expired on {} (notAfter)",
                self.date()
            ),
            Self::NotYetValid(_) => format!(
                "the client certificate is not valid before {} (notBefore)",
                self.date()
            ),
        }
    }
}

/// `YYYY-MM-DD HH:MM:SS UTC` for Unix seconds.
pub fn format_utc(ts: i64) -> String {
    match x509_parser::time::ASN1Time::from_timestamp(ts) {
        Ok(t) => {
            let d = t.to_datetime();
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
                d.year(),
                u8::from(d.month()),
                d.day(),
                d.hour(),
                d.minute(),
                d.second()
            )
        }
        Err(_) => format!("{ts} (Unix time)"),
    }
}

/// `notBefore` and `notAfter` of a DER certificate as Unix seconds.
fn leaf_validity(der: &[u8]) -> Option<(i64, i64)> {
    let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
    let v = cert.validity();
    Some((v.not_before.timestamp(), v.not_after.timestamp()))
}

impl std::fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClientIdentity(<redacted>)")
    }
}

impl ClientIdentity {
    /// Reads and checks the two files. A key file readable by group or others is reported with a
    /// warning (not an error: some orchestrators mount secrets as `0644` or `0440`).
    pub fn load(cert_file: &str, key_file: &str) -> Result<Self, String> {
        let cert = std::fs::read(cert_file)
            .map_err(|e| format!("cannot read client_cert_file {cert_file}: {e}"))?;
        let key = std::fs::read(key_file)
            .map_err(|e| format!("cannot read client_key_file {key_file}: {e}"))?;
        warn_if_key_is_shared(key_file);
        let identity = Self::from_pem(&cert, &key).map_err(|e| {
            format!("{e} (client_cert_file {cert_file}, client_key_file {key_file})")
        })?;
        // Not an error: the cluster may still accept it (or the clock is wrong), and the
        // connection test names the problem. A warning makes it visible at start.
        if let Some(problem) = identity.date_problem(now_unix()) {
            tracing::warn!(file = cert_file, "{}", problem.message());
        }
        Ok(identity)
    }

    /// Whether the leaf certificate is expired or not valid yet at `now` (Unix seconds).
    pub fn date_problem(&self, now: i64) -> Option<CertDateProblem> {
        let (from, to) = self.validity?;
        if now > to {
            Some(CertDateProblem::Expired(to))
        } else if now < from {
            Some(CertDateProblem::NotYetValid(from))
        } else {
            None
        }
    }

    /// Checks a certificate chain and its key given as PEM.
    pub fn from_pem(cert_pem: &[u8], key_pem: &[u8]) -> Result<Self, String> {
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem)
            .collect::<Result<_, _>>()
            .map_err(|_| "the client certificate file is not valid PEM".to_owned())?;
        if certs.is_empty() {
            return Err("the client certificate file contains no certificate".to_owned());
        }
        if is_encrypted_key(key_pem) {
            return Err(
                "the client key is passphrase-protected, which is not supported: decrypt it \
                 first (openssl pkey -in encrypted.key -out client.key) and keep the file \
                 readable by the Aperio user only"
                    .to_owned(),
            );
        }
        let key = PrivateKeyDer::from_pem_slice(key_pem)
            .map_err(|_| "the client key file contains no usable private key".to_owned())?;
        let validity = certs.first().and_then(|c| leaf_validity(c.as_ref()));
        crate::client::install_crypto_provider();
        // rustls compares the public key of the leaf with the private key.
        // The ring provider is deprecated only because it has no post-quantum key exchange.
        #[allow(deprecated)]
        let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("the TLS protocol versions cannot be set: {e}"))?
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_client_auth_cert(certs, key)
            .map_err(|e| match e {
                rustls::Error::InconsistentKeys(_) => {
                    "the client key does not match the client certificate".to_owned()
                }
                other => format!("the client key cannot be used: {other}"),
            })?;
        let mut pem = Vec::with_capacity(cert_pem.len() + key_pem.len() + 1);
        pem.extend_from_slice(cert_pem);
        if !pem.ends_with(b"\n") {
            pem.push(b'\n');
        }
        pem.extend_from_slice(key_pem);
        Ok(Self {
            pem: Arc::new(pem),
            validity,
        })
    }

    /// The date problem of the certificate right now, if any.
    pub fn current_date_problem(&self) -> Option<CertDateProblem> {
        self.date_problem(now_unix())
    }

    pub(crate) fn to_reqwest(&self) -> Result<reqwest::Identity, String> {
        reqwest::Identity::from_pem(&self.pem)
            .map_err(|e| format!("invalid client certificate: {e}"))
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Whether the key PEM is passphrase-protected (PKCS#8 `ENCRYPTED PRIVATE KEY`, or the legacy
/// `Proc-Type: 4,ENCRYPTED` header).
pub fn is_encrypted_key(pem: &[u8]) -> bool {
    let text = String::from_utf8_lossy(pem);
    text.contains("BEGIN ENCRYPTED PRIVATE KEY")
        || text.contains("ENCRYPTED\n") && text.contains("Proc-Type")
}

/// Logs a warning when the private key file at `path` is readable by group or others (anything
/// beyond `0600`). Not an error: some orchestrators mount secrets as `0644` or `0440`. Unix only.
#[cfg(unix)]
pub fn warn_if_key_is_shared(path: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            tracing::warn!(
                file = path,
                mode = format!("{mode:04o}"),
                "the client key file is readable by group or others: restrict it (chmod 600)"
            );
        }
    }
}

#[cfg(not(unix))]
pub fn warn_if_key_is_shared(_path: &str) {}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, DnType, KeyPair, date_time_ymd};

    fn pair(from: (i32, u8, u8), to: (i32, u8, u8)) -> (String, String) {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params
            .distinguished_name
            .push(DnType::CommonName, "aperio-test");
        params.not_before = date_time_ymd(from.0, from.1, from.2);
        params.not_after = date_time_ymd(to.0, to.1, to.2);
        let cert = params.self_signed(&key).unwrap();
        (cert.pem(), key.serialize_pem())
    }

    fn identity(from: (i32, u8, u8), to: (i32, u8, u8)) -> ClientIdentity {
        let (c, k) = pair(from, to);
        ClientIdentity::from_pem(c.as_bytes(), k.as_bytes()).unwrap()
    }

    #[test]
    fn a_valid_certificate_has_no_date_problem() {
        let id = identity((2020, 1, 1), (2999, 1, 1));
        assert_eq!(id.date_problem(now_unix()), None);
        assert_eq!(id.current_date_problem(), None);
    }

    #[test]
    fn an_expired_certificate_names_its_not_after_date() {
        let id = identity((2020, 1, 1), (2021, 3, 4));
        let p = id.current_date_problem().expect("expired");
        assert!(matches!(p, CertDateProblem::Expired(_)));
        assert_eq!(p.code(), "client_cert_expired");
        assert_eq!(p.date(), "2021-03-04 00:00:00 UTC");
        assert!(p.message().contains("expired on 2021-03-04"));
    }

    #[test]
    fn a_not_yet_valid_certificate_names_its_not_before_date() {
        let id = identity((2998, 5, 6), (2999, 1, 1));
        let p = id.current_date_problem().expect("not yet valid");
        assert!(matches!(p, CertDateProblem::NotYetValid(_)));
        assert_eq!(p.code(), "client_cert_not_yet_valid");
        assert_eq!(p.date(), "2998-05-06 00:00:00 UTC");
        assert!(p.message().contains("not valid before 2998-05-06"));
    }

    #[test]
    fn the_window_is_checked_against_the_given_time() {
        let id = identity((2020, 1, 1), (2021, 1, 1));
        let inside = 1_600_000_000; // 2020-09-13
        assert_eq!(id.date_problem(inside), None);
        assert!(id.date_problem(inside - 365 * 86400).is_some());
    }
}
