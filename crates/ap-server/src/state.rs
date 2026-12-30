//! Shared application state and everything that is built once at startup.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ap_api::{AccountCheck, ClusterAuthMode};
use ap_auth::{
    AuthProvider, COOKIE_NAME, SessionCodec, TabId, clear_cookie_header, cluster_cookie_name,
    is_cookie_path_safe, set_cookie_header, tab_cookie_name,
};
use ap_config::{Config, CredentialCheck, LoginSupport, default_cluster_auth};
use ap_es::identity::ClientIdentity;
use ap_es::{BasicAuth, CacheRegistry, CacheSettings, ClientOptions, EsClient, EsTarget};
use axum::http::HeaderName;
use url::Url;

use crate::allowlist::Allowlist;
use crate::edge::Edge;
use crate::error::ApiErr;
use crate::secret::{DerivedKey, MasterKey};
use crate::throttle::LoginThrottle;
use crate::token::{self, ConnectPayload, TokenSigner};

/// Cap on cached clients of manually typed URLs; the least recently used one is evicted.
const MAX_MANUAL_CLIENTS: usize = 64;
/// Longest accepted manual URL.
const MAX_URL_LEN: usize = 2048;

/// A fatal problem found while starting up (bad config, unreadable file, bad key).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StartupError(pub String);

/// Settings that do not come from the config file.
pub struct StateOptions {
    pub master_key: MasterKey,
    /// Adds the `Secure` attribute to the session cookie (true unless explicitly disabled
    /// for local development over plain http).
    pub secure_cookies: bool,
}

struct ManualClients {
    tick: u64,
    map: HashMap<ConnectPayload, (EsClient, u64)>,
}

/// The client of a cluster and where its credentials come from.
#[derive(Clone)]
pub struct ResolvedCluster {
    pub client: EsClient,
    pub mode: ClusterAuthMode,
    /// How an account typed for this cluster is verified at sign-in (mode `basic` only).
    pub check: CredentialCheck,
    /// Whether the browser's background prefetch is allowed for this cluster (`ui.prefetch`
    /// and `clusters[].prefetch`).
    pub prefetch: bool,
}

/// Cache key of anonymous access (mode `none`): one shared snapshot for every visitor, which is
/// safe because no identity is involved. It cannot equal a user key (those start with a
/// non-empty user name; user names with control characters are refused).
pub const ANONYMOUS_CACHE_KEY: &str = "\u{0}anonymous";

/// Event streams the shared anonymous identity of one cluster may hold open. A named user is
/// limited to [`ap_es::events::MAX_SUBSCRIBERS`] (browser tabs), but every visitor of a cluster
/// in mode `none` is that one identity, so the same limit would leave all but the first few
/// visitors without live updates. This one only guards the open files of the process.
pub const MAX_ANONYMOUS_STREAMS: usize = 512;

