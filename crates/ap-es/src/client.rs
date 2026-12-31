//! Elasticsearch HTTP client: reqwest with rustls, per-cluster in-flight cap, gzip handled off the
//! async runtime, and ES errors mapped to [`EsError`].

use std::io::Read;
use std::sync::{Arc, Once};
use std::time::Duration;

use bytes::Bytes;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

use crate::debug::{CallProbe, Meta};
use crate::error::EsError;

/// Basic-auth credentials of the logged-in user, or none at all ([`BasicAuth::anonymous`], for a
/// cluster without security). `Debug` never prints the password.
#[derive(Clone)]
pub struct BasicAuth {
    pub username: String,
    pub password: String,
    anonymous: bool,
}

impl BasicAuth {
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
            anonymous: false,
        }
    }

    /// No credentials: requests carry no `Authorization` header at all.
    pub fn anonymous() -> Self {
        Self {
            username: String::new(),
            password: String::new(),
            anonymous: true,
        }
    }

    /// True for [`BasicAuth::anonymous`].
    pub fn is_anonymous(&self) -> bool {
        self.anonymous
    }

    /// Adds the `Authorization` header unless the auth is anonymous.
    fn apply(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if self.anonymous {
            builder
        } else {
            builder.basic_auth(&self.username, Some(&self.password))
        }
    }
}

impl std::fmt::Debug for BasicAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.anonymous {
            return f.write_str("BasicAuth(anonymous)");
        }
        f.debug_struct("BasicAuth")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Where and how to reach one cluster (credentials are passed per call).
#[derive(Debug, Clone)]
pub struct EsTarget {
    /// For example `https://es.example.com:9200` (a path prefix is allowed, userinfo is not).
    pub base_url: String,
    /// Skip certificate verification, like `curl --insecure`.
    pub insecure: bool,
    /// Extra trusted CA certificates (PEM bundle).
    pub ca_pem: Option<Vec<u8>>,
    /// Client certificate and key for a cluster that requires mutual TLS.
    pub client_identity: Option<crate::identity::ClientIdentity>,
}

/// Tunables of an [`EsClient`].
#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// Cap on concurrent requests to this cluster (default 4).
    pub max_inflight: usize,
    /// Whole-request timeout, including the body (default 30 s; big `_cat` calls are slow).
    pub request_timeout: Duration,
    /// TCP and TLS connect timeout (default 10 s).
    pub connect_timeout: Duration,
    /// Cap on a (decompressed) response body (default 1 GiB), a guard against runaway responses.
    pub max_body_bytes: usize,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            max_inflight: 4,
            request_timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
            max_body_bytes: 1 << 30,
        }
    }
}

impl ClientOptions {
    /// Options with the in-flight cap from `ap_config::CacheConfig`.
    pub fn from_cache_config(cache: &ap_config::CacheConfig) -> Self {
        Self {
            max_inflight: cache.max_inflight_per_cluster,
            ..Self::default()
        }
    }
}

/// A response body as received: possibly still gzip-compressed. Decoding is CPU work, so callers
/// do it on the blocking pool ([`RawBody::decode`]).
#[derive(Debug, Clone)]
pub struct RawBody {
    pub bytes: Bytes,
    pub gzip: bool,
}

impl RawBody {
    /// Decompresses when needed. Synchronous and CPU-bound: call from `spawn_blocking`.
    pub fn decode(self, max_len: usize) -> Result<Bytes, EsError> {
        if !self.gzip {
            return Ok(self.bytes);
        }
        let mut out = Vec::with_capacity(self.bytes.len().saturating_mul(6).min(max_len));
        let mut decoder = flate2::read::GzDecoder::new(&self.bytes[..]).take(max_len as u64 + 1);
        decoder
            .read_to_end(&mut out)
            .map_err(|e| EsError::Invalid(format!("bad gzip body: {e}")))?;
        if out.len() > max_len {
            return Err(EsError::Invalid("response body too large".to_owned()));
        }
        Ok(Bytes::from(out))
    }
}

/// `GET /`: cluster name and version.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct EsInfo {
    pub cluster_name: String,
    pub version: EsInfoVersion,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct EsInfoVersion {
    pub number: String,
}

