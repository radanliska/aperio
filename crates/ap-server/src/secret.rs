//! The server secret: loaded once, used for the session cookie and (through keyed hashes with
//! distinct context strings) for connection tokens and cache keys.
//!
//! Loading, parsing, and derivation live in [`ap_auth::SessionKey`] (environment variable
//! `APERIO_SESSION_KEY` first, then `server.session_key_file`, else a random key with a
//! warning); [`MasterKey`] is a thin wrapper that maps its errors to [`StartupError`] and wraps
//! derived sub-keys in [`DerivedKey`]. The key bytes never leave `SessionKey`.

use ap_auth::SessionKey;
use ap_auth::session::KEY_ENV_VAR;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::state::StartupError;

const KEY_LEN: usize = 32;

type HmacSha256 = Hmac<Sha256>;

/// The server secret. Zeroized on drop, `Debug` is redacted.
pub struct MasterKey(SessionKey);

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey(<redacted>)")
    }
}

impl MasterKey {
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(SessionKey::from_bytes(bytes))
    }

    /// Loads the key from the environment or `key_file`; generates a random one when neither
    /// is configured. A configured but malformed key is an error.
    pub fn load(key_file: Option<&str>) -> Result<Self, StartupError> {
        SessionKey::load(key_file)
            .map(Self)
            .map_err(|e| StartupError(e.to_string()))
    }

    /// Like [`MasterKey::load`] with the environment value passed in (for tests).
    pub fn load_from(
        env_value: Option<&str>,
        key_file: Option<&str>,
    ) -> Result<Self, StartupError> {
        SessionKey::load_from(env_value, key_file)
            .map(Self)
            .map_err(|e| StartupError(e.to_string()))
    }

    /// A random key from the OS RNG.
    pub fn generate() -> Self {
        Self(SessionKey::generate())
    }

    /// The cookie encryption key.
    pub fn session_key(&self) -> SessionKey {
        self.0.clone()
    }

    /// An independent 32-byte sub-key: `HMAC-SHA256(master, context)`.
    pub fn derive(&self, context: &str) -> DerivedKey {
        DerivedKey(self.0.derive(context))
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; KEY_LEN] {
    // HMAC accepts keys of any length, so this cannot fail.
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// A sub-key of the [`MasterKey`] for one purpose.
pub struct DerivedKey(Zeroizing<[u8; KEY_LEN]>);

impl DerivedKey {
    /// `HMAC-SHA256(key, data)`.
    pub fn mac(&self, data: &[u8]) -> [u8; KEY_LEN] {
        hmac_sha256(&self.0[..], data)
    }

    /// Verifies `tag` against `HMAC-SHA256(key, data)` in constant time.
    pub fn verify(&self, data: &[u8], tag: &[u8]) -> bool {
        let Ok(mut mac) = <HmacSha256 as KeyInit>::new_from_slice(&self.0[..]) else {
            return false;
        };
        mac.update(data);
        mac.verify_slice(tag).is_ok()
    }
}

/// The startup warning for session limits that never end, or `None` when at least one limit
/// is finite. Pure so it can be tested; the text names no secret.
pub fn never_expiring_session_warning(idle_never: bool, max_age_never: bool) -> Option<String> {
    (idle_never && max_age_never).then(|| {
        format!(
            "session.idle_timeout and session.max_age are both \"never\": the session cookie \
             never expires. It holds the user's encrypted Elasticsearch credentials, cannot be \
             revoked server-side (only by changing the session key), and stays valid until \
             Elasticsearch rejects the credentials. A fixed session key ({KEY_ENV_VAR} or \
             server.session_key_file) is required for sessions to survive restarts"
        )
    })
}

/// Human-readable form of a session limit for the startup log.
pub fn describe_limit(limit: std::time::Duration, never: bool) -> String {
    if never {
        "never".into()
    } else {
        format!("{}s", limit.as_secs())
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    #[test]
    fn never_warning_only_when_both_limits_never() {
        assert!(never_expiring_session_warning(true, true).is_some());
        assert!(never_expiring_session_warning(true, false).is_none());
        assert!(never_expiring_session_warning(false, true).is_none());
        let text = never_expiring_session_warning(true, true).unwrap();
        assert!(text.contains("APERIO_SESSION_KEY") && text.contains("revoked"));
        assert_eq!(
            describe_limit(std::time::Duration::from_secs(90), false),
            "90s"
        );
        assert_eq!(describe_limit(std::time::Duration::MAX, true), "never");
    }

    #[test]
    fn derived_keys_differ_by_context() {
        let master = MasterKey::from_bytes([9; 32]);
        let a = master.derive("a").mac(b"x");
        let b = master.derive("b").mac(b"x");
        assert_ne!(a, b);
        assert_eq!(a, master.derive("a").mac(b"x"));
    }

    /// The token MAC key and the cache-key hash key must not change between releases (they
    /// are the documented `HMAC-SHA256(master, context)`): a fixed master gives fixed tags.
    #[test]
    fn contexts_are_stable() {
        let master = MasterKey::from_bytes([3; 32]);
        let tag = |context: &str| -> String {
            master
                .derive(context)
                .mac(b"")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        // Equal to HMAC-SHA256(HMAC-SHA256(master, context), "").
        assert_eq!(
            tag("aperio-connect-token-v1"),
            hex_hmac(
                "6de7528f0c5263c710b1dc9921a028911ca2d94397de17b68fa45f2a8c4fdd6b",
                b""
            )
        );
        assert_eq!(
            tag("aperio-cache-key-v1"),
            hex_hmac(
                "cb7468c4e5e71f94bc8eab806461cf2f238191bb8ca0c3a29070373c1f1cff06",
                b""
            )
        );
    }

    fn hex_hmac(key_hex: &str, data: &[u8]) -> String {
        let key: Vec<u8> = (0..key_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&key_hex[i..i + 2], 16).unwrap())
            .collect();
        hmac_sha256(&key, data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn verify_accepts_only_the_right_tag() {
        let key = MasterKey::from_bytes([1; 32]).derive("t");
        let tag = key.mac(b"data");
        assert!(key.verify(b"data", &tag));
        assert!(!key.verify(b"datb", &tag));
        assert!(!key.verify(b"data", &tag[..31]));
    }

    #[test]
    fn env_beats_file_and_bad_values_are_errors() {
        let b64 = STANDARD.encode([5u8; 32]);
        let key = MasterKey::load_from(Some(&b64), Some("/nonexistent")).unwrap();
        assert_eq!(
            key.derive("c").mac(b"x"),
            MasterKey::from_bytes([5; 32]).derive("c").mac(b"x")
        );
        assert!(MasterKey::load_from(Some("not-a-key"), None).is_err());
        assert!(MasterKey::load_from(None, Some("/nonexistent/key")).is_err());
    }
}
