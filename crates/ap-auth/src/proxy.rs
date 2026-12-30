//! Login by a trusted reverse proxy (`auth.provider = "proxy"`, ARCHITECTURE chapter 4).
//!
//! An authenticating proxy (oauth2-proxy, Authelia, an Apache or nginx module, an ingress with
//! external auth) signs the user in and passes the name on in a header. This module only reads
//! and validates the headers; whether the request may carry them at all is decided by the caller
//! from the **TCP peer address** ([`ProxyProvider::trusted`]), never by a header.
//!
//! There is no session: the server derives the identity from the headers of every request, so a
//! changed or missing header ends the session at once.

use ap_config::{ConfigError, ProxyConfig, ServerConfig, TrustedProxies};
use async_trait::async_trait;

use crate::{AuthError, AuthProvider, Credentials, Identity};

/// Longest user name, group, or e-mail value accepted (bytes).
pub const MAX_VALUE_LEN: usize = 256;
/// Most groups taken from the groups header.
pub const MAX_GROUPS: usize = 100;

/// How many times a header occurs in the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occurrence<'a> {
    Absent,
    One(&'a [u8]),
    /// More than once: ambiguous, so refused (a client-supplied copy next to the proxy's).
    Many,
}

/// Why a request that carries the user header is still not signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// The user header occurs more than once.
    Duplicate,
    /// The user value is empty, too long, not UTF-8, or has control characters or `:`.
    Invalid,
}

/// The identity a proxy asserted, with the informational fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyIdentity {
    pub identity: Identity,
    pub email: Option<String>,
}

/// Reads the identity from the headers of a trusted proxy.
#[derive(Debug)]
pub struct ProxyProvider {
    user_header: String,
    groups_header: Option<String>,
    groups_separator: String,
    email_header: Option<String>,
    trusted: TrustedProxies,
    logout_url: Option<String>,
}

impl ProxyProvider {
    /// Validates the section and the trusted list (this section's, else `[server]`'s).
    pub fn new(config: &ProxyConfig, server: &ServerConfig) -> Result<Self, AuthError> {
        let trusted = config
            .validate(server)
            .map_err(|e| AuthError::Config(config_message(e)))?;
        Ok(Self {
            user_header: config.user_header_lower(),
            groups_header: config.groups_header_lower(),
            groups_separator: config.groups_separator.clone(),
            email_header: config.email_header_lower(),
            trusted,
            logout_url: (!config.logout_url.is_empty()).then(|| config.logout_url.clone()),
        })
    }

    /// The proxies whose connection is believed to carry the headers.
    pub fn trusted(&self) -> &TrustedProxies {
        &self.trusted
    }

    /// The lower-case names of every header the provider reads.
    pub fn header_names(&self) -> Vec<String> {
        let mut names = vec![self.user_header.clone()];
        names.extend(self.groups_header.clone());
        names.extend(self.email_header.clone());
        names
    }

    pub fn logout_url(&self) -> Option<&str> {
        self.logout_url.as_deref()
    }

