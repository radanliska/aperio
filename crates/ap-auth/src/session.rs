//! Stateless encrypted session cookie (see `docs/ARCHITECTURE.md` chapter 4).
//!
//! The cookie carries the username and the password (the credential later sent to
//! Elasticsearch as basic auth) encrypted with XChaCha20-Poly1305 under a server-only key, so
//! any replica holding the same key can serve any request. The wire format is
//! `base64url_nopad(nonce[24] || ciphertext || tag[16])` with the purpose and version string
//! [`AAD`] as associated data.
//!
//! A cookie can also be bound to a scope, for the per-cluster cookie of a cluster that has its own
//! credentials: [`SessionCodec::encode_scoped`] adds the scope (the cluster's path segment) to the
//! associated data, so a cookie made for one cluster does not decrypt for another, and an app
//! session cookie never decrypts as a cluster cookie or the other way round.
//!
//! The cookie of a browser tab (`ap_t_<tab id>`) is bound to the tab id through the associated
//! data ([`SessionCodec::encode_tab`]) and carries a fingerprint of the cluster inside the
//! ciphertext, so it can be told "valid, but for another cluster" apart from "corrupt".
//!
//! The idle timeout is sliding: the server re-issues the cookie (see
//! [`SessionCodec::needs_refresh`]) when `last` gets old. All time-dependent functions take
//! `now` (unix seconds) so tests are deterministic; use [`unix_now`] in production code.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use chacha20poly1305::aead::{Aead, Generate, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac as _};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

/// Default cookie name.
pub const COOKIE_NAME: &str = "ap_session";
/// Prefix of the per-cluster cookie names of earlier releases (see [`cluster_cookie_name`]).
pub const CLUSTER_COOKIE_PREFIX: &str = "ap_c_";
/// Prefix of the per-tab cookie names (see [`tab_cookie_name`]).
pub const TAB_COOKIE_PREFIX: &str = "ap_t_";
/// Shortest and longest accepted tab id, in characters.
pub const TAB_ID_MIN_LEN: usize = 16;
pub const TAB_ID_MAX_LEN: usize = 64;
/// How many tab cookies a browser may keep besides the one being issued ([`tab_cookies_to_expire`]).
pub const MAX_TAB_COOKIES: usize = 15;
/// Environment variable holding the base64-encoded session key.
pub const KEY_ENV_VAR: &str = "APERIO_SESSION_KEY";
/// Associated data: binds ciphertexts to this purpose and format version.
const AAD: &[u8] = b"aperio-session-v1";
/// Associated data of scoped cookies: this, then the scope. It never equals [`AAD`], so an
/// unscoped cookie is not a scoped one for any scope.
const SCOPED_AAD_PREFIX: &[u8] = b"aperio-session-v1/cluster/";
/// Associated data of tab cookies: this, then the tab id. Distinct from [`AAD`] and from
/// [`SCOPED_AAD_PREFIX`], so the three kinds of cookie never decrypt as one another.
const TAB_AAD_PREFIX: &[u8] = b"aperio-session-v1/tab/";
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
/// Maximum accepted password length in bytes.
pub const MAX_PASSWORD_LEN: usize = 1024;
/// Maximum accepted username length in bytes.
pub const MAX_USERNAME_LEN: usize = 256;
/// Maximum length of an encoded cookie value. Longer input is rejected before any decoding.
pub const MAX_COOKIE_VALUE_LEN: usize = 4096;
/// How far in the future `iat` may be (clock skew between replicas).
const MAX_CLOCK_SKEW_SECS: u64 = 300;
/// A limit at or above this (100 years) means "never" (`session.idle_timeout = "never"`).
pub const NEVER_THRESHOLD: Duration = Duration::from_secs(100 * 365 * 86_400);
/// Longest `Max-Age` ever written into a cookie (10 years). Browsers cap it lower anyway; the cap
/// keeps the header sane for a `never` limit.
pub const MAX_COOKIE_MAX_AGE: Duration = Duration::from_secs(10 * 365 * 86_400);

/// Why a session could not be created, encoded, or decoded.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// Garbage, tampered, wrong key, oversized, or malformed content.
    #[error("invalid session")]
    Invalid,
    /// The absolute lifetime (`iat + max_age`) has passed.
    #[error("session expired")]
    Expired,
    /// The idle timeout (`last + idle_timeout`) has passed.
    #[error("session idle timeout")]
    IdleTimeout,
    /// Username or password too long to fit in a cookie.
    #[error("credentials too long for a session cookie")]
    TooLarge,
    /// The session key is missing or malformed.
    #[error("session key error: {0}")]
    Key(String),
}

/// Current time as unix seconds.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 32 random bytes used to encrypt cookies. Zeroized on drop; Debug is redacted.
///
/// The server secret is one value: besides encrypting the cookie it is the root of the keys of
/// other purposes (connection tokens, cache keys), which are obtained with
/// [`SessionKey::derive`] and never expose the secret itself.
#[derive(Clone)]
pub struct SessionKey([u8; KEY_LEN]);

impl SessionKey {
    /// Wraps raw key bytes.
    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// An independent 32-byte key for one purpose: `HMAC-SHA256(key, context)`. Use a distinct,
    /// versioned context string per purpose (for example `aperio-connect-token-v1`); the
    /// result is stable for a given key and context, and reveals nothing about the key.
    pub fn derive(&self, context: &str) -> Zeroizing<[u8; KEY_LEN]> {
        // HMAC accepts keys of any length, so this cannot fail.
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&self.0)
            .expect("HMAC accepts any key size");
        mac.update(context.as_bytes());
        Zeroizing::new(mac.finalize().into_bytes().into())
    }

    /// Generates a fresh random key from the OS RNG.
    pub fn generate() -> Self {
        let key = Key::generate();
        let mut bytes = [0u8; KEY_LEN];
        bytes.copy_from_slice(&key);
        Self(bytes)
    }

    /// Loads the key. Precedence: environment variable `APERIO_SESSION_KEY` (base64),
    /// then `config_key_file` (base64 text, or exactly 32 raw bytes), else a random key is
    /// generated and a warning is logged because sessions then do not survive restarts and
    /// do not work across replicas. A key that is configured but malformed is an error, never
    /// silently replaced.
    pub fn load(config_key_file: Option<&str>) -> Result<Self, SessionError> {
        let env = std::env::var(KEY_ENV_VAR).ok();
        Self::load_from(env.as_deref(), config_key_file)
    }

    /// Like [`SessionKey::load`] with the environment value passed in (for tests).
    pub fn load_from(
        env_value: Option<&str>,
        key_file: Option<&str>,
    ) -> Result<Self, SessionError> {
        if let Some(value) = env_value.filter(|v| !v.trim().is_empty()) {
            return Self::from_base64(value)
                .map_err(|e| SessionError::Key(format!("{KEY_ENV_VAR}: {e}")));
        }
        if let Some(path) = key_file.filter(|p| !p.is_empty()) {
            let bytes = Zeroizing::new(
                std::fs::read(path)
                    .map_err(|e| SessionError::Key(format!("cannot read key file {path}: {e}")))?,
            );
            if bytes.len() == KEY_LEN {
                let mut key = [0u8; KEY_LEN];
                key.copy_from_slice(&bytes);
                return Ok(Self(key));
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| {
                SessionError::Key(format!(
                    "key file {path} is neither {KEY_LEN} raw bytes nor base64 text"
                ))
            })?;
            return Self::from_base64(text)
                .map_err(|e| SessionError::Key(format!("key file {path}: {e}")));
        }
        tracing::warn!(
            "no session key configured: using a random key; sessions end at restart and \
             replicas will not share them (set {KEY_ENV_VAR} or server.session_key_file)"
        );
        Ok(Self::generate())
    }

    fn from_base64(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let decoded = [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD]
            .iter()
            .find_map(|engine| engine.decode(text).ok())
            .map(Zeroizing::new)
            .ok_or_else(|| "not valid base64".to_string())?;
        let key: [u8; KEY_LEN] = decoded
            .as_slice()
            .try_into()
            .map_err(|_| format!("key must decode to {KEY_LEN} bytes, got {}", decoded.len()))?;
        Ok(Self(key))
    }
}

