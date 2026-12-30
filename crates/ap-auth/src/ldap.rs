//! LDAP/AD authentication by a simple bind as the user (see `docs/ARCHITECTURE.md` chapter 4).
//!
//! There is no service account and no group filter: the user DN is built from the configured
//! template and bound with the submitted password. A successful bind is the whole login check.
//!
//! TLS uses rustls (ring provider), never OpenSSL. For `ldaps://` the trust store is the
//! platform's root store (via `rustls-native-certs`) plus the optional custom CA from
//! `ca_file`, so company-internal CAs work whether they are installed in the OS or supplied
//! as a PEM file. The platform store is loaded once in [`LdapProvider::new`].

use std::sync::Arc;
use std::time::Duration;

use ap_config::LdapConfig;
use async_trait::async_trait;
use ldap3::{LdapConnAsync, LdapConnSettings, LdapError};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use rustls::{ClientConfig, RootCertStore};

use crate::{AuthError, AuthProvider, Credentials, Identity};

/// LDAP result code: invalid credentials.
const RC_INVALID_CREDENTIALS: u32 = 49;
/// LDAP result code: no such object (the user DN does not exist).
const RC_NO_SUCH_OBJECT: u32 = 32;
/// Upper bound on the username length; longer values cannot be real accounts.
const MAX_USERNAME_LEN: usize = 256;

const USERNAME_PLACEHOLDER: &str = "{username}";

/// Authenticates users with an LDAP simple bind.
pub struct LdapProvider {
    url: String,
    user_dn_template: String,
    /// Present for `ldaps://` only.
    tls: Option<Arc<ClientConfig>>,
    connect_timeout: Duration,
    operation_timeout: Duration,
}

impl std::fmt::Debug for LdapProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LdapProvider")
            .field("url", &self.url)
            .field("user_dn_template", &self.user_dn_template)
            .field("tls", &self.tls.is_some())
            .finish()
    }
}

impl LdapProvider {
    /// Validates the configuration and prepares TLS (loads the platform roots and `ca_file`
    /// for `ldaps://`). This does blocking file and keychain I/O, so call it at startup.
    pub fn new(config: &LdapConfig) -> Result<Self, AuthError> {
        let url = config.url.trim().to_string();
        let is_ldaps = if url.starts_with("ldaps://") {
            true
        } else if url.starts_with("ldap://") {
            false
        } else {
            return Err(AuthError::Config(
                "auth.ldap.url must start with ldap:// or ldaps://".into(),
            ));
        };
        if !config.user_dn_template.contains(USERNAME_PLACEHOLDER) {
            return Err(AuthError::Config(format!(
                "auth.ldap.user_dn_template must contain {USERNAME_PLACEHOLDER}"
            )));
        }
        let tls = if is_ldaps {
            Some(tls_config(&config.ca_file)?)
        } else {
            if !config.ca_file.is_empty() {
                tracing::warn!("auth.ldap.ca_file is ignored for a plain ldap:// URL");
            }
            tracing::warn!(
                "auth.ldap.url is plain ldap://: passwords are sent unencrypted to the LDAP server"
            );
            None
        };
        Ok(Self {
            url,
            user_dn_template: config.user_dn_template.clone(),
            tls,
            connect_timeout: Duration::from_secs(10),
            operation_timeout: Duration::from_secs(15),
        })
    }

    /// Overrides the TCP/TLS connect timeout and the overall timeout of one login
    /// (connect + bind). Defaults are 10 s and 15 s.
    pub fn with_timeouts(mut self, connect: Duration, operation: Duration) -> Self {
        self.connect_timeout = connect;
        self.operation_timeout = operation;
        self
    }

    /// Builds the user DN for `username` from the template, escaping the username.
    pub fn user_dn(&self, username: &str) -> String {
        self.user_dn_template
            .replace(USERNAME_PLACEHOLDER, &escape_dn_value(username))
    }