/// Everything handlers need. Built once, shared as `Arc<AppState>`.
pub struct AppState {
    pub config: Config,
    /// The application login provider; `None` when the server runs without one
    /// (`auth.provider = "none"`).
    pub auth: Option<Arc<dyn AuthProvider>>,
    pub sessions: SessionCodec,
    pub caches: CacheRegistry,
    /// The TTL classes (`[cache]`) of the list-screen caches below and their hit counters.
    pub cache_classes: ap_es::ttlcache::CacheClasses,
    /// Short-lived `_cat` tables of the Cat browser (ARCHITECTURE 5.10).
    pub cat_cache: Arc<ap_es::cat::CatCache>,
    /// The alias list of the Aliases screen, one per (cluster, user), a few seconds (ARCHITECTURE 5.18).
    pub alias_cache: ap_es::ttlcache::TtlCache<ap_es::aliases::AliasTable>,
    /// The mapping and resolved indices of a Data explorer target per (cluster, user, target), 30 seconds (ARCHITECTURE 5.38).
    pub docs_cache: ap_es::docs::DocsCache,
    pub mapping_fields_cache: ap_es::mappingfields::MappingFieldsCache,
    /// The snapshot list of one repository per (cluster, user, repository), a few seconds (ARCHITECTURE 5.20).
    pub snapshot_cache: ap_es::ttlcache::TtlCache<ap_es::snapshots::SnapshotTable>,
    /// The repository list of the Snapshots screen, one per (cluster, user), static class.
    pub repository_cache: ap_es::ttlcache::TtlCache<ap_api::RepositoryList>,
    /// The policy list and the explain tables of the ILM screen, a few seconds (ARCHITECTURE 5.20).
    pub ilm_cache: ap_es::ilm::IlmCaches,
    /// The snapshot lifecycle policy list of the SLM tab, one per (cluster, user), static class (ARCHITECTURE 5.45).
    pub slm_cache: ap_es::ttlcache::TtlCache<ap_es::slm::SlmTable>,
    /// The composable, component, and legacy template lists of the Templates screen, one per (cluster, user), a few seconds (ARCHITECTURE 5.20).
    pub template_cache: ap_es::ttlcache::TtlCache<ap_es::templates::TemplateTables>,
    /// The data stream list of the Data Streams screen, one per (cluster, user), a few seconds (ARCHITECTURE 5.28).
    pub data_stream_cache: ap_es::ttlcache::TtlCache<ap_es::datastreams::DataStreamTable>,
    /// The time of the last write of every data stream (`_data_stream/_stats`, slow on big clusters), kept apart from the list so that only requests that ask for it pay (ARCHITECTURE 5.28).
    pub data_stream_stats_cache: ap_es::ttlcache::TtlCache<ap_es::datastreams::LastWrites>,
    /// Active moves, planned moves, and throttling settings of the Relocating tab (ARCHITECTURE 5.16).
    pub relocation_cache: ap_es::relocating::RelocationCache,
    /// The explain digests of the Allocation screen, per (cluster, user, shard), a few seconds (ARCHITECTURE 5.41).
    pub allocation_cache: ap_es::allocation::AllocationCache,
    /// Thread pools, tasks, master queue, indexing pressure, and their sample rings of the Tasks and thread pools page.
    pub ops_insight: ap_es::opsinsight::OpsInsightCache,
    /// The trackers of the slow reads in flight, for the NDJSON progress of identical concurrent requests.
    pub progress: ap_es::workprogress::Registry,
    /// The finished runs of the health check, one per (cluster, user), 15 seconds.
    pub health_check: ap_es::healthcheck::HealthCheckCache,
    /// The advice of the force merge advisor, 10 seconds per (cluster, user, query).
    pub force_merge: ap_es::forcemerge::ForceMergeCache,
    /// The monitor of running force merges, 2 seconds per (cluster, user).
    pub merge_monitor: ap_es::mergewatch::MergeMonitor,
    /// What the account may do at cluster level, one answer per (cluster, user), a minute (ARCHITECTURE 5.25).
    pub capability_cache: ap_es::capabilities::CapabilityCache,
    pub throttle: LoginThrottle,
    /// Failed local logins per client address (the effective address, see [`crate::edge`]).
    pub ip_throttle: LoginThrottle,
    /// Trusted proxies, forwarded headers, TLS and HSTS (ARCHITECTURE 8, "Edge").
    pub edge: Edge,
    /// Failed sign-ins to clusters with their own credentials, keyed by cluster address and user
    /// name (never by the `{c}` string, which a user can multiply with manual connections).
    pub cluster_throttle: LoginThrottle,
    /// Permits for logins in flight ([`crate::api::auth::MAX_CONCURRENT_LOGINS`]).
    pub login_slots: tokio::sync::Semaphore,
    /// Connection tests in flight, in total and per caller (ARCHITECTURE 5.42).
    pub probe_limiter: crate::probelimit::ProbeLimiter,
    pub tokens: TokenSigner,
    pub allowlist: Allowlist,
    pub secure_cookies: bool,
    /// State of the extended debug mode (ARCHITECTURE 5.26).
    pub debug: crate::debug::DebugState,
    /// The server's snapshot interval, reported in `summary`.
    pub refresh_interval_ms: u64,
    /// Period of the keepalive comment (and session check) of event streams, in milliseconds.
    /// 15 s; tests shorten it.
    pub sse_keepalive_ms: std::sync::atomic::AtomicU64,
    shutdown: tokio::sync::watch::Sender<bool>,
    client_options: ClientOptions,
    clusters: HashMap<String, ResolvedCluster>,
    ca_bundles: HashMap<String, Arc<Vec<u8>>>,
    manual: Mutex<ManualClients>,
    cache_key: DerivedKey,
}