impl Drop for SessionKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for SessionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKey(<redacted>)")
    }
}

/// The decrypted content of a session cookie. The password is zeroized on drop and hidden
/// from `Debug`.
#[derive(Clone)]
pub struct Session {
    username: String,
    password: Zeroizing<String>,
    issued_at: u64,
    last_activity: u64,
}

impl Session {
    /// A new session issued at `now` (unix seconds).
    pub fn new(username: impl Into<String>, password: impl Into<String>, now: u64) -> Self {
        Self {
            username: username.into(),
            password: Zeroizing::new(password.into()),
            issued_at: now,
            last_activity: now,
        }
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    /// The password, to be used as the ES basic-auth credential. Never log it.
    pub fn password(&self) -> &str {
        &self.password
    }

    /// Unix seconds when the session was created (login time).
    pub fn issued_at(&self) -> u64 {
        self.issued_at
    }

    /// Unix seconds of the last cookie refresh.
    pub fn last_activity(&self) -> u64 {
        self.last_activity
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("issued_at", &self.issued_at)
            .field("last_activity", &self.last_activity)
            .finish()
    }
}

/// Serialized form. Compact keys keep the cookie small.
#[derive(Serialize, Deserialize)]
struct Wire {
    u: String,
    p: String,
    iat: u64,
    last: u64,
    /// Fingerprint of the cluster a tab cookie is for ([`cluster_fingerprint`]); absent in the
    /// other kinds of cookie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    c: Option<String>,
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.p.zeroize();
    }
}

/// Encrypts and decrypts [`Session`]s and enforces the lifetime limits.
pub struct SessionCodec {
    cipher: XChaCha20Poly1305,
    idle_timeout: Duration,
    max_age: Duration,
}

impl std::fmt::Debug for SessionCodec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionCodec")
            .field("idle_timeout", &self.idle_timeout)
            .field("max_age", &self.max_age)
            .finish_non_exhaustive()
    }
}

impl SessionCodec {
    pub fn new(key: SessionKey, idle_timeout: Duration, max_age: Duration) -> Self {
        Self {
            cipher: XChaCha20Poly1305::new(&Key::from(key.0)),
            idle_timeout,
            max_age,
        }
    }

    /// Encrypts a session into a URL-safe base64 cookie value (no padding). Fails with
    /// [`SessionError::TooLarge`] when the username or password is over the limits or the
    /// result would exceed [`MAX_COOKIE_VALUE_LEN`].
    pub fn encode(&self, session: &Session) -> Result<String, SessionError> {
        self.encode_with_aad(session, AAD, None)
    }

    /// Like [`SessionCodec::encode`], but the ciphertext is bound to `scope` (for the cluster
    /// cookie: the cluster's `{c}` path segment): only [`SessionCodec::decode_scoped`] with the
    /// same scope accepts it.
    pub fn encode_scoped(&self, session: &Session, scope: &str) -> Result<String, SessionError> {
        self.encode_with_aad(session, &scoped_aad(scope), None)
    }

    /// Like [`SessionCodec::encode`] for the cookie of one browser tab: the ciphertext is bound to
    /// the tab id (associated data) and names the cluster it is for inside the ciphertext, so
    /// [`SessionCodec::decode_tab`] under another tab id fails, and the cluster cannot be changed
    /// without the key.
    pub fn encode_tab(
        &self,
        session: &Session,
        cluster: &str,
        tab: &TabId,
    ) -> Result<String, SessionError> {
        self.encode_with_aad(session, &tab_aad(tab), Some(cluster_fingerprint(cluster)))
    }

