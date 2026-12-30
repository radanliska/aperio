//! Strict verification of an ID token (a JWS in compact form) against a JSON Web Key Set.
//!
//! Only asymmetric algorithms are accepted (RS256/384/512, PS256/384/512, ES256/384, EdDSA);
//! `none` and the HMAC family are refused, so a token cannot be "signed" with a public key as the
//! secret. The signature is verified with `ring`. Claim checks follow OpenID Connect Core 3.1.3.7:
//! `iss`, `aud` (and `azp` when it applies), `exp`, `nbf`, `iat` and the `nonce` of the sign-in.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{self, RsaPublicKeyComponents, UnparsedPublicKey, VerificationAlgorithm};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::error::{OidcError, OidcErrorCode};

/// Longest accepted ID token, in bytes.
pub const MAX_JWT_LEN: usize = 64 * 1024;

/// The signature algorithms an ID token may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alg {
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

/// The key type a signature algorithm needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Rsa,
    Ec(&'static str),
    Okp,
}

impl Alg {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "RS256" => Self::Rs256,
            "RS384" => Self::Rs384,
            "RS512" => Self::Rs512,
            "PS256" => Self::Ps256,
            "PS384" => Self::Ps384,
            "PS512" => Self::Ps512,
            "ES256" => Self::Es256,
            "ES384" => Self::Es384,
            "EdDSA" => Self::EdDsa,
            _ => return None,
        })
    }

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

    fn family(self) -> Family {
        match self {
            Self::Rs256 | Self::Rs384 | Self::Rs512 | Self::Ps256 | Self::Ps384 | Self::Ps512 => {
                Family::Rsa
            }
            Self::Es256 => Family::Ec("P-256"),
            Self::Es384 => Family::Ec("P-384"),
            Self::EdDsa => Family::Okp,
        }
    }
}

#[derive(Deserialize)]
struct RawJwk {
    kty: Option<String>,
    kid: Option<String>,
    alg: Option<String>,
    #[serde(rename = "use")]
    use_: Option<String>,
    n: Option<String>,
    e: Option<String>,
    crv: Option<String>,
    x: Option<String>,
    y: Option<String>,
}

/// A public key of the provider.
#[derive(Debug, Clone)]
pub struct Jwk {
    kid: Option<String>,
    alg: Option<String>,
    key: KeyMaterial,
}