impl AppState {
    /// Drops what the lists show of `cluster` after a change made through Aperio: every user's
    /// cluster snapshot and every `_cat` table is marked as predating the change, so the next
    /// read (also while a stale answer would otherwise be served) fetches a new one.
    pub fn invalidate_cluster_data(&self, cluster: &str) {
        self.caches.invalidate_cluster(cluster);
        self.cat_cache.invalidate_cluster(cluster);
    }

    /// Builds the state: clients for the predefined clusters, CA bundles, allowlist, keys.
    pub fn new(
        config: Config,
        auth: Option<Arc<dyn AuthProvider>>,
        options: StateOptions,
    ) -> Result<Self, StartupError> {
        // Fails when a cluster asks for `login` and there is no application login, or the login
        // has no password to forward to Elasticsearch (OpenID Connect, a local account, a proxy
        // login).
        let modes = config
            .cluster_auth_modes_for(
                login_support_of(auth.as_deref()),
                auth.as_ref().map_or("none", |a| a.name()),
            )
            .map_err(|e| StartupError(e.to_string()))?;
        let login_proxy = auth.as_ref().and_then(|a| a.proxy()).map(|proxy| {
            let names = proxy
                .header_names()
                .iter()
                .filter_map(|n| HeaderName::from_bytes(n.as_bytes()).ok())
                .collect();
            (proxy.trusted().clone(), names)
        });
        let edge = Edge::new(&config, login_proxy);
        let client_options = ClientOptions::from_cache_config(&config.cache);

        let mut ca_bundles = HashMap::new();
        for bundle in &config.ca_bundles {
            let pem = std::fs::read(&bundle.file).map_err(|e| {
                StartupError(format!(
                    "cannot read CA bundle {:?} from {}: {e}",
                    bundle.name, bundle.file
                ))
            })?;
            // Build a throwaway client so a file without valid certificates fails now.
            EsClient::new(
                &EsTarget {
                    base_url: "https://localhost".to_owned(),
                    insecure: false,
                    ca_pem: Some(pem.clone()),
                    client_identity: None,
                },
                client_options.clone(),
            )
            .map_err(|e| {
                StartupError(format!(
                    "CA bundle {:?} ({}): {e}",
                    bundle.name, bundle.file
                ))
            })?;
            ca_bundles.insert(bundle.name.clone(), Arc::new(pem));
        }

        let mut clusters = HashMap::new();
        for (cluster, mode) in config.clusters.iter().zip(modes) {
            let ca_pem = if cluster.ca_file.is_empty() {
                None
            } else {
                Some(std::fs::read(&cluster.ca_file).map_err(|e| {
                    StartupError(format!(
                        "cannot read ca_file {} of cluster {:?}: {e}",
                        cluster.ca_file, cluster.id
                    ))
                })?)
            };
            // The client certificate of a cluster that requires mutual TLS: read and checked once
            // here (a typed URL never gets one).
            let client_identity = if cluster.client_cert_file.is_empty() {
                None
            } else {
                Some(
                    ClientIdentity::load(&cluster.client_cert_file, &cluster.client_key_file)
                        .map_err(|e| StartupError(format!("cluster {:?}: {e}", cluster.id)))?,
                )
            };
            let client = EsClient::new(
                &EsTarget {
                    base_url: cluster.url.clone(),
                    insecure: cluster.insecure,
                    ca_pem,
                    client_identity,
                },
                client_options.clone(),
            )
            .map_err(|e| StartupError(format!("cluster {:?}: {e}", cluster.id)))?;
            clusters.insert(
                cluster.id.clone(),
                ResolvedCluster {
                    client,
                    mode,
                    check: cluster.auth_check,
                    prefetch: config.prefetch_enabled(&cluster.id),
                },
            );
        }

        let allowlist =
            Allowlist::parse(&config.safeguards.custom_url_allowlist).map_err(StartupError)?;
        let master = options.master_key;
        let sessions = SessionCodec::new(
            master.session_key(),
            config.session.idle_timeout,
            config.session.max_age,
        );
        let refresh_interval_ms =
            u64::try_from(config.cache.refresh_interval.as_millis()).unwrap_or(u64::MAX);

        let classes = ap_es::ttlcache::CacheClasses::from_config(&config.cache);
        Ok(Self {
            caches: CacheRegistry::new(CacheSettings::from_config(&config.cache)),
            cat_cache: Arc::new(
                ap_es::cat::CatCache::with_limits(
                    ap_es::cat::DEFAULT_TTL,
                    usize::try_from(config.cache.cat_max_bytes).unwrap_or(usize::MAX),
                    config.cache.cat_max_entries_per_user,
                )
                .with_max_stale(Duration::from_secs(u64::from(config.cache.max_stale_secs))),
            ),
            alias_cache: classes.static_cache(),
            docs_cache: ap_es::docs::new_cache(),
            mapping_fields_cache: ap_es::mappingfields::new_cache(),
            snapshot_cache: classes.dynamic_cache(),
            repository_cache: classes.static_cache(),
            ilm_cache: ap_es::ilm::IlmCaches::with_classes(&classes),
            slm_cache: classes.static_cache(),
            template_cache: classes.static_cache(),
            data_stream_cache: classes.static_cache(),
            data_stream_stats_cache: ap_es::ttlcache::TtlCache::new(
                std::time::Duration::from_secs(30),
            ),
            relocation_cache: ap_es::relocating::RelocationCache::default(),
            allocation_cache: ap_es::allocation::AllocationCache::default(),
            ops_insight: ap_es::opsinsight::OpsInsightCache::default(),
            progress: ap_es::workprogress::Registry::default(),
            health_check: ap_es::healthcheck::HealthCheckCache::default(),
            force_merge: ap_es::forcemerge::ForceMergeCache::default(),
            merge_monitor: ap_es::mergewatch::MergeMonitor::default(),
            capability_cache: ap_es::capabilities::CapabilityCache::default(),
            cache_classes: classes,
            tokens: TokenSigner::new(&master),
            cache_key: master.derive("aperio-cache-key-v1"),
            sessions,
            auth,
            throttle: LoginThrottle::default(),
            ip_throttle: LoginThrottle::with_limit(crate::throttle::MAX_FAILURES_PER_ADDRESS),
            edge,
            cluster_throttle: LoginThrottle::default(),
            login_slots: tokio::sync::Semaphore::new(crate::api::auth::MAX_CONCURRENT_LOGINS),
            probe_limiter: crate::probelimit::ProbeLimiter::default(),
            allowlist,
            debug: crate::debug::DebugState::new(&config),
            secure_cookies: options.secure_cookies,
            refresh_interval_ms,
            sse_keepalive_ms: std::sync::atomic::AtomicU64::new(15_000),
            shutdown: tokio::sync::watch::channel(false).0,
            client_options,
            clusters,
            ca_bundles,
            manual: Mutex::new(ManualClients {
                tick: 0,
                map: HashMap::new(),
            }),
            config,
        })
    }