/// The answer to [`EsClient::probe_get`].
#[derive(Debug, Clone)]
pub struct ProbeReply {
    pub status: u16,
    /// The start of the body (at most the cap that was asked for).
    pub body: Vec<u8>,
    pub truncated: bool,
    /// The answer carried an `X-Elastic-Product` header (not on every Elasticsearch answer: a 401
    /// does not).
    pub elastic_product: bool,
}

/// The in-flight slot of one request, and the background place that goes with it when the request
/// is background work.
struct Permits<'a> {
    _background: Option<tokio::sync::SemaphorePermit<'a>>,
    _slot: tokio::sync::SemaphorePermit<'a>,
}

/// Cheap to clone (`Arc` inside). One per cluster target; share it between users so the
/// in-flight cap and the connection pool are per cluster.
#[derive(Clone)]
pub struct EsClient {
    inner: Arc<Inner>,
    /// Requests of this handle are background work (snapshot refreshes): see
    /// [`EsClient::for_background`].
    background: bool,
    /// Processor counts of the nodes as the account behind this handle saw them. Every user's
    /// snapshot cache makes its own handle with [`EsClient::with_own_core_cache`], so counts
    /// fetched under one account are never shown to another.
    cores: Arc<crate::cores::CoreCache>,
}

struct Inner {
    http: reqwest::Client,
    base: String,
    /// Host name or address of the cluster, scrubbed from transport error messages.
    host: String,
    insecure: bool,
    /// What the client was built from, so [`EsClient::fresh`] can make an independent twin.
    target: EsTarget,
    permits: Semaphore,
    /// Background work takes one of these before it takes a `permits` slot, so it never holds
    /// all of them.
    background_permits: Semaphore,
    options: ClientOptions,
}

impl std::fmt::Debug for EsClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EsClient")
            .field("base", &self.inner.base)
            .field("insecure", &self.inner.insecure)
            .finish()
    }
}

/// Bodies below this size are decompressed inline instead of hopping to the blocking pool.
const INLINE_DECODE_LIMIT: usize = 16 * 1024;

pub(crate) fn install_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Err means another provider is already installed, which is fine.
        // The ring provider is deprecated only because it has no post-quantum key exchange; switching to aws-lc-rs would add a C build.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Installs the ring crypto provider as the process default (idempotent). Integration tests that
/// build their own rustls configs call it first.
#[doc(hidden)]
pub fn install_crypto_provider_for_tests() {
    install_crypto_provider();
}

