//! The `[auth.oidc]` section: single sign-on with an OpenID Connect identity provider.
//!
//! Only the settings and the rules that can be checked without the network live here; the flow
//! itself is `ap_auth::oidc`.

use serde::Deserialize;
use url::Url;

use crate::ConfigError;

/// Path of the callback route below the application's base path. The identity provider has to
/// list the full URL (`<external URL>/api/auth/oidc/callback`) as a redirect URI.
pub const CALLBACK_SUFFIX: &str = "/api/auth/oidc/callback";

/// Environment variable that, when set, holds the client secret (it wins over the file keys).
pub const CLIENT_SECRET_ENV_VAR: &str = "APERIO_OIDC_CLIENT_SECRET";

/// How the client secret is sent to the token endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum OidcClientAuth {
    /// HTTP basic authentication (`client_secret_basic`, what nearly every provider accepts).
    #[default]
    Basic,
    /// The secret in the form body (`client_secret_post`).
    Post,
}

/// `[auth.oidc]`.
#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OidcConfig {
    /// Issuer URL; `<issuer>/.well-known/openid-configuration` is fetched to find the endpoints.
    /// The `iss` claim of every ID token must equal the issuer the provider announces there.
    pub issuer: String,
    pub client_id: String,
    /// The client secret written into the file. Prefer `client_secret_file` or the environment
    /// variable [`CLIENT_SECRET_ENV_VAR`]; the environment wins over the file, the file over
    /// this key. Without any of them the client is a public client (PKCE only).
    pub client_secret: Option<String>,
    /// Path of a file whose content (trimmed) is the client secret, for a mounted secret.
    pub client_secret_file: Option<String>,
    /// How the secret goes to the token endpoint.
    pub client_auth: OidcClientAuth,
    /// Scopes to request. Unset: `openid profile email`, plus `groups` when `groups_claim` is set.
    /// `openid` is always requested.
    pub scopes: Option<Vec<String>>,
    /// The ID token claim that is the user's name. Unset: `preferred_username`, else `email`,
    /// else `sub`. Set: exactly this claim, and a token without it is refused.
    pub username_claim: Option<String>,
    /// The ID token claim that lists the user's groups (an array of strings, or one string). A
    /// dotted name such as `realm_access.roles` walks into nested objects.
    pub groups_claim: Option<String>,
    /// When not empty, only members of at least one of these groups may sign in (exact,
    /// case-sensitive match). Needs `groups_claim`.
    pub allowed_groups: Vec<String>,
    /// The public URL of the application, as the browser reaches it (scheme, host, and the path
    /// prefix of a reverse proxy; for example `https://aperio.example.com/aperio`). The callback
    /// is this URL plus [`CALLBACK_SUFFIX`]. Unset (and without `redirect_url`) the URL is taken
    /// from the request (the scheme and host a proxy of `server.trusted_proxies` reports, else
    /// `Host`), which is fine for a first try but should be fixed in the file behind a proxy.
    pub external_url: Option<String>,
    /// The full callback URL, when it cannot be derived from `external_url`. It has to end with
    /// [`CALLBACK_SUFFIX`].
    pub redirect_url: Option<String>,
    /// What the button of the login screen is called: "Sign in with <display_name>".
    pub display_name: String,
    /// PEM file with the CA certificate(s) that sign the identity provider's TLS certificate, in
    /// addition to the system roots.
    pub ca_file: String,
    /// Seconds a token's `exp`, `nbf`, and `iat` may be off because of a clock difference.
    pub clock_skew_secs: u64,
    /// On sign-out also end the session at the identity provider (RP-initiated logout with the
    /// provider's `end_session_endpoint`), when it advertises one.
    pub logout_redirect: bool,
}

impl Default for OidcConfig {
    fn default() -> Self {
        Self {
            issuer: String::new(),
            client_id: String::new(),
            client_secret: None,
            client_secret_file: None,
            client_auth: OidcClientAuth::Basic,
            scopes: None,
            username_claim: None,
            groups_claim: None,
            allowed_groups: Vec::new(),
            external_url: None,
            redirect_url: None,
            display_name: "OpenID Connect".to_owned(),
            ca_file: String::new(),
            clock_skew_secs: 60,
            logout_redirect: false,
        }
    }
}