    /// Tells every long-lived stream to end: event streams close at once, bulk operations stop
    /// starting batches (the running ones finish). Idempotent. See [`crate::serve`].
    pub fn begin_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// A receiver that turns `true` when [`AppState::begin_shutdown`] was called.
    pub fn shutdown_rx(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// Names of the configured CA bundles, sorted.
    pub fn ca_bundle_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.ca_bundles.keys().cloned().collect();
        names.sort();
        names
    }

    /// `Set-Cookie` value of a session cookie.
    pub fn session_cookie(&self, value: &str, max_age: Duration) -> String {
        set_cookie_header(
            COOKIE_NAME,
            value,
            max_age,
            &self.config.server.base_path,
            self.secure_cookies,
        )
    }

    /// `Set-Cookie` value that deletes the session cookie.
    pub fn clear_session_cookie(&self) -> String {
        clear_cookie_header(
            COOKIE_NAME,
            &self.config.server.base_path,
            self.secure_cookies,
        )
    }

    /// True when the server has an application login (LDAP, local accounts, a proxy login,
    /// OpenID Connect, or `--dev-auth`).
    pub fn login_required(&self) -> bool {
        self.auth.is_some()
    }

    /// What the application login gives the clusters ([`LoginSupport`]).
    pub fn login_support(&self) -> LoginSupport {
        login_support_of(self.auth.as_deref())
    }

    /// True when the application login has a password that a cluster in mode `login` can forward
    /// to Elasticsearch (LDAP, `--dev-auth`; not OpenID Connect, local accounts or a proxy login).
    pub fn login_forwards_credentials(&self) -> bool {
        self.login_support() == LoginSupport::Credentials
    }

    /// The proxy login, when `auth.provider = "proxy"`.
    pub fn proxy_login(&self) -> Option<&ap_auth::ProxyProvider> {
        self.auth.as_ref().and_then(|a| a.proxy())
    }