    async fn bind(&self, dn: &str, password: &str) -> Result<(), AuthError> {
        let mut settings = LdapConnSettings::new().set_conn_timeout(self.connect_timeout);
        if let Some(tls) = &self.tls {
            settings = settings.set_config(tls.clone());
        }
        let started = ap_debug::on().then(std::time::Instant::now);
        let (conn, mut ldap) = match LdapConnAsync::with_settings(settings, &self.url).await {
            Ok(pair) => pair,
            Err(e) => {
                ldap_stage("connect", started, None, Some(&e));
                return Err(map_ldap_error(e));
            }
        };
        ldap_stage("connect", started, None, None);
        ldap3::drive!(conn);
        let bind_started = ap_debug::on().then(std::time::Instant::now);
        let result = match ldap.simple_bind(dn, password).await {
            Ok(result) => {
                // The result code is the whole story of a bind: 0 success, 49 bad credentials,
                // 32 no such object. Never the DN (it holds the user name) or the password.
                ldap_stage("bind", bind_started, Some(result.rc), None);
                result.success().map(|_| ()).map_err(map_ldap_error)
            }
            Err(e) => {
                ldap_stage("bind", bind_started, None, Some(&e));
                Err(map_ldap_error(e))
            }
        };
        // Best effort; the connection is dropped right after anyway.
        let _ = ldap.unbind().await;
        result
    }
}

/// Records one stage of the LDAP login (debug mode only): its duration, the LDAP result code,
/// and the category of a transport failure.
fn ldap_stage(
    stage: &'static str,
    started: Option<std::time::Instant>,
    rc: Option<u32>,
    error: Option<&LdapError>,
) {
    let Some(started) = started else { return };
    ap_debug::emit(ap_debug::Level::Debug, "auth", "ldap", |f| {
        f.str("stage", stage).ms("ms", started.elapsed());
        if let Some(rc) = rc {
            f.u("result_code", u64::from(rc));
        }
        match error {
            Some(LdapError::LdapResult { result }) => {
                f.u("result_code", u64::from(result.rc)).b("ok", false);
            }
            Some(other) => {
                f.str("error", ap_debug::net_error_category(&other.to_string()))
                    .b("ok", false);
            }
            None => {
                f.b("ok", rc.is_none_or(|rc| rc == 0));
            }
        }
    });
}

#[async_trait]
impl AuthProvider for LdapProvider {
    fn name(&self) -> &'static str {
        "ldap"
    }

    async fn authenticate(&self, credentials: &Credentials) -> Result<Identity, AuthError> {
        let username = credentials.username.as_str();
        // An empty password makes LDAP servers perform an unauthenticated bind that "succeeds".
        if username.is_empty()
            || username.len() > MAX_USERNAME_LEN
            || credentials.password.is_empty()
        {
            return Err(AuthError::InvalidCredentials);
        }
        let dn = self.user_dn(username);
        let outcome = tokio::time::timeout(
            self.operation_timeout,
            self.bind(&dn, &credentials.password),
        )
        .await
        .unwrap_or_else(|_| Err(AuthError::Unavailable("LDAP request timed out".into())));
        match &outcome {
            Ok(()) => tracing::info!(user = username, "ldap login succeeded"),
            Err(AuthError::InvalidCredentials) => {
                tracing::info!(user = username, "ldap login rejected")
            }
            Err(e) => tracing::warn!(user = username, error = %e, "ldap login failed"),
        }
        outcome.map(|()| Identity {
            username: credentials.username.clone(),
            groups: Vec::new(),
        })
    }
}

/// Maps an ldap3 error to an [`AuthError`]. Result code 49 (and 32, so that unknown users are
/// indistinguishable from wrong passwords) is bad credentials; everything else is treated as
/// the backend being unavailable or refusing. The messages never include the password.
fn map_ldap_error(error: LdapError) -> AuthError {
    match &error {
        LdapError::LdapResult { result }
            if result.rc == RC_INVALID_CREDENTIALS || result.rc == RC_NO_SUCH_OBJECT =>
        {
            AuthError::InvalidCredentials
        }
        LdapError::LdapResult { result } => {
            AuthError::Unavailable(format!("LDAP server returned result code {}", result.rc))
        }
        other => AuthError::Unavailable(other.to_string()),
    }
}

