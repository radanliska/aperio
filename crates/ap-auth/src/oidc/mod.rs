//! Single sign-on with an OpenID Connect identity provider (see `docs/ARCHITECTURE.md` chapter 4).
//!
//! The authorization code flow with PKCE (`S256`), `state`, and `nonce`, always. The server stays
//! stateless: between the redirect to the provider and the callback, the sign-in state lives in a
//! short-lived encrypted cookie ([`flow`]); after the callback only the resulting identity goes
//! into the normal session cookie. The ID token, the access token, and the authorization code are
//! used inside one request and dropped; none is stored or logged.
//!
//! TLS uses rustls (ring), never OpenSSL, and the ID token signature is verified with `ring`
//! ([`jwt`]); see that module for what is accepted.

pub mod error;
pub mod flow;
pub mod jwt;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ap_config::{CALLBACK_SUFFIX, CLIENT_SECRET_ENV_VAR, OidcClientAuth, OidcConfig};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Map, Value};
use tokio::sync::{Mutex, RwLock};
use url::Url;
use zeroize::Zeroizing;

pub use error::{OidcError, OidcErrorCode};
pub use flow::{FLOW_COOKIE_NAME, FLOW_TTL_SECS, FlowCodec, FlowState};

use crate::session::{MAX_USERNAME_LEN, SessionKey};
use crate::{AuthError, AuthProvider, Credentials, Identity};

/// How long the discovery document and the key set are used before they are fetched again.
const CACHE_TTL: Duration = Duration::from_secs(3600);
/// A key set is re-fetched for an unknown `kid` at most this often.
const JWKS_MIN_REFRESH: Duration = Duration::from_secs(30);
/// Largest accepted answer of the provider.
const MAX_BODY: usize = 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest accepted `next` target and callback parameter.
const MAX_NEXT_LEN: usize = 512;
const MAX_PARAM_LEN: usize = 4096;

/// The endpoints and capabilities a provider announces at `/.well-known/openid-configuration`.
#[derive(Debug, Clone)]
pub struct Discovery {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    pub end_session_endpoint: Option<String>,
    pub id_token_signing_alg_values_supported: Vec<String>,
}

#[derive(Deserialize)]
struct RawDiscovery {
    issuer: Option<String>,
    authorization_endpoint: Option<String>,
    token_endpoint: Option<String>,
    jwks_uri: Option<String>,
    end_session_endpoint: Option<String>,
    #[serde(default)]
    id_token_signing_alg_values_supported: Vec<String>,
    code_challenge_methods_supported: Option<Vec<String>>,
}

struct Cached<T> {
    value: Arc<T>,
    fetched: Instant,
}

/// How the browser reached the application, for a server that is not told its public URL.
#[derive(Debug, Clone, Copy)]
pub struct Origin<'a> {
    /// `http` or `https`.
    pub scheme: &'a str,
    /// Host and optional port, as in the `Host` header.
    pub host: &'a str,
}

/// The public addresses of this application for one sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppUrls {
    /// Where the application is, without a trailing slash (`https://aperio.example.com/aperio`).
    pub app_url: String,
    /// The callback URL announced to the provider.
    pub redirect_uri: String,
    /// `Path` of the cookie of the sign-in state: the directory of the callback.
    pub cookie_path: String,
}

/// The start of a sign-in.
#[derive(Debug)]
pub struct Begin {
    /// Where to send the browser (the provider's authorization endpoint with the parameters).
    pub authorize_url: String,
    /// The value of the cookie [`FLOW_COOKIE_NAME`].
    pub cookie_value: String,
    pub urls: AppUrls,
}

/// The query of the callback request, as the browser delivered it.
#[derive(Debug, Default, Deserialize)]
pub struct CallbackParams {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// A finished sign-in.
#[derive(Debug)]
pub struct Completed {
    pub identity: Identity,
    /// The page the user came from, if any.
    pub next: Option<String>,
    /// Where the application is, from the callback URL of this sign-in.
    pub app_url: String,
}

/// What [`OidcProvider::check`] found.
#[derive(Debug)]
pub struct CheckReport {
    pub issuer: String,
    pub signing_keys: usize,
    pub end_session: bool,
    pub algorithms: Vec<String>,
}

struct Settings {
    issuer: String,
    client_id: String,
    client_auth: OidcClientAuth,
    scopes: String,
    username_claim: Option<String>,
    groups_claim: Option<String>,
    allowed_groups: Vec<String>,
    configured_redirect_uri: Option<String>,
    configured_app_url: Option<String>,
    /// `server.base_path` without the trailing slash.
    base_path: String,
    display_name: String,
    clock_skew: u64,
    logout_redirect: bool,
}

/// Signs users in with an OpenID Connect provider.
pub struct OidcProvider {
    settings: Settings,
    http: reqwest::Client,
    secret: Option<Zeroizing<String>>,
    flows: FlowCodec,
    discovery: RwLock<Option<Cached<Discovery>>>,
    discovery_lock: Mutex<()>,
    jwks: RwLock<Option<Cached<jwt::JwkSet>>>,
    /// Held while the key set is fetched; remembers when a fetch was last made for a `kid` the
    /// cached set did not know.
    jwks_lock: Mutex<Option<Instant>>,
}

impl std::fmt::Debug for OidcProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcProvider")
            .field("issuer", &self.settings.issuer)
            .field("client_id", &self.settings.client_id)
            .field("client_secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

fn install_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // Err means another provider is already installed, which is fine.
        // The ring provider is deprecated only because it has no post-quantum key exchange; switching to aws-lc-rs would add a C build.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Equality of two byte strings in time that does not depend on where they differ (their lengths
/// are not secret).
pub(crate) fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && std::hint::black_box(a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y))) == 0
}