    /// The identity asserted by the headers: `Ok(None)` when the user header is absent or blank
    /// (not signed in), an error when it is present but unusable. `get` looks a lower-case header
    /// name up. Groups and e-mail are informational: a bad value there is dropped, not fatal.
    pub fn identity<'a>(
        &self,
        get: impl Fn(&str) -> Occurrence<'a>,
    ) -> Result<Option<ProxyIdentity>, Rejection> {
        let username = match get(&self.user_header) {
            Occurrence::Absent => return Ok(None),
            Occurrence::Many => return Err(Rejection::Duplicate),
            Occurrence::One(raw) => {
                let Some(text) = clean(raw) else {
                    return if raw.iter().all(u8::is_ascii_whitespace) {
                        Ok(None)
                    } else {
                        Err(Rejection::Invalid)
                    };
                };
                if text.contains(':') {
                    return Err(Rejection::Invalid);
                }
                text
            }
        };
        let groups = match self.groups_header.as_deref().map(&get) {
            Some(Occurrence::One(raw)) => std::str::from_utf8(raw)
                .ok()
                .map(|text| {
                    text.split(self.groups_separator.as_str())
                        .filter_map(|g| clean(g.as_bytes()))
                        .take(MAX_GROUPS)
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let email = match self.email_header.as_deref().map(&get) {
            Some(Occurrence::One(raw)) => clean(raw),
            _ => None,
        };
        Ok(Some(ProxyIdentity {
            identity: Identity { username, groups },
            email,
        }))
    }
}

/// A trimmed header value that is UTF-8, not empty, not longer than [`MAX_VALUE_LEN`], and
/// without control characters; None otherwise.
fn clean(raw: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(raw).ok()?.trim();
    (!text.is_empty() && text.len() <= MAX_VALUE_LEN && !text.chars().any(char::is_control))
        .then(|| text.to_owned())
}

fn config_message(e: ConfigError) -> String {
    match e {
        ConfigError::Invalid(m) => m,
        other => other.to_string(),
    }
}

#[async_trait]
impl AuthProvider for ProxyProvider {
    fn name(&self) -> &'static str {
        "proxy"
    }

    /// There is no password to check: the proxy signs users in. The login endpoint answers 404
    /// for this provider before it gets here.
    async fn authenticate(&self, _credentials: &Credentials) -> Result<Identity, AuthError> {
        Err(AuthError::NotAllowed)
    }

    fn forwards_credentials(&self) -> bool {
        false
    }

    fn proxy(&self) -> Option<&ProxyProvider> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn provider(extra: &str) -> ProxyProvider {
        let config = ap_config::Config::from_toml(&format!(
            "[auth]\nprovider = \"proxy\"\n[auth.proxy]\ntrusted_proxies = [\"10.0.0.0/8\"]\n{extra}"
        ))
        .unwrap();
        ProxyProvider::new(config.auth.proxy.as_ref().unwrap(), &config.server).unwrap()
    }

    /// Looks names up in a fixed set; a value with a `\u{1}` separator counts as a duplicate.
    fn lookup<'a>(map: &'a HashMap<&str, &'a [u8]>) -> impl Fn(&str) -> Occurrence<'a> {
        move |name| match map.get(name) {
            None => Occurrence::Absent,
            Some(v) if v.contains(&1) => Occurrence::Many,
            Some(v) => Occurrence::One(v),
        }
    }

    #[test]
    fn a_plain_user_header_gives_the_identity() {
        let p = provider("");
        let map = HashMap::from([("x-forwarded-user", &b"alice"[..])]);
        let got = p.identity(lookup(&map)).unwrap().unwrap();
        assert_eq!(got.identity.username, "alice");
        assert!(got.identity.groups.is_empty());
        assert_eq!(got.email, None);
    }

    #[test]
    fn groups_and_email_are_read_when_configured() {
        let p = provider(
            "groups_header = \"X-Groups\"\ngroups_separator = \";\"\nemail_header = \"X-Email\"\n",
        );
        let map = HashMap::from([
            ("x-forwarded-user", &b"  Zofie Nova "[..]),
            ("x-groups", &b"ops; admins ;;viewers"[..]),
            ("x-email", &b"zofie@example.com"[..]),
        ]);
        let got = p.identity(lookup(&map)).unwrap().unwrap();
        assert_eq!(got.identity.username, "Zofie Nova");
        assert_eq!(got.identity.groups, ["ops", "admins", "viewers"]);
        assert_eq!(got.email.as_deref(), Some("zofie@example.com"));
        // Non-ASCII UTF-8 names are fine.
        let map = HashMap::from([("x-forwarded-user", "Žofie".as_bytes())]);
        assert_eq!(
            p.identity(lookup(&map)).unwrap().unwrap().identity.username,
            "Žofie"
        );
        // Header names are configured in any case and matched in lower case.
        assert_eq!(
            p.header_names(),
            ["x-forwarded-user", "x-groups", "x-email"]
        );
    }

    #[test]
    fn absent_or_blank_means_not_signed_in() {
        let p = provider("");
        assert_eq!(p.identity(lookup(&HashMap::new())), Ok(None));
        let map = HashMap::from([("x-forwarded-user", &b"   "[..])]);
        assert_eq!(p.identity(lookup(&map)), Ok(None));
        let map = HashMap::from([("x-forwarded-user", &b""[..])]);
        assert_eq!(p.identity(lookup(&map)), Ok(None));
    }

    #[test]
    fn hostile_values_are_rejected() {
        let p = provider("");
        let long = vec![b'a'; MAX_VALUE_LEN + 1];
        let cases: Vec<(&[u8], Rejection)> = vec![
            (b"al\x00ice", Rejection::Invalid),
            (b"al\x1bice", Rejection::Invalid),
            (b"alice\r\nx-injected: 1", Rejection::Invalid),
            (b"al\tice", Rejection::Invalid),
            (b"a:b", Rejection::Invalid),
            (b"\xff\xfe", Rejection::Invalid),
            (&long, Rejection::Invalid),
            (b"alice\x01bob", Rejection::Duplicate),
        ];
        for (value, expected) in cases {
            let map = HashMap::from([("x-forwarded-user", value)]);
            assert_eq!(p.identity(lookup(&map)), Err(expected), "{value:?}");
        }
    }

    #[test]
    fn bad_group_and_email_values_are_dropped_not_fatal() {
        let p = provider("groups_header = \"x-groups\"\nemail_header = \"x-email\"\n");
        let map = HashMap::from([
            ("x-forwarded-user", &b"alice"[..]),
            ("x-groups", &b"ok,bad\x07group"[..]),
            ("x-email", &b"a\x00b"[..]),
        ]);
        let got = p.identity(lookup(&map)).unwrap().unwrap();
        assert_eq!(got.identity.groups, ["ok"]);
        assert_eq!(got.email, None);
        // A duplicated groups header is ignored, the identity stays.
        let map = HashMap::from([
            ("x-forwarded-user", &b"alice"[..]),
            ("x-groups", &b"a\x01b"[..]),
        ]);
        assert!(
            p.identity(lookup(&map))
                .unwrap()
                .unwrap()
                .identity
                .groups
                .is_empty()
        );
    }

    #[test]
    fn the_provider_is_not_a_password_login() {
        let p = provider("logout_url = \"/oauth2/sign_out\"\n");
        assert_eq!(p.name(), "proxy");
        assert!(!p.forwards_credentials());
        assert!(p.proxy().is_some());
        assert_eq!(p.logout_url(), Some("/oauth2/sign_out"));
        assert!(p.trusted().contains("10.1.2.3".parse().unwrap()));
        assert!(!p.trusted().contains("11.1.2.3".parse().unwrap()));
    }

    #[test]
    fn an_empty_trusted_list_is_refused_at_construction() {
        let config = ap_config::Config::from_toml("[auth]\nprovider = \"none\"").unwrap();
        let section = ProxyConfig::default();
        let err = ProxyProvider::new(&section, &config.server).unwrap_err();
        assert!(err.to_string().contains("trusted_proxies"), "{err}");
    }
}