    fn encode_with_aad(
        &self,
        session: &Session,
        aad: &[u8],
        cluster: Option<String>,
    ) -> Result<String, SessionError> {
        if session.username.len() > MAX_USERNAME_LEN || session.password.len() > MAX_PASSWORD_LEN {
            return Err(SessionError::TooLarge);
        }
        let wire = Wire {
            u: session.username.clone(),
            p: session.password.to_string(),
            iat: session.issued_at,
            last: session.last_activity,
            c: cluster,
        };
        let plaintext =
            Zeroizing::new(serde_json::to_vec(&wire).map_err(|_| SessionError::Invalid)?);
        let nonce = XNonce::generate();
        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: &plaintext,
                    aad,
                },
            )
            .map_err(|_| SessionError::Invalid)?;
        let mut raw = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        raw.extend_from_slice(&nonce);
        raw.extend_from_slice(&ciphertext);
        let encoded = URL_SAFE_NO_PAD.encode(raw);
        if encoded.len() > MAX_COOKIE_VALUE_LEN {
            return Err(SessionError::TooLarge);
        }
        Ok(encoded)
    }

    /// Decrypts and validates a cookie value at time `now` (unix seconds). Tampered, garbage,
    /// oversized, or wrong-key input gives [`SessionError::Invalid`]; a passed absolute
    /// lifetime gives [`SessionError::Expired`]; a passed idle timeout gives
    /// [`SessionError::IdleTimeout`].
    pub fn decode(&self, value: &str, now: u64) -> Result<Session, SessionError> {
        self.decode_with_aad(value, now, AAD)
    }

    /// Like [`SessionCodec::decode`], but a rejection also carries the age in seconds the cookie
    /// had (since login for [`SessionError::Expired`], since the last activity for
    /// [`SessionError::IdleTimeout`]; `None` for [`SessionError::Invalid`]). Meant for logging the
    /// reason of a logout; it never exposes the cookie content.
    pub fn decode_explained(
        &self,
        value: &str,
        now: u64,
    ) -> Result<Session, (SessionError, Option<u64>)> {
        self.decode_inner(value, now, AAD)
            .map(|(session, _)| session)
    }

    /// Like [`SessionCodec::decode`] for a cookie made by [`SessionCodec::encode_scoped`] with
    /// the same `scope`; any other scope, and an unscoped cookie, is [`SessionError::Invalid`].
    pub fn decode_scoped(
        &self,
        value: &str,
        now: u64,
        scope: &str,
    ) -> Result<Session, SessionError> {
        self.decode_with_aad(value, now, &scoped_aad(scope))
    }

    /// Like [`SessionCodec::decode`] for a cookie made by [`SessionCodec::encode_tab`] under the
    /// same tab id. A cookie of another tab id (also one copied by hand to this tab's cookie
    /// name), an app or cluster cookie, garbage, and a tab cookie without a cluster are
    /// [`SessionError::Invalid`]. Which cluster the cookie is for is [`TabCookie::is_for`]: the
    /// caller decides what a cookie of another cluster means.
    pub fn decode_tab(
        &self,
        value: &str,
        now: u64,
        tab: &TabId,
    ) -> Result<TabCookie, SessionError> {
        let (session, cluster) = self
            .decode_inner(value, now, &tab_aad(tab))
            .map_err(|(e, _)| e)?;
        let cluster = cluster.ok_or(SessionError::Invalid)?;
        Ok(TabCookie { session, cluster })
    }

    fn decode_with_aad(&self, value: &str, now: u64, aad: &[u8]) -> Result<Session, SessionError> {
        self.decode_inner(value, now, aad)
            .map(|(session, _)| session)
            .map_err(|(e, _)| e)
    }

    fn decode_inner(
        &self,
        value: &str,
        now: u64,
        aad: &[u8],
    ) -> Result<(Session, Option<String>), (SessionError, Option<u64>)> {
        fn invalid() -> (SessionError, Option<u64>) {
            (SessionError::Invalid, None)
        }
        if value.len() > MAX_COOKIE_VALUE_LEN {
            return Err(invalid());
        }
        let raw = URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid())?;
        if raw.len() < NONCE_LEN + TAG_LEN {
            return Err(invalid());
        }
        let (nonce, ciphertext) = raw.split_at(NONCE_LEN);
        let plaintext = Zeroizing::new(
            self.cipher
                .decrypt(
                    &XNonce::try_from(nonce).map_err(|_| invalid())?,
                    Payload {
                        msg: ciphertext,
                        aad,
                    },
                )
                .map_err(|_| invalid())?,
        );
        let mut wire: Wire = serde_json::from_slice(&plaintext).map_err(|_| invalid())?;
        if wire.iat > now.saturating_add(MAX_CLOCK_SKEW_SECS) {
            return Err(invalid());
        }
        if now >= wire.iat.saturating_add(self.max_age.as_secs()) {
            return Err((SessionError::Expired, Some(now.saturating_sub(wire.iat))));
        }
        if now >= wire.last.saturating_add(self.idle_timeout.as_secs()) {
            return Err((
                SessionError::IdleTimeout,
                Some(now.saturating_sub(wire.last)),
            ));
        }
        let cluster = wire.c.take();
        Ok((
            Session {
                username: std::mem::take(&mut wire.u),
                password: Zeroizing::new(std::mem::take(&mut wire.p)),
                issued_at: wire.iat,
                last_activity: wire.last,
            },
            cluster,
        ))
    }

    /// A copy of `session` with `last` set to `now` (never moving backwards).
    pub fn touch(&self, session: &Session, now: u64) -> Session {
        let mut touched = session.clone();
        touched.last_activity = now.max(session.last_activity);
        touched
    }

    /// True when the cookie should be re-issued: `last` is older than a quarter of the idle
    /// timeout. This keeps the sliding window alive without a `Set-Cookie` on every request.
    pub fn needs_refresh(&self, session: &Session, now: u64) -> bool {
        if self.idle_is_never() {
            return false;
        }
        now.saturating_sub(session.last_activity) > self.idle_timeout.as_secs() / 4
    }

    /// Time left until the absolute lifetime ends; use it as the cookie `Max-Age` when
    /// re-issuing so the browser drops the cookie no later than the server would.
    pub fn remaining_lifetime(&self, session: &Session, now: u64) -> Duration {
        let end = session.issued_at.saturating_add(self.max_age.as_secs());
        Duration::from_secs(end.saturating_sub(now))
    }

    pub fn idle_timeout(&self) -> Duration {
        self.idle_timeout
    }

    /// True when the idle timeout is "never" (no idle check, no sliding refresh).
    pub fn idle_is_never(&self) -> bool {
        self.idle_timeout >= NEVER_THRESHOLD
    }

    /// True when the absolute lifetime is "never".
    pub fn max_age_is_never(&self) -> bool {
        self.max_age >= NEVER_THRESHOLD
    }

    pub fn max_age(&self) -> Duration {
        self.max_age
    }
}

fn scoped_aad(scope: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(SCOPED_AAD_PREFIX.len() + scope.len());
    aad.extend_from_slice(SCOPED_AAD_PREFIX);
    aad.extend_from_slice(scope.as_bytes());
    aad
}

fn tab_aad(tab: &TabId) -> Vec<u8> {
    let mut aad = Vec::with_capacity(TAB_AAD_PREFIX.len() + tab.0.len());
    aad.extend_from_slice(TAB_AAD_PREFIX);
    aad.extend_from_slice(tab.0.as_bytes());
    aad
}

/// The id a browser tab gives itself: 16 to 64 characters of `[A-Za-z0-9_-]`, nothing else. The
/// strict alphabet keeps it a valid cookie name suffix and rules out any separator, so
/// `ap_t_<tab id>` is always a safe cookie name. Not a secret (the tab cookie is what protects the
/// credentials); a value that does not parse is treated as "no tab".
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TabId(String);