// The secret never reaches a log line through a debug print of the configuration.
impl std::fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcConfig")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("client_secret_file", &self.client_secret_file)
            .field("client_auth", &self.client_auth)
            .field("scopes", &self.scopes)
            .field("username_claim", &self.username_claim)
            .field("groups_claim", &self.groups_claim)
            .field("allowed_groups", &self.allowed_groups)
            .field("external_url", &self.external_url)
            .field("redirect_url", &self.redirect_url)
            .field("display_name", &self.display_name)
            .field("ca_file", &self.ca_file)
            .field("clock_skew_secs", &self.clock_skew_secs)
            .field("logout_redirect", &self.logout_redirect)
            .finish()
    }
}

/// Longest accepted `clock_skew_secs`.
pub const MAX_CLOCK_SKEW_SECS: u64 = 600;

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn parse_http_url(key: &str, value: &str) -> Result<Url, ConfigError> {
    let url = Url::parse(value.trim()).map_err(|e| {
        ConfigError::Invalid(format!(
            "auth.oidc.{key} is not a valid URL ({value:?}): {e}"
        ))
    })?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(ConfigError::Invalid(format!(
            "auth.oidc.{key} must be an http:// or https:// URL"
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ConfigError::Invalid(format!(
            "auth.oidc.{key} must not contain credentials"
        )));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(ConfigError::Invalid(format!(
            "auth.oidc.{key} must not contain a query or fragment"
        )));
    }
    Ok(url)
}

impl OidcConfig {
    /// The scopes to request: the configured ones, or the defaults, always with `openid`.
    pub fn effective_scopes(&self) -> Vec<String> {
        let mut scopes: Vec<String> = match &self.scopes {
            Some(list) => list.iter().map(|s| s.trim().to_owned()).collect(),
            None => {
                let mut list: Vec<String> = ["openid", "profile", "email"]
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect();
                if self.groups_claim.is_some() {
                    list.push("groups".to_owned());
                }
                list
            }
        };
        scopes.retain(|s| !s.is_empty());
        if !scopes.iter().any(|s| s == "openid") {
            scopes.insert(0, "openid".to_owned());
        }
        let mut seen = std::collections::HashSet::new();
        scopes.retain(|s| seen.insert(s.clone()));
        scopes
    }

    /// The application's public base URL when the file fixes it (`external_url`, else the part of
    /// `redirect_url` before [`CALLBACK_SUFFIX`]), without a trailing slash.
    pub fn configured_app_url(&self) -> Option<String> {
        if let Some(external) = &self.external_url {
            return Some(external.trim().trim_end_matches('/').to_owned());
        }
        self.redirect_url.as_ref().map(|redirect| {
            let redirect = redirect.trim();
            redirect
                .strip_suffix(CALLBACK_SUFFIX)
                .unwrap_or(redirect)
                .to_owned()
        })
    }

    /// The configured callback URL: `redirect_url`, else `external_url` plus the callback path.
    pub fn configured_redirect_uri(&self) -> Option<String> {
        if let Some(redirect) = &self.redirect_url {
            return Some(redirect.trim().to_owned());
        }
        self.external_url
            .as_ref()
            .map(|external| format!("{}{CALLBACK_SUFFIX}", external.trim().trim_end_matches('/')))
    }

    /// Checks everything that does not need the network.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |msg: String| Err(ConfigError::Invalid(msg));
        if self.issuer.trim().is_empty() {
            return invalid("auth.oidc.issuer is required".into());
        }
        let issuer = parse_http_url("issuer", &self.issuer)?;
        if issuer.scheme() == "http" && !issuer.host_str().is_some_and(is_loopback_host) {
            return invalid(
                "auth.oidc.issuer must be an https:// URL (plain http is accepted only for \
                 localhost, 127.0.0.1, and ::1, for local testing)"
                    .into(),
            );
        }
        if self.client_id.trim().is_empty() {
            return invalid("auth.oidc.client_id is required".into());
        }
        if let Some(scopes) = &self.scopes
            && scopes
                .iter()
                .any(|s| s.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            return invalid(
                "auth.oidc.scopes entries must not contain spaces (list one scope per entry)"
                    .into(),
            );
        }
        if self.clock_skew_secs > MAX_CLOCK_SKEW_SECS {
            return invalid(format!(
                "auth.oidc.clock_skew_secs must be at most {MAX_CLOCK_SKEW_SECS}"
            ));
        }
        if let Some(claim) = &self.username_claim
            && claim.trim().is_empty()
        {
            return invalid("auth.oidc.username_claim must not be empty".into());
        }
        if let Some(claim) = &self.groups_claim
            && claim.trim().is_empty()
        {
            return invalid("auth.oidc.groups_claim must not be empty".into());
        }
        if !self.allowed_groups.is_empty() && self.groups_claim.is_none() {
            return invalid(
                "auth.oidc.allowed_groups needs auth.oidc.groups_claim (the claim that lists \
                 the user's groups)"
                    .into(),
            );
        }
        if self.allowed_groups.iter().any(|g| g.is_empty()) {
            return invalid("auth.oidc.allowed_groups must not contain an empty name".into());
        }
        let external = match &self.external_url {
            Some(value) => Some(parse_http_url("external_url", value)?),
            None => None,
        };
        let redirect = match &self.redirect_url {
            Some(value) => {
                let url = parse_http_url("redirect_url", value)?;
                if !url.path().ends_with(CALLBACK_SUFFIX) {
                    return invalid(format!(
                        "auth.oidc.redirect_url must end with {CALLBACK_SUFFIX} (that is the \
                         route that receives the answer of the identity provider)"
                    ));
                }
                Some(url)
            }
            None => None,
        };
        if let (Some(external), Some(redirect)) = (&external, &redirect) {
            let computed = format!(
                "{}{CALLBACK_SUFFIX}",
                external.as_str().trim_end_matches('/')
            );
            if computed != redirect.as_str() {
                return invalid(
                    "auth.oidc.external_url and auth.oidc.redirect_url disagree: set only one \
                     of them (external_url is enough)"
                        .into(),
                );
            }
        }
        if self.display_name.trim().is_empty()
            || self.display_name.chars().any(|c| c.is_control())
            || self.display_name.len() > 64
        {
            return invalid(
                "auth.oidc.display_name must be 1 to 64 characters without control characters"
                    .into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{Config, ProviderKind};

    fn parse(extra: &str) -> Result<Config, crate::ConfigError> {
        Config::from_toml(&format!(
            "[auth]\nprovider = \"oidc\"\n[auth.oidc]\nissuer = \"https://idp.example.com/realms/x\"\nclient_id = \"aperio\"\n{extra}"
        ))
    }

    #[test]
    fn minimal_section_parses_with_defaults() {
        let config = parse("").unwrap();
        assert_eq!(config.auth.kind().unwrap(), ProviderKind::Oidc);
        let oidc = config.auth.oidc.unwrap();
        assert_eq!(oidc.effective_scopes(), ["openid", "profile", "email"]);
        assert_eq!(oidc.clock_skew_secs, 60);
        assert_eq!(oidc.display_name, "OpenID Connect");
        assert!(!oidc.logout_redirect);
    }

    #[test]
    fn groups_claim_adds_the_groups_scope_unless_scopes_are_set() {
        let config = parse("groups_claim = \"groups\"").unwrap();
        let oidc = config.auth.oidc.unwrap();
        assert_eq!(
            oidc.effective_scopes(),
            ["openid", "profile", "email", "groups"]
        );
        let config =
            parse("groups_claim = \"groups\"\nscopes = [\"profile\", \"openid\"]").unwrap();
        assert_eq!(
            config.auth.oidc.unwrap().effective_scopes(),
            ["profile", "openid"]
        );
        let config = parse("scopes = [\"email\"]").unwrap();
        assert_eq!(
            config.auth.oidc.unwrap().effective_scopes(),
            ["openid", "email"]
        );
    }

    #[test]
    fn a_bare_oidc_section_does_not_enable_the_login() {
        let config = Config::from_toml(
            "[auth.oidc]\nissuer = \"https://idp.example.com\"\nclient_id = \"a\"",
        )
        .unwrap();
        assert_eq!(config.auth.kind().unwrap(), ProviderKind::None);
    }

    #[test]
    fn invalid_settings_are_refused_with_the_key_name() {
        for (extra, key) in [
            ("clock_skew_secs = 9999", "clock_skew_secs"),
            ("allowed_groups = [\"a\"]", "allowed_groups"),
            ("external_url = \"ftp://x\"", "external_url"),
            ("external_url = \"https://u:p@x\"", "external_url"),
            ("redirect_url = \"https://x/callback\"", "redirect_url"),
            ("scopes = [\"openid profile\"]", "scopes"),
            ("display_name = \"\"", "display_name"),
            ("username_claim = \" \"", "username_claim"),
            ("bogus = 1", "bogus"),
        ] {
            let err = parse(extra).unwrap_err().to_string();
            assert!(err.contains(key), "{extra}: {err}");
        }
        let err = Config::from_toml(
            "[auth]\nprovider = \"oidc\"\n[auth.oidc]\nissuer = \"http://idp.example.com\"\nclient_id = \"a\"",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("https"), "{err}");
        let err = Config::from_toml(
            "[auth]\nprovider = \"oidc\"\n[auth.oidc]\nissuer = \"https://idp.example.com\"",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("client_id"), "{err}");
    }

    #[test]
    fn http_is_accepted_for_a_loopback_issuer_only() {
        for host in ["localhost:8180", "127.0.0.1:8180", "[::1]:8180"] {
            Config::from_toml(&format!(
                "[auth]\nprovider = \"oidc\"\n[auth.oidc]\nissuer = \"http://{host}/realms/x\"\nclient_id = \"a\""
            ))
            .unwrap_or_else(|e| panic!("{host}: {e}"));
        }
    }

    #[test]
    fn external_url_and_redirect_url_give_the_callback() {
        let config = parse("external_url = \"https://aperio.example.com/aperio/\"").unwrap();
        let oidc = config.auth.oidc.unwrap();
        assert_eq!(
            oidc.configured_redirect_uri().unwrap(),
            "https://aperio.example.com/aperio/api/auth/oidc/callback"
        );
        assert_eq!(
            oidc.configured_app_url().unwrap(),
            "https://aperio.example.com/aperio"
        );
        let config =
            parse("redirect_url = \"https://aperio.example.com/api/auth/oidc/callback\"").unwrap();
        let oidc = config.auth.oidc.unwrap();
        assert_eq!(
            oidc.configured_app_url().unwrap(),
            "https://aperio.example.com"
        );
        // Both, agreeing: fine. Both, disagreeing: refused.
        parse(
            "external_url = \"https://a.example.com\"\nredirect_url = \"https://a.example.com/api/auth/oidc/callback\"",
        )
        .unwrap();
        let err = parse(
            "external_url = \"https://a.example.com\"\nredirect_url = \"https://b.example.com/api/auth/oidc/callback\"",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("disagree"), "{err}");
        assert!(
            parse("")
                .unwrap()
                .auth
                .oidc
                .unwrap()
                .configured_app_url()
                .is_none()
        );
    }

    #[test]
    fn debug_output_hides_the_secret() {
        let config = parse("client_secret = \"s3cr3t-value\"").unwrap();
        let shown = format!("{:?}", config.auth.oidc.unwrap());
        assert!(!shown.contains("s3cr3t-value"), "{shown}");
        assert!(shown.contains("redacted"));
    }
}