/// True when the text names a loopback host (the only place plain http is accepted).
fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

impl OidcProvider {
    /// Validates the configuration, loads the client secret and the CA file, and prepares the HTTP
    /// client. No network access: see [`OidcProvider::check`]. The secret comes from the
    /// environment variable `APERIO_OIDC_CLIENT_SECRET`, else the file `client_secret_file`, else
    /// the key `client_secret`.
    pub fn new(config: &OidcConfig, base_path: &str, key: &SessionKey) -> Result<Self, AuthError> {
        let env = std::env::var(CLIENT_SECRET_ENV_VAR).ok();
        Self::new_with_env(config, base_path, key, env.as_deref())
    }

    /// [`OidcProvider::new`] with the value of the environment variable passed in (for tests).
    pub fn new_with_env(
        config: &OidcConfig,
        base_path: &str,
        key: &SessionKey,
        env_secret: Option<&str>,
    ) -> Result<Self, AuthError> {
        config
            .validate()
            .map_err(|e| AuthError::Config(e.to_string()))?;
        install_crypto_provider();
        let secret = load_secret(config, env_secret)?;
        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("aperio/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(HTTP_TIMEOUT)
            // A redirect from the provider's endpoints is never followed.
            .redirect(reqwest::redirect::Policy::none());
        if !config.ca_file.is_empty() {
            let pem = std::fs::read(&config.ca_file).map_err(|e| {
                AuthError::Config(format!(
                    "cannot read auth.oidc.ca_file {}: {e}",
                    config.ca_file
                ))
            })?;
            let certs = reqwest::Certificate::from_pem_bundle(&pem)
                .map_err(|e| AuthError::Config(format!("auth.oidc.ca_file: {e}")))?;
            if certs.is_empty() {
                return Err(AuthError::Config(
                    "auth.oidc.ca_file holds no certificate".into(),
                ));
            }
            for cert in certs {
                builder = builder.add_root_certificate(cert);
            }
        }
        let http = builder
            .build()
            .map_err(|e| AuthError::Config(format!("cannot build the HTTP client: {e}")))?;
        Ok(Self {
            settings: Settings {
                issuer: config.issuer.trim().to_owned(),
                client_id: config.client_id.trim().to_owned(),
                client_auth: config.client_auth,
                scopes: config.effective_scopes().join(" "),
                username_claim: config.username_claim.clone(),
                groups_claim: config.groups_claim.clone(),
                allowed_groups: config.allowed_groups.clone(),
                configured_redirect_uri: config.configured_redirect_uri(),
                configured_app_url: config.configured_app_url(),
                base_path: base_path.trim_end_matches('/').to_owned(),
                display_name: config.display_name.trim().to_owned(),
                clock_skew: config.clock_skew_secs,
                logout_redirect: config.logout_redirect,
            },
            http,
            secret,
            flows: FlowCodec::new(key),
            discovery: RwLock::new(None),
            discovery_lock: Mutex::new(()),
            jwks: RwLock::new(None),
            jwks_lock: Mutex::new(None),
        })
    }

    /// The name on the sign-in button.
    pub fn display_name(&self) -> &str {
        &self.settings.display_name
    }

    pub fn issuer(&self) -> &str {
        &self.settings.issuer
    }

    /// True when the callback URL is fixed by the configuration (not taken from the request).
    pub fn public_url_configured(&self) -> bool {
        self.settings.configured_redirect_uri.is_some()
    }

    /// True when signing out should also end the session at the provider.
    pub fn logout_redirect(&self) -> bool {
        self.settings.logout_redirect
    }

    // ---- the public addresses ----

    /// The application's addresses: from the configuration, else from how this request arrived.
    pub fn resolve_urls(&self, origin: Option<Origin<'_>>) -> Result<AppUrls, OidcError> {
        let bad = |why: &str| OidcError::new(OidcErrorCode::BadCallback, why.to_owned());
        let (app_url, redirect_uri) = match (
            &self.settings.configured_redirect_uri,
            &self.settings.configured_app_url,
        ) {
            (Some(redirect), Some(app)) => (app.clone(), redirect.clone()),
            _ => {
                let origin = origin.ok_or_else(|| bad("cannot work out the public URL"))?;
                if !matches!(origin.scheme, "http" | "https")
                    || origin.host.is_empty()
                    || origin.host.len() > 255
                    || !origin.host.chars().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']')
                    })
                {
                    return Err(bad("the Host of the request is not usable"));
                }
                let app = format!(
                    "{}://{}{}",
                    origin.scheme, origin.host, self.settings.base_path
                );
                let redirect = format!("{app}{CALLBACK_SUFFIX}");
                (app, redirect)
            }
        };
        let parsed = Url::parse(&redirect_uri).map_err(|_| bad("the callback URL is not valid"))?;
        if parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || !parsed.path().ends_with(CALLBACK_SUFFIX)
        {
            return Err(bad("the callback URL is not valid"));
        }
        let cookie_path = parsed
            .path()
            .strip_suffix("callback")
            .unwrap_or("/")
            .to_owned();
        Ok(AppUrls {
            app_url,
            redirect_uri,
            cookie_path,
        })
    }

    // ---- network ----

    fn classify(error: &reqwest::Error) -> OidcErrorCode {
        let mut text = error.to_string();
        let mut source = std::error::Error::source(error);
        while let Some(inner) = source {
            text.push(' ');
            text.push_str(&inner.to_string());
            source = inner.source();
        }
        classify_transport(&text, error.is_connect() || error.is_request())
    }

    async fn read_body(response: reqwest::Response) -> Result<(Vec<u8>, Option<i64>), OidcError> {
        let date = response
            .headers()
            .get(reqwest::header::DATE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_http_date);
        let mut response = response;
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    body.extend_from_slice(&chunk);
                    if body.len() > MAX_BODY {
                        return Err(OidcError::new(
                            OidcErrorCode::IdpError,
                            "the answer of the provider is too large",
                        ));
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    return Err(OidcError::new(
                        Self::classify(&e),
                        "reading the answer failed",
                    ));
                }
            }
        }
        let offset = date.map(|d| d - i64::try_from(crate::session::unix_now()).unwrap_or(0));
        Ok((body, offset))
    }

    /// GET a document of the provider (discovery, key set). A non-2xx answer is `on_status`.
    async fn fetch(&self, url: &str, on_status: OidcErrorCode) -> Result<Vec<u8>, OidcError> {
        let response = self
            .http
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| OidcError::new(Self::classify(&e), format!("GET {url} failed")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(OidcError::new(
                on_status,
                format!("GET {url} answered {}", status.as_u16()),
            ));
        }
        Ok(Self::read_body(response).await?.0)
    }

    /// The discovery document, cached for an hour; a stale copy is used when a refresh fails.
    pub async fn discovery(&self) -> Result<Arc<Discovery>, OidcError> {
        if let Some(cached) = &*self.discovery.read().await
            && cached.fetched.elapsed() < CACHE_TTL
        {
            return Ok(cached.value.clone());
        }
        let _guard = self.discovery_lock.lock().await;
        if let Some(cached) = &*self.discovery.read().await
            && cached.fetched.elapsed() < CACHE_TTL
        {
            return Ok(cached.value.clone());
        }
        match self.fetch_discovery().await {
            Ok(fresh) => {
                let fresh = Arc::new(fresh);
                *self.discovery.write().await = Some(Cached {
                    value: fresh.clone(),
                    fetched: Instant::now(),
                });
                Ok(fresh)
            }
            Err(e) => {
                if let Some(stale) = &*self.discovery.read().await {
                    tracing::warn!(code = %e.code, "oidc discovery refresh failed, using the previous document");
                    return Ok(stale.value.clone());
                }
                Err(e)
            }
        }
    }

    async fn fetch_discovery(&self) -> Result<Discovery, OidcError> {
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.settings.issuer.trim_end_matches('/')
        );
        let body = self.fetch(&url, OidcErrorCode::DiscoveryFailed).await?;
        let raw: RawDiscovery = serde_json::from_slice(&body).map_err(|_| {
            OidcError::new(
                OidcErrorCode::DiscoveryFailed,
                "the discovery document is not valid JSON",
            )
        })?;
        let missing = |name: &str| {
            OidcError::new(
                OidcErrorCode::DiscoveryFailed,
                format!("the discovery document has no {name}"),
            )
        };
        let issuer = raw.issuer.ok_or_else(|| missing("issuer"))?;
        if issuer != self.settings.issuer {
            return Err(OidcError::new(
                OidcErrorCode::IssuerMismatch,
                format!(
                    "the provider announces the issuer {issuer:?} but auth.oidc.issuer is {:?}",
                    self.settings.issuer
                ),
            ));
        }
        let authorization_endpoint = raw
            .authorization_endpoint
            .ok_or_else(|| missing("authorization_endpoint"))?;
        let token_endpoint = raw
            .token_endpoint
            .ok_or_else(|| missing("token_endpoint"))?;
        let jwks_uri = raw.jwks_uri.ok_or_else(|| missing("jwks_uri"))?;
        let plain_http_ok = self.settings.issuer.starts_with("http://");
        let mut endpoints = vec![
            ("authorization_endpoint", &authorization_endpoint),
            ("token_endpoint", &token_endpoint),
            ("jwks_uri", &jwks_uri),
        ];
        if let Some(end) = &raw.end_session_endpoint {
            endpoints.push(("end_session_endpoint", end));
        }
        for (name, value) in endpoints {
            let ok = Url::parse(value).ok().is_some_and(|u| {
                u.host_str().is_some()
                    && (u.scheme() == "https"
                        || (u.scheme() == "http"
                            && (plain_http_ok || u.host_str().is_some_and(is_loopback))))
            });
            if !ok {
                return Err(OidcError::new(
                    OidcErrorCode::DiscoveryFailed,
                    format!("{name} of the discovery document is not an https URL"),
                ));
            }
        }
        if let Some(methods) = &raw.code_challenge_methods_supported
            && !methods.iter().any(|m| m == "S256")
        {
            return Err(OidcError::new(
                OidcErrorCode::DiscoveryFailed,
                "the provider does not support PKCE with S256",
            ));
        }
        Ok(Discovery {
            issuer,
            authorization_endpoint,
            token_endpoint,
            jwks_uri,
            end_session_endpoint: raw.end_session_endpoint,
            id_token_signing_alg_values_supported: raw.id_token_signing_alg_values_supported,
        })
    }

    /// The signing keys for a token, fetching or refreshing the set when needed: never fetched,
    /// older than an hour, or without a key for the token's `kid` (at most every 30 seconds).
    async fn keys_for(
        &self,
        discovery: &Discovery,
        token: &jwt::Token,
    ) -> Result<Arc<jwt::JwkSet>, OidcError> {
        let usable = |cached: &Option<Cached<jwt::JwkSet>>| -> Option<Arc<jwt::JwkSet>> {
            let cached = cached.as_ref()?;
            (cached.fetched.elapsed() < CACHE_TTL
                && !cached
                    .value
                    .candidates(token.kid.as_deref(), token.alg)
                    .is_empty())
            .then(|| cached.value.clone())
        };
        if let Some(set) = usable(&*self.jwks.read().await) {
            return Ok(set);
        }
        let mut last_forced = self.jwks_lock.lock().await;
        if let Some(set) = usable(&*self.jwks.read().await) {
            return Ok(set);
        }
        let have_cache = self.jwks.read().await.is_some();
        if have_cache {
            // Either the set is older than an hour (refresh it) or it lacks this token's key. The
            // second is throttled: one refresh per JWKS_MIN_REFRESH, so a stream of tokens with
            // keys the provider does not have cannot make this server hammer it.
            let stale = self
                .jwks
                .read()
                .await
                .as_ref()
                .is_some_and(|c| c.fetched.elapsed() >= CACHE_TTL);
            if !stale
                && last_forced.is_some_and(|at| at.elapsed() < JWKS_MIN_REFRESH)
                && let Some(cached) = &*self.jwks.read().await
            {
                return Ok(cached.value.clone());
            }
            *last_forced = Some(Instant::now());
        }
        match self
            .fetch(&discovery.jwks_uri, OidcErrorCode::DiscoveryFailed)
            .await
        {
            Ok(body) => {
                let set = jwt::JwkSet::parse(&body)
                    .map_err(|why| OidcError::new(OidcErrorCode::DiscoveryFailed, why))?;
                let set = Arc::new(set);
                *self.jwks.write().await = Some(Cached {
                    value: set.clone(),
                    fetched: Instant::now(),
                });
                Ok(set)
            }
            Err(e) => {
                if let Some(old) = &*self.jwks.read().await {
                    tracing::warn!(code = %e.code, "oidc key set refresh failed, using the previous keys");
                    return Ok(old.value.clone());
                }
                Err(e)
            }
        }
    }

    /// Fetches the discovery document and the key set once, to find configuration mistakes at
    /// start (a failure is a warning, never fatal: the provider may come up later).
    pub async fn check(&self) -> Result<CheckReport, OidcError> {
        let discovery = self.discovery().await?;
        let body = self
            .fetch(&discovery.jwks_uri, OidcErrorCode::DiscoveryFailed)
            .await?;
        let set = jwt::JwkSet::parse(&body)
            .map_err(|why| OidcError::new(OidcErrorCode::DiscoveryFailed, why))?;
        let signing_keys = set.len();
        *self.jwks.write().await = Some(Cached {
            value: Arc::new(set),
            fetched: Instant::now(),
        });
        Ok(CheckReport {
            issuer: discovery.issuer.clone(),
            signing_keys,
            end_session: discovery.end_session_endpoint.is_some(),
            algorithms: discovery.id_token_signing_alg_values_supported.clone(),
        })
    }

    // ---- the flow ----

    /// Starts a sign-in at `now` (unix seconds): new `state`, `nonce`, and PKCE verifier, and the
    /// address to send the browser to. `next` is validated by [`sanitize_next`] here.
    pub async fn begin(
        &self,
        urls: AppUrls,
        next: Option<&str>,
        now: u64,
    ) -> Result<Begin, OidcError> {
        let discovery = self.discovery().await?;
        let random = |n| {
            flow::random_token(n).ok_or_else(|| {
                OidcError::new(OidcErrorCode::IdpError, "the system random source failed")
            })
        };
        let state = FlowState {
            state: random(32)?,
            nonce: random(32)?,
            verifier: random(48)?,
            redirect_uri: urls.redirect_uri.clone(),
            next: next.and_then(sanitize_next),
            issued_at: now,
        };
        let mut url = Url::parse(&discovery.authorization_endpoint).map_err(|_| {
            OidcError::new(
                OidcErrorCode::DiscoveryFailed,
                "authorization_endpoint is not a URL",
            )
        })?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.settings.client_id)
            .append_pair("redirect_uri", &state.redirect_uri)
            .append_pair("scope", &self.settings.scopes)
            .append_pair("state", &state.state)
            .append_pair("nonce", &state.nonce)
            .append_pair("code_challenge", &flow::pkce_challenge(&state.verifier))
            .append_pair("code_challenge_method", "S256");
        let cookie_value = self.flows.encode(&state).ok_or_else(|| {
            OidcError::new(OidcErrorCode::IdpError, "cannot seal the sign-in state")
        })?;
        Ok(Begin {
            authorize_url: url.into(),
            cookie_value,
            urls,
        })
    }

    /// Finishes a sign-in: checks the state against the cookie, trades the code for tokens,
    /// verifies the ID token, and reads the identity from it. `now` is unix seconds.
    pub async fn complete(
        &self,
        params: &CallbackParams,
        cookie: Option<&str>,
        now: u64,
    ) -> Result<Completed, OidcError> {
        let flow = cookie
            .and_then(|value| self.flows.decode(value, now))
            .ok_or_else(|| {
                OidcError::new(
                    OidcErrorCode::StateMismatch,
                    "the sign-in cookie is missing, expired, or not valid",
                )
            })?;
        let state = params.state.as_deref().unwrap_or("");
        if !ct_eq(state.as_bytes(), flow.state.as_bytes()) {
            return Err(OidcError::new(
                OidcErrorCode::StateMismatch,
                "the state of the callback is not the one of this sign-in",
            ));
        }
        if let Some(error) = params.error.as_deref() {
            return Err(map_idp_error(error, params.error_description.as_deref()));
        }
        let code = params
            .code
            .as_deref()
            .filter(|c| !c.is_empty() && c.len() <= MAX_PARAM_LEN)
            .ok_or_else(|| {
                OidcError::new(OidcErrorCode::BadCallback, "the callback has no code")
            })?;
        let discovery = self.discovery().await?;
        let (id_token, idp_clock_offset) = self.exchange(&discovery, code, &flow).await?;
        let claims = self
            .verify_id_token(&discovery, &id_token, &flow.nonce, now, idp_clock_offset)
            .await?;
        let identity = self.identity_of(&claims)?;
        let app_url = flow
            .redirect_uri
            .strip_suffix(CALLBACK_SUFFIX)
            .unwrap_or(&flow.redirect_uri)
            .to_owned();
        Ok(Completed {
            identity,
            next: flow.next.clone(),
            app_url,
        })
    }

    async fn exchange(
        &self,
        discovery: &Discovery,
        code: &str,
        flow: &FlowState,
    ) -> Result<(Zeroizing<String>, Option<i64>), OidcError> {
        let mut form: Vec<(&str, &str)> = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &flow.redirect_uri),
            ("code_verifier", &flow.verifier),
        ];
        let mut request = self.http.post(&discovery.token_endpoint);
        match (&self.secret, self.settings.client_auth) {
            (Some(secret), OidcClientAuth::Basic) => {
                let encode = |s: &str| {
                    url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>()
                };
                let credentials = Zeroizing::new(format!(
                    "{}:{}",
                    encode(&self.settings.client_id),
                    encode(secret)
                ));
                let header =
                    Zeroizing::new(format!("Basic {}", STANDARD.encode(credentials.as_bytes())));
                request = request.header(reqwest::header::AUTHORIZATION, header.as_str());
            }
            (Some(secret), OidcClientAuth::Post) => {
                form.push(("client_id", &self.settings.client_id));
                form.push(("client_secret", secret));
            }
            (None, _) => form.push(("client_id", &self.settings.client_id)),
        }
        let body = Zeroizing::new(
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(form)
                .finish(),
        );
        let response = request
            .header(reqwest::header::ACCEPT, "application/json")
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| {
                OidcError::new(
                    Self::classify(&e),
                    "the request to the token endpoint failed",
                )
            })?;
        let status = response.status();
        let (bytes, offset) = Self::read_body(response).await?;
        let bytes = Zeroizing::new(bytes);
        if !status.is_success() {
            #[derive(Deserialize)]
            struct ErrorBody {
                error: Option<String>,
                error_description: Option<String>,
            }
            let parsed: Option<ErrorBody> = serde_json::from_slice(&bytes).ok();
            let idp_code = parsed
                .as_ref()
                .and_then(|p| p.error.as_deref())
                .map(sanitize_code)
                .unwrap_or_default();
            let description = parsed
                .as_ref()
                .and_then(|p| p.error_description.as_deref())
                .unwrap_or("");
            if mentions_redirect(description) {
                return Err(OidcError::new(
                    OidcErrorCode::RedirectUriMismatch,
                    format!(
                        "the token endpoint answered {} ({idp_code})",
                        status.as_u16()
                    ),
                ));
            }
            return Err(OidcError::new(
                OidcErrorCode::TokenExchangeFailed,
                format!(
                    "the token endpoint answered {} ({idp_code})",
                    status.as_u16()
                ),
            ));
        }
        #[derive(Deserialize)]
        struct TokenBody {
            id_token: Option<String>,
        }
        let parsed: TokenBody = serde_json::from_slice(&bytes).map_err(|_| {
            OidcError::new(
                OidcErrorCode::TokenExchangeFailed,
                "the token endpoint answer is not JSON",
            )
        })?;
        let id_token = parsed.id_token.ok_or_else(|| {
            OidcError::new(
                OidcErrorCode::TokenExchangeFailed,
                "the token response has no id_token (is the openid scope granted?)",
            )
        })?;
        Ok((Zeroizing::new(id_token), offset))
    }

    async fn verify_id_token(
        &self,
        discovery: &Discovery,
        id_token: &str,
        nonce: &str,
        now: u64,
        idp_clock_offset: Option<i64>,
    ) -> Result<Map<String, Value>, OidcError> {
        let token = jwt::Token::parse(id_token)?;
        let announced = &discovery.id_token_signing_alg_values_supported;
        if !announced.is_empty() && !announced.iter().any(|a| a == token.alg.name()) {
            return Err(OidcError::new(
                OidcErrorCode::InvalidToken,
                format!(
                    "the ID token algorithm {} is not among those the provider announces",
                    token.alg.name()
                ),
            ));
        }
        let keys = self.keys_for(discovery, &token).await?;
        let candidates = keys.candidates(token.kid.as_deref(), token.alg);
        if candidates.is_empty() {
            return Err(OidcError::new(
                OidcErrorCode::InvalidSignature,
                "no signing key of the provider matches the ID token (kid or algorithm)",
            ));
        }
        if !candidates.iter().any(|key| token.verified_by(key)) {
            return Err(OidcError::new(
                OidcErrorCode::InvalidSignature,
                "the signature does not verify",
            ));
        }
        let expect = jwt::Expect {
            issuer: &self.settings.issuer,
            client_id: &self.settings.client_id,
            nonce,
            now,
            skew: self.settings.clock_skew,
        };
        match jwt::check_claims(&token.claims, &expect) {
            Ok(()) => Ok(token.claims),
            Err(mut e)
                if matches!(
                    e.code,
                    OidcErrorCode::ExpiredToken | OidcErrorCode::ClockSkew
                ) =>
            {
                // A token that looks expired (or not yet valid) because the clocks differ is a
                // clock problem, which is a different fix; the `Date` of the provider's answer
                // tells the two apart.
                if let Some(offset) = idp_clock_offset
                    && offset.unsigned_abs() > self.settings.clock_skew
                {
                    e.code = OidcErrorCode::ClockSkew;
                    e.detail = format!(
                        "the clock of the provider differs from this server's by {offset} s"
                    );
                }
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    fn identity_of(&self, claims: &Map<String, Value>) -> Result<Identity, OidcError> {
        let names: Vec<&str> = match &self.settings.username_claim {
            Some(name) => vec![name.as_str()],
            None => vec!["preferred_username", "email", "sub"],
        };
        let username = names
            .iter()
            .filter_map(|name| jwt::claim(claims, name))
            .filter_map(Value::as_str)
            .map(str::trim)
            .find(|s| !s.is_empty())
            .ok_or_else(|| {
                OidcError::new(
                    OidcErrorCode::MissingUsernameClaim,
                    format!("the ID token has none of the claims {names:?}"),
                )
            })?;
        if username.len() > MAX_USERNAME_LEN || username.chars().any(|c| c.is_control() || c == ':')
        {
            return Err(OidcError::new(
                OidcErrorCode::MissingUsernameClaim,
                "the user name claim is too long or has characters that cannot be used",
            ));
        }
        let groups = self
            .settings
            .groups_claim
            .as_deref()
            .and_then(|path| jwt::groups(claims, path));
        if !self.settings.allowed_groups.is_empty() {
            let Some(groups) = &groups else {
                let overage = claims.contains_key("_claim_names");
                if overage {
                    return Err(OidcError::new(
                        OidcErrorCode::MissingGroupsClaim,
                        "the ID token has no groups claim (it announces a groups overage: the \
                         provider sent too many groups; assign groups to the application or \
                         use app roles)",
                    ));
                }
                // Some providers (Keycloak) leave the claim out for a user without groups, so a
                // missing claim is the answer "in none of the allowed groups". The detail tells the
                // administrator about the other cause (no groups mapper at the provider): if every
                // user is refused, look at `auth.oidc.groups_claim` and the mapper.
                return Err(OidcError::new(
                    OidcErrorCode::NotInAllowedGroups,
                    "the ID token has no groups claim: the user has no groups, or the provider \
                     does not send the claim (check auth.oidc.groups_claim and the groups mapper)",
                ));
            };
            if !groups
                .iter()
                .any(|g| self.settings.allowed_groups.contains(g))
            {
                return Err(OidcError::new(
                    OidcErrorCode::NotInAllowedGroups,
                    "the user is in none of auth.oidc.allowed_groups",
                ));
            }
        }
        Ok(Identity {
            username: username.to_owned(),
            groups: groups.unwrap_or_default(),
        })
    }

    /// The address to send the browser to for ending the session at the provider (RP-initiated
    /// logout), or `None` when `logout_redirect` is off, the provider has no
    /// `end_session_endpoint`, or it cannot be found out. No `id_token_hint` is sent: keeping the
    /// ID token would make the session cookie large and every request carry it, and the
    /// specification only recommends the hint; `client_id` and the post-logout address are sent
    /// instead.
    pub async fn logout_url(&self, app_url: &str) -> Option<String> {
        if !self.settings.logout_redirect {
            return None;
        }
        let discovery = self.discovery().await.ok()?;
        let endpoint = discovery.end_session_endpoint.as_deref()?;
        let mut url = Url::parse(endpoint).ok()?;
        url.query_pairs_mut()
            .append_pair("client_id", &self.settings.client_id)
            .append_pair("post_logout_redirect_uri", &format!("{app_url}/"));
        Some(url.into())
    }
}

#[async_trait]
impl AuthProvider for OidcProvider {
    fn name(&self) -> &'static str {
        "oidc"
    }

    fn forwards_credentials(&self) -> bool {
        false
    }

    fn as_oidc(&self) -> Option<&OidcProvider> {
        Some(self)
    }

    async fn authenticate(&self, _credentials: &Credentials) -> Result<Identity, AuthError> {
        Err(AuthError::Config(
            "single sign-on has no password login: use GET /api/auth/oidc/login".into(),
        ))
    }
}

/// The secret: the environment, else the file, else the key of the config file.
fn load_secret(
    config: &OidcConfig,
    env_secret: Option<&str>,
) -> Result<Option<Zeroizing<String>>, AuthError> {
    if let Some(value) = env_secret.map(str::trim).filter(|v| !v.is_empty()) {
        return Ok(Some(Zeroizing::new(value.to_owned())));
    }
    if let Some(path) = config
        .client_secret_file
        .as_deref()
        .filter(|p| !p.is_empty())
    {
        let text = Zeroizing::new(std::fs::read_to_string(path).map_err(|e| {
            AuthError::Config(format!(
                "cannot read auth.oidc.client_secret_file {path}: {e}"
            ))
        })?);
        let value = text.trim();
        if value.is_empty() {
            return Err(AuthError::Config(format!(
                "auth.oidc.client_secret_file {path} is empty"
            )));
        }
        return Ok(Some(Zeroizing::new(value.to_owned())));
    }
    if let Some(value) = config.client_secret.as_deref().filter(|v| !v.is_empty()) {
        tracing::warn!(
            "auth.oidc.client_secret is written into the config file: prefer \
             auth.oidc.client_secret_file or the environment variable {CLIENT_SECRET_ENV_VAR}"
        );
        return Ok(Some(Zeroizing::new(value.to_owned())));
    }
    Ok(None)
}

/// A `next` target is an in-app hash route: `#/...`, printable ASCII without spaces or
/// backslashes, not the login page. Anything else is dropped, so the redirect after signing in
/// can only ever land inside the application.
pub fn sanitize_next(next: &str) -> Option<String> {
    let ok = next.starts_with("#/")
        && next.len() <= MAX_NEXT_LEN
        && !next.starts_with("#/login")
        && next
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && b != b'\\');
    ok.then(|| next.to_owned())
}

