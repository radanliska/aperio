//! Signed manual-connection tokens (`m.<token>` in `{c}`, ARCHITECTURE 5.4).
//!
//! Wire format: `base64url_nopad(payload_json || hmac_sha256[32])`. The payload holds the target
//! URL, flags, and the credentials mode only, never credentials. The MAC key is derived from the server secret with a
//! context string of its own, so the same secret signs nothing else in this format.

use ap_api::{AccountCheck, ClusterAuthMode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use crate::secret::{DerivedKey, MasterKey};

const MAC_LEN: usize = 32;
/// Longer tokens are rejected before any decoding.
const MAX_TOKEN_LEN: usize = 4096;
const CONTEXT: &str = "aperio-connect-token-v1";
/// Prefix of a manual cluster address.
pub const PREFIX: &str = "m.";

/// What a token certifies: everything that defines the connection, so `{c}` alone fixes the URL,
/// the certificate handling, the CA bundle, and where the credentials come from. `auth` has no
/// default: tokens issued before it existed no longer parse (they are invalid, by design).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConnectPayload {
    pub url: String,
    pub insecure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_bundle: Option<String>,
    pub auth: ClusterAuthMode,
    /// How the typed account is verified; absent (the default) means `_security/_authenticate`.
    #[serde(default, skip_serializing_if = "AccountCheck::is_default")]
    pub check: AccountCheck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid cluster token")]
pub struct TokenError;

/// Signs and verifies [`ConnectPayload`]s.
pub struct TokenSigner {
    key: DerivedKey,
}

impl TokenSigner {
    pub fn new(master: &MasterKey) -> Self {
        Self {
            key: master.derive(CONTEXT),
        }
    }

    /// The token body (without the `m.` prefix).
    pub fn sign(&self, payload: &ConnectPayload) -> String {
        let mut raw = serde_json::to_vec(payload).unwrap_or_default();
        let mac = self.key.mac(&raw);
        raw.extend_from_slice(&mac);
        URL_SAFE_NO_PAD.encode(raw)
    }

    /// Verifies the MAC (constant time) and parses the payload.
    pub fn verify(&self, token: &str) -> Result<ConnectPayload, TokenError> {
        if token.len() > MAX_TOKEN_LEN {
            return Err(TokenError);
        }
        let raw = URL_SAFE_NO_PAD.decode(token).map_err(|_| TokenError)?;
        if raw.len() <= MAC_LEN {
            return Err(TokenError);
        }
        let (payload, mac) = raw.split_at(raw.len() - MAC_LEN);
        if !self.key.verify(payload, mac) {
            return Err(TokenError);
        }
        serde_json::from_slice(payload).map_err(|_| TokenError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signer(byte: u8) -> TokenSigner {
        TokenSigner::new(&MasterKey::from_bytes([byte; 32]))
    }

    fn payload() -> ConnectPayload {
        ConnectPayload {
            url: "https://es.example.com:9200".into(),
            insecure: true,
            ca_bundle: Some("corp".into()),
            auth: ClusterAuthMode::Basic,
            check: AccountCheck::Authenticate,
        }
    }

    #[test]
    fn roundtrip() {
        let s = signer(1);
        let token = s.sign(&payload());
        assert!(!token.contains('.') && !token.contains('/') && !token.contains('+'));
        assert_eq!(s.verify(&token).unwrap(), payload());
    }

    #[test]
    fn carries_no_credentials_fields() {
        let token = signer(1).sign(&payload());
        let raw = URL_SAFE_NO_PAD.decode(token).unwrap();
        let json = std::str::from_utf8(&raw[..raw.len() - MAC_LEN]).unwrap();
        assert_eq!(
            json,
            r#"{"url":"https://es.example.com:9200","insecure":true,"ca_bundle":"corp","auth":"basic"}"#
        );
    }

    #[test]
    fn the_mode_is_part_of_what_is_signed() {
        let s = signer(1);
        let basic = s.sign(&payload());
        let none = s.sign(&ConnectPayload {
            auth: ClusterAuthMode::None,
            ..payload()
        });
        assert_ne!(basic, none);
        assert_eq!(s.verify(&none).unwrap().auth, ClusterAuthMode::None);
        // Swapping the mode inside a signed payload breaks the MAC.
        let mut raw = URL_SAFE_NO_PAD.decode(&basic).unwrap();
        let json = String::from_utf8(raw[..raw.len() - MAC_LEN].to_vec()).unwrap();
        let forged = json.replace("\"basic\"", "\"none\"");
        assert_eq!(forged.len(), json.len() - 1);
        raw.splice(..raw.len() - MAC_LEN, forged.into_bytes());
        assert_eq!(s.verify(&URL_SAFE_NO_PAD.encode(&raw)), Err(TokenError));
    }

    #[test]
    fn tokens_from_before_the_mode_existed_are_invalid() {
        let s = signer(1);
        let mut raw =
            br#"{"url":"https://es.example.com:9200","insecure":true,"ca_bundle":"corp"}"#.to_vec();
        let mac = s.key.mac(&raw);
        raw.extend_from_slice(&mac);
        assert_eq!(s.verify(&URL_SAFE_NO_PAD.encode(raw)), Err(TokenError));
    }

    #[test]
    fn tampering_is_detected() {
        let s = signer(1);
        let token = s.sign(&payload());
        let mut raw = URL_SAFE_NO_PAD.decode(&token).unwrap();
        for i in [0, 10, raw.len() - 1] {
            raw[i] ^= 1;
            assert_eq!(s.verify(&URL_SAFE_NO_PAD.encode(&raw)), Err(TokenError));
            raw[i] ^= 1;
        }
        assert_eq!(s.verify(&token[..token.len() - 3]), Err(TokenError));
        assert_eq!(s.verify(""), Err(TokenError));
        assert_eq!(s.verify("not base64 !!"), Err(TokenError));
        assert_eq!(s.verify(&"A".repeat(MAX_TOKEN_LEN + 1)), Err(TokenError));
    }

    #[test]
    fn a_different_secret_does_not_verify() {
        let token = signer(1).sign(&payload());
        assert_eq!(signer(2).verify(&token), Err(TokenError));
    }

    #[test]
    fn signed_garbage_payload_is_rejected() {
        let s = signer(1);
        let mut raw = b"not json".to_vec();
        let mac = s.key.mac(&raw);
        raw.extend_from_slice(&mac);
        assert_eq!(s.verify(&URL_SAFE_NO_PAD.encode(raw)), Err(TokenError));
    }
}
