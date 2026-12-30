//! Signing keys of the mock identity provider, one per algorithm family.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{
    self, ECDSA_P256_SHA256_FIXED_SIGNING, ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair,
    Ed25519KeyPair, KeyPair, RsaKeyPair,
};
use serde_json::{Value, json};

/// A 2048-bit RSA key made for these tests only; it protects nothing.
const TEST_RSA_PKCS8_B64: &str = "MIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQCVpAvSIT4q6TLjpiwwoSXCW/6BV/nFaGOcYTctKMHkdX4UFk0cGgcACIZ3VMjPfjCLHZtwWAmDcZAtrmeglDUpKpegpOQoWKBUoNBVpznTQ7QYj/cTjCVSu31a0XFQKtHJKfKcYle5n3AEAC/ned0zjqxQTS2Yxb0AqEgpPdvAqE9IiPMOFdac9uwmfHgwrvWxlWVNcSR69AgFsz4W2Q5t2nSO0B4JzAdves3G2B91Z+XdQKNiCsN0tqMsLwu6BTIz8wl2I3/RqXCo0XbSQ40Buuu2QpArNVGP2/13NCGH1mG4mCFgB9OJnBqvNVw1yWH5S/w3TQz2p1slQOTwl+W3AgMBAAECggEALpCFMyawCzdU5B0eDCXhM5lf2YzwRtskgBGKU22m5DoheQu1hASfYAXHHhQOhu7MGUYly/BBSZtJk8V9Lq1f24cK9uzIqLtnbN475iNq7ZBYVvpZlsYaCSQZrmyVN66TaGc6vSonBTaVa1FJltzHlhcUDMrvYOZLWYyEI/1BSDI9yVIOngW3A5ihNqIJlrCY7Dd/WZUOEc/JxvjUtXW/gdJBZKaUjSqdGn18V/ZyOhXGF+Dvup9D7IJywGnw/LnVKlQsIJPtoEo2AJedg5VuHEp9E5CQblotIgPd+OIAXlU66Uoh6HHlbe4EBnziBvragZhSP+F/3EOz5BO3TxHu2QKBgQDMTNplHRHot8GlIg5ZIGhfwV0r6gbuTU5EGYCY+MqEX9Zf2t/bNt3w2wNxMp8iqzzifl5LISXTvJPxbbo7uVls6SkyQxDLC1eX9dx6J4ZaIXjkz7q7qdJzsd6dDfiFbEYxIlK0SZX2hmWMAqQ1XtaWggcoHlekmDa7loMj/HpyeQKBgQC7gjO0gnaIF70NolgQGpK5gN57V0VirJXfQOqzjLskyeZj6eKtFqOR8YVKkoSd9SF24BXy5+zBoJ558pFXKke8rcIr2P+I/kh6b0NqurULCUYO4jEWutvdi221HANmhvWYprpHmnejqPUk48a9iLnMSFEDXp/v+21dItPuGM+NrwKBgCr4HxcVPicMPxZUS2BDiLBbIxWRa1PDvqpkEsAZ075zycrvZhXdPGDkL50nYIESMwQQQBTdK++UwikNQxY8rapSf++qW2XZRNsZQv4OQhvC3oKBjmzaEwFyb7fosFSfqUO8TFjPAVOQgNsp0w/GmqudPZQajaR4v0pFJd/zwm1BAoGAHtBs0tNFy2OrS9xMAIl9Z0LITRiwbGDUWFYAu/T6pDcRx4WeHLfFtawtLW4aoSKxlymIMdzvSXqt0HiObfaix1z+tdn5VHgFTSmPuLBqJCAoBTYivwuCKkxJgSPTYzv2jFmJ705xLtILRz6vYGJhtjKELbuVKQj2lgGtNkmZgj0CgYAqJXZZqj8s3Egk+UgAEyj32vMs10JpnMrBAZjEjikufNljhKWWkjBIwyZTc7HkL9VexGIqChG25wX5Th4FSPwnvxXGyXWLDJlzY1bcBqzhXEh2LP8Xzvz62k/adyTZ2KydjDmzbE77uN1HbalY8QQK98NVkDRIhAT1gPtzQvx8Jw==";

/// The signature algorithm of the mock's ID tokens (the `alg` header value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigAlg {
    Rs256,
    Rs384,
    Rs512,
    Ps256,
    Ps384,
    Ps512,
    Es256,
    Es384,
    EdDsa,
}