impl TabId {
    /// `None` unless `id` is 16 to 64 characters of `[A-Za-z0-9_-]`.
    pub fn parse(id: &str) -> Option<Self> {
        let ok = (TAB_ID_MIN_LEN..=TAB_ID_MAX_LEN).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        ok.then(|| Self(id.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The content of a tab cookie ([`SessionCodec::decode_tab`]): the credentials and the cluster
/// they were issued for.
pub struct TabCookie {
    pub session: Session,
    cluster: String,
}

impl TabCookie {
    /// True when the cookie was issued for exactly this cluster id.
    pub fn is_for(&self, cluster: &str) -> bool {
        self.cluster == cluster_fingerprint(cluster)
    }
}

/// 32 hex digits of the SHA-256 of the cluster's path segment: what a tab cookie carries (inside
/// its ciphertext) instead of the segment itself, which can be long for a typed address.
fn cluster_fingerprint(cluster: &str) -> String {
    use sha2::Digest as _;
    let digest = Sha256::digest(cluster.as_bytes());
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Name of the cookie of one browser tab: [`TAB_COOKIE_PREFIX`] and the tab id.
pub fn tab_cookie_name(tab: &TabId) -> String {
    format!("{TAB_COOKIE_PREFIX}{}", tab.0)
}

/// The tab id in a cookie name `ap_t_<tab id>`; `None` for any other name or an id that is not
/// valid.
pub fn tab_id_of_cookie_name(name: &str) -> Option<TabId> {
    TabId::parse(name.strip_prefix(TAB_COOKIE_PREFIX)?)
}

/// Every tab cookie in the `Cookie` header values of a request: `(tab id, value)`, each tab id
/// once (the first cookie of a name wins, as in [`parse_cookie`]). Cookies named `ap_t_` with an id
/// that is not valid are not tab cookies and are skipped.
pub fn tab_cookies_in<'a>(
    cookie_headers: impl IntoIterator<Item = &'a str>,
) -> Vec<(TabId, &'a str)> {
    let mut out: Vec<(TabId, &str)> = Vec::new();
    for header in cookie_headers {
        for pair in header.split(';') {
            let Some((name, value)) = pair.trim().split_once('=') else {
                continue;
            };
            if let Some(tab) = tab_id_of_cookie_name(name)
                && !out.iter().any(|(t, _)| *t == tab)
            {
                out.push((tab, value));
            }
        }
    }
    out
}

/// The tab cookies to expire when a new one is issued for `target`: the request carries
/// `existing` (tab id and issue time; `None` for a cookie that cannot be decoded, which counts as
/// the oldest). The cookie of `target` itself is replaced anyway and does not count; of the others
/// at most [`MAX_TAB_COOKIES`] stay, so with the new one a browser holds at most
/// `MAX_TAB_COOKIES + 1`. The oldest go first (ties by tab id, so the answer is deterministic).
pub fn tab_cookies_to_expire(existing: &[(TabId, Option<u64>)], target: &TabId) -> Vec<TabId> {
    let mut others: Vec<&(TabId, Option<u64>)> =
        existing.iter().filter(|(tab, _)| tab != target).collect();
    if others.len() <= MAX_TAB_COOKIES {
        return Vec::new();
    }
    others.sort_by(|a, b| {
        a.1.unwrap_or(0)
            .cmp(&b.1.unwrap_or(0))
            .then_with(|| a.0.as_str().cmp(b.0.as_str()))
    });
    let surplus = others.len() - MAX_TAB_COOKIES;
    others
        .into_iter()
        .take(surplus)
        .map(|(tab, _)| tab.clone())
        .collect()
}

/// Name of the cookie that holds the credentials of one cluster: [`CLUSTER_COOKIE_PREFIX`] and
/// 16 hex digits of the SHA-256 of the cluster's path segment. Only letters and digits, so it is
/// always a valid cookie name, whatever `scope` contains. (The name is a convenience: two
/// clusters with the same name would simply not accept each other's cookie, because the scope is
/// also part of the encryption.)
pub fn cluster_cookie_name(scope: &str) -> String {
    use sha2::Digest as _;
    let digest = Sha256::digest(scope.as_bytes());
    let mut name = String::from(CLUSTER_COOKIE_PREFIX);
    for byte in &digest[..8] {
        name.push_str(&format!("{byte:02x}"));
    }
    name
}

/// Characters that would break out of a `Set-Cookie` attribute.
fn is_header_safe(s: &str) -> bool {
    !s.chars()
        .any(|c| c.is_control() || c == ';' || c == ',' || c == ' ')
}

fn cookie_path(base_path: &str) -> &str {
    if base_path.is_empty() || !is_header_safe(base_path) {
        "/"
    } else {
        base_path
    }
}

/// The `SameSite` attribute of a cookie. Every cookie of the application is `Strict`; the one
/// exception is the short-lived cookie of a sign-in with an identity provider, which has to come
/// back with the provider's redirect (a cross-site top-level navigation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    Strict,
    Lax,
}

impl SameSite {
    fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "Strict",
            Self::Lax => "Lax",
        }
    }
}

fn attributes(path: &str, max_age_secs: u64, secure: bool, same_site: SameSite) -> String {
    let mut attrs = format!(
        "; HttpOnly; SameSite={}; Path={path}; Max-Age={max_age_secs}",
        same_site.as_str()
    );
    if secure {
        attrs.push_str("; Secure");
    }
    attrs
}

/// True when `path` can be used as the `Path` attribute of a cookie as it is: no control
/// character, `;`, `,`, or space. Cookie paths longer than 1024 bytes are ignored by browsers, so
/// they count as unusable too.
pub fn is_cookie_path_safe(path: &str) -> bool {
    path.len() <= 1024 && is_header_safe(path)
}

/// Builds a `Set-Cookie` header value: `HttpOnly; SameSite=Strict; Path=<base_path>;
/// Max-Age=<secs>` plus `Secure` when `secure` is true. An unsafe `base_path` falls back to
/// `/`. The value must be a cookie-safe string such as the output of [`SessionCodec::encode`].
pub fn set_cookie_header(
    name: &str,
    value: &str,
    max_age: Duration,
    base_path: &str,
    secure: bool,
) -> String {
    set_cookie_header_with(name, value, max_age, base_path, secure, SameSite::Strict)
}

/// [`set_cookie_header`] with a chosen `SameSite` attribute.
pub fn set_cookie_header_with(
    name: &str,
    value: &str,
    max_age: Duration,
    base_path: &str,
    secure: bool,
    same_site: SameSite,
) -> String {
    format!(
        "{name}={value}{}",
        attributes(
            cookie_path(base_path),
            max_age.min(MAX_COOKIE_MAX_AGE).as_secs(),
            secure,
            same_site
        )
    )
}

/// Builds a `Set-Cookie` header value that deletes the cookie (empty value, `Max-Age=0`).
pub fn clear_cookie_header(name: &str, base_path: &str, secure: bool) -> String {
    clear_cookie_header_with(name, base_path, secure, SameSite::Strict)
}

/// [`clear_cookie_header`] for a cookie that was set with `same_site`.
pub fn clear_cookie_header_with(
    name: &str,
    base_path: &str,
    secure: bool,
    same_site: SameSite,
) -> String {
    format!(
        "{name}={}",
        attributes(cookie_path(base_path), 0, secure, same_site)
    )
}

/// Finds the value of cookie `name` in a request `Cookie` header.
pub fn parse_cookie<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    cookie_header.split(';').find_map(|pair| {
        let (n, v) = pair.trim().split_once('=')?;
        (n == name).then_some(v)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Duration = Duration::from_secs(1800);
    const MAX: Duration = Duration::from_secs(12 * 3600);
    const T0: u64 = 1_800_000_000;

    fn codec() -> SessionCodec {
        SessionCodec::new(SessionKey::from_bytes([7; 32]), IDLE, MAX)
    }

    fn session() -> Session {
        Session::new("alice", "s3cret-pw", T0)
    }

    const NEVER: Duration = Duration::from_secs(u64::MAX / 2);
    const DECADES: u64 = 50 * 365 * 86_400;

    #[test]
    fn idle_never_has_no_idle_check_and_no_refresh() {
        let c = SessionCodec::new(SessionKey::from_bytes([7; 32]), NEVER, MAX);
        assert!(c.idle_is_never() && !c.max_age_is_never());
        let cookie = c.encode(&session()).unwrap();
        let s = c.decode(&cookie, T0 + MAX.as_secs() - 1).unwrap();
        assert!(!c.needs_refresh(&s, T0 + MAX.as_secs() - 1));
        // The absolute limit still applies.
        assert!(matches!(
            c.decode(&cookie, T0 + MAX.as_secs()),
            Err(SessionError::Expired)
        ));
    }

    #[test]
    fn max_age_never_never_expires_but_idle_still_slides() {
        let c = SessionCodec::new(SessionKey::from_bytes([7; 32]), IDLE, NEVER);
        assert!(c.max_age_is_never() && !c.idle_is_never());
        let cookie = c.encode(&session()).unwrap();
        assert!(c.decode(&cookie, T0 + 60).is_ok());
        assert!(matches!(
            c.decode(&cookie, T0 + IDLE.as_secs()),
            Err(SessionError::IdleTimeout)
        ));
        let s = c.decode(&cookie, T0 + 60).unwrap();
        assert!(c.needs_refresh(&s, T0 + IDLE.as_secs() / 4 + 1));
        let left = c.remaining_lifetime(&s, T0 + 60);
        assert!(left >= NEVER_THRESHOLD);
        let header = set_cookie_header("ap", "x", left, "/", true);
        assert!(
            header.contains(&format!("Max-Age={}", MAX_COOKIE_MAX_AGE.as_secs())),
            "{header}"
        );
    }

    #[test]
    fn both_never_decodes_after_decades() {
        let c = SessionCodec::new(SessionKey::from_bytes([7; 32]), NEVER, NEVER);
        let cookie = c.encode(&session()).unwrap();
        let s = c.decode(&cookie, T0 + DECADES).unwrap();
        assert!(!c.needs_refresh(&s, T0 + DECADES));
        // Extreme `now` must not overflow.
        assert!(c.decode(&cookie, u64::MAX / 4).is_ok());
        let h = set_cookie_header("ap", "x", c.max_age(), "/", true);
        assert!(h.contains("Max-Age=315360000"), "{h}");
    }

    #[test]
    fn decode_explained_reports_reason_and_age() {
        let c = codec();
        let cookie = c.encode(&session()).unwrap();
        let (e, age) = c
            .decode_explained(&cookie, T0 + IDLE.as_secs() + 5)
            .unwrap_err();
        assert!(matches!(e, SessionError::IdleTimeout));
        assert_eq!(age, Some(IDLE.as_secs() + 5));
        let (e, age) = c.decode_explained(&cookie, T0 + MAX.as_secs()).unwrap_err();
        assert!(matches!(e, SessionError::Expired));
        assert_eq!(age, Some(MAX.as_secs()));
        let (e, age) = c.decode_explained("garbage", T0).unwrap_err();
        assert!(matches!(e, SessionError::Invalid));
        assert_eq!(age, None);
    }

    #[test]
    fn roundtrip() {
        let c = codec();
        let cookie = c.encode(&session()).unwrap();
        assert!(!cookie.contains("alice") && !cookie.contains("s3cret"));
        assert!(cookie.len() < 200);
        let back = c.decode(&cookie, T0 + 10).unwrap();
        assert_eq!(back.username(), "alice");
        assert_eq!(back.password(), "s3cret-pw");
        assert_eq!(back.issued_at(), T0);
        assert_eq!(back.last_activity(), T0);
    }

    #[test]
    fn unicode_and_special_characters_roundtrip() {
        let c = codec();
        let s = Session::new("zoë", "p\"a\\ss\n\u{0}wörd☃", T0);
        let back = c.decode(&c.encode(&s).unwrap(), T0).unwrap();
        assert_eq!(back.username(), "zoë");
        assert_eq!(back.password(), "p\"a\\ss\n\u{0}wörd☃");
    }

    #[test]
    fn cookies_are_randomized() {
        let c = codec();
        assert_ne!(c.encode(&session()).unwrap(), c.encode(&session()).unwrap());
    }

    #[test]
    fn tampering_is_detected() {
        let c = codec();
        let cookie = c.encode(&session()).unwrap();
        let mut raw = URL_SAFE_NO_PAD.decode(&cookie).unwrap();
        for i in [0, NONCE_LEN, raw.len() - 1] {
            raw[i] ^= 1;
            let tampered = URL_SAFE_NO_PAD.encode(&raw);
            assert!(matches!(
                c.decode(&tampered, T0),
                Err(SessionError::Invalid)
            ));
            raw[i] ^= 1;
        }
        // Truncated and extended.
        let shorter = &cookie[..cookie.len() - 4];
        assert!(matches!(c.decode(shorter, T0), Err(SessionError::Invalid)));
        let longer = format!("{cookie}AAAA");
        assert!(matches!(c.decode(&longer, T0), Err(SessionError::Invalid)));
    }

    #[test]
    fn wrong_key_is_rejected() {
        let cookie = codec().encode(&session()).unwrap();
        let other = SessionCodec::new(SessionKey::from_bytes([8; 32]), IDLE, MAX);
        assert!(matches!(
            other.decode(&cookie, T0),
            Err(SessionError::Invalid)
        ));
    }

    #[test]
    fn purpose_is_bound_by_associated_data() {
        // A ciphertext made with the same key but different associated data must not decode.
        let c = codec();
        let nonce = XNonce::generate();
        let wire = br#"{"u":"alice","p":"x","iat":1800000000,"last":1800000000}"#;
        let ct = c
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: wire,
                    aad: b"other-purpose",
                },
            )
            .unwrap();
        let mut raw = nonce.to_vec();
        raw.extend_from_slice(&ct);
        let cookie = URL_SAFE_NO_PAD.encode(raw);
        assert!(matches!(c.decode(&cookie, T0), Err(SessionError::Invalid)));
    }

