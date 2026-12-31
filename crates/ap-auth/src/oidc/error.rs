//! The failures of an OpenID Connect sign-in, each with a stable code.
//!
//! The code travels to the browser (`#/login?error=<code>`), which shows a message for it; the
//! log line of the server carries the same code. Neither carries a token, an authorization code,
//! the client secret, or free text from the identity provider.

use std::fmt;

/// Why a sign-in failed. The string of [`OidcErrorCode::as_str`] is part of the interface:
/// documented in `docs/CONFIGURATION.md` and mapped to a message in the web app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OidcErrorCode {
    DiscoveryFailed,
    IssuerMismatch,
    TokenExchangeFailed,
    InvalidSignature,
    InvalidToken,
    AudienceMismatch,
    NonceMismatch,
    StateMismatch,
    ExpiredToken,
    ClockSkew,
    MissingUsernameClaim,
    MissingGroupsClaim,
    NotInAllowedGroups,
    RedirectUriMismatch,
    IdpUnreachableTls,
    IdpUnreachable,
    AccessDenied,
    IdpError,
    BadCallback,
}

impl OidcErrorCode {
    /// Every code, in the order of the table in `docs/CONFIGURATION.md`.
    pub const ALL: [OidcErrorCode; 19] = [
        Self::DiscoveryFailed,
        Self::IssuerMismatch,
        Self::TokenExchangeFailed,
        Self::InvalidSignature,
        Self::InvalidToken,
        Self::AudienceMismatch,
        Self::NonceMismatch,
        Self::StateMismatch,
        Self::ExpiredToken,
        Self::ClockSkew,
        Self::MissingUsernameClaim,
        Self::MissingGroupsClaim,
        Self::NotInAllowedGroups,
        Self::RedirectUriMismatch,
        Self::IdpUnreachableTls,
        Self::IdpUnreachable,
        Self::AccessDenied,
        Self::IdpError,
        Self::BadCallback,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DiscoveryFailed => "discovery_failed",
            Self::IssuerMismatch => "issuer_mismatch",
            Self::TokenExchangeFailed => "token_exchange_failed",
            Self::InvalidSignature => "invalid_signature",
            Self::InvalidToken => "invalid_token",
            Self::AudienceMismatch => "audience_mismatch",
            Self::NonceMismatch => "nonce_mismatch",
            Self::StateMismatch => "state_mismatch",
            Self::ExpiredToken => "expired_token",
            Self::ClockSkew => "clock_skew",
            Self::MissingUsernameClaim => "missing_username_claim",
            Self::MissingGroupsClaim => "missing_groups_claim",
            Self::NotInAllowedGroups => "not_in_allowed_groups",
            Self::RedirectUriMismatch => "redirect_uri_mismatch",
            Self::IdpUnreachableTls => "idp_unreachable_tls",
            Self::IdpUnreachable => "idp_unreachable",
            Self::AccessDenied => "access_denied",
            Self::IdpError => "idp_error",
            Self::BadCallback => "bad_callback",
        }
    }

    /// Parses a code as it appears in a URL.
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == code)
    }

    /// One line that says what to check. The web app shows its own copy of these lines.
    pub fn hint(self) -> &'static str {
        match self {
            Self::DiscoveryFailed => {
                "Aperio could not read the provider's discovery document: check auth.oidc.issuer \
                 and that <issuer>/.well-known/openid-configuration answers from the server."
            }
            Self::IssuerMismatch => {
                "The issuer in the discovery document or the token differs from auth.oidc.issuer: \
                 copy the issuer exactly as the provider announces it (mind the Entra ID v1/v2 \
                 form and trailing slashes)."
            }
            Self::TokenExchangeFailed => {
                "The provider refused the authorization code: check client_id, the client secret, \
                 that PKCE is allowed for the client, and that the code was used only once."
            }
            Self::InvalidSignature => {
                "The ID token signature did not verify against the provider's published keys: \
                 the token was altered, or the provider changed its keys and the key set could \
                 not be refreshed."
            }
            Self::InvalidToken => {
                "The ID token is malformed, uses an unsupported algorithm, or lacks a required \
                 claim (sub, exp, iss, aud)."
            }
            Self::AudienceMismatch => {
                "The ID token was issued for another client: its aud claim must contain \
                 auth.oidc.client_id."
            }
            Self::NonceMismatch => {
                "The nonce in the ID token is not the one of this sign-in: start the sign-in \
                 again from the Aperio login page."
            }
            Self::StateMismatch => {
                "The sign-in could not be matched to this browser (the state cookie is missing, \
                 expired, or different): start again from the Aperio login page, keep cookies \
                 enabled, and use one address for Aperio throughout."
            }
            Self::ExpiredToken => {
                "The ID token has already expired: the clock of the Aperio server may be ahead \
                 of the provider's, or the sign-in took too long."
            }
            Self::ClockSkew => {
                "The clocks of the Aperio server and the provider differ by more than \
                 auth.oidc.clock_skew_secs: fix the time on the server (NTP)."
            }
            Self::MissingUsernameClaim => {
                "The ID token has no usable user name claim: set auth.oidc.username_claim to a \
                 claim the provider sends, or request the scope that carries it."
            }
            Self::MissingGroupsClaim => {
                "auth.oidc.allowed_groups is set but the provider announces a groups overage (too \
                 many groups for the token): assign groups to the application or use app roles."
            }
            Self::NotInAllowedGroups => {
                "You are not a member of a group that may sign in to Aperio \
                 (auth.oidc.allowed_groups): ask an administrator for access. If everybody is \
                 refused, the provider may not send the groups claim: check auth.oidc.groups_claim \
                 and the groups mapper."
            }
            Self::RedirectUriMismatch => {
                "The provider does not accept the callback URL: register exactly \
                 <external URL>/api/auth/oidc/callback as a redirect URI of the client."
            }
            Self::IdpUnreachableTls => {
                "The TLS certificate of the provider is not trusted by the Aperio server: add \
                 its CA with auth.oidc.ca_file."
            }
            Self::IdpUnreachable => {
                "The Aperio server could not reach the provider: check the network, the proxy, \
                 and the issuer URL."
            }
            Self::AccessDenied => {
                "The provider did not grant access (sign-in was cancelled or denied)."
            }
            Self::IdpError => {
                "The provider reported an error instead of a sign-in: see the Aperio server log \
                 for the provider's error code."
            }
            Self::BadCallback => {
                "The answer of the provider is incomplete or malformed: start the sign-in again."
            }
        }
    }
}

impl fmt::Display for OidcErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A failed sign-in step: the code and, for the log only, a short detail (never a secret).
#[derive(Debug, Clone)]
pub struct OidcError {
    pub code: OidcErrorCode,
    /// What exactly went wrong, for the server log. It names claims and endpoints, never values
    /// that identify a person or any secret.
    pub detail: String,
}

impl OidcError {
    pub fn new(code: OidcErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for OidcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{}", self.code)
        } else {
            write!(f, "{}: {}", self.code, self.detail)
        }
    }
}

impl std::error::Error for OidcError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for code in OidcErrorCode::ALL {
            assert!(seen.insert(code.as_str()));
            assert_eq!(OidcErrorCode::parse(code.as_str()), Some(code));
            assert!(!code.hint().is_empty());
            assert!(
                code.as_str()
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '_')
            );
        }
        assert_eq!(OidcErrorCode::parse("nope"), None);
    }
}