impl EsClient {
    pub fn new(target: &EsTarget, options: ClientOptions) -> Result<Self, EsError> {
        install_crypto_provider();
        let url = reqwest::Url::parse(&target.base_url)
            .map_err(|e| EsError::Config(format!("invalid cluster URL: {e}")))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(EsError::Config(
                "cluster URL must be http or https".to_owned(),
            ));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(EsError::Config(
                "credentials must not be part of the cluster URL".to_owned(),
            ));
        }
        let base = target.base_url.trim_end_matches('/').to_owned();

        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("aperio/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(options.connect_timeout)
            .tcp_keepalive(Duration::from_secs(60))
            .pool_idle_timeout(Duration::from_secs(90))
            // Redirects from ES are never followed (SSRF, ARCHITECTURE 8).
            .redirect(reqwest::redirect::Policy::none());
        if target.insecure {
            builder = builder.danger_accept_invalid_certs(true);
        }
        if let Some(pem) = &target.ca_pem {
            let certs = reqwest::Certificate::from_pem_bundle(pem)
                .map_err(|e| EsError::Config(format!("invalid CA bundle: {e}")))?;
            if certs.is_empty() {
                return Err(EsError::Config(
                    "CA bundle contains no certificate".to_owned(),
                ));
            }
            for cert in certs {
                builder = builder.add_root_certificate(cert);
            }
        }
        if let Some(identity) = &target.client_identity {
            builder = builder.identity(identity.to_reqwest().map_err(EsError::Config)?);
        }
        let http = builder.build().map_err(|e| {
            EsError::Config(format!("cannot build HTTP client: {}", e.without_url()))
        })?;
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                host: url.host_str().unwrap_or_default().to_owned(),
                base,
                insecure: target.insecure,
                target: target.clone(),
                permits: Semaphore::new(options.max_inflight.max(1)),
                background_permits: Semaphore::new(options.max_inflight.saturating_sub(1).max(1)),
                options,
            }),
            background: false,
            cores: Arc::default(),
        })
    }

    /// A new client for the same target with connections of its own (nothing shared with this one:
    /// no pooled connection, no in-flight cap). The connection test uses it so that every stage
    /// really opens a connection and the shared client's pool and cap stay untouched.
    pub fn fresh(&self) -> Result<EsClient, EsError> {
        EsClient::new(&self.inner.target, self.inner.options.clone())
    }

    /// A handle to the same cluster (same connections, same in-flight cap) whose requests are
    /// background work. Such requests, the snapshot refreshes that every user's cache makes every
    /// interval, leave at least one slot of the cap free (with a cap of one there is no reserve):
    /// without that, a hundred refreshes queued in front of an index detail or an ILM page made
    /// it wait seconds for a slot.
    pub fn for_background(&self) -> EsClient {
        EsClient {
            inner: Arc::clone(&self.inner),
            background: true,
            cores: Arc::clone(&self.cores),
        }
    }

    /// This handle, or its background form when `background` is true.
    pub fn scoped(&self, background: bool) -> EsClient {
        if background {
            self.for_background()
        } else {
            self.clone()
        }
    }

    /// A handle to the same cluster (connections, in-flight cap) with an empty processor-count
    /// cache of its own: one per account, so nothing fetched under one account reaches another.
    pub fn with_own_core_cache(&self) -> EsClient {
        EsClient {
            inner: Arc::clone(&self.inner),
            background: self.background,
            cores: Arc::default(),
        }
    }

    /// True when this client presents a client certificate (mutual TLS).
    pub fn has_client_identity(&self) -> bool {
        self.inner.target.client_identity.is_some()
    }

    /// The date problem (expired, not yet valid) of the client certificate, if it has one.
    pub fn client_cert_date_problem(&self) -> Option<crate::identity::CertDateProblem> {
        self.inner
            .target
            .client_identity
            .as_ref()
            .and_then(crate::identity::ClientIdentity::current_date_problem)
    }

    /// True when certificate verification is disabled for this cluster.
    pub fn insecure(&self) -> bool {
        self.inner.insecure
    }

    /// True when fewer than half of the in-flight slots are in use: the only time a low-priority
    /// (prefetch) request is let in. It never queues for a slot, so it cannot delay a user.
    pub fn has_room_for_prefetch(&self) -> bool {
        let max = self.inner.options.max_inflight.max(1);
        let in_use = max.saturating_sub(self.inner.permits.available_permits());
        in_use * 2 < max
    }

    pub(crate) fn core_cache(&self) -> &crate::cores::CoreCache {
        &self.cores
    }

    pub fn base_url(&self) -> &str {
        &self.inner.base
    }

    fn meta(&self) -> Meta {
        Meta {
            insecure: self.inner.insecure,
            https: self.inner.base.starts_with("https"),
            max_inflight: self.inner.options.max_inflight.max(1),
        }
    }

    /// Takes an in-flight permit; while debug mode is on it also records how long that took and
    /// how many requests were in flight.
    async fn acquire(&self, probe: &mut CallProbe) -> Result<Permits<'_>, EsError> {
        let waited = ap_debug::on().then(std::time::Instant::now);
        let closed = |_| EsError::Config("client closed".to_owned());
        // The background place first, then the slot: a background request that waits for its
        // place must not hold a slot meanwhile.
        let background = if self.background {
            Some(
                self.inner
                    .background_permits
                    .acquire()
                    .await
                    .map_err(closed)?,
            )
        } else {
            None
        };
        let permit = Permits {
            _background: background,
            _slot: self.inner.permits.acquire().await.map_err(closed)?,
        };
        if let Some(waited) = waited {
            probe.permit_wait = waited.elapsed();
            probe.inflight = self
                .inner
                .options
                .max_inflight
                .max(1)
                .saturating_sub(self.inner.permits.available_permits());
        }
        Ok(permit)
    }

    pub fn max_body_bytes(&self) -> usize {
        self.inner.options.max_body_bytes
    }

    /// Fetches the body as received (gzip not yet decoded). Holds an in-flight permit until the
    /// whole body is read.
    pub async fn get_raw(
        &self,
        auth: &BasicAuth,
        path_and_query: &str,
    ) -> Result<RawBody, EsError> {
        self.get_raw_timeout(auth, path_and_query, self.inner.options.request_timeout)
            .await
    }

    /// Like [`EsClient::get_raw`] with an explicit timeout.
    pub async fn get_raw_timeout(
        &self,
        auth: &BasicAuth,
        path_and_query: &str,
        timeout: Duration,
    ) -> Result<RawBody, EsError> {
        if !ap_debug::on() {
            return self
                .get_raw_probed(auth, path_and_query, timeout, &mut CallProbe::default())
                .await;
        }
        let started = std::time::Instant::now();
        let mut probe = CallProbe::default();
        let result = self
            .get_raw_probed(auth, path_and_query, timeout, &mut probe)
            .await;
        crate::debug::call(
            "GET",
            path_and_query,
            started.elapsed(),
            &probe,
            result.as_ref().err(),
            &self.meta(),
        );
        result
    }

    async fn get_raw_probed(
        &self,
        auth: &BasicAuth,
        path_and_query: &str,
        timeout: Duration,
        probe: &mut CallProbe,
    ) -> Result<RawBody, EsError> {
        let inner = &self.inner;
        let url = if path_and_query.starts_with('/') {
            format!("{}{}", inner.base, path_and_query)
        } else {
            format!("{}/{}", inner.base, path_and_query)
        };
        let _permit = self.acquire(probe).await?;
        let sent = ap_debug::on().then(std::time::Instant::now);
        let mut response = auth
            .apply(inner.http.get(url))
            .header(reqwest::header::ACCEPT_ENCODING, "gzip")
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| transport_error(e, &inner.host))?;

        let status = response.status().as_u16();
        probe.status = status;
        if let Some(sent) = sent {
            probe.first_byte = sent.elapsed();
        }
        let gzip = response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
        probe.gzip = gzip;
        // The cap applies to the compressed size here and again to the decompressed size.
        let cap = inner.options.max_body_bytes;
        let mut body: Vec<u8> = Vec::with_capacity(
            response
                .content_length()
                .map(|n| n.min(cap as u64) as usize)
                .unwrap_or(0),
        );
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| transport_error(e, &inner.host))?
        {
            if body.len() + chunk.len() > cap {
                return Err(EsError::Invalid("response body too large".to_owned()));
            }
            body.extend_from_slice(&chunk);
        }
        probe.wire_bytes = body.len();
        let raw = RawBody {
            bytes: Bytes::from(body),
            gzip,
        };
        if (200..300).contains(&status) {
            Ok(raw)
        } else {
            // Error bodies are small; decode inline.
            let decoded = raw.decode(1 << 20).unwrap_or_default();
            Err(EsError::from_response(status, &decoded))
        }
    }

    /// Fetches and fully decodes a body. Large gzip bodies are decompressed on the blocking pool.
    pub async fn get_bytes(
        &self,
        auth: &BasicAuth,
        path_and_query: &str,
    ) -> Result<Bytes, EsError> {
        let raw = self.get_raw(auth, path_and_query).await?;
        let max = self.max_body_bytes();
        if raw.gzip && raw.bytes.len() > INLINE_DECODE_LIMIT {
            tokio::task::spawn_blocking(move || raw.decode(max))
                .await
                .map_err(|e| {
                    tracing::error!(error = %e, "decode task failed");
                    EsError::Invalid("internal decode task failed".to_owned())
                })?
        } else {
            raw.decode(max)
        }
    }

    /// One probe request of the connection test: the status and the first `max_body` bytes of the
    /// body of whatever answered, with no error mapping and no in-flight slot (the caller owns the
    /// client). Redirects are not followed. The body is read to find out what answered, never
    /// to be passed on: see `connprobe`.
    pub async fn probe_get(
        &self,
        auth: &BasicAuth,
        path_and_query: &str,
        timeout: Duration,
        max_body: usize,
    ) -> Result<ProbeReply, EsError> {
        let inner = &self.inner;
        let url = if path_and_query.starts_with('/') {
            format!("{}{}", inner.base, path_and_query)
        } else {
            format!("{}/{}", inner.base, path_and_query)
        };
        let mut response = auth
            .apply(inner.http.get(url))
            // No compression: the probe reads small bodies as they are.
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| transport_error(e, &inner.host))?;
        let status = response.status().as_u16();
        let elastic_product = response.headers().contains_key("x-elastic-product");
        let mut body: Vec<u8> = Vec::new();
        let mut truncated = false;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| transport_error(e, &inner.host))?
        {
            let room = max_body.saturating_sub(body.len());
            if chunk.len() > room {
                body.extend_from_slice(&chunk[..room]);
                truncated = true;
                break;
            }
            body.extend_from_slice(&chunk);
        }
        Ok(ProbeReply {
            status,
            body,
            truncated,
            elastic_product,
        })
    }

    /// Fetches a small JSON response and deserializes it (parsed inline; not for big bodies).
    pub async fn get_json<T: DeserializeOwned>(
        &self,
        auth: &BasicAuth,
        path_and_query: &str,
    ) -> Result<T, EsError> {
        let bytes = self.get_bytes(auth, path_and_query).await?;
        serde_json::from_slice(&bytes).map_err(|e| EsError::Invalid(e.to_string()))
    }

    /// `GET /`: cluster name and ES version. Doubles as a credentials and connectivity check.
    pub async fn info(&self, auth: &BasicAuth) -> Result<EsInfo, EsError> {
        self.get_json(auth, "/").await
    }

    /// `PUT` with a JSON body; returns the (small, decoded) response body (a thin wrapper over
    /// [`EsClient::send_write`] with the default timeout).
    pub async fn put_json(
        &self,
        auth: &BasicAuth,
        path_and_query: &str,
        body: Bytes,
    ) -> Result<Bytes, EsError> {
        self.send_write(
            auth,
            WriteMethod::Put,
            path_and_query,
            Some(body),
            self.inner.options.request_timeout,
        )
        .await
    }

    /// One REST console request (ARCHITECTURE 5.17): any status of Elasticsearch is a reply, not
    /// an error; only transport failures and the timeout are errors. The URL is the cluster's
    /// base URL plus the already validated path by plain concatenation, checked once more after
    /// parsing (same origin, still under the base path). Redirects are never followed (the
    /// client's policy). The body is read as a stream and dropped at the cap, never buffered
    /// beyond it. Neither the path, the body, nor any header is logged here. The cluster's
    /// in-flight permit is held for the whole call.
    pub async fn console(
        &self,
        auth: &BasicAuth,
        call: ConsoleCall,
    ) -> Result<ConsoleReply, EsError> {
        if !ap_debug::on() {
            return self
                .console_probed(auth, call, &mut CallProbe::default())
                .await;
        }
        let started = std::time::Instant::now();
        let method = call.method.as_str();
        let target = call.path_and_query.clone();
        let mut probe = CallProbe {
            request_bytes: call.body.as_ref().map_or(0, Bytes::len),
            ..CallProbe::default()
        };
        let result = self.console_probed(auth, call, &mut probe).await;
        // Any status of Elasticsearch is a reply here, so the error side is transport only.
        crate::debug::call(
            method,
            &target,
            started.elapsed(),
            &probe,
            result.as_ref().err(),
            &self.meta(),
        );
        result
    }

    async fn console_probed(
        &self,
        auth: &BasicAuth,
        call: ConsoleCall,
        probe: &mut CallProbe,
    ) -> Result<ConsoleReply, EsError> {
        let inner = &self.inner;
        let url = format!("{}{}", inner.base, call.path_and_query);
        self.check_same_target(&url)?;
        let work = async {
            let _permit = self.acquire(probe).await?;
            let started = std::time::Instant::now();
            let method = match call.method {
                crate::console::ConsoleMethod::Get => reqwest::Method::GET,
                crate::console::ConsoleMethod::Post => reqwest::Method::POST,
                crate::console::ConsoleMethod::Put => reqwest::Method::PUT,
                crate::console::ConsoleMethod::Delete => reqwest::Method::DELETE,
                crate::console::ConsoleMethod::Head => reqwest::Method::HEAD,
            };
            let mut builder = auth.apply(inner.http.request(method, url));
            if let Some(body) = call.body {
                builder = builder
                    .header(reqwest::header::CONTENT_TYPE, call.content_type)
                    .body(body);
            }
            let mut response = builder
                .send()
                .await
                .map_err(|e| transport_error(e, &inner.host))?;
            let status = response.status().as_u16();
            probe.status = status;
            probe.first_byte = started.elapsed();
            let mut headers: Vec<(String, String)> = Vec::new();
            for name in crate::console::RESPONSE_HEADERS {
                let values: Vec<&str> = response
                    .headers()
                    .get_all(*name)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .collect();
                if !values.is_empty() {
                    headers.push(((*name).to_owned(), values.join("\n")));
                }
            }
            let cap = call.max_response_bytes;
            let mut body: Vec<u8> = Vec::new();
            let mut truncated = false;
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| transport_error(e, &inner.host))?
            {
                let room = cap - body.len();
                if chunk.len() > room {
                    body.extend_from_slice(&chunk[..room]);
                    truncated = true;
                    break;
                }
                body.extend_from_slice(&chunk);
            }
            probe.wire_bytes = body.len();
            // Dropping the response closes the connection when the body was cut.
            drop(response);
            Ok(ConsoleReply {
                status,
                headers,
                body,
                truncated,
                took: started.elapsed(),
            })
        };
        match tokio::time::timeout(call.timeout, work).await {
            Ok(result) => result,
            Err(_) => Err(EsError::Unavailable(format!(
                "request timed out after {} s",
                call.timeout.as_secs()
            ))),
        }
    }

    /// Defense in depth for [`EsClient::console`]: the URL, as the HTTP library will parse it,
    /// must have the origin of the base URL and a path under the base path.
    fn check_same_target(&self, url: &str) -> Result<(), EsError> {
        let refuse = || EsError::Invalid("the request path leaves the cluster".to_owned());
        let parsed = reqwest::Url::parse(url).map_err(|_| refuse())?;
        let base = reqwest::Url::parse(&self.inner.base)
            .map_err(|e| EsError::Config(format!("invalid cluster URL: {e}")))?;
        let base_path = base.path().trim_end_matches('/');
        let under_base = parsed.path() == base_path
            || parsed.path().starts_with(&format!("{base_path}/"))
            || base_path.is_empty();
        if parsed.origin() != base.origin()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || !under_base
        {
            return Err(refuse());
        }
        Ok(())
    }

    /// A write request (`POST`, `PUT`, or `DELETE`) with an optional JSON body and an explicit
    /// timeout; returns the (small, decoded) response body. Holds an in-flight permit for the
    /// duration of the request. The body is never logged.
    pub async fn send_write(
        &self,
        auth: &BasicAuth,
        method: WriteMethod,
        path_and_query: &str,
        body: Option<Bytes>,
        timeout: Duration,
    ) -> Result<Bytes, EsError> {
        if !ap_debug::on() {
            return self
                .send_write_probed(
                    auth,
                    method,
                    path_and_query,
                    body,
                    timeout,
                    &mut CallProbe::default(),
                )
                .await;
        }
        let started = std::time::Instant::now();
        let mut probe = CallProbe {
            request_bytes: body.as_ref().map_or(0, Bytes::len),
            ..CallProbe::default()
        };
        let verb = match method {
            WriteMethod::Post => "POST",
            WriteMethod::Put => "PUT",
            WriteMethod::Delete => "DELETE",
        };
        let result = self
            .send_write_probed(auth, method, path_and_query, body, timeout, &mut probe)
            .await;
        crate::debug::call(
            verb,
            path_and_query,
            started.elapsed(),
            &probe,
            result.as_ref().err(),
            &self.meta(),
        );
        result
    }

    async fn send_write_probed(
        &self,
        auth: &BasicAuth,
        method: WriteMethod,
        path_and_query: &str,
        body: Option<Bytes>,
        timeout: Duration,
        probe: &mut CallProbe,
    ) -> Result<Bytes, EsError> {
        let inner = &self.inner;
        let url = if path_and_query.starts_with('/') {
            format!("{}{}", inner.base, path_and_query)
        } else {
            format!("{}/{}", inner.base, path_and_query)
        };
        let _permit = self.acquire(probe).await?;
        let sent = ap_debug::on().then(std::time::Instant::now);
        let builder = match method {
            WriteMethod::Post => inner.http.post(url),
            WriteMethod::Put => inner.http.put(url),
            WriteMethod::Delete => inner.http.delete(url),
        };
        let mut builder = auth
            .apply(builder)
            .header(reqwest::header::ACCEPT_ENCODING, "gzip")
            .timeout(timeout);
        if let Some(body) = body {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let response = builder
            .send()
            .await
            .map_err(|e| transport_error(e, &inner.host))?;
        let status = response.status().as_u16();
        probe.status = status;
        if let Some(sent) = sent {
            probe.first_byte = sent.elapsed();
        }
        let gzip = response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
        probe.gzip = gzip;
        let bytes = response
            .bytes()
            .await
            .map_err(|e| transport_error(e, &inner.host))?;
        probe.wire_bytes = bytes.len();
        // Answers to writes are small, except a bulk of failures: decode inline with a cap.
        let decoded = RawBody { bytes, gzip }.decode(16 << 20)?;
        if (200..300).contains(&status) {
            Ok(decoded)
        } else {
            Err(EsError::from_response(status, &decoded))
        }
    }
}