    #[test]
    fn absolute_expiry() {
        let c = codec();
        // Keep the session active so only the absolute limit applies.
        let mut s = session();
        s.last_activity = T0 + MAX.as_secs() - 1;
        let cookie = c.encode(&s).unwrap();
        assert!(c.decode(&cookie, T0 + MAX.as_secs() - 1).is_ok());
        assert!(matches!(
            c.decode(&cookie, T0 + MAX.as_secs()),
            Err(SessionError::Expired)
        ));
    }

    #[test]
    fn idle_expiry_and_touch() {
        let c = codec();
        let s = session();
        let cookie = c.encode(&s).unwrap();
        assert!(c.decode(&cookie, T0 + IDLE.as_secs() - 1).is_ok());
        assert!(matches!(
            c.decode(&cookie, T0 + IDLE.as_secs()),
            Err(SessionError::IdleTimeout)
        ));

        let later = T0 + 1000;
        let touched = c.touch(&s, later);
        assert_eq!(touched.last_activity(), later);
        assert_eq!(touched.issued_at(), T0);
        assert_eq!(touched.password(), s.password());
        // Touching never moves `last` backwards.
        assert_eq!(c.touch(&touched, T0).last_activity(), later);
        let cookie = c.encode(&touched).unwrap();
        assert!(c.decode(&cookie, later + IDLE.as_secs() - 1).is_ok());
        assert!(matches!(
            c.decode(&cookie, later + IDLE.as_secs()),
            Err(SessionError::IdleTimeout)
        ));
    }

    #[test]
    fn issue_time_in_the_future_is_rejected() {
        let c = codec();
        let cookie = c.encode(&Session::new("a", "b", T0 + 10_000)).unwrap();
        assert!(matches!(c.decode(&cookie, T0), Err(SessionError::Invalid)));
        // A little clock skew between replicas is fine.
        let cookie = c.encode(&Session::new("a", "b", T0 + 60)).unwrap();
        assert!(c.decode(&cookie, T0).is_ok());
    }

    #[test]
    fn needs_refresh_after_a_quarter_of_idle_timeout() {
        let c = codec();
        let s = session();
        let quarter = IDLE.as_secs() / 4;
        assert!(!c.needs_refresh(&s, T0));
        assert!(!c.needs_refresh(&s, T0 + quarter));
        assert!(c.needs_refresh(&s, T0 + quarter + 1));
        let touched = c.touch(&s, T0 + quarter + 1);
        assert!(!c.needs_refresh(&touched, T0 + quarter + 2));
    }