/// Keeps an error code of the provider to what such codes look like.
fn sanitize_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .take(40)
        .collect()
}

fn mentions_redirect(description: &str) -> bool {
    let d = description.to_ascii_lowercase();
    d.contains("redirect_uri") || d.contains("redirect uri") || d.contains("redirect url")
}

/// The error of a callback that carries `error=...`.
fn map_idp_error(error: &str, description: Option<&str>) -> OidcError {
    let code = sanitize_code(error);
    let detail = format!("the provider answered error={code}");
    if mentions_redirect(description.unwrap_or("")) || code == "invalid_redirect_uri" {
        return OidcError::new(OidcErrorCode::RedirectUriMismatch, detail);
    }
    match code.as_str() {
        "access_denied" => OidcError::new(OidcErrorCode::AccessDenied, detail),
        _ => OidcError::new(OidcErrorCode::IdpError, detail),
    }
}

/// TLS and connection failures from the text of an error chain.
fn classify_transport(text: &str, connecting: bool) -> OidcErrorCode {
    let t = text.to_ascii_lowercase();
    let tls = [
        "certificate",
        "tls",
        "handshake",
        "unknownissuer",
        "unknown issuer",
        "ssl",
        "corrupt message",
        "invalid peer",
        "peer is incompatible",
        "peer sent",
        "received fatal alert",
        "verifier",
    ]
    .iter()
    .any(|needle| t.contains(needle));
    if tls && (connecting || t.contains("certificate")) {
        OidcErrorCode::IdpUnreachableTls
    } else {
        OidcErrorCode::IdpUnreachable
    }
}