/// Escapes a value for use inside a DN per RFC 4514: `, + " \ < > ; =` and NUL are
/// backslash-escaped, a leading space or `#` and a trailing space are escaped, and control
/// characters are written as `\XX` hex pairs. Other characters (including non-ASCII) pass.
pub fn escape_dn_value(value: &str) -> String {
    let last = value.chars().count().saturating_sub(1);
    let mut out = String::with_capacity(value.len() + 8);
    for (i, c) in value.chars().enumerate() {
        match c {
            ',' | '+' | '"' | '\\' | '<' | '>' | ';' | '=' => {
                out.push('\\');
                out.push(c);
            }
            ' ' if i == 0 || i == last => out.push_str("\\ "),
            '#' if i == 0 => out.push_str("\\#"),
            c if c.is_control() => {
                let mut buf = [0u8; 4];
                for b in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("\\{b:02x}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// Builds the rustls client config: platform roots plus the optional custom CA file.
fn tls_config(ca_file: &str) -> Result<Arc<ClientConfig>, AuthError> {
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for error in &native.errors {
        tracing::warn!(%error, "could not load a platform root certificate");
    }
    let (added, _ignored) = roots.add_parsable_certificates(native.certs);
    let custom = if ca_file.is_empty() {
        Vec::new()
    } else {
        load_ca_file(ca_file)?
    };
    let (custom_added, _) = roots.add_parsable_certificates(custom);
    if !ca_file.is_empty() && custom_added == 0 {
        return Err(AuthError::Config(format!(
            "auth.ldap.ca_file {ca_file} contains no usable certificates"
        )));
    }
    if added == 0 && custom_added == 0 {
        tracing::warn!("no trusted root certificates available for LDAPS; connections will fail");
    }
    // The ring provider is deprecated only because it has no post-quantum key exchange; switching to aws-lc-rs would add a C build.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| AuthError::Config(format!("TLS setup failed: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Reads all certificates from a PEM file.
fn load_ca_file(path: &str) -> Result<Vec<CertificateDer<'static>>, AuthError> {
    let certs = CertificateDer::pem_file_iter(path)
        .map_err(|e| AuthError::Config(format!("cannot read auth.ldap.ca_file {path}: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| AuthError::Config(format!("invalid PEM in auth.ldap.ca_file {path}: {e}")))?;
    if certs.is_empty() {
        return Err(AuthError::Config(format!(
            "auth.ldap.ca_file {path} contains no certificates"
        )));
    }
    Ok(certs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(url: &str, template: &str, ca_file: &str) -> LdapConfig {
        LdapConfig {
            url: url.into(),
            user_dn_template: template.into(),
            ca_file: ca_file.into(),
        }
    }

    const TEMPLATE: &str = "cn={username},ou=users,dc=example,dc=com";

    #[test]
    fn escapes_rfc4514_specials() {
        assert_eq!(escape_dn_value("alice"), "alice");
        assert_eq!(
            escape_dn_value("a,b+c\"d\\e<f>g;h=i"),
            "a\\,b\\+c\\\"d\\\\e\\<f\\>g\\;h\\=i"
        );
        assert_eq!(escape_dn_value(" alice "), "\\ alice\\ ");
        assert_eq!(escape_dn_value("#alice#"), "\\#alice#");
        assert_eq!(escape_dn_value("a b"), "a b");
        assert_eq!(escape_dn_value(" "), "\\ ");
        assert_eq!(escape_dn_value("a\0b"), "a\\00b");
        assert_eq!(escape_dn_value("a\nb"), "a\\0ab");
        assert_eq!(escape_dn_value("zoë"), "zoë");
        assert_eq!(escape_dn_value(""), "");
    }

    #[test]
    fn injection_attempts_cannot_alter_the_dn() {
        let provider = LdapProvider::new(&config("ldap://localhost:1", TEMPLATE, "")).unwrap();
        assert_eq!(
            provider.user_dn("alice,ou=admins"),
            "cn=alice\\,ou\\=admins,ou=users,dc=example,dc=com"
        );
        assert_eq!(
            provider.user_dn("*)(uid=*"),
            "cn=*)(uid\\=*,ou=users,dc=example,dc=com"
        );
        assert_eq!(
            provider.user_dn("x\\,ou=admins"),
            "cn=x\\\\\\,ou\\=admins,ou=users,dc=example,dc=com"
        );
        assert_eq!(
            provider.user_dn("{username}"),
            "cn={username},ou=users,dc=example,dc=com"
        );
    }

    #[test]
    fn the_template_need_not_be_a_dn_so_upn_and_down_level_forms_pass_through() {
        // Active Directory accepts a UserPrincipalName or DOMAIN\name as the bind identity;
        // the provider only substitutes the (escaped) username and binds with the result.
        let upn =
            LdapProvider::new(&config("ldap://localhost:1", "{username}@example.com", "")).unwrap();
        assert_eq!(upn.user_dn("alice"), "alice@example.com");
        let down_level =
            LdapProvider::new(&config("ldap://localhost:1", "EXAMPLE\\{username}", "")).unwrap();
        assert_eq!(down_level.user_dn("alice"), "EXAMPLE\\alice");
        // DN specials in the username are still escaped, so they cannot change the identity.
        assert_eq!(upn.user_dn("a,b"), "a\\,b@example.com");
    }

    #[test]
    fn new_validates_config() {
        assert!(matches!(
            LdapProvider::new(&config("http://x", TEMPLATE, "")),
            Err(AuthError::Config(_))
        ));
        assert!(matches!(
            LdapProvider::new(&config("ldap://x", "cn=fixed,dc=x", "")),
            Err(AuthError::Config(_))
        ));
        assert!(LdapProvider::new(&config("ldap://x", TEMPLATE, "")).is_ok());
    }

    #[tokio::test]
    async fn empty_username_or_password_is_rejected_without_network() {
        // Port 1 is closed: reaching the network would yield Unavailable instead.
        let provider = LdapProvider::new(&config("ldap://127.0.0.1:1", TEMPLATE, "")).unwrap();
        for (u, p) in [("", "secret"), ("alice", ""), ("", "")] {
            let credentials = Credentials {
                username: u.into(),
                password: p.into(),
            };
            assert!(matches!(
                provider.authenticate(&credentials).await,
                Err(AuthError::InvalidCredentials)
            ));
        }
    }

    #[tokio::test]
    async fn unreachable_server_is_unavailable() {
        let provider = LdapProvider::new(&config("ldap://127.0.0.1:1", TEMPLATE, "")).unwrap();
        let credentials = Credentials {
            username: "alice".into(),
            password: "pw-should-not-leak".into(),
        };
        let err = provider.authenticate(&credentials).await.unwrap_err();
        assert!(matches!(err, AuthError::Unavailable(_)));
        assert!(!format!("{err} {err:?}").contains("pw-should-not-leak"));
    }

    // A throwaway self-signed certificate, only used to exercise PEM parsing.
    const TEST_CERT: &str = "-----BEGIN CERTIFICATE-----
MIIBYDCCAQagAwIBAgIUNYvqBP/yGSPD5qHQeduHSjl2zP8wCgYIKoZIzj0EAwIw
FTETMBEGA1UEAwwKZnYtdGVzdC1jYTAgFw0yNjEwMjkxNDU4MjJaGA8yMTI2MTAw
NTE0NTgyMlowFTETMBEGA1UEAwwKZnYtdGVzdC1jYTBZMBMGByqGSM49AgEGCCqG
SM49AwEHA0IABGsHd+Cad+FroC0E88zlGWLfNhVLftsSNZ/k+Fkj+QdlndqfZ3BW
gT6ebNEb5muMStYnc4BZ4A2y9P3Ajs6nrlqjMjAwMB0GA1UdDgQWBBSVf8pgb62m
CYKWmBKWOZyYxXweNTAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUC
IDrjpwuXgp6Ue3dGeceAKd+PfIOV07Clyz5WQDNpkQ02AiEAu4nxUIyJGKsuyMeH
dNTRnwikjS6u2FvM66/+qUMNgY8=
-----END CERTIFICATE-----
";

    #[test]
    fn ca_file_loading() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("ca.pem");
        std::fs::write(&good, TEST_CERT).unwrap();
        assert_eq!(load_ca_file(good.to_str().unwrap()).unwrap().len(), 1);
        assert!(tls_config(good.to_str().unwrap()).is_ok());

        let missing = dir.path().join("missing.pem");
        assert!(matches!(
            load_ca_file(missing.to_str().unwrap()),
            Err(AuthError::Config(_))
        ));

        let garbage = dir.path().join("garbage.pem");
        std::fs::write(&garbage, "not a certificate").unwrap();
        assert!(load_ca_file(garbage.to_str().unwrap()).is_err());

        let broken = dir.path().join("broken.pem");
        std::fs::write(
            &broken,
            "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        assert!(load_ca_file(broken.to_str().unwrap()).is_err());

        // ldaps:// with a broken ca_file fails at construction.
        assert!(
            LdapProvider::new(&config("ldaps://x", TEMPLATE, garbage.to_str().unwrap())).is_err()
        );
        assert!(LdapProvider::new(&config("ldaps://x", TEMPLATE, good.to_str().unwrap())).is_ok());
    }
}