    #[test]
    fn remaining_lifetime_counts_down() {
        let c = codec();
        let s = session();
        assert_eq!(c.remaining_lifetime(&s, T0), MAX);
        assert_eq!(
            c.remaining_lifetime(&s, T0 + 3600),
            MAX - Duration::from_secs(3600)
        );
        assert_eq!(
            c.remaining_lifetime(&s, T0 + MAX.as_secs() + 5),
            Duration::ZERO
        );
    }

    #[test]
    fn garbage_and_oversized_input() {
        let c = codec();
        for input in [
            "",
            "!!!",
            "AAAA",
            "not base64 at all",
            "é",
            &"A".repeat(100),
        ] {
            assert!(
                matches!(c.decode(input, T0), Err(SessionError::Invalid)),
                "{input}"
            );
        }
        let huge = "A".repeat(MAX_COOKIE_VALUE_LEN + 1);
        assert!(matches!(c.decode(&huge, T0), Err(SessionError::Invalid)));
    }

    #[test]
    fn long_passwords() {
        let c = codec();
        let ok = Session::new("alice", "x".repeat(MAX_PASSWORD_LEN), T0);
        let cookie = c.encode(&ok).unwrap();
        assert!(cookie.len() < MAX_COOKIE_VALUE_LEN);
        assert_eq!(
            c.decode(&cookie, T0).unwrap().password().len(),
            MAX_PASSWORD_LEN
        );
        let too_long = Session::new("alice", "x".repeat(MAX_PASSWORD_LEN + 1), T0);
        assert!(matches!(c.encode(&too_long), Err(SessionError::TooLarge)));
        let long_user = Session::new("u".repeat(MAX_USERNAME_LEN + 1), "x", T0);
        assert!(matches!(c.encode(&long_user), Err(SessionError::TooLarge)));
        // Control characters expand 6x in JSON and must not overflow the cookie.
        let nasty = Session::new("alice", "\u{1}".repeat(MAX_PASSWORD_LEN), T0);
        assert!(matches!(c.encode(&nasty), Err(SessionError::TooLarge)));
    }

    #[test]
    fn debug_never_shows_secrets() {
        let s = session();
        let shown = format!("{s:?}");
        assert!(shown.contains("alice"));
        assert!(!shown.contains("s3cret-pw"));
        let key = format!("{:?}", SessionKey::from_bytes([7; 32]));
        assert!(!key.contains('7'));
        assert!(!format!("{:?}", codec()).contains("cipher"));
    }

    #[test]
    fn set_cookie_attributes() {
        let h = set_cookie_header(
            "ap_session",
            "abc",
            Duration::from_secs(3600),
            "/aperio/",
            true,
        );
        assert_eq!(
            h,
            "ap_session=abc; HttpOnly; SameSite=Strict; Path=/aperio/; Max-Age=3600; Secure"
        );
        let h = set_cookie_header(COOKIE_NAME, "abc", Duration::from_secs(5), "/", false);
        assert!(h.contains("HttpOnly") && h.contains("SameSite=Strict") && h.contains("Path=/"));
        assert!(!h.contains("Secure"));
        // A hostile base path cannot inject attributes.
        let h = set_cookie_header(
            COOKIE_NAME,
            "abc",
            Duration::from_secs(5),
            "/x; Domain=evil",
            true,
        );
        assert!(h.contains("Path=/;") && !h.contains("evil"));
        let h = set_cookie_header(COOKIE_NAME, "abc", Duration::from_secs(5), "", true);
        assert!(h.contains("Path=/;"));
    }

    #[test]
    fn clear_cookie_attributes() {
        let h = clear_cookie_header(COOKIE_NAME, "/app/", true);
        assert_eq!(
            h,
            "ap_session=; HttpOnly; SameSite=Strict; Path=/app/; Max-Age=0; Secure"
        );
        assert!(!clear_cookie_header(COOKIE_NAME, "/", false).contains("Secure"));
    }

    #[test]
    fn parses_cookie_among_others() {
        let header = "theme=dark; ap_session=abc-DEF_123; other=x=y";
        assert_eq!(parse_cookie(header, "ap_session"), Some("abc-DEF_123"));
        assert_eq!(parse_cookie(header, "other"), Some("x=y"));
        assert_eq!(parse_cookie(header, "theme"), Some("dark"));
        assert_eq!(parse_cookie(header, "missing"), None);
        assert_eq!(parse_cookie("ap_session_other=1", "ap_session"), None);
        assert_eq!(parse_cookie("", "ap_session"), None);
        assert_eq!(parse_cookie("ap_session=", "ap_session"), Some(""));
        assert_eq!(parse_cookie("noequals", "noequals"), None);
    }

    #[test]
    fn key_loading_precedence_and_formats() {
        let dir = tempfile::tempdir().unwrap();
        let key_bytes = [9u8; 32];
        let b64 = STANDARD.encode(key_bytes);
        let probe = |key: SessionKey| key.0;

        // Env var wins over the file.
        let file = dir.path().join("key");
        std::fs::write(&file, [1u8; 32]).unwrap();
        let k = SessionKey::load_from(Some(&b64), file.to_str()).unwrap();
        assert_eq!(probe(k), key_bytes);

        // Raw 32-byte file.
        std::fs::write(&file, key_bytes).unwrap();
        assert_eq!(
            probe(SessionKey::load_from(None, file.to_str()).unwrap()),
            key_bytes
        );

        // Base64 file with a trailing newline.
        std::fs::write(&file, format!("{b64}\n")).unwrap();
        assert_eq!(
            probe(SessionKey::load_from(None, file.to_str()).unwrap()),
            key_bytes
        );

        // Unpadded and URL-safe variants in the env var.
        assert_eq!(
            probe(SessionKey::load_from(Some(&URL_SAFE_NO_PAD.encode(key_bytes)), None).unwrap()),
            key_bytes
        );

        // Malformed keys are errors, not silent fallbacks.
        assert!(SessionKey::load_from(Some("not-a-key"), None).is_err());
        assert!(SessionKey::load_from(Some(&STANDARD.encode([1u8; 16])), None).is_err());
        std::fs::write(&file, "short").unwrap();
        assert!(SessionKey::load_from(None, file.to_str()).is_err());
        let missing = dir.path().join("missing");
        assert!(SessionKey::load_from(None, missing.to_str()).is_err());
    }