/// Parses an HTTP date in the preferred form (`Sun, 06 Nov 1994 08:49:37 GMT`) to unix seconds.
fn parse_http_date(text: &str) -> Option<i64> {
    let rest = text.split_once(", ")?.1;
    let mut it = rest.split_whitespace();
    let day: i64 = it.next()?.parse().ok()?;
    let month = match it.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = it.next()?.parse().ok()?;
    let mut time = it.next()?.split(':');
    let (h, m, s): (i64, i64, i64) = (
        time.next()?.parse().ok()?,
        time.next()?.parse().ok()?,
        time.next()?.parse().ok()?,
    );
    if it.next()? != "GMT" || !(1..=31).contains(&day) || h > 23 || m > 59 || s > 60 {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_targets_stay_inside_the_app() {
        for ok in [
            "#/connect",
            "#/c/prod/indices?q=a%20b",
            "#/c/x/index/logs-2024.01",
        ] {
            assert_eq!(sanitize_next(ok).as_deref(), Some(ok));
        }
        for bad in [
            "",
            "/connect",
            "//evil.example",
            "https://evil.example",
            "javascript:alert(1)",
            "#/login",
            "#/login?next=%23%2Fconnect",
            "#/a b",
            "#/a\\b",
            "#/a\r\nSet-Cookie: x=1",
            "#/\u{e9}",
        ] {
            assert_eq!(sanitize_next(bad), None, "{bad:?}");
        }
        assert_eq!(sanitize_next(&format!("#/{}", "a".repeat(600))), None);
    }

    #[test]
    fn idp_errors_are_mapped() {
        assert_eq!(
            map_idp_error("access_denied", None).code,
            OidcErrorCode::AccessDenied
        );
        assert_eq!(
            map_idp_error("invalid_request", Some("Invalid parameter: redirect_uri")).code,
            OidcErrorCode::RedirectUriMismatch
        );
        assert_eq!(
            map_idp_error("server_error", Some("boom")).code,
            OidcErrorCode::IdpError
        );
        // Whatever the provider sends is cut down to the shape of an error code in the detail.
        let e = map_idp_error("x<script>\n", None);
        assert!(!e.detail.contains('<') && !e.detail.contains('\n'));
    }

    #[test]
    fn transport_errors_are_told_apart() {
        assert_eq!(
            classify_transport(
                "error sending request invalid peer certificate: UnknownIssuer",
                true
            ),
            OidcErrorCode::IdpUnreachableTls
        );
        assert_eq!(
            classify_transport(
                "error trying to connect: tcp connect error: Connection refused",
                true
            ),
            OidcErrorCode::IdpUnreachable
        );
        assert_eq!(
            classify_transport(
                "client error (Connect) received corrupt message of type InvalidContentType",
                true
            ),
            OidcErrorCode::IdpUnreachableTls
        );
        assert_eq!(
            classify_transport("connection reset by peer", true),
            OidcErrorCode::IdpUnreachable
        );
        assert_eq!(
            classify_transport("operation timed out", false),
            OidcErrorCode::IdpUnreachable
        );
    }

    #[test]
    fn http_dates_parse() {
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            parse_http_date("Tue, 29 Feb 2028 12:00:00 GMT"),
            Some(1_835_438_400)
        );
        assert_eq!(parse_http_date("yesterday"), None);
        assert_eq!(parse_http_date("Sun, 06 Foo 1994 08:49:37 GMT"), None);
    }
}