impl SigAlg {
    pub const ALL: [SigAlg; 9] = [
        Self::Rs256,
        Self::Rs384,
        Self::Rs512,
        Self::Ps256,
        Self::Ps384,
        Self::Ps512,
        Self::Es256,
        Self::Es384,
        Self::EdDsa,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Rs256 => "RS256",
            Self::Rs384 => "RS384",
            Self::Rs512 => "RS512",
            Self::Ps256 => "PS256",
            Self::Ps384 => "PS384",
            Self::Ps512 => "PS512",
            Self::Es256 => "ES256",
            Self::Es384 => "ES384",
            Self::EdDsa => "EdDSA",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }
}

enum Pair {
    Rsa(RsaKeyPair),
    Ec(EcdsaKeyPair),
    Ed(Ed25519KeyPair),
}

/// One signing key with its `kid`.
pub struct SigningKey {
    pub kid: String,
    pub alg: SigAlg,
    pair: Pair,
}

impl SigningKey {
    /// A new key for `alg`. RSA algorithms share the embedded test key (generating RSA keys is
    /// not something `ring` does).
    pub fn new(kid: &str, alg: SigAlg) -> Self {
        let rng = SystemRandom::new();
        let pair = match alg {
            SigAlg::Rs256
            | SigAlg::Rs384
            | SigAlg::Rs512
            | SigAlg::Ps256
            | SigAlg::Ps384
            | SigAlg::Ps512 => {
                let der = STANDARD.decode(TEST_RSA_PKCS8_B64).expect("embedded key");
                Pair::Rsa(RsaKeyPair::from_pkcs8(&der).expect("embedded RSA key"))
            }
            SigAlg::Es256 => {
                let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
                    .expect("ec key");
                Pair::Ec(
                    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, doc.as_ref(), &rng)
                        .expect("ec key"),
                )
            }
            SigAlg::Es384 => {
                let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, &rng)
                    .expect("ec key");
                Pair::Ec(
                    EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, doc.as_ref(), &rng)
                        .expect("ec key"),
                )
            }
            SigAlg::EdDsa => {
                let doc = Ed25519KeyPair::generate_pkcs8(&rng).expect("ed key");
                Pair::Ed(Ed25519KeyPair::from_pkcs8(doc.as_ref()).expect("ed key"))
            }
        };
        Self {
            kid: kid.to_owned(),
            alg,
            pair,
        }
    }

    /// The public key as a JWK.
    pub fn jwk(&self) -> Value {
        let b64 = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
        match &self.pair {
            Pair::Rsa(pair) => {
                let public = ring::rsa::PublicKeyComponents::<Vec<u8>>::from(pair.public());
                json!({
                    "kty": "RSA", "use": "sig", "kid": self.kid, "alg": self.alg.name(),
                    "n": b64(&public.n),
                    "e": b64(&public.e),
                })
            }
            Pair::Ec(pair) => {
                let point = pair.public_key().as_ref();
                let half = (point.len() - 1) / 2;
                json!({
                    "kty": "EC", "use": "sig", "kid": self.kid, "alg": self.alg.name(),
                    "crv": if half == 32 { "P-256" } else { "P-384" },
                    "x": b64(&point[1..1 + half]),
                    "y": b64(&point[1 + half..]),
                })
            }
            Pair::Ed(pair) => json!({
                "kty": "OKP", "use": "sig", "kid": self.kid, "alg": "EdDSA", "crv": "Ed25519",
                "x": b64(pair.public_key().as_ref()),
            }),
        }
    }

    /// The signature of `message`.
    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        let rng = SystemRandom::new();
        match &self.pair {
            Pair::Rsa(pair) => {
                let padding: &'static dyn signature::RsaEncoding = match self.alg {
                    SigAlg::Rs256 => &signature::RSA_PKCS1_SHA256,
                    SigAlg::Rs384 => &signature::RSA_PKCS1_SHA384,
                    SigAlg::Rs512 => &signature::RSA_PKCS1_SHA512,
                    SigAlg::Ps256 => &signature::RSA_PSS_SHA256,
                    SigAlg::Ps384 => &signature::RSA_PSS_SHA384,
                    SigAlg::Ps512 => &signature::RSA_PSS_SHA512,
                    _ => unreachable!("not an RSA algorithm"),
                };
                let mut out = vec![0u8; pair.public().modulus_len()];
                pair.sign(padding, &rng, message, &mut out)
                    .expect("rsa sign");
                out
            }
            Pair::Ec(pair) => pair.sign(&rng, message).expect("ec sign").as_ref().to_vec(),
            Pair::Ed(pair) => pair.sign(message).as_ref().to_vec(),
        }
    }
}