    /// The gate of a request to cluster `cluster` for a caller with (`has_session`) or without an
    /// application session. Without an application login, or with a session, nothing is
    /// required. Otherwise `[ui] public_cluster_list = false` keeps the application login in
    /// front of every route (401); with the default `true` only a cluster in mode `login` needs
    /// it, and a `basic` or `none` cluster (or one that does not exist, which its handler
    /// reports) is let through to its own authentication.
    pub fn check_cluster_gate(&self, cluster: &str, has_session: bool) -> Result<(), ApiErr> {
        if !self.login_required() || has_session {
            return Ok(());
        }
        if !self.config.ui.public_cluster_list {
            return Err(ApiErr::unauthorized("authentication required"));
        }
        match self.resolve_target(cluster) {
            Ok(target) if target.mode == ClusterAuthMode::Login => {
                Err(ApiErr::unauthorized("authentication required"))
            }
            _ => Ok(()),
        }
    }

    /// The mode a cluster gets when its definition does not say.
    pub fn default_cluster_auth(&self) -> ClusterAuthMode {
        default_cluster_auth(self.login_forwards_credentials())
    }

    /// `Path` of the tab cookies: the API root, so the browser sends a tab's cookie to every
    /// `/api/c/*` route (the cookie is bound to one cluster inside its ciphertext, not by path).
    pub fn tab_cookie_path(&self) -> String {
        format!("{}api/", self.config.server.base_path)
    }

    /// `Set-Cookie` value of the credentials cookie of browser tab `tab`.
    pub fn tab_cookie(&self, tab: &TabId, value: &str, max_age: Duration) -> String {
        set_cookie_header(
            &tab_cookie_name(tab),
            value,
            max_age,
            &self.tab_cookie_path(),
            self.secure_cookies,
        )
    }

    /// `Set-Cookie` value that deletes the credentials cookie of browser tab `tab`.
    pub fn clear_tab_cookie(&self, tab: &TabId) -> String {
        clear_cookie_header(
            &tab_cookie_name(tab),
            &self.tab_cookie_path(),
            self.secure_cookies,
        )
    }

    /// `Set-Cookie` value that deletes the per-cluster cookie of releases before tab cookies
    /// (`ap_c_<hash>`, `Path=<base_path>api/c/<c>/`). `None` when the address is too long to have
    /// been a cookie path, in which case no such cookie exists.
    pub fn clear_legacy_cluster_cookie(&self, c: &str) -> Option<String> {
        let path = format!("{}api/c/{c}/", self.config.server.base_path);
        is_cookie_path_safe(&path)
            .then(|| clear_cookie_header(&cluster_cookie_name(c), &path, self.secure_cookies))
    }

    /// Cache key of the identity behind `auth`: the username plus a keyed hash of the password.
    /// Two sessions of the same user with different passwords never share a snapshot, so a stale
    /// or wrong password is always checked against Elasticsearch instead of being served from
    /// another session's cache. The hash is keyed with a server secret and never leaves memory.
    /// Anonymous access (mode `none`) has one shared key: [`ANONYMOUS_CACHE_KEY`].
    pub fn cache_key(&self, auth: &BasicAuth) -> String {
        use std::fmt::Write as _;
        if auth.is_anonymous() {
            return ANONYMOUS_CACHE_KEY.to_owned();
        }
        let tag = self.cache_key.mac(auth.password.as_bytes());
        let mut key = format!("{}\u{0}", auth.username);
        for byte in &tag[..8] {
            let _ = write!(key, "{byte:02x}");
        }
        key
    }

    /// Validates a manually typed target against the URL rules and the safeguards and returns
    /// the normalized payload a token would carry.
    pub fn check_manual_target(
        &self,
        url: &str,
        insecure: bool,
        ca_bundle: Option<&str>,
        auth: Option<ClusterAuthMode>,
    ) -> Result<ConnectPayload, ApiErr> {
        self.check_manual_target_with(url, insecure, ca_bundle, auth, AccountCheck::default())
    }

