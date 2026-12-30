//! The state of a sign-in in progress, kept in a short-lived encrypted cookie.
//!
//! The server keeps nothing between the redirect to the identity provider and the callback: the
//! `state`, the `nonce`, the PKCE verifier, the callback URL that was announced to the provider,
//! and the page to return to travel in the cookie `ap_oidc`, encrypted (XChaCha20-Poly1305, a key
//! derived from the server secret, its own associated data) so the browser can neither read nor
//! change them.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chacha20poly1305::aead::{Aead, Generate, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::session::SessionKey;

/// Name of the cookie that carries the state of a sign-in in progress.
pub const FLOW_COOKIE_NAME: &str = "ap_oidc";
/// How long a sign-in may take, from the redirect to the callback.
pub const FLOW_TTL_SECS: u64 = 600;
const KEY_CONTEXT: &str = "aperio-oidc-flow-v1";
const AAD: &[u8] = b"aperio-oidc-flow-v1";
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const MAX_COOKIE_LEN: usize = 4096;

/// What a sign-in in progress remembers.
#[derive(Clone, Serialize, Deserialize)]
pub struct FlowState {
    /// The `state` parameter sent to the provider.
    pub state: String,
    pub nonce: String,
    /// The PKCE code verifier.
    pub verifier: String,
    /// The callback URL announced to the provider; the token request must name the same.
    pub redirect_uri: String,
    /// Where to go after signing in (a validated `#/...` route), if the user came from one.
    pub next: Option<String>,
    pub issued_at: u64,
}

impl Drop for FlowState {
    fn drop(&mut self) {
        self.verifier.zeroize();
        self.nonce.zeroize();
        self.state.zeroize();
    }
}

impl std::fmt::Debug for FlowState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FlowState(<redacted>)")
    }
}

/// Encrypts and decrypts [`FlowState`]s.
pub struct FlowCodec {
    cipher: XChaCha20Poly1305,
}

impl FlowCodec {
    pub fn new(key: &SessionKey) -> Self {
        let derived = key.derive(KEY_CONTEXT);
        Self {
            cipher: XChaCha20Poly1305::new(&Key::from(*derived)),
        }
    }

    pub fn encode(&self, state: &FlowState) -> Option<String> {
        let plaintext = serde_json::to_vec(state).ok()?;
        let nonce = XNonce::generate();
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: &plaintext,
                    aad: AAD,
                },
            )
            .ok()?;
        let mut raw = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        raw.extend_from_slice(&nonce);
        raw.extend_from_slice(&ciphertext);
        let encoded = URL_SAFE_NO_PAD.encode(raw);
        (encoded.len() <= MAX_COOKIE_LEN).then_some(encoded)
    }

    /// The state in `value`, or `None` when it is garbage, was made with another key, or is older
    /// than [`FLOW_TTL_SECS`] (or issued in the future).
    pub fn decode(&self, value: &str, now: u64) -> Option<FlowState> {
        if value.len() > MAX_COOKIE_LEN {
            return None;
        }
        let raw = URL_SAFE_NO_PAD.decode(value).ok()?;
        if raw.len() < NONCE_LEN + TAG_LEN {
            return None;
        }
        let (nonce, ciphertext) = raw.split_at(NONCE_LEN);
        let plaintext = self
            .cipher
            .decrypt(
                &XNonce::try_from(nonce).ok()?,
                Payload {
                    msg: ciphertext,
                    aad: AAD,
                },
            )
            .ok()?;
        let state: FlowState = serde_json::from_slice(&plaintext).ok()?;
        let fresh = state.issued_at <= now.saturating_add(60)
            && now < state.issued_at.saturating_add(FLOW_TTL_SECS);
        fresh.then_some(state)
    }
}

/// `n` random bytes from the OS, as base64url.
pub fn random_token(n: usize) -> Option<String> {
    use ring::rand::SecureRandom as _;
    let mut bytes = vec![0u8; n];
    ring::rand::SystemRandom::new().fill(&mut bytes).ok()?;
    Some(URL_SAFE_NO_PAD.encode(bytes))
}

/// The PKCE challenge of a verifier: `BASE64URL(SHA256(verifier))` (method `S256`).
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(at: u64) -> FlowState {
        FlowState {
            state: "s".into(),
            nonce: "n".into(),
            verifier: "v".repeat(43),
            redirect_uri: "https://x/api/auth/oidc/callback".into(),
            next: Some("#/c/prod/indices".into()),
            issued_at: at,
        }
    }

    fn codec(byte: u8) -> FlowCodec {
        FlowCodec::new(&SessionKey::from_bytes([byte; 32]))
    }

    #[test]
    fn round_trips_and_expires() {
        let c = codec(1);
        let value = c.encode(&state(1_000)).unwrap();
        let back = c.decode(&value, 1_100).unwrap();
        assert_eq!(back.state, "s");
        assert_eq!(back.next.as_deref(), Some("#/c/prod/indices"));
        assert!(c.decode(&value, 1_000 + FLOW_TTL_SECS).is_none());
        assert!(c.decode(&value, 1_000 + FLOW_TTL_SECS - 1).is_some());
        // Issued far in the future: not valid.
        assert!(c.decode(&c.encode(&state(5_000)).unwrap(), 1_000).is_none());
    }

    #[test]
    fn another_key_garbage_and_tampering_are_refused() {
        let value = codec(1).encode(&state(1_000)).unwrap();
        assert!(codec(2).decode(&value, 1_001).is_none());
        for bad in ["", "x", "!!!", &"A".repeat(10_000)] {
            assert!(codec(1).decode(bad, 1_001).is_none());
        }
        let mut raw = URL_SAFE_NO_PAD.decode(&value).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 1;
        assert!(
            codec(1)
                .decode(&URL_SAFE_NO_PAD.encode(raw), 1_001)
                .is_none()
        );
    }

    #[test]
    fn a_session_cookie_is_not_a_flow_cookie() {
        use crate::session::{Session, SessionCodec};
        use std::time::Duration;
        let key = SessionKey::from_bytes([1; 32]);
        let sessions = SessionCodec::new(key, Duration::from_secs(60), Duration::from_secs(600));
        let cookie = sessions.encode(&Session::new("a", "b", 1_000)).unwrap();
        assert!(codec(1).decode(&cookie, 1_001).is_none());
    }

    #[test]
    fn pkce_challenge_matches_the_rfc_example() {
        // RFC 7636 appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let t = random_token(32).unwrap();
        assert_eq!(t.len(), 43);
        assert_ne!(t, random_token(32).unwrap());
    }

    #[test]
    fn debug_hides_everything() {
        assert!(!format!("{:?}", state(1)).contains("vvvv"));
    }
}