/// One request of the REST console ([`EsClient::console`]).
#[derive(Debug, Clone)]
pub struct ConsoleCall {
    pub method: crate::console::ConsoleMethod,
    /// A path and query that passed [`crate::console::validate_path`].
    pub path_and_query: String,
    pub body: Option<Bytes>,
    /// Sent with the body.
    pub content_type: &'static str,
    /// Total time of the call, queueing for an in-flight permit included.
    pub timeout: Duration,
    /// The body is cut after this many bytes and the rest is never read.
    pub max_response_bytes: usize,
}

/// What Elasticsearch answered a console request with.
#[derive(Debug, Clone)]
pub struct ConsoleReply {
    pub status: u16,
    /// The headers of [`crate::console::RESPONSE_HEADERS`], lower-case names, values of one name
    /// joined with a newline.
    pub headers: Vec<(String, String)>,
    /// At most `max_response_bytes` bytes.
    pub body: Vec<u8>,
    pub truncated: bool,
    /// From the moment the permit was held to the end of the body.
    pub took: Duration,
}

/// HTTP methods of [`EsClient::send_write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMethod {
    Post,
    Put,
    Delete,
}

/// Classifies a reqwest failure without leaking the URL (it could reveal internal hosts in logs
/// that are shown to users) or any header.
fn transport_error(e: reqwest::Error, host: &str) -> EsError {
    let e = e.without_url();
    let what = if e.is_timeout() {
        "request timed out".to_owned()
    } else if e.is_connect() {
        format!("connection failed: {}", root_cause(&e))
    } else if e.is_body() || e.is_decode() {
        format!(
            "connection broke while reading the response: {}",
            root_cause(&e)
        )
    } else {
        format!("request failed: {}", root_cause(&e))
    };
    EsError::Unavailable(scrub_host(what, host))
}