#[derive(Debug, Clone)]
enum KeyMaterial {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    Ec { crv: &'static str, point: Vec<u8> },
    Ed25519 { x: Vec<u8> },
}

fn b64(value: &Option<String>) -> Option<Vec<u8>> {
    let bytes = URL_SAFE_NO_PAD
        .decode(value.as_deref()?.trim_end_matches('='))
        .ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

fn strip_leading_zeros(mut bytes: Vec<u8>) -> Vec<u8> {
    let zeros = bytes.iter().take_while(|b| **b == 0).count();
    bytes.drain(..zeros);
    bytes
}

impl Jwk {
    fn from_raw(raw: RawJwk) -> Option<Self> {
        // A key meant for encryption is not a signing key.
        if raw.use_.as_deref().is_some_and(|u| u != "sig") {
            return None;
        }
        let key = match raw.kty.as_deref()? {
            "RSA" => KeyMaterial::Rsa {
                n: strip_leading_zeros(b64(&raw.n)?),
                e: strip_leading_zeros(b64(&raw.e)?),
            },
            "EC" => {
                let (crv, len) = match raw.crv.as_deref()? {
                    "P-256" => ("P-256", 32),
                    "P-384" => ("P-384", 48),
                    _ => return None,
                };
                let (x, y) = (b64(&raw.x)?, b64(&raw.y)?);
                if x.len() != len || y.len() != len {
                    return None;
                }
                let mut point = Vec::with_capacity(1 + 2 * len);
                point.push(0x04);
                point.extend_from_slice(&x);
                point.extend_from_slice(&y);
                KeyMaterial::Ec { crv, point }
            }
            "OKP" => {
                if raw.crv.as_deref()? != "Ed25519" {
                    return None;
                }
                let x = b64(&raw.x)?;
                if x.len() != 32 {
                    return None;
                }
                KeyMaterial::Ed25519 { x }
            }
            _ => return None,
        };
        Some(Self {
            kid: raw.kid,
            alg: raw.alg,
            key,
        })
    }

    fn fits(&self, alg: Alg) -> bool {
        if self.alg.as_deref().is_some_and(|a| a != alg.name()) {
            return false;
        }
        matches!(
            (&self.key, alg.family()),
            (KeyMaterial::Rsa { .. }, Family::Rsa) | (KeyMaterial::Ed25519 { .. }, Family::Okp)
        ) || matches!(
            (&self.key, alg.family()),
            (KeyMaterial::Ec { crv, .. }, Family::Ec(want)) if *crv == want
        )
    }

    fn verifies(&self, alg: Alg, message: &[u8], signature: &[u8]) -> bool {
        match &self.key {
            KeyMaterial::Rsa { n, e } => {
                let params: &signature::RsaParameters = match alg {
                    Alg::Rs256 => &signature::RSA_PKCS1_2048_8192_SHA256,
                    Alg::Rs384 => &signature::RSA_PKCS1_2048_8192_SHA384,
                    Alg::Rs512 => &signature::RSA_PKCS1_2048_8192_SHA512,
                    Alg::Ps256 => &signature::RSA_PSS_2048_8192_SHA256,
                    Alg::Ps384 => &signature::RSA_PSS_2048_8192_SHA384,
                    Alg::Ps512 => &signature::RSA_PSS_2048_8192_SHA512,
                    _ => return false,
                };
                RsaPublicKeyComponents {
                    n: n.as_slice(),
                    e: e.as_slice(),
                }
                .verify(params, message, signature)
                .is_ok()
            }
            KeyMaterial::Ec { point, .. } => {
                let alg: &dyn VerificationAlgorithm = match alg {
                    Alg::Es256 => &signature::ECDSA_P256_SHA256_FIXED,
                    Alg::Es384 => &signature::ECDSA_P384_SHA384_FIXED,
                    _ => return false,
                };
                UnparsedPublicKey::new(alg, point)
                    .verify(message, signature)
                    .is_ok()
            }
            KeyMaterial::Ed25519 { x } => {
                if alg != Alg::EdDsa {
                    return false;
                }
                UnparsedPublicKey::new(&signature::ED25519, x)
                    .verify(message, signature)
                    .is_ok()
            }
        }
    }
}

/// The parsed `jwks_uri` document. Keys it cannot use (other key types, encryption keys, malformed
/// ones) are skipped.
#[derive(Debug, Clone, Default)]
pub struct JwkSet {
    keys: Vec<Jwk>,
}

impl JwkSet {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Doc {
            keys: Vec<Value>,
        }
        let doc: Doc =
            serde_json::from_slice(bytes).map_err(|_| "not a JSON Web Key Set".to_owned())?;
        let keys: Vec<Jwk> = doc
            .keys
            .into_iter()
            .filter_map(|v| serde_json::from_value::<RawJwk>(v).ok())
            .filter_map(Jwk::from_raw)
            .collect();
        if keys.is_empty() {
            return Err("the key set holds no usable signing key".to_owned());
        }
        Ok(Self { keys })
    }

    /// The keys that may have signed a token with this header: the one with the token's `kid`
    /// when it has one, else every key of the right type.
    pub fn candidates(&self, kid: Option<&str>, alg: Alg) -> Vec<&Jwk> {
        self.keys
            .iter()
            .filter(|k| k.fits(alg))
            .filter(|k| match kid {
                Some(kid) => k.kid.as_deref() == Some(kid),
                None => true,
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// A token split into its parts; the signature is not verified yet.
#[derive(Debug)]
pub struct Token {
    pub alg: Alg,
    pub kid: Option<String>,
    signing_input: String,
    signature: Vec<u8>,
    pub claims: Map<String, Value>,
}

fn invalid(detail: &str) -> OidcError {
    OidcError::new(OidcErrorCode::InvalidToken, detail)
}

impl Token {
    /// Splits and decodes `token`. Refuses an algorithm that is not allowed (`none`, HMAC, ...).
    pub fn parse(token: &str) -> Result<Self, OidcError> {
        if token.len() > MAX_JWT_LEN {
            return Err(invalid("the ID token is too long"));
        }
        let mut parts = token.split('.');
        let (Some(header_part), Some(payload), Some(sig), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid("the ID token is not three dot-separated parts"));
        };
        let decode = |part: &str| {
            URL_SAFE_NO_PAD
                .decode(part)
                .map_err(|_| invalid("the ID token is not base64url"))
        };
        let header: Map<String, Value> = serde_json::from_slice(&decode(header_part)?)
            .map_err(|_| invalid("the ID token header is not a JSON object"))?;
        if header.contains_key("crit") {
            return Err(invalid("the ID token uses critical header extensions"));
        }
        let alg_name = header
            .get("alg")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("the ID token header has no alg"))?;
        let alg = Alg::parse(alg_name).ok_or_else(|| {
            invalid(&format!(
                "the ID token algorithm {:?} is not accepted",
                alg_name.chars().take(16).collect::<String>()
            ))
        })?;
        let kid = header.get("kid").and_then(Value::as_str).map(str::to_owned);
        let claims: Map<String, Value> = serde_json::from_slice(&decode(payload)?)
            .map_err(|_| invalid("the ID token payload is not a JSON object"))?;
        let signature = decode(sig)?;
        Ok(Self {
            alg,
            kid,
            signing_input: token[..header_part.len() + 1 + payload.len()].to_owned(),
            signature,
            claims,
        })
    }

    /// True when `key` produced the signature of this token.
    pub fn verified_by(&self, key: &Jwk) -> bool {
        key.verifies(self.alg, self.signing_input.as_bytes(), &self.signature)
    }
}

/// What a valid token has to say.
pub struct Expect<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub nonce: &'a str,
    /// Unix seconds.
    pub now: u64,
    pub skew: u64,
}

fn seconds(claims: &Map<String, Value>, name: &str) -> Result<Option<u64>, OidcError> {
    match claims.get(name) {
        None => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
            .map(Some)
            .ok_or_else(|| invalid(&format!("claim {name} is not a valid time"))),
        Some(_) => Err(invalid(&format!("claim {name} is not a number"))),
    }
}

fn same(a: &str, b: &str) -> bool {
    super::ct_eq(a.as_bytes(), b.as_bytes())
}

/// Checks the claims of a token whose signature has been verified.
pub fn check_claims(claims: &Map<String, Value>, expect: &Expect<'_>) -> Result<(), OidcError> {
    let iss = claims
        .get("iss")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("the ID token has no iss claim"))?;
    if iss != expect.issuer {
        return Err(OidcError::new(
            OidcErrorCode::IssuerMismatch,
            format!(
                "the ID token iss is {iss:?} but auth.oidc.issuer is {:?}",
                expect.issuer
            ),
        ));
    }
    let audiences: Vec<&str> = match claims.get("aud") {
        Some(Value::String(one)) => vec![one.as_str()],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => return Err(invalid("the ID token has no aud claim")),
    };
    if !audiences.contains(&expect.client_id) {
        return Err(OidcError::new(
            OidcErrorCode::AudienceMismatch,
            "the ID token aud does not contain the client id",
        ));
    }
    match claims.get("azp") {
        Some(Value::String(azp)) if azp != expect.client_id => {
            return Err(OidcError::new(
                OidcErrorCode::AudienceMismatch,
                "the ID token azp is another client",
            ));
        }
        Some(Value::String(_)) => {}
        Some(_) => return Err(invalid("claim azp is not a string")),
        None if audiences.len() > 1 => {
            return Err(OidcError::new(
                OidcErrorCode::AudienceMismatch,
                "the ID token has several audiences but no azp",
            ));
        }
        None => {}
    }
    match claims.get("sub") {
        Some(Value::String(sub)) if !sub.is_empty() => {}
        _ => return Err(invalid("the ID token has no sub claim")),
    }
    let exp = seconds(claims, "exp")?.ok_or_else(|| invalid("the ID token has no exp claim"))?;
    if expect.now >= exp.saturating_add(expect.skew) {
        return Err(OidcError::new(
            OidcErrorCode::ExpiredToken,
            format!("the ID token expired {} s ago", expect.now - exp),
        ));
    }
    for name in ["nbf", "iat"] {
        if let Some(at) = seconds(claims, name)?
            && at > expect.now.saturating_add(expect.skew)
        {
            return Err(OidcError::new(
                OidcErrorCode::ClockSkew,
                format!("the ID token {name} is {} s in the future", at - expect.now),
            ));
        }
    }
    match claims.get("nonce").and_then(Value::as_str) {
        Some(nonce) if same(nonce, expect.nonce) => Ok(()),
        _ => Err(OidcError::new(
            OidcErrorCode::NonceMismatch,
            "the ID token nonce is missing or not the one of this sign-in",
        )),
    }
}

/// The text of a claim, which may be nested (`a.b` walks into the object `a`); an exact member
/// name wins over the dotted reading.
pub fn claim<'a>(claims: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    if let Some(value) = claims.get(path) {
        return Some(value);
    }
    let mut parts = path.split('.');
    let mut current = claims.get(parts.next()?)?;
    for part in parts {
        current = current.as_object()?.get(part)?;
    }
    Some(current)
}

