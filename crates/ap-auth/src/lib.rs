//! Authentication interface (see `docs/ARCHITECTURE.md` chapter 4).
//!
//! The [`AuthProvider`] trait and identity types, the [`ldap::LdapProvider`], the
//! [`oidc::OidcProvider`] (single sign-on), and the stateless encrypted session cookie
//! ([`session`]). Other providers (local accounts, proxy header) are added as further
//! implementations without touching the rest of the app.

use async_trait::async_trait;

pub mod ldap;
pub mod oidc;
pub mod session;

pub use ldap::LdapProvider;
pub use oidc::{OidcError, OidcErrorCode, OidcProvider};
pub use session::{
    CLUSTER_COOKIE_PREFIX, COOKIE_NAME, MAX_COOKIE_MAX_AGE, MAX_TAB_COOKIES, NEVER_THRESHOLD,
    SameSite, Session, SessionCodec, SessionError, SessionKey, TAB_COOKIE_PREFIX, TabCookie, TabId,
    clear_cookie_header, clear_cookie_header_with, cluster_cookie_name, is_cookie_path_safe,
    parse_cookie, set_cookie_header, set_cookie_header_with, tab_cookie_name, tab_cookies_in,
    tab_cookies_to_expire, tab_id_of_cookie_name,
};

/// Credentials as submitted to `POST /api/auth/login`. Never log this type.
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The verified identity of a user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub username: String,
    pub groups: Vec<String>,
}

/// Why an authentication attempt failed. Messages never contain credentials.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("invalid username or password")]
    InvalidCredentials,
    #[error("user is not allowed to sign in")]
    NotAllowed,
    #[error("authentication backend unavailable: {0}")]
    Unavailable(String),
    /// The provider is misconfigured (bad URL, DN template, CA file). Raised at construction.
    #[error("authentication provider misconfigured: {0}")]
    Config(String),
}

/// Verifies submitted credentials. Implementations must never log or return the password.
#[async_trait]
pub trait AuthProvider: Send + Sync {
    /// Short name of the provider for the debug events (`ldap`, `dev`).
    fn name(&self) -> &'static str {
        "custom"
    }

    async fn authenticate(&self, credentials: &Credentials) -> Result<Identity, AuthError>;

    /// Whether the user's typed password is a credential Elasticsearch accepts, so that a cluster
    /// in mode `login` can forward it. True for the password logins (LDAP); false for a provider
    /// that proves who the user is without a password (OpenID Connect), whose session carries an
    /// empty password.
    fn forwards_credentials(&self) -> bool {
        true
    }

    /// The OpenID Connect provider behind this login, for the redirect routes
    /// (`/api/auth/oidc/*`); `None` for a login by username and password.
    fn as_oidc(&self) -> Option<&oidc::OidcProvider> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_debug_hides_the_password() {
        let credentials = Credentials {
            username: "alice".into(),
            password: "s3cret".into(),
        };
        let shown = format!("{credentials:?}");
        assert!(shown.contains("alice"));
        assert!(!shown.contains("s3cret"));
    }
}
