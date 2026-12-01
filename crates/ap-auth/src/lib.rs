//! Authentication interface (see `docs/ARCHITECTURE.md` chapter 4).
//!
//! The [`AuthProvider`] trait and identity types, the [`ldap::LdapProvider`] and the stateless
//! encrypted session cookie ([`session`]). Other providers (OIDC, local accounts, proxy header)
//! are added as further implementations without touching the rest of the app.

use async_trait::async_trait;

pub mod ldap;
pub mod session;

pub use ldap::LdapProvider;
pub use session::{
    CLUSTER_COOKIE_PREFIX, COOKIE_NAME, MAX_COOKIE_MAX_AGE, MAX_TAB_COOKIES, NEVER_THRESHOLD,
    Session, SessionCodec, SessionError, SessionKey, TAB_COOKIE_PREFIX, TabCookie, TabId,
    clear_cookie_header, cluster_cookie_name, is_cookie_path_safe, parse_cookie, set_cookie_header,
    tab_cookie_name, tab_cookies_in, tab_cookies_to_expire, tab_id_of_cookie_name,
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