    /// [`AppState::check_manual_target`] with the account check of the typed URL; `root` needs
    /// the `basic` mode, as `auth_check` does in the config file.
    pub fn check_manual_target_with(
        &self,
        url: &str,
        insecure: bool,
        ca_bundle: Option<&str>,
        auth: Option<ClusterAuthMode>,
        check: AccountCheck,
    ) -> Result<ConnectPayload, ApiErr> {
        let safeguards = &self.config.safeguards;
        if !safeguards.allow_custom_urls {
            return Err(ApiErr::forbidden(
                "custom cluster URLs are disabled on this server",
            ));
        }
        let url = url.trim();
        if url.is_empty() || url.len() > MAX_URL_LEN {
            return Err(ApiErr::bad_request("invalid URL"));
        }
        let parsed = Url::parse(url).map_err(|_| ApiErr::bad_request("invalid URL"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(ApiErr::bad_request("URL scheme must be http or https"));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(ApiErr::bad_request("URL must not contain credentials"));
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(ApiErr::bad_request(
                "URL must not contain a query or fragment",
            ));
        }
        let Some(host) = parsed.host() else {
            return Err(ApiErr::bad_request("URL has no host"));
        };
        if !self.allowlist.allows(&host) {
            return Err(ApiErr::forbidden(
                "host is not allowed by the server's allowlist",
            ));
        }
        if insecure && !safeguards.allow_insecure {
            return Err(ApiErr::forbidden(
                "disabling certificate verification is not allowed on this server",
            ));
        }
        if let Some(name) = ca_bundle
            && !self.ca_bundles.contains_key(name)
        {
            return Err(ApiErr::bad_request("unknown ca_bundle"));
        }
        let auth = auth.unwrap_or_else(|| self.default_cluster_auth());
        if auth == ClusterAuthMode::Login && !self.login_forwards_credentials() {
            return Err(ApiErr::bad_request(if self.login_required() {
                "auth mode \"login\" needs a login whose password is an Elasticsearch password, \
                 and this server's login has none; use \"basic\" or \"none\""
            } else {
                "auth mode \"login\" needs an application login, and this server has none; \
                 use \"basic\" or \"none\""
            }));
        }
        if check != AccountCheck::Authenticate && auth != ClusterAuthMode::Basic {
            return Err(ApiErr::bad_request(
                "auth_check \"root\" only applies to the \"basic\" authentication mode: \
                 the check is for an account typed for the cluster",
            ));
        }
        Ok(ConnectPayload {
            url: parsed.as_str().trim_end_matches('/').to_owned(),
            insecure,
            ca_bundle: ca_bundle.map(str::to_owned),
            auth,
            check,
        })
    }

    /// Resolves `{c}`: a predefined cluster id, or `m.<token>`. The answer fixes the client and
    /// the credentials mode.
    pub fn resolve_target(&self, c: &str) -> Result<ResolvedCluster, ApiErr> {
        let Some(token) = c.strip_prefix(token::PREFIX) else {
            return self
                .clusters
                .get(c)
                .cloned()
                .ok_or_else(|| ApiErr::not_found("unknown cluster"));
        };
        let payload = self
            .tokens
            .verify(token)
            .map_err(|_| ApiErr::bad_request("invalid cluster token"))?;
        // Safeguards are checked again: the operator may have tightened them since the token
        // was issued.
        let payload = self.check_manual_target_with(
            &payload.url,
            payload.insecure,
            payload.ca_bundle.as_deref(),
            Some(payload.auth),
            payload.check,
        )?;
        let mode = payload.auth;
        let check = payload.check;
        Ok(ResolvedCluster {
            client: self.manual_client(payload)?,
            mode,
            check: match check {
                AccountCheck::Authenticate => CredentialCheck::Authenticate,
                AccountCheck::Root => CredentialCheck::Root,
            },
            prefetch: self.config.ui.prefetch,
        })
    }

    /// The client of `{c}` (see [`AppState::resolve_target`]).
    pub fn resolve_cluster(&self, c: &str) -> Result<EsClient, ApiErr> {
        self.resolve_target(c).map(|target| target.client)
    }

    /// The client of a typed URL for the connection test (ARCHITECTURE 5.42): the URL is checked
    /// against the safeguards by the same code `POST /api/connect` uses
    /// ([`AppState::check_manual_target`]), and the client is built for this one test, never put
    /// in the cache of manual clients (a stranger's probes must not push the clients of real
    /// connections out of it).
    pub fn probe_client_for_url(
        &self,
        url: &str,
        insecure: bool,
        ca_bundle: Option<&str>,
    ) -> Result<EsClient, ApiErr> {
        let payload =
            self.check_manual_target(url, insecure, ca_bundle, Some(ClusterAuthMode::Basic))?;
        self.build_manual_client(&payload)
    }

    fn build_manual_client(&self, payload: &ConnectPayload) -> Result<EsClient, ApiErr> {
        let ca_pem = payload
            .ca_bundle
            .as_ref()
            .and_then(|name| self.ca_bundles.get(name))
            .map(|pem| pem.as_ref().clone());
        Ok(EsClient::new(
            &EsTarget {
                base_url: payload.url.clone(),
                insecure: payload.insecure,
                ca_pem,
                client_identity: None,
            },
            self.client_options.clone(),
        )?)
    }

    fn manual_client(&self, payload: ConnectPayload) -> Result<EsClient, ApiErr> {
        if let Some(client) = self.touch_manual(&payload) {
            return Ok(client);
        }
        // Built outside the lock: constructing a TLS client is not free.
        let client = self.build_manual_client(&payload)?;
        let mut manual = self.manual.lock().unwrap_or_else(|e| e.into_inner());
        manual.tick += 1;
        let tick = manual.tick;
        if let Some((existing, used)) = manual.map.get_mut(&payload) {
            // Somebody else built it meanwhile: share theirs.
            *used = tick;
            return Ok(existing.clone());
        }
        if manual.map.len() >= MAX_MANUAL_CLIENTS
            && let Some(oldest) = manual
                .map
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
        {
            manual.map.remove(&oldest);
        }
        manual.map.insert(payload, (client.clone(), tick));
        Ok(client)
    }

    fn touch_manual(&self, payload: &ConnectPayload) -> Option<EsClient> {
        let mut manual = self.manual.lock().unwrap_or_else(|e| e.into_inner());
        manual.tick += 1;
        let tick = manual.tick;
        let (client, used) = manual.map.get_mut(payload)?;
        *used = tick;
        Some(client.clone())
    }

    /// Number of cached manual clients (for tests and diagnostics).
    pub fn manual_client_count(&self) -> usize {
        self.manual
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .len()
    }
}

/// Starts the periodic cleanup: releases idle snapshots and expired login-throttle records.
/// What a login provider gives the clusters.
fn login_support_of(auth: Option<&dyn AuthProvider>) -> LoginSupport {
    match auth {
        None => LoginSupport::None,
        Some(provider) if provider.forwards_credentials() => LoginSupport::Credentials,
        Some(_) => LoginSupport::Identity,
    }
}

/// Fetches the discovery document and the key set of the OpenID Connect provider once, so a
/// mistake in `[auth.oidc]` shows in the log at start. A provider that cannot be reached is a
/// warning, never a reason to stop: it may come up later, and the login retries by itself.
async fn check_oidc(state: Arc<AppState>) {
    let Some(oidc) = state.auth.as_deref().and_then(|a| a.as_oidc()) else {
        return;
    };
    match oidc.check().await {
        Ok(report) => tracing::info!(
            issuer = %report.issuer,
            signing_keys = report.signing_keys,
            end_session = report.end_session,
            "OpenID Connect provider reachable"
        ),
        Err(e) => tracing::warn!(
            code = %e.code,
            detail = %e.detail,
            "OpenID Connect provider check failed: {} (the login keeps retrying)",
            e.code.hint()
        ),
    }
}

pub fn spawn_background_tasks(state: &Arc<AppState>) {
    tokio::spawn(check_oidc(Arc::clone(state)));
    let state = Arc::clone(state);
    let period = state
        .config
        .cache
        .refresh_interval
        .max(Duration::from_secs(5));
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let stats = state.caches.sweep();
            state.throttle.sweep();
            state.ip_throttle.sweep();
            state.cluster_throttle.sweep();
            state.cat_cache.sweep();
            state.alias_cache.sweep();
            state.docs_cache.sweep();
            state.mapping_fields_cache.sweep();
            state.snapshot_cache.sweep();
            state.ilm_cache.sweep();
            state.slm_cache.sweep();
            state.template_cache.sweep();
            state.data_stream_cache.sweep();
            state.data_stream_stats_cache.sweep();
            state.relocation_cache.sweep();
            state.allocation_cache.sweep();
            state.ops_insight.sweep();
            state.health_check.sweep();
            state.force_merge.sweep();
            state.merge_monitor.sweep();
            state.capability_cache.sweep();
            if stats.released + stats.removed > 0 {
                tracing::debug!(
                    released = stats.released,
                    removed = stats.removed,
                    "cache sweep"
                );
            }
        }
    });
}