/// The groups listed in a claim: an array of strings, or one string.
pub fn groups(claims: &Map<String, Value>, path: &str) -> Option<Vec<String>> {
    match claim(claims, path)? {
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        ),
        Value::String(one) => Some(vec![one.clone()]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn expect() -> Expect<'static> {
        Expect {
            issuer: "https://idp",
            client_id: "aperio",
            nonce: "n-1",
            now: 1_000,
            skew: 60,
        }
    }

    fn good() -> Value {
        json!({"iss":"https://idp","aud":"aperio","sub":"u1","exp":1_300,"iat":990,"nonce":"n-1"})
    }

    fn code_of(claims: Value) -> OidcErrorCode {
        check_claims(&map(claims), &expect()).unwrap_err().code
    }

    #[test]
    fn accepts_a_good_token_and_the_array_forms() {
        check_claims(&map(good()), &expect()).unwrap();
        let mut c = good();
        c["aud"] = json!(["other", "aperio"]);
        c["azp"] = json!("aperio");
        check_claims(&map(c), &expect()).unwrap();
        let mut c = good();
        c["aud"] = json!(["aperio"]);
        check_claims(&map(c), &expect()).unwrap();
    }

    #[test]
    fn each_claim_failure_has_its_code() {
        let mut c = good();
        c["iss"] = json!("https://evil");
        assert_eq!(code_of(c), OidcErrorCode::IssuerMismatch);
        let mut c = good();
        c["aud"] = json!("someone-else");
        assert_eq!(code_of(c), OidcErrorCode::AudienceMismatch);
        let mut c = good();
        c["aud"] = json!(["aperio", "other"]);
        assert_eq!(code_of(c), OidcErrorCode::AudienceMismatch, "no azp");
        let mut c = good();
        c["azp"] = json!("someone-else");
        assert_eq!(code_of(c), OidcErrorCode::AudienceMismatch);
        let mut c = good();
        c["exp"] = json!(900);
        assert_eq!(code_of(c), OidcErrorCode::ExpiredToken);
        let mut c = good();
        c["nbf"] = json!(2_000);
        assert_eq!(code_of(c), OidcErrorCode::ClockSkew);
        let mut c = good();
        c["iat"] = json!(2_000);
        assert_eq!(code_of(c), OidcErrorCode::ClockSkew);
        let mut c = good();
        c["nonce"] = json!("other");
        assert_eq!(code_of(c), OidcErrorCode::NonceMismatch);
        let mut c = good();
        c.as_object_mut().unwrap().remove("nonce");
        assert_eq!(code_of(c), OidcErrorCode::NonceMismatch);
        for missing in ["sub", "exp", "iss", "aud"] {
            let mut c = good();
            c.as_object_mut().unwrap().remove(missing);
            assert_eq!(code_of(c), OidcErrorCode::InvalidToken, "{missing}");
        }
        let mut c = good();
        c["exp"] = json!("soon");
        assert_eq!(code_of(c), OidcErrorCode::InvalidToken);
    }

    #[test]
    fn the_skew_applies_to_exp_nbf_and_iat() {
        let mut c = good();
        c["exp"] = json!(950); // expired 50 s ago, inside the 60 s allowance
        c["nbf"] = json!(1_050);
        c["iat"] = json!(1_059);
        check_claims(&map(c), &expect()).unwrap();
    }

    #[test]
    fn algorithms_other_than_the_allowed_ones_are_refused() {
        let enc = |v: Value| URL_SAFE_NO_PAD.encode(serde_json::to_vec(&v).unwrap());
        for alg in ["none", "HS256", "HS512", "RS1", ""] {
            let token = format!("{}.{}.", enc(json!({"alg": alg})), enc(good()));
            let err = Token::parse(&token).unwrap_err();
            assert_eq!(err.code, OidcErrorCode::InvalidToken, "{alg}");
        }
        for bad in ["", "a.b", "a.b.c.d", "!!.!!.!!"] {
            assert_eq!(
                Token::parse(bad).unwrap_err().code,
                OidcErrorCode::InvalidToken,
                "{bad}"
            );
        }
        let crit = format!(
            "{}.{}.AA",
            enc(json!({"alg":"RS256","crit":["x"]})),
            enc(good())
        );
        assert!(Token::parse(&crit).is_err());
        let huge = "a".repeat(MAX_JWT_LEN + 1);
        assert!(Token::parse(&huge).is_err());
    }

    #[test]
    fn claim_lookup_reads_nested_and_dotted_names() {
        let c = map(json!({
            "groups": ["a", "b"],
            "realm_access": {"roles": ["r1"]},
            "https://x.example/groups": "solo",
            "one": "g"
        }));
        assert_eq!(groups(&c, "groups").unwrap(), ["a", "b"]);
        assert_eq!(groups(&c, "realm_access.roles").unwrap(), ["r1"]);
        assert_eq!(groups(&c, "https://x.example/groups").unwrap(), ["solo"]);
        assert_eq!(groups(&c, "one").unwrap(), ["g"]);
        assert!(groups(&c, "missing").is_none());
        assert!(groups(&map(json!({"groups": 5})), "groups").is_none());
    }

    #[test]
    fn a_key_set_skips_what_it_cannot_use() {
        let set = JwkSet::parse(
            json!({"keys":[
                {"kty":"oct","k":"AAAA"},
                {"kty":"RSA","use":"enc","n":"AQAB","e":"AQAB"},
                {"kty":"EC","crv":"P-521","x":"AA","y":"AA"},
                {"kty":"RSA","kid":"k1","n":"AQAB","e":"AQAB"}
            ]})
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(set.len(), 1);
        assert_eq!(set.candidates(Some("k1"), Alg::Rs256).len(), 1);
        assert!(set.candidates(Some("other"), Alg::Rs256).is_empty());
        assert!(set.candidates(Some("k1"), Alg::Es256).is_empty());
        assert!(JwkSet::parse(b"{}").is_err());
        assert!(JwkSet::parse(br#"{"keys":[]}"#).is_err());
    }
}