/// Replaces the cluster's host name (or address) in an error message: TLS and DNS errors quote
/// it, and users of a predefined cluster are not told the internal address behind it.
pub(crate) fn scrub_host(message: String, host: &str) -> String {
    if host.is_empty() {
        return message;
    }
    let lower = message.to_ascii_lowercase();
    let host_lower = host.to_ascii_lowercase();
    let mut out = String::with_capacity(message.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(&host_lower) {
        out.push_str(&message[at..at + found]);
        out.push_str("<cluster>");
        at += found + host_lower.len();
    }
    out.push_str(&message[at..]);
    out
}

fn root_cause(e: &dyn std::error::Error) -> String {
    let mut cur = e;
    while let Some(next) = cur.source() {
        cur = next;
    }
    cur.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_errors_do_not_quote_the_cluster_host() {
        let msg = "invalid peer certificate: certificate not valid for name \"Es-Prod.internal\"; \
                   dial es-prod.internal:9200"
            .to_owned();
        let scrubbed = scrub_host(msg, "es-prod.internal");
        assert!(
            !scrubbed.to_ascii_lowercase().contains("es-prod"),
            "{scrubbed}"
        );
        assert!(scrubbed.contains("<cluster>:9200"));
        assert_eq!(scrub_host("plain".to_owned(), "h"), "plain");
        assert_eq!(scrub_host("x".to_owned(), ""), "x");
    }

    #[test]
    fn auth_debug_hides_password() {
        let a = BasicAuth::new("alice", "hunter2");
        let s = format!("{a:?}");
        assert!(s.contains("alice") && !s.contains("hunter2"));
    }

    #[test]
    fn anonymous_auth_is_marked_and_prints_no_credentials() {
        assert!(BasicAuth::anonymous().is_anonymous());
        assert!(!BasicAuth::new("u", "p").is_anonymous());
        // An account with an empty name is still an account, not anonymous.
        assert!(!BasicAuth::new("", "").is_anonymous());
        assert_eq!(
            format!("{:?}", BasicAuth::anonymous()),
            "BasicAuth(anonymous)"
        );
    }

    #[test]
    fn rejects_userinfo_and_bad_scheme() {
        let t = |u: &str| EsTarget {
            base_url: u.to_owned(),
            insecure: false,
            ca_pem: None,
            client_identity: None,
        };
        assert!(EsClient::new(&t("https://u:p@host:9200"), ClientOptions::default()).is_err());
        assert!(EsClient::new(&t("ftp://host"), ClientOptions::default()).is_err());
        assert!(EsClient::new(&t("not a url"), ClientOptions::default()).is_err());
        assert!(EsClient::new(&t("https://host:9200/"), ClientOptions::default()).is_ok());
    }

    #[test]
    fn console_urls_must_stay_on_the_cluster_and_under_its_path_prefix() {
        let client = |base: &str| {
            EsClient::new(
                &EsTarget {
                    base_url: base.to_owned(),
                    insecure: false,
                    ca_pem: None,
                    client_identity: None,
                },
                ClientOptions::default(),
            )
            .expect("client")
        };
        let plain = client("https://es.example:9200");
        let prefixed = client("https://es.example:9200/prefix/");
        for (c, path, ok) in [
            (&plain, "/_cat/indices?v", true),
            (&plain, "/", true),
            (&plain, "//evil.example/x", true),
            (&plain, "@evil.example:80/x", false),
            (&plain, ":80@evil.example/x", false),
            (&plain, ".evil.example/x", false),
            (&prefixed, "/_cat/indices?v", true),
            (&prefixed, "/", true),
            (&prefixed, "@evil.example/x", false),
            (&prefixed, "x/y", false),
        ] {
            let url = format!("{}{path}", c.base_url());
            assert_eq!(c.check_same_target(&url).is_ok(), ok, "{url}");
        }
    }

    #[test]
    fn gzip_roundtrip_and_cap() {
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&vec![b'x'; 10_000]).expect("write");
        let gz = enc.finish().expect("finish");
        let raw = RawBody {
            bytes: Bytes::from(gz),
            gzip: true,
        };
        assert_eq!(raw.clone().decode(1 << 20).expect("decode").len(), 10_000);
        assert!(raw.decode(100).is_err());
    }

    #[test]
    fn own_core_cache_is_separate_but_clones_and_background_handles_share() {
        let client = EsClient::new(
            &EsTarget {
                base_url: "http://127.0.0.1:9".to_owned(),
                insecure: false,
                ca_pem: None,
                client_identity: None,
            },
            ClientOptions::default(),
        )
        .expect("client");
        let own = client.with_own_core_cache();
        client
            .core_cache()
            .store(Some(std::collections::HashMap::from([(
                "n1".to_owned(),
                8,
            )])));
        assert_eq!(client.core_cache().get().get("n1"), Some(&8));
        assert!(
            own.core_cache().get().is_empty(),
            "not visible via the other client"
        );
        assert_eq!(client.clone().core_cache().get().len(), 1);
        assert_eq!(client.for_background().core_cache().get().len(), 1);
        own.core_cache()
            .store(Some(std::collections::HashMap::from([(
                "n2".to_owned(),
                2,
            )])));
        assert!(client.core_cache().get().get("n2").is_none());
    }
}