    #[test]
    fn derived_keys_are_stable_and_independent() {
        // Pinned values (HMAC-SHA256(key, context)): changing them invalidates the connection
        // tokens of running installations.
        let key = SessionKey::from_bytes([9; 32]);
        assert_eq!(
            hex(&*key.derive("a")),
            "3cda23bdc53bb9be209bf6e8b5ca1700f247e4895b142aa095e3dac6cb114fe8"
        );
        let key = SessionKey::from_bytes([3; 32]);
        assert_eq!(
            hex(&*key.derive("aperio-connect-token-v1")),
            "6de7528f0c5263c710b1dc9921a028911ca2d94397de17b68fa45f2a8c4fdd6b"
        );
        assert_eq!(
            hex(&*key.derive("aperio-cache-key-v1")),
            "cb7468c4e5e71f94bc8eab806461cf2f238191bb8ca0c3a29070373c1f1cff06"
        );
        assert_ne!(*key.derive("x"), *key.derive("y"));
        assert_ne!(
            *key.derive("x"),
            *SessionKey::from_bytes([4; 32]).derive("x")
        );
        assert_ne!(*key.derive("x"), key.0);
        assert_eq!(*key.derive("x"), *key.clone().derive("x"));
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    // ---- per-cluster cookies ----

    #[test]
    fn a_scoped_cookie_works_only_for_its_own_scope() {
        let c = codec();
        let cookie = c.encode_scoped(&session(), "prod").unwrap();
        assert!(!cookie.contains("alice") && !cookie.contains("s3cret"));
        let back = c.decode_scoped(&cookie, T0 + 5, "prod").unwrap();
        assert_eq!(back.username(), "alice");
        assert_eq!(back.password(), "s3cret-pw");
        for other in ["staging", "prod2", "Prod", "pro", "", "prod/", "m.prod"] {
            assert!(
                matches!(
                    c.decode_scoped(&cookie, T0, other),
                    Err(SessionError::Invalid)
                ),
                "replayed for {other:?}"
            );
        }
    }

    #[test]
    fn app_session_cookies_and_cluster_cookies_are_not_interchangeable() {
        let c = codec();
        let app = c.encode(&session()).unwrap();
        let cluster = c.encode_scoped(&session(), "prod").unwrap();
        assert!(matches!(
            c.decode_scoped(&app, T0, "prod"),
            Err(SessionError::Invalid)
        ));
        assert!(matches!(c.decode(&cluster, T0), Err(SessionError::Invalid)));
        // Not even for a scope that spells out the associated data of the other kind.
        assert!(matches!(
            c.decode_scoped(&app, T0, ""),
            Err(SessionError::Invalid)
        ));
    }

    #[test]
    fn scoped_cookies_detect_tampering_and_a_wrong_key() {
        let c = codec();
        let cookie = c.encode_scoped(&session(), "prod").unwrap();
        let mut raw = URL_SAFE_NO_PAD.decode(&cookie).unwrap();
        for i in [0, NONCE_LEN, raw.len() - 1] {
            raw[i] ^= 1;
            let tampered = URL_SAFE_NO_PAD.encode(&raw);
            assert!(matches!(
                c.decode_scoped(&tampered, T0, "prod"),
                Err(SessionError::Invalid)
            ));
            raw[i] ^= 1;
        }
        let other = SessionCodec::new(SessionKey::from_bytes([8; 32]), IDLE, MAX);
        assert!(matches!(
            other.decode_scoped(&cookie, T0, "prod"),
            Err(SessionError::Invalid)
        ));
    }

    #[test]
    fn scoped_cookies_expire_and_slide_like_session_cookies() {
        let c = codec();
        let s = session();
        let cookie = c.encode_scoped(&s, "prod").unwrap();
        assert!(
            c.decode_scoped(&cookie, T0 + IDLE.as_secs() - 1, "prod")
                .is_ok()
        );
        assert!(matches!(
            c.decode_scoped(&cookie, T0 + IDLE.as_secs(), "prod"),
            Err(SessionError::IdleTimeout)
        ));
        // Sliding: a refresh after a quarter of the idle time keeps the absolute end fixed.
        let later = T0 + IDLE.as_secs() / 4 + 1;
        assert!(c.needs_refresh(&s, later));
        let touched = c.touch(&s, later);
        let renewed = c.encode_scoped(&touched, "prod").unwrap();
        assert!(
            c.decode_scoped(&renewed, later + IDLE.as_secs() - 1, "prod")
                .is_ok()
        );
        assert_eq!(
            c.remaining_lifetime(&touched, later),
            MAX - Duration::from_secs(later - T0)
        );
        // The absolute lifetime wins over activity.
        let mut active = session();
        active.last_activity = T0 + MAX.as_secs() - 1;
        let cookie = c.encode_scoped(&active, "prod").unwrap();
        assert!(matches!(
            c.decode_scoped(&cookie, T0 + MAX.as_secs(), "prod"),
            Err(SessionError::Expired)
        ));
    }

    #[test]
    fn scoped_cookies_keep_the_size_limits() {
        let c = codec();
        let ok = Session::new("alice", "x".repeat(MAX_PASSWORD_LEN), T0);
        let cookie = c.encode_scoped(&ok, "prod").unwrap();
        assert!(cookie.len() <= MAX_COOKIE_VALUE_LEN);
        assert!(c.decode_scoped(&cookie, T0, "prod").is_ok());
        let too_long = Session::new("alice", "x".repeat(MAX_PASSWORD_LEN + 1), T0);
        assert!(matches!(
            c.encode_scoped(&too_long, "prod"),
            Err(SessionError::TooLarge)
        ));
        let nasty = Session::new("alice", "\u{1}".repeat(MAX_PASSWORD_LEN), T0);
        assert!(matches!(
            c.encode_scoped(&nasty, "prod"),
            Err(SessionError::TooLarge)
        ));
        let huge = "A".repeat(MAX_COOKIE_VALUE_LEN + 1);
        assert!(matches!(
            c.decode_scoped(&huge, T0, "prod"),
            Err(SessionError::Invalid)
        ));
    }

    #[test]
    fn cluster_cookie_names_are_stable_distinct_and_cookie_safe() {
        let name = cluster_cookie_name("prod");
        assert_eq!(name, cluster_cookie_name("prod"));
        assert!(name.starts_with("ap_c_") && name.len() == 5 + 16);
        assert!(
            name.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        );
        assert_ne!(name, cluster_cookie_name("prod2"));
        assert_ne!(name, cluster_cookie_name("Prod"));
        // Whatever the segment holds, the name stays a plain token.
        let odd = cluster_cookie_name("m.abc; Path=/ evil=1\r\n");
        assert!(
            odd.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        );
        assert_ne!(name, COOKIE_NAME);
        // Pinned: cookies of running installations are found by this name.
        assert_eq!(name, "ap_c_6754af9632a2745e");
    }

    #[test]
    fn cookie_paths_with_unsafe_characters_are_detected() {
        assert!(is_cookie_path_safe("/aperio/api/c/prod/"));
        assert!(is_cookie_path_safe("/api/c/m.abc-DEF_123/"));
        for bad in ["/a b/", "/a;b/", "/a,b/", "/a\nb/"] {
            assert!(!is_cookie_path_safe(bad), "{bad:?}");
        }
        assert!(!is_cookie_path_safe(&format!("/{}", "a".repeat(1024))));
    }

    #[test]
    fn generated_keys_differ() {
        let a = SessionKey::load_from(None, None).unwrap();
        let b = SessionKey::load_from(Some("  "), Some("")).unwrap();
        assert_ne!(a.0, b.0);
    }

    fn tab(id: &str) -> TabId {
        TabId::parse(id).expect("valid tab id")
    }

    const TAB_A: &str = "aaaaaaaaaaaaaaaa";
    const TAB_B: &str = "bbbbbbbbbbbbbbbb";

    #[test]
    fn tab_ids_are_16_to_64_characters_of_a_strict_alphabet() {
        for ok in [
            "a".repeat(16),
            "A-z_0-9".repeat(10)[..64].to_owned(),
            "0123456789abcdef".to_owned(),
        ] {
            assert!(TabId::parse(&ok).is_some(), "{ok}");
        }
        for bad in [
            String::new(),
            "a".repeat(15),
            "a".repeat(65),
            format!("{}.", "a".repeat(16)),
            format!("{} ", "a".repeat(16)),
            format!("{};", "a".repeat(16)),
            format!("{}=", "a".repeat(16)),
            format!("{}/", "a".repeat(16)),
            format!("{}|", "a".repeat(16)),
            format!("{}%41", "a".repeat(13)),
            format!("{}\n", "a".repeat(16)),
            format!("{}\u{e9}", "a".repeat(16)),
            "\u{ff21}".repeat(16),
        ] {
            assert!(TabId::parse(&bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_tab_cookie_round_trips_and_names_its_cluster() {
        let c = codec();
        let t = tab(TAB_A);
        let value = c.encode_tab(&session(), "prod", &t).unwrap();
        let cookie = c.decode_tab(&value, T0 + 1, &t).unwrap();
        assert_eq!(cookie.session.username(), "alice");
        assert_eq!(cookie.session.password(), "s3cret-pw");
        assert_eq!(cookie.session.issued_at(), T0);
        assert!(cookie.is_for("prod"));
        assert!(!cookie.is_for("prod2") && !cookie.is_for("Prod") && !cookie.is_for(""));
        // The plaintext never shows the cluster or the credentials.
        assert!(!value.contains("prod") && !value.contains("alice"));
    }

    #[test]
    fn a_tab_cookie_does_not_decrypt_under_another_tab_id_or_as_another_kind() {
        let c = codec();
        let value = c.encode_tab(&session(), "prod", &tab(TAB_A)).unwrap();
        assert!(matches!(
            c.decode_tab(&value, T0, &tab(TAB_B)),
            Err(SessionError::Invalid)
        ));
        assert!(c.decode(&value, T0).is_err());
        assert!(c.decode_scoped(&value, T0, "prod").is_err());
        assert!(
            c.decode_scoped(&value, T0, &format!("prod|{TAB_A}"))
                .is_err()
        );
        // Neither does an application or a cluster cookie decrypt as a tab cookie.
        for other in [
            c.encode(&session()).unwrap(),
            c.encode_scoped(&session(), "prod").unwrap(),
            c.encode_scoped(&session(), &format!("prod|{TAB_A}"))
                .unwrap(),
        ] {
            assert!(matches!(
                c.decode_tab(&other, T0, &tab(TAB_A)),
                Err(SessionError::Invalid)
            ));
        }
        // A tampered tab cookie.
        let mut raw = URL_SAFE_NO_PAD.decode(&value).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 1;
        assert!(
            c.decode_tab(&URL_SAFE_NO_PAD.encode(raw), T0, &tab(TAB_A))
                .is_err()
        );
    }

    #[test]
    fn a_tab_cookie_obeys_the_same_lifetime_rules() {
        let c = codec();
        let t = tab(TAB_A);
        let value = c.encode_tab(&session(), "prod", &t).unwrap();
        assert!(matches!(
            c.decode_tab(&value, T0 + MAX.as_secs(), &t),
            Err(SessionError::Expired)
        ));
        assert!(matches!(
            c.decode_tab(&value, T0 + IDLE.as_secs(), &t),
            Err(SessionError::IdleTimeout)
        ));
    }

    #[test]
    fn tab_cookie_names_round_trip_and_reject_foreign_names() {
        let t = tab(TAB_A);
        let name = tab_cookie_name(&t);
        assert_eq!(name, format!("ap_t_{TAB_A}"));
        assert_eq!(tab_id_of_cookie_name(&name), Some(t));
        for bad in [
            "ap_c_0123456789abcdef",
            "ap_t_short",
            "ap_session",
            "ap_t_",
            "",
        ] {
            assert_eq!(tab_id_of_cookie_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn tab_cookies_are_found_across_headers_and_deduplicated() {
        let one = format!("ap_session=x; ap_t_{TAB_A}=v1; other=1; ap_t_short=z");
        let two = format!("ap_t_{TAB_B}=v2; ap_t_{TAB_A}=again; ap_c_0123456789abcdef=old");
        let found = tab_cookies_in([one.as_str(), two.as_str()]);
        assert_eq!(found, vec![(tab(TAB_A), "v1"), (tab(TAB_B), "v2")]);
        assert!(tab_cookies_in(["a=b"]).is_empty());
    }

    fn many(n: usize) -> Vec<(TabId, Option<u64>)> {
        (0..n)
            .map(|i| (tab(&format!("tab{i:013}")), Some(1000 + i as u64)))
            .collect()
    }

    #[test]
    fn up_to_the_cap_nothing_is_expired() {
        let target = tab(TAB_A);
        assert!(tab_cookies_to_expire(&[], &target).is_empty());
        assert!(tab_cookies_to_expire(&many(MAX_TAB_COOKIES), &target).is_empty());
        // The cookie being replaced does not count: 15 others plus the target is fine.
        let mut existing = many(MAX_TAB_COOKIES);
        existing.push((target.clone(), Some(5)));
        assert!(tab_cookies_to_expire(&existing, &target).is_empty());
    }

    #[test]
    fn beyond_the_cap_the_oldest_are_expired_and_undecodable_ones_first() {
        let target = tab(TAB_A);
        let mut existing = many(MAX_TAB_COOKIES + 3);
        // Order in the request does not matter.
        existing.reverse();
        let out = tab_cookies_to_expire(&existing, &target);
        let names: Vec<&str> = out.iter().map(TabId::as_str).collect();
        assert_eq!(
            names,
            ["tab0000000000000", "tab0000000000001", "tab0000000000002"]
        );
        // Undecodable cookies count as the oldest of all.
        let junk = tab("zzzzzzzzzzzzzzzz");
        existing.push((junk.clone(), None));
        let out = tab_cookies_to_expire(&existing, &target);
        assert_eq!(out.len(), 4);
        assert_eq!(out[0], junk);
        assert_eq!(out[1].as_str(), "tab0000000000000");
        // The target is never expired, whatever its age.
        existing.push((target.clone(), None));
        let out = tab_cookies_to_expire(&existing, &target);
        assert_eq!(out.len(), 4);
        assert!(!out.contains(&target));
        // What stays is at most the cap besides the target.
        assert_eq!(existing.len() - 1 - out.len(), MAX_TAB_COOKIES);
    }

    #[test]
    fn equal_issue_times_are_expired_in_a_fixed_order() {
        let target = tab(TAB_A);
        let existing: Vec<_> = (0..MAX_TAB_COOKIES + 2)
            .rev()
            .map(|i| (tab(&format!("same{i:012}")), Some(7)))
            .collect();
        let out = tab_cookies_to_expire(&existing, &target);
        let names: Vec<&str> = out.iter().map(TabId::as_str).collect();
        assert_eq!(names, ["same000000000000", "same000000000001"]);
    }
}
