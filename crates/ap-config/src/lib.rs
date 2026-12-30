//! TOML configuration for aperio (see `docs/ARCHITECTURE.md` chapter 7).
//!
//! Every section has defaults, so an almost empty file is valid. Validation of
//! cross-field rules lives in [`Config::validate`].

use std::path::Path;
use std::time::Duration;

use ap_api::ClusterAuthMode;
use serde::Deserialize;

mod oidc;
pub use oidc::{
    CALLBACK_SUFFIX, CLIENT_SECRET_ENV_VAR, MAX_CLOCK_SKEW_SECS, OidcClientAuth, OidcConfig,
};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config file {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("invalid config: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid config: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub safeguards: Safeguards,
    #[serde(default)]
    pub features: Features,
    #[serde(default)]
    pub session: SessionConfig,
    #[serde(default)]
    pub cache: CacheConfig,
    #[serde(default)]
    pub console: ConsoleConfig,
    #[serde(default)]
    pub debug: DebugConfig,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub health_check: HealthCheckConfig,
    #[serde(default)]
    pub force_merge: ForceMergeConfig,
    #[serde(default)]
    pub search_analysis: SearchAnalysisConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub clusters: Vec<ClusterConfig>,
    /// Named CA bundles that a manually typed URL may reference by name.
    #[serde(default)]
    pub ca_bundles: Vec<CaBundle>,
}

impl Config {
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let config: Config = toml::from_str(text)?;
        config.validate()?;
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml(&text)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let base = &self.server.base_path;
        if !base.starts_with('/') || !base.ends_with('/') {
            return Err(ConfigError::Invalid(format!(
                "server.base_path must start and end with '/', got {base:?}"
            )));
        }
        if self.cache.refresh_interval < Duration::from_secs(1) {
            return Err(ConfigError::Invalid(
                "cache.refresh_interval must be at least 1s".into(),
            ));
        }
        if self.cache.max_inflight_per_cluster == 0 || self.cache.max_inflight_per_cluster > 256 {
            return Err(ConfigError::Invalid(
                "cache.max_inflight_per_cluster must be between 1 and 256".into(),
            ));
        }
        if !(1..=3600).contains(&self.cache.ttl_static_secs) {
            return Err(ConfigError::Invalid(
                "cache.ttl_static_secs must be between 1 and 3600".into(),
            ));
        }
        if !(1..=300).contains(&self.cache.ttl_dynamic_secs) {
            return Err(ConfigError::Invalid(
                "cache.ttl_dynamic_secs must be between 1 and 300".into(),
            ));
        }
        if !(8..=4096).contains(&self.cache.max_entries) {
            return Err(ConfigError::Invalid(
                "cache.max_entries must be between 8 and 4096".into(),
            ));
        }
        if !cache_defaults::CAT_MAX_BYTES_RANGE.contains(&self.cache.cat_max_bytes) {
            return Err(ConfigError::Invalid(
                "cache.cat_max_bytes must be between 16777216 (16 MiB) and 68719476736 (64 GiB)"
                    .into(),
            ));
        }
        if !(1..=32).contains(&self.cache.cat_max_entries_per_user) {
            return Err(ConfigError::Invalid(
                "cache.cat_max_entries_per_user must be between 1 and 32".into(),
            ));
        }
        if self.cache.max_stale_secs != 0
            && !cache_defaults::MAX_STALE_RANGE.contains(&self.cache.max_stale_secs)
        {
            return Err(ConfigError::Invalid(
                "cache.max_stale_secs must be 0 (off) or between 10 and 86400".into(),
            ));
        }
        self.console.validate()?;
        self.debug.validate()?;
        self.health_check.validate()?;
        self.force_merge.validate()?;
        self.search_analysis.validate()?;
        // An unknown provider name is reported where the provider is chosen, not here (--dev-auth ignores it).
        if self.auth.kind().ok() == Some(ProviderKind::Oidc)
            && let Some(oidc) = &self.auth.oidc
        {
            oidc.validate()?;
        }
        if self.session.idle_timeout.is_zero() || self.session.max_age.is_zero() {
            return Err(ConfigError::Invalid(
                "session.idle_timeout and session.max_age must be greater than zero".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for cluster in &self.clusters {
            if cluster.id.is_empty()
                || !cluster
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(ConfigError::Invalid(format!(
                    "cluster id {:?} must be non-empty and contain only letters, digits, '-' and '_'",
                    cluster.id
                )));
            }
            if !seen.insert(cluster.id.as_str()) {
                return Err(ConfigError::Invalid(format!(
                    "duplicate cluster id {:?}",
                    cluster.id
                )));
            }
            if !self.safeguards.allow_insecure && cluster.insecure {
                return Err(ConfigError::Invalid(format!(
                    "cluster {:?} sets insecure = true but safeguards.allow_insecure is false",
                    cluster.id
                )));
            }
        }
        let mut bundle_names = std::collections::HashSet::new();
        for bundle in &self.ca_bundles {
            if bundle.name.is_empty() || !bundle_names.insert(bundle.name.as_str()) {
                return Err(ConfigError::Invalid(format!(
                    "ca_bundles name {:?} must be non-empty and unique",
                    bundle.name
                )));
            }
        }
        Ok(())
    }

    /// Whether some predefined cluster takes no credentials at all (mode `none`), which is the
    /// only case where a server without an application login exposes a cluster to anyone who
    /// can reach it.
    pub fn has_open_cluster(&self, login_available: bool) -> bool {
        self.cluster_auth_modes(login_available)
            .map(|modes| modes.contains(&ClusterAuthMode::None))
            .unwrap_or(false)
    }

    /// [`Config::cluster_auth_modes_for`] for the two logins of before OpenID Connect:
    /// `login_available` means a login by username and password (LDAP or `--dev-auth`).
    pub fn cluster_auth_modes(
        &self,
        login_available: bool,
    ) -> Result<Vec<ClusterAuthMode>, ConfigError> {
        self.cluster_auth_modes_for(if login_available {
            LoginSupport::Credentials
        } else {
            LoginSupport::None
        })
    }

    /// The credentials mode of each predefined cluster, in config order, given what the
    /// application login provides. A cluster without an `auth` key gets [`default_cluster_auth`].
    /// A cluster that asks for `login` while there is no application login, or a login without a
    /// password to forward (OpenID Connect), is an error: its credentials would have nowhere to
    /// come from.
    pub fn cluster_auth_modes_for(
        &self,
        login: LoginSupport,
    ) -> Result<Vec<ClusterAuthMode>, ConfigError> {
        self.clusters
            .iter()
            .map(|cluster| {
                let mode = match cluster.auth {
                    Some(ClusterAuthMode::Login) if login == LoginSupport::None => {
                        return Err(ConfigError::Invalid(format!(
                            "cluster {:?} sets auth = \"login\" but there is no application \
                             login (auth.provider is \"none\"): use auth = \"basic\" or \
                             \"none\" for it, or configure a login provider",
                            cluster.id
                        )));
                    }
                    Some(ClusterAuthMode::Login) if login == LoginSupport::Identity => {
                        return Err(ConfigError::Invalid(format!(
                            "cluster {:?} sets auth = \"login\" but the application login is \
                             OpenID Connect, which gives Aperio no Elasticsearch password to \
                             forward: use auth = \"basic\" (the user types an Elasticsearch \
                             account for the cluster) or auth = \"none\" for it",
                            cluster.id
                        )));
                    }
                    Some(mode) => mode,
                    None => default_cluster_auth(login == LoginSupport::Credentials),
                };
                if cluster.auth_check != CredentialCheck::Authenticate
                    && mode != ClusterAuthMode::Basic
                {
                    return Err(ConfigError::Invalid(format!(
                        "cluster {:?} sets auth_check but its authentication mode is not \
                         \"basic\": the check only applies to an account typed for the cluster",
                        cluster.id
                    )));
                }
                Ok(mode)
            })
            .collect()
    }
}

/// The credentials mode of a cluster that does not name one: the application login's
/// credentials when a login exists, otherwise an account typed for the cluster. Without an
/// application login that is `basic`, which is also the default of a file without `[auth]`.
pub fn default_cluster_auth(login_available: bool) -> ClusterAuthMode {
    if login_available {
        ClusterAuthMode::Login
    } else {
        ClusterAuthMode::Basic
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub listen: String,
    pub base_path: String,
    pub session_key_file: Option<String>,
    /// Send `Strict-Transport-Security` on responses to requests that arrived over https
    /// (`X-Forwarded-Proto: https` from the TLS-terminating proxy). Off by default.
    pub hsts: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:9000".into(),
            base_path: "/".into(),
            session_key_file: None,
            hsts: false,
        }
    }
}

/// Defaults permit everything; operators tighten them.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Safeguards {
    pub allow_custom_urls: bool,
    pub allow_insecure: bool,
    /// Host patterns (`*.example.com`, `10.0.0.0/8`); empty means no restriction.
    pub custom_url_allowlist: Vec<String>,
}

impl Default for Safeguards {
    fn default() -> Self {
        Self {
            allow_custom_urls: true,
            allow_insecure: true,
            custom_url_allowlist: Vec::new(),
        }
    }
}

/// Optional features an administrator can switch off (ARCHITECTURE 5.38).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Features {
    /// `false`: the Data explorer is read-only (insert, edit, and delete answer 403).
    pub data_explorer_write: bool,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            data_explorer_write: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionConfig {
    #[serde(with = "duration_str")]
    pub idle_timeout: Duration,
    #[serde(with = "duration_str")]
    pub max_age: Duration,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(30 * 60),
            max_age: Duration::from_secs(12 * 60 * 60),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CacheConfig {
    #[serde(with = "duration_str")]
    pub refresh_interval: Duration,
    pub max_inflight_per_cluster: usize,
    /// Seconds a slow-changing answer (templates, ILM policies, aliases, data stream list) is
    /// served as fresh; the hard limit is four times this.
    pub ttl_static_secs: u32,
    /// Seconds a fast-changing answer (snapshot lists, ILM explain) is served as fresh; the
    /// hard limit is twice this.
    pub ttl_dynamic_secs: u32,
    /// Entries one of those caches holds (one per cluster and account).
    pub max_entries: usize,
    /// Cap on the estimated bytes of all cached `_cat` tables (the Indices, Shards, and Nodes
    /// column sets); the least recently used is dropped first.
    pub cat_max_bytes: u64,
    /// Cap on the `_cat` tables one account holds per cluster.
    pub cat_max_entries_per_user: usize,
    /// Hard limit in seconds on the age of a cluster snapshot or `_cat` table that is served
    /// while it is refreshed in the background (stale-while-revalidate) or while the cluster
    /// cannot be reached. Beyond it a read waits for a fresh answer. 0 turns serving stale
    /// data off.
    pub max_stale_secs: u32,
}

/// Ranges and defaults of the cache TTLs, in one place.
pub mod cache_defaults {
    pub const TTL_STATIC_SECS: u32 = 30;
    pub const TTL_DYNAMIC_SECS: u32 = 5;
    pub const MAX_ENTRIES: usize = 64;
    pub const CAT_MAX_BYTES: u64 = 256 * 1024 * 1024;
    pub const CAT_MAX_ENTRIES_PER_USER: usize = 16;
    pub const MAX_STALE_SECS: u32 = 120;
    pub const MAX_STALE_RANGE: std::ops::RangeInclusive<u32> = 10..=86_400;
    pub const CAT_MAX_BYTES_RANGE: std::ops::RangeInclusive<u64> = (16 << 20)..=(64 << 30);
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            refresh_interval: Duration::from_secs(10),
            max_inflight_per_cluster: 4,
            ttl_static_secs: cache_defaults::TTL_STATIC_SECS,
            ttl_dynamic_secs: cache_defaults::TTL_DYNAMIC_SECS,
            max_entries: cache_defaults::MAX_ENTRIES,
            cat_max_bytes: cache_defaults::CAT_MAX_BYTES,
            cat_max_entries_per_user: cache_defaults::CAT_MAX_ENTRIES_PER_USER,
            max_stale_secs: cache_defaults::MAX_STALE_SECS,
        }
    }
}

/// Defaults of the thresholds of the cluster health check, in one place.
pub mod health_check_defaults {
    pub const PENDING_TASKS_WARNING: u32 = 10;
    pub const PENDING_TASKS_CRITICAL: u32 = 100;
    pub const SHARDS_PER_NODE_WARNING: u32 = 800;
    pub const SHARDS_PER_NODE_CRITICAL: u32 = 1000;
    pub const SHARDS_PER_GB_HEAP_WARNING: u32 = 20;
    pub const SHARDS_PER_GB_HEAP_CRITICAL: u32 = 40;
    pub const TINY_SHARD_MB: u32 = 10;
    pub const TINY_SHARDS_WARNING: u32 = 1000;
    pub const HUGE_SHARD_GB_WARNING: u32 = 50;
    pub const HUGE_SHARD_GB_CRITICAL: u32 = 100;
    pub const HEAP_WARNING_PERCENT: u32 = 85;
    pub const HEAP_CRITICAL_PERCENT: u32 = 95;
    pub const CPU_WARNING_PERCENT: u32 = 90;
    pub const CPU_CRITICAL_PERCENT: u32 = 98;
    pub const FILE_DESCRIPTORS_WARNING_PERCENT: u32 = 80;
    pub const FILE_DESCRIPTORS_CRITICAL_PERCENT: u32 = 95;
    pub const REJECTIONS_WARNING: u32 = 1;
    pub const REJECTIONS_CRITICAL: u32 = 1000;
    pub const LICENSE_WARNING_DAYS: u32 = 30;
    pub const LICENSE_CRITICAL_DAYS: u32 = 7;
    pub const SLM_MAX_SNAPSHOT_AGE_HOURS: u32 = 48;
    pub const ILM_UNMANAGED_WARNING: u32 = 100;
    pub const TOTAL_FIELDS_MAX_INDICES: u32 = 50;
    pub const TOTAL_FIELDS_WARNING_PERCENT: u32 = 80;
    pub const TOTAL_FIELDS_CRITICAL_PERCENT: u32 = 95;
    pub const DATED_DS_WARNING: u32 = 5;
    pub const DATED_DS_CRITICAL: u32 = 20;
}

/// The ids of all health checks, in the order the page lists them before sorting. A check id in
/// `[health_check] disabled` must be one of these; the same list is documented in
/// `docs/CONFIGURATION.md` (a test keeps the two in step).
pub const HEALTH_CHECK_IDS: &[&str] = &[
    "cluster_status",
    "unassigned_shards",
    "disk_watermarks",
    "shards_per_node",
    "shards_per_heap",
    "tiny_shards",
    "huge_shards",
    "zero_replicas",
    "heap",
    "cpu",
    "master_nodes",
    "versions",
    "pending_tasks",
    "thread_pool_rejections",
    "indexing_pressure",
    "file_descriptors",
    "circuit_breakers",
    "read_only_blocks",
    "allocation_settings",
    "ilm",
    "ilm_unmanaged",
    "slm",
    "license",
    "total_fields_limit",
    "upgrade_deprecations",
    "datastream_dated_names",
];

/// Thresholds of the cluster health check page (`[health_check]`). Every key is optional.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealthCheckConfig {
    pub pending_tasks_warning: u32,
    pub pending_tasks_critical: u32,
    pub shards_per_node_warning: u32,
    pub shards_per_node_critical: u32,
    pub shards_per_gb_heap_warning: u32,
    pub shards_per_gb_heap_critical: u32,
    pub tiny_shard_mb: u32,
    pub tiny_shards_warning: u32,
    pub huge_shard_gb_warning: u32,
    pub huge_shard_gb_critical: u32,
    pub heap_warning_percent: u32,
    pub heap_critical_percent: u32,
    pub cpu_warning_percent: u32,
    pub cpu_critical_percent: u32,
    pub file_descriptors_warning_percent: u32,
    pub file_descriptors_critical_percent: u32,
    pub rejections_warning: u32,
    pub rejections_critical: u32,
    pub license_warning_days: u32,
    pub license_critical_days: u32,
    pub slm_max_snapshot_age_hours: u32,
    /// Indices without an ILM policy from which the check warns (only when ILM is in use).
    pub ilm_unmanaged_warning: u32,
    /// How many of the largest indices (by document count) the field limit check examines.
    pub total_fields_max_indices: u32,
    pub total_fields_warning_percent: u32,
    pub total_fields_critical_percent: u32,
    /// Data streams in one group whose names differ only by a time token, from which the dated
    /// data stream check warns and turns critical.
    pub dated_ds_warning: u32,
    pub dated_ds_critical: u32,
    /// Prefixes of dated data stream groups the check never reports (`logs-legacy-` hides
    /// `logs-legacy-2026.12.01` and its siblings).
    pub dated_ds_ignore: Vec<String>,
    /// Ids of checks that are not run at all (see [`HEALTH_CHECK_IDS`]).
    pub disabled: Vec<String>,
}

impl Default for HealthCheckConfig {
    fn default() -> Self {
        use health_check_defaults as d;
        Self {
            pending_tasks_warning: d::PENDING_TASKS_WARNING,
            pending_tasks_critical: d::PENDING_TASKS_CRITICAL,
            shards_per_node_warning: d::SHARDS_PER_NODE_WARNING,
            shards_per_node_critical: d::SHARDS_PER_NODE_CRITICAL,
            shards_per_gb_heap_warning: d::SHARDS_PER_GB_HEAP_WARNING,
            shards_per_gb_heap_critical: d::SHARDS_PER_GB_HEAP_CRITICAL,
            tiny_shard_mb: d::TINY_SHARD_MB,
            tiny_shards_warning: d::TINY_SHARDS_WARNING,
            huge_shard_gb_warning: d::HUGE_SHARD_GB_WARNING,
            huge_shard_gb_critical: d::HUGE_SHARD_GB_CRITICAL,
            heap_warning_percent: d::HEAP_WARNING_PERCENT,
            heap_critical_percent: d::HEAP_CRITICAL_PERCENT,
            cpu_warning_percent: d::CPU_WARNING_PERCENT,
            cpu_critical_percent: d::CPU_CRITICAL_PERCENT,
            file_descriptors_warning_percent: d::FILE_DESCRIPTORS_WARNING_PERCENT,
            file_descriptors_critical_percent: d::FILE_DESCRIPTORS_CRITICAL_PERCENT,
            rejections_warning: d::REJECTIONS_WARNING,
            rejections_critical: d::REJECTIONS_CRITICAL,
            license_warning_days: d::LICENSE_WARNING_DAYS,
            license_critical_days: d::LICENSE_CRITICAL_DAYS,
            slm_max_snapshot_age_hours: d::SLM_MAX_SNAPSHOT_AGE_HOURS,
            ilm_unmanaged_warning: d::ILM_UNMANAGED_WARNING,
            total_fields_max_indices: d::TOTAL_FIELDS_MAX_INDICES,
            total_fields_warning_percent: d::TOTAL_FIELDS_WARNING_PERCENT,
            total_fields_critical_percent: d::TOTAL_FIELDS_CRITICAL_PERCENT,
            dated_ds_warning: d::DATED_DS_WARNING,
            dated_ds_critical: d::DATED_DS_CRITICAL,
            dated_ds_ignore: Vec::new(),
            disabled: Vec::new(),
        }
    }
}

impl HealthCheckConfig {
    /// A pair "warning / critical" where critical must not be below warning (for the days of the
    /// license the order is reversed: critical is the nearer date).
    fn pair(
        (warn_key, crit_key): (&str, &str),
        warning: u32,
        critical: u32,
        max: u32,
        reversed: bool,
    ) -> Result<(), ConfigError> {
        let in_range = |v: u32| (1..=max).contains(&v);
        if !in_range(warning) || !in_range(critical) {
            return Err(ConfigError::Invalid(format!(
                "health_check.{warn_key} and health_check.{crit_key} must be between 1 and {max}"
            )));
        }
        let ordered = if reversed {
            critical <= warning
        } else {
            warning <= critical
        };
        if !ordered {
            return Err(ConfigError::Invalid(if reversed {
                format!("health_check.{crit_key} must not be larger than health_check.{warn_key}")
            } else {
                format!("health_check.{warn_key} must not be larger than health_check.{crit_key}")
            }));
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        Self::pair(
            ("pending_tasks_warning", "pending_tasks_critical"),
            self.pending_tasks_warning,
            self.pending_tasks_critical,
            1_000_000,
            false,
        )?;
        Self::pair(
            ("shards_per_node_warning", "shards_per_node_critical"),
            self.shards_per_node_warning,
            self.shards_per_node_critical,
            100_000,
            false,
        )?;
        Self::pair(
            ("shards_per_gb_heap_warning", "shards_per_gb_heap_critical"),
            self.shards_per_gb_heap_warning,
            self.shards_per_gb_heap_critical,
            10_000,
            false,
        )?;
        Self::pair(
            ("huge_shard_gb_warning", "huge_shard_gb_critical"),
            self.huge_shard_gb_warning,
            self.huge_shard_gb_critical,
            100_000,
            false,
        )?;
        Self::pair(
            ("heap_warning_percent", "heap_critical_percent"),
            self.heap_warning_percent,
            self.heap_critical_percent,
            100,
            false,
        )?;
        Self::pair(
            ("cpu_warning_percent", "cpu_critical_percent"),
            self.cpu_warning_percent,
            self.cpu_critical_percent,
            100,
            false,
        )?;
        Self::pair(
            (
                "file_descriptors_warning_percent",
                "file_descriptors_critical_percent",
            ),
            self.file_descriptors_warning_percent,
            self.file_descriptors_critical_percent,
            100,
            false,
        )?;
        Self::pair(
            ("rejections_warning", "rejections_critical"),
            self.rejections_warning,
            self.rejections_critical,
            u32::MAX,
            false,
        )?;
        Self::pair(
            ("license_warning_days", "license_critical_days"),
            self.license_warning_days,
            self.license_critical_days,
            3650,
            true,
        )?;
        Self::pair(
            (
                "total_fields_warning_percent",
                "total_fields_critical_percent",
            ),
            self.total_fields_warning_percent,
            self.total_fields_critical_percent,
            100,
            false,
        )?;
        if self.dated_ds_warning < 2 || self.dated_ds_critical < 2 {
            return Err(ConfigError::Invalid(
                "health_check.dated_ds_warning and health_check.dated_ds_critical must be at least 2"
                    .to_owned(),
            ));
        }
        if self.dated_ds_warning > self.dated_ds_critical {
            return Err(ConfigError::Invalid(
                "health_check.dated_ds_warning must not be larger than health_check.dated_ds_critical"
                    .to_owned(),
            ));
        }
        if self.dated_ds_ignore.iter().any(|p| p.trim().is_empty()) {
            return Err(ConfigError::Invalid(
                "health_check.dated_ds_ignore must not contain an empty prefix".to_owned(),
            ));
        }
        for id in &self.disabled {
            if !HEALTH_CHECK_IDS.contains(&id.as_str()) {
                return Err(ConfigError::Invalid(format!(
                    "health_check.disabled names an unknown check {id:?}; valid ids: {}",
                    HEALTH_CHECK_IDS.join(", ")
                )));
            }
        }
        for (name, v, max) in [
            (
                "ilm_unmanaged_warning",
                self.ilm_unmanaged_warning,
                100_000_000,
            ),
            (
                "total_fields_max_indices",
                self.total_fields_max_indices,
                1000,
            ),
            ("tiny_shard_mb", self.tiny_shard_mb, 100_000),
            ("tiny_shards_warning", self.tiny_shards_warning, 100_000_000),
            (
                "slm_max_snapshot_age_hours",
                self.slm_max_snapshot_age_hours,
                87_600,
            ),
        ] {
            if !(1..=max).contains(&v) {
                return Err(ConfigError::Invalid(format!(
                    "health_check.{name} must be between 1 and {max}"
                )));
            }
        }
        Ok(())
    }
}

/// Defaults of the thresholds of the force merge advisor, in one place.
pub mod force_merge_defaults {
    pub const MIN_SEGMENTS_PER_SHARD: u32 = 5;
    pub const MIN_DELETED_PERCENT: u32 = 10;
    pub const MIN_AGE_DAYS: u32 = 2;
    pub const MIN_REMAINING_LIFETIME_DAYS: u32 = 7;
    pub const MIN_SHARD_GB: u32 = 1;
    pub const MAX_CANDIDATES: u32 = 100;
    pub const ILM_PILE_UP_MIN_INDICES: u32 = 3;
}

/// Thresholds of the force merge advisor (`[force_merge]`). Every key is optional.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ForceMergeConfig {
    pub min_segments_per_shard: u32,
    pub min_deleted_percent: u32,
    pub min_age_days: u32,
    pub min_remaining_lifetime_days: u32,
    pub min_shard_gb: u32,
    pub max_candidates: u32,
    pub ilm_pile_up_min_indices: u32,
}

impl Default for ForceMergeConfig {
    fn default() -> Self {
        use force_merge_defaults as d;
        Self {
            min_segments_per_shard: d::MIN_SEGMENTS_PER_SHARD,
            min_deleted_percent: d::MIN_DELETED_PERCENT,
            min_age_days: d::MIN_AGE_DAYS,
            min_remaining_lifetime_days: d::MIN_REMAINING_LIFETIME_DAYS,
            min_shard_gb: d::MIN_SHARD_GB,
            max_candidates: d::MAX_CANDIDATES,
            ilm_pile_up_min_indices: d::ILM_PILE_UP_MIN_INDICES,
        }
    }
}

impl ForceMergeConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        for (name, v, min, max) in [
            (
                "min_segments_per_shard",
                self.min_segments_per_shard,
                2,
                1_000,
            ),
            ("min_deleted_percent", self.min_deleted_percent, 1, 100),
            ("min_age_days", self.min_age_days, 0, 3_650),
            (
                "min_remaining_lifetime_days",
                self.min_remaining_lifetime_days,
                0,
                3_650,
            ),
            ("min_shard_gb", self.min_shard_gb, 0, 100_000),
            ("max_candidates", self.max_candidates, 1, 200),
            (
                "ilm_pile_up_min_indices",
                self.ilm_pile_up_min_indices,
                1,
                10_000,
            ),
        ] {
            if !(min..=max).contains(&v) {
                return Err(ConfigError::Invalid(format!(
                    "force_merge.{name} must be between {min} and {max}"
                )));
            }
        }
        Ok(())
    }
}

/// Defaults of the slow-log source of the Search analysis screen: the field names of the
/// Filebeat `elasticsearch` module.
pub mod search_analysis_defaults {
    pub const TIME_FIELD: &str = "@timestamp";
    pub const SOURCE_FIELD: &str = "elasticsearch.slowlog.source";
    pub const TOOK_FIELD: &str = "elasticsearch.slowlog.took";
    pub const TOOK_UNIT: &str = "ms";
    pub const INDEX_FIELD: &str = "elasticsearch.index.name";
    pub const NODE_FIELD: &str = "elasticsearch.node.name";
}

/// The units a plain number in the took field can be in.
pub const SLOWLOG_TOOK_UNITS: &[&str] = &["ns", "us", "ms", "s"];

/// The optional slow-log source of the Search analysis screen (`[search_analysis]`).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchAnalysisConfig {
    /// Index pattern that holds search slow-log documents; empty or unset switches the source off.
    pub slowlog_index: Option<String>,
    pub slowlog_time_field: String,
    pub slowlog_source_field: String,
    pub slowlog_took_field: String,
    /// Unit of a plain number in the took field (`ns`, `us`, `ms`, `s`); text such as `12.3ms`
    /// carries its own unit.
    pub slowlog_took_unit: String,
    pub slowlog_index_field: String,
    pub slowlog_node_field: String,
}

impl Default for SearchAnalysisConfig {
    fn default() -> Self {
        use search_analysis_defaults as d;
        Self {
            slowlog_index: None,
            slowlog_time_field: d::TIME_FIELD.to_owned(),
            slowlog_source_field: d::SOURCE_FIELD.to_owned(),
            slowlog_took_field: d::TOOK_FIELD.to_owned(),
            slowlog_took_unit: d::TOOK_UNIT.to_owned(),
            slowlog_index_field: d::INDEX_FIELD.to_owned(),
            slowlog_node_field: d::NODE_FIELD.to_owned(),
        }
    }
}

impl SearchAnalysisConfig {
    /// The configured pattern, or None when the source is off.
    pub fn slowlog_pattern(&self) -> Option<&str> {
        self.slowlog_index
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let bad = |m: String| Err(ConfigError::Invalid(m));
        if let Some(pattern) = self.slowlog_pattern() {
            let ok = pattern.len() <= 255
                && pattern.split(',').all(|t| {
                    let t = t.trim();
                    !t.is_empty()
                        && t != "."
                        && t != ".."
                        && !t.starts_with(['_', '-', '+'])
                        && t.chars().all(|c| {
                            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '*')
                        })
                });
            if !ok {
                return bad(format!(
                    "search_analysis.slowlog_index {pattern:?} must be index names or patterns made of letters, digits, . _ - and *, separated by commas"
                ));
            }
        }
        for (name, value) in [
            ("slowlog_time_field", &self.slowlog_time_field),
            ("slowlog_source_field", &self.slowlog_source_field),
            ("slowlog_took_field", &self.slowlog_took_field),
            ("slowlog_index_field", &self.slowlog_index_field),
            ("slowlog_node_field", &self.slowlog_node_field),
        ] {
            let ok = !value.is_empty()
                && value.len() <= 200
                && !value.starts_with('.')
                && !value.ends_with('.')
                && !value.contains("..")
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'));
            if !ok {
                return bad(format!(
                    "search_analysis.{name} must be a field name made of letters, digits, . _ - and @ (at most 200 characters), got {value:?}"
                ));
            }
        }
        if !SLOWLOG_TOOK_UNITS.contains(&self.slowlog_took_unit.as_str()) {
            return bad(format!(
                "search_analysis.slowlog_took_unit must be one of {}, got {:?}",
                SLOWLOG_TOOK_UNITS.join(", "),
                self.slowlog_took_unit
            ));
        }
        Ok(())
    }
}

/// Limits of the REST console (ARCHITECTURE 5.17).
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConsoleConfig {
    /// Largest request body the console forwards, in bytes.
    pub max_request_bytes: usize,
    /// Largest response body the console returns, in bytes; a longer one is cut.
    pub max_response_bytes: usize,
    /// Total time one console request may take, queueing for a connection included.
    #[serde(with = "duration_str")]
    pub timeout: Duration,
}

impl ConsoleConfig {
    /// Smallest and largest accepted size limits.
    pub const MIN_BYTES: usize = 1024;
    pub const MAX_BYTES: usize = 256 * 1024 * 1024;

    fn validate(&self) -> Result<(), ConfigError> {
        for (key, value) in [
            ("console.max_request_bytes", self.max_request_bytes),
            ("console.max_response_bytes", self.max_response_bytes),
        ] {
            if !(Self::MIN_BYTES..=Self::MAX_BYTES).contains(&value) {
                return Err(ConfigError::Invalid(format!(
                    "{key} must be between {} and {} bytes",
                    Self::MIN_BYTES,
                    Self::MAX_BYTES
                )));
            }
        }
        if self.timeout < Duration::from_secs(1) || self.timeout > Duration::from_secs(3600) {
            return Err(ConfigError::Invalid(
                "console.timeout must be between 1s and 1h".into(),
            ));
        }
        Ok(())
    }
}

impl Default for ConsoleConfig {
    fn default() -> Self {
        Self {
            max_request_bytes: 10 * 1024 * 1024,
            max_response_bytes: 8 * 1024 * 1024,
            timeout: Duration::from_secs(60),
        }
    }
}

/// The color theme the browser starts with when its user has not chosen one (`ui.theme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeSetting {
    /// Follow the operating system (`prefers-color-scheme`).
    System,
    Light,
    Dark,
}

impl ThemeSetting {
    /// Parses a theme name as written in `ui.theme`, `--ui-theme`, or `APERIO_UI_THEME`.
    pub fn parse(name: &str) -> Result<Self, ConfigError> {
        match name.trim().to_ascii_lowercase().as_str() {
            "system" => Ok(Self::System),
            "light" => Ok(Self::Light),
            "dark" => Ok(Self::Dark),
            other => Err(ConfigError::Invalid(format!(
                "unknown theme `{other}`: use system, light, or dark"
            ))),
        }
    }
}

/// Defaults of the browser UI (`[ui]`). Everything here reaches the browser through
/// `GET /api/ui` before anybody has signed in, so a key of this section must not be sensitive.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// The theme of a browser whose user has not picked one; each user's own choice stays in
    /// that browser.
    pub theme: ThemeSetting,
    /// With an application login: `true` (default) lets anybody see the names of the predefined
    /// clusters before signing in and gates each cluster by its own authentication mode (only
    /// `login` clusters need the application session); `false` keeps the application login in
    /// front of everything, so the cluster list stays hidden until sign-in. Without an
    /// application login the key has no effect.
    pub public_cluster_list: bool,
    /// Whether the browser may load the screens a user has not opened yet in the background
    /// (low priority requests). A cluster can turn it off for itself (`clusters[].prefetch`).
    pub prefetch: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: ThemeSetting::System,
            public_cluster_list: true,
            prefetch: true,
        }
    }
}

/// Verbosity of the extended debug mode (`debug.level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DebugLevelSetting {
    Debug,
    Trace,
}

/// The extended debug mode (ARCHITECTURE 5.26): structured diagnostics, off by default.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DebugConfig {
    /// Start with the debug mode on.
    pub enabled: bool,
    /// The level used when it is switched on without naming one.
    pub level: DebugLevelSetting,
    /// Whether `PUT /api/debug` may switch it on and off while the server runs.
    pub allow_runtime_toggle: bool,
    /// A runtime switch-on ends by itself after this many minutes; 0 means never. Does not
    /// apply to `enabled = true`, `--debug`, or `APERIO_DEBUG`.
    pub auto_off_minutes: u32,
    /// Size of the in-memory ring buffer of events, in MiB (allocated only while it is on).
    pub buffer_mb: u32,
}

impl DebugConfig {
    /// Largest `auto_off_minutes`: one week.
    pub const MAX_AUTO_OFF_MINUTES: u32 = 7 * 24 * 60;
    /// Largest `buffer_mb`.
    pub const MAX_BUFFER_MB: u32 = 256;

    fn validate(&self) -> Result<(), ConfigError> {
        if !(1..=Self::MAX_BUFFER_MB).contains(&self.buffer_mb) {
            return Err(ConfigError::Invalid(format!(
                "debug.buffer_mb must be between 1 and {}",
                Self::MAX_BUFFER_MB
            )));
        }
        if self.auto_off_minutes > Self::MAX_AUTO_OFF_MINUTES {
            return Err(ConfigError::Invalid(format!(
                "debug.auto_off_minutes must be at most {} (one week); 0 means never",
                Self::MAX_AUTO_OFF_MINUTES
            )));
        }
        Ok(())
    }
}

impl Default for DebugConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            level: DebugLevelSetting::Debug,
            allow_runtime_toggle: true,
            auto_off_minutes: 30,
            buffer_mb: 8,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthConfig {
    /// `"ldap"`, `"oidc"`, or `"none"`. Unset: `ldap` when an `[auth.ldap]` section exists (so an
    /// upgraded file keeps its login screen), otherwise `none`. A bare `[auth.oidc]` section does
    /// not switch the login on: OpenID Connect has to be named.
    pub provider: Option<String>,
    pub ldap: Option<LdapConfig>,
    pub oidc: Option<OidcConfig>,
}

/// The application login providers `auth.provider` can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Ldap,
    /// Single sign-on with an OpenID Connect identity provider (authorization code with PKCE).
    Oidc,
    /// No application login at all.
    None,
}

/// What the application login gives the clusters: whether there is one at all, and whether it has
/// a password that a cluster in mode `login` can forward to Elasticsearch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginSupport {
    /// No application login.
    None,
    /// A login by username and password (LDAP, `--dev-auth`): `login` clusters get that account.
    Credentials,
    /// A login that proves who the user is but hands over no Elasticsearch password (OpenID
    /// Connect): a cluster in mode `login` cannot work.
    Identity,
}

impl LoginSupport {
    /// True when there is an application login of any kind.
    pub fn is_login(self) -> bool {
        self != Self::None
    }
}

impl ProviderKind {
    /// Parses a provider name as written in `auth.provider`, `--auth`, or `APERIO_AUTH`.
    pub fn parse(name: &str) -> Result<Self, ConfigError> {
        match name {
            "ldap" => Ok(Self::Ldap),
            "oidc" => Ok(Self::Oidc),
            "none" => Ok(Self::None),
            other => Err(ConfigError::Invalid(format!(
                "unsupported auth.provider {other:?} (use \"ldap\", \"oidc\" or \"none\")"
            ))),
        }
    }

    /// What this provider gives the clusters.
    pub fn login_support(self) -> LoginSupport {
        match self {
            Self::Ldap => LoginSupport::Credentials,
            Self::Oidc => LoginSupport::Identity,
            Self::None => LoginSupport::None,
        }
    }
}

impl AuthConfig {
    /// The configured provider. When `provider` is not set: `ldap` if an `[auth.ldap]` section
    /// exists, otherwise `none`.
    pub fn kind(&self) -> Result<ProviderKind, ConfigError> {
        match self.provider.as_deref() {
            Some(name) => ProviderKind::parse(name),
            None if self.ldap.is_some() => Ok(ProviderKind::Ldap),
            None => Ok(ProviderKind::None),
        }
    }

    /// The provider name as it applies after the defaulting rule of [`AuthConfig::kind`]
    /// (an unknown explicit name is returned as written).
    pub fn provider_name(&self) -> String {
        match self.kind() {
            Ok(ProviderKind::Ldap) => "ldap".to_owned(),
            Ok(ProviderKind::Oidc) => "oidc".to_owned(),
            Ok(ProviderKind::None) => "none".to_owned(),
            Err(_) => self.provider.clone().unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LdapConfig {
    /// `ldaps://` or `ldap://`.
    pub url: String,
    /// There is no service account: the user DN is built from this template (`{username}`
    /// is replaced) and bound with the submitted password.
    pub user_dn_template: String,
    /// Custom CA bundle for LDAPS (company or local certificate).
    #[serde(default)]
    pub ca_file: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaBundle {
    pub name: String,
    pub file: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterConfig {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Like `curl --insecure`.
    #[serde(default)]
    pub insecure: bool,
    #[serde(default)]
    pub ca_file: String,
    /// Where requests to this cluster get their credentials: `login`, `basic`, or `none`. When
    /// absent: `login` with an application login (LDAP), otherwise `basic` (see
    /// [`default_cluster_auth`]).
    #[serde(default)]
    pub auth: Option<ClusterAuthMode>,
    /// How the account typed for a `basic` cluster is verified at sign-in. Only for mode
    /// `basic`; anything else with a non-default value is refused at start.
    #[serde(default)]
    pub auth_check: CredentialCheck,
    /// `false` turns the browser's background prefetch off for this cluster (the server then
    /// refuses prefetch requests to it). Unset: the value of `ui.prefetch`.
    #[serde(default)]
    pub prefetch: Option<bool>,
}

impl Config {
    /// Whether background prefetch is allowed for the predefined cluster `id`.
    pub fn prefetch_enabled(&self, id: &str) -> bool {
        self.ui.prefetch
            && self
                .clusters
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.prefetch)
                .unwrap_or(true)
    }
}

/// How the credentials typed for a `basic` cluster are verified at sign-in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CredentialCheck {
    /// `GET /_security/_authenticate`: Elasticsearch's own security answers who the account is.
    #[default]
    Authenticate,
    /// `GET /`: for a cluster whose access control sits in front of Elasticsearch (the
    /// ReadonlyREST plugin or a proxy) and that has no `_security` API. A 200 means the account
    /// was accepted, a 401 means it was not. On a cluster with no access control at all this
    /// accepts any password, because nothing there checks one.
    Root,
}

/// Parses durations such as `"10s"`, `"30m"`, `"12h"`, `"1d"`.
mod duration_str {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer};

    /// What `"never"` parses to: far beyond any real lifetime (u64::MAX / 2 seconds), still
    /// safe in `saturating_add` arithmetic. `ap-auth` treats 100 years or more as "never".
    pub const NEVER: Duration = Duration::from_secs(u64::MAX / 2);

    pub fn parse(text: &str) -> Result<Duration, String> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("never") {
            return Ok(NEVER);
        }
        let split = text.find(|c: char| !c.is_ascii_digit()).ok_or_else(|| {
            format!("duration {text:?} needs a unit (s, m, h, d) or the word \"never\"")
        })?;
        let (number, unit) = text.split_at(split);
        let number: u64 = number
            .parse()
            .map_err(|_| format!("invalid duration {text:?}"))?;
        let seconds = match unit {
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            "d" => 86_400,
            _ => {
                return Err(format!(
                    "unknown duration unit in {text:?} (use s, m, h, d)"
                ));
            }
        };
        number
            .checked_mul(seconds)
            .map(Duration::from_secs)
            .ok_or_else(|| format!("duration {text:?} is too large"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
[server]
listen = "0.0.0.0:9000"
base_path = "/aperio/"
session_key_file = "/run/secrets/session_key"

[safeguards]
allow_custom_urls = true
allow_insecure = true
custom_url_allowlist = ["*.corp.example", "10.0.0.0/8"]

[session]
idle_timeout = "30m"
max_age = "12h"

[cache]
refresh_interval = "10s"
max_inflight_per_cluster = 4

[auth]
provider = "ldap"

[auth.ldap]
url = "ldaps://ad.example.com:636"
user_dn_template = "cn={username},ou=users,dc=example,dc=com"
ca_file = ""

[[clusters]]
id = "prod"
name = "Production"
url = "https://es-prod.example.com:9200"
insecure = false
ca_file = ""
"#;

    #[test]
    fn parses_the_architecture_example() {
        let config = Config::from_toml(EXAMPLE).unwrap();
        assert_eq!(config.server.base_path, "/aperio/");
        assert_eq!(config.session.idle_timeout, Duration::from_secs(1800));
        assert_eq!(config.session.max_age, Duration::from_secs(43_200));
        assert_eq!(config.cache.max_inflight_per_cluster, 4);
        assert_eq!(config.clusters.len(), 1);
        assert!(config.auth.ldap.is_some());
    }

    #[test]
    fn ui_theme_defaults_to_system_and_is_validated() {
        assert_eq!(
            Config::from_toml("").unwrap().ui.theme,
            ThemeSetting::System
        );
        let dark = Config::from_toml("[ui]\ntheme = \"dark\"\n").unwrap();
        assert_eq!(dark.ui.theme, ThemeSetting::Dark);
        assert!(Config::from_toml("[ui]\ntheme = \"blue\"\n").is_err());
        assert!(Config::from_toml("[ui]\nzz = 1\n").is_err());
        assert_eq!(ThemeSetting::parse(" Light ").unwrap(), ThemeSetting::Light);
        assert!(ThemeSetting::parse("blue").is_err());
    }

    #[test]
    fn debug_defaults_are_off_and_the_section_is_validated() {
        let config = Config::from_toml("").unwrap();
        assert!(!config.debug.enabled);
        assert_eq!(config.debug.level, DebugLevelSetting::Debug);
        assert!(config.debug.allow_runtime_toggle);
        assert_eq!(
            (config.debug.auto_off_minutes, config.debug.buffer_mb),
            (30, 8)
        );
        let on = Config::from_toml(
            "[debug]\nenabled = true\nlevel = \"trace\"\nauto_off_minutes = 0\nbuffer_mb = 16\nallow_runtime_toggle = false\n",
        )
        .unwrap();
        assert!(on.debug.enabled && !on.debug.allow_runtime_toggle);
        assert_eq!(on.debug.level, DebugLevelSetting::Trace);
        for bad in [
            "[debug]\nbuffer_mb = 0\n",
            "[debug]\nbuffer_mb = 1000\n",
            "[debug]\nauto_off_minutes = 100000\n",
            "[debug]\nlevel = \"off\"\n",
            "[debug]\nlevel = \"loud\"\n",
        ] {
            assert!(Config::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn features_parse_default_and_reject_unknown_keys() {
        assert!(Config::from_toml("").unwrap().features.data_explorer_write);
        let off = Config::from_toml("[features]\ndata_explorer_write = false\n").unwrap();
        assert!(!off.features.data_explorer_write);
        assert!(
            Config::from_toml("[features]\ndata_explorer_writes = false\n").is_err(),
            "unknown key"
        );
    }

    #[test]
    fn empty_file_gives_permissive_defaults() {
        let config = Config::from_toml("").unwrap();
        assert!(config.safeguards.allow_custom_urls);
        assert!(config.safeguards.allow_insecure);
        assert!(config.safeguards.custom_url_allowlist.is_empty());
        assert_eq!(config.server.listen, "0.0.0.0:9000");
        assert_eq!(config.cache.refresh_interval, Duration::from_secs(10));
    }

    #[test]
    fn hsts_is_off_by_default_and_configurable() {
        assert!(!Config::from_toml("").unwrap().server.hsts);
        assert!(
            Config::from_toml("[server]\nhsts = true")
                .unwrap()
                .server
                .hsts
        );
        assert!(Config::from_toml("[server]\nhsts = \"yes\"").is_err());
    }

    #[test]
    fn rejects_degenerate_intervals_and_overflowing_durations() {
        for bad in [
            "[cache]\nrefresh_interval = \"0s\"",
            "[cache]\nrefresh_interval = \"500s\"\nmax_inflight_per_cluster = 0",
            "[cache]\nmax_inflight_per_cluster = 100000",
            "[cache]\ncat_max_bytes = 1000",
            "[cache]\ncat_max_entries_per_user = 0",
            "[cache]\nmax_stale_secs = 5",
            "[cache]\nmax_stale_secs = 100000",
            "[session]\nidle_timeout = \"0s\"",
            "[session]\nmax_age = \"0m\"",
            "[session]\nmax_age = \"99999999999999999d\"",
        ] {
            assert!(Config::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn session_limits_accept_never() {
        let c =
            Config::from_toml("[session]\nidle_timeout = \"never\"\nmax_age = \"NEVER\"").unwrap();
        assert!(c.session.idle_timeout.as_secs() > 100 * 365 * 86_400);
        assert!(c.session.max_age.as_secs() > 100 * 365 * 86_400);
        assert!(
            c.session
                .idle_timeout
                .checked_add(c.session.max_age)
                .is_some()
        );
        let c = Config::from_toml("[session]\nmax_age = \"7d\"\nidle_timeout = \"24h\"").unwrap();
        assert_eq!(c.session.max_age.as_secs(), 7 * 86_400);
    }

    #[test]
    fn console_limits_have_defaults_and_are_validated() {
        let c = Config::from_toml("").unwrap().console;
        assert_eq!(c.max_request_bytes, 10 * 1024 * 1024);
        assert_eq!(c.max_response_bytes, 8 * 1024 * 1024);
        assert_eq!(c.timeout, Duration::from_secs(60));
        let c = Config::from_toml(
            "[console]\nmax_request_bytes = 2048\nmax_response_bytes = 4096\ntimeout = \"5s\"\n",
        )
        .unwrap()
        .console;
        assert_eq!(
            (c.max_request_bytes, c.max_response_bytes, c.timeout),
            (2048, 4096, Duration::from_secs(5))
        );
        for bad in [
            "max_request_bytes = 0",
            "max_request_bytes = 1023",
            "max_response_bytes = 0",
            "max_response_bytes = 999999999999",
            "timeout = \"0s\"",
            "timeout = \"2h\"",
            "timeout = \"fast\"",
        ] {
            assert!(
                Config::from_toml(&format!("[console]\n{bad}\n")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(Config::from_toml("[server]\nlisen = \"x\"").is_err());
    }

    #[test]
    fn rejects_bad_base_path() {
        let err = Config::from_toml("[server]\nbase_path = \"aperio\"").unwrap_err();
        assert!(err.to_string().contains("base_path"));
    }

    #[test]
    fn rejects_duplicate_cluster_ids() {
        let text = r#"
[[clusters]]
id = "a"
name = "A"
url = "https://a:9200"
[[clusters]]
id = "a"
name = "B"
url = "https://b:9200"
"#;
        assert!(Config::from_toml(text).is_err());
    }

    #[test]
    fn insecure_cluster_conflicts_with_safeguard() {
        let text = r#"
[safeguards]
allow_insecure = false
[[clusters]]
id = "a"
name = "A"
url = "https://a:9200"
insecure = true
"#;
        assert!(Config::from_toml(text).is_err());
    }

    #[test]
    fn ca_bundles_need_unique_names() {
        let ok = "[[ca_bundles]]\nname = \"corp\"\nfile = \"/etc/ca.pem\"";
        assert_eq!(Config::from_toml(ok).unwrap().ca_bundles.len(), 1);
        let dup = format!("{ok}\n[[ca_bundles]]\nname = \"corp\"\nfile = \"/x.pem\"");
        assert!(Config::from_toml(&dup).is_err());
    }

    #[test]
    fn provider_names() {
        assert_eq!(ProviderKind::parse("ldap").unwrap(), ProviderKind::Ldap);
        assert_eq!(ProviderKind::parse("none").unwrap(), ProviderKind::None);
        assert_eq!(ProviderKind::parse("oidc").unwrap(), ProviderKind::Oidc);
        assert_eq!(ProviderKind::Oidc.login_support(), LoginSupport::Identity);
        assert_eq!(
            ProviderKind::Ldap.login_support(),
            LoginSupport::Credentials
        );
        for bad in ["", "LDAP", "OIDC", "None", "saml"] {
            assert!(ProviderKind::parse(bad).is_err(), "{bad:?}");
        }
        // The default, without any file, is no application login.
        assert_eq!(Config::default().auth.kind().unwrap(), ProviderKind::None);
        let none = Config::from_toml("[auth]\nprovider = \"none\"").unwrap();
        assert_eq!(none.auth.kind().unwrap(), ProviderKind::None);
        assert!(none.auth.ldap.is_none());
    }

    #[test]
    fn login_clusters_are_refused_with_an_oidc_login() {
        let config = Config::from_toml(TWO_CLUSTERS).unwrap();
        let err = config
            .cluster_auth_modes_for(LoginSupport::Identity)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("\"d\"") && err.contains("OpenID Connect") && err.contains("basic"),
            "{err}"
        );
        // Without the `login` cluster, a cluster that names no mode is `basic`.
        let ok = Config::from_toml(&TWO_CLUSTERS.replace("auth = \"login\"", "auth = \"basic\""))
            .unwrap();
        assert_eq!(
            ok.cluster_auth_modes_for(LoginSupport::Identity).unwrap(),
            [
                ClusterAuthMode::Basic,
                ClusterAuthMode::None,
                ClusterAuthMode::Basic,
                ClusterAuthMode::Basic
            ]
        );
    }

    #[test]
    fn provider_default_is_none_unless_an_ldap_section_exists() {
        let empty = Config::from_toml("").unwrap();
        assert_eq!(empty.auth.provider, None);
        assert_eq!(empty.auth.kind().unwrap(), ProviderKind::None);
        assert_eq!(empty.auth.provider_name(), "none");
        // An [auth.ldap] section without a provider keeps the login (upgrade compatibility).
        let ldap = Config::from_toml(
            "[auth.ldap]\nurl = \"ldaps://x\"\nuser_dn_template = \"uid={username},dc=x\"",
        )
        .unwrap();
        assert_eq!(ldap.auth.kind().unwrap(), ProviderKind::Ldap);
        assert_eq!(ldap.auth.provider_name(), "ldap");
        // An explicit provider wins over the section.
        let off = Config::from_toml(
            "[auth]\nprovider = \"none\"\n[auth.ldap]\nurl = \"ldaps://x\"\nuser_dn_template = \"u\"",
        )
        .unwrap();
        assert_eq!(off.auth.kind().unwrap(), ProviderKind::None);
        // Explicit ldap without a section parses; the server refuses it at start.
        let bare = Config::from_toml("[auth]\nprovider = \"ldap\"").unwrap();
        assert_eq!(bare.auth.kind().unwrap(), ProviderKind::Ldap);
        assert!(bare.auth.ldap.is_none());
    }

    #[test]
    fn default_clusters_are_basic_and_only_mode_none_is_open() {
        let config =
            Config::from_toml("[[clusters]]\nid = \"a\"\nname = \"A\"\nurl = \"https://a:9200\"")
                .unwrap();
        let login = config.auth.kind().unwrap() == ProviderKind::Ldap;
        assert!(!login);
        assert_eq!(
            config.cluster_auth_modes(login).unwrap(),
            [ClusterAuthMode::Basic]
        );
        assert!(!config.has_open_cluster(login));
        let open = Config::from_toml(
            "[[clusters]]\nid = \"a\"\nname = \"A\"\nurl = \"http://a:9200\"\nauth = \"none\"",
        )
        .unwrap();
        assert!(open.has_open_cluster(false));
        assert!(!Config::default().has_open_cluster(false));
    }

    const TWO_CLUSTERS: &str = r#"
[[clusters]]
id = "a"
name = "A"
url = "https://a:9200"
[[clusters]]
id = "b"
name = "B"
url = "http://b:9200"
auth = "none"
[[clusters]]
id = "c"
name = "C"
url = "https://c:9200"
auth = "basic"
[[clusters]]
id = "d"
name = "D"
url = "https://d:9200"
auth = "login"
"#;

    #[test]
    fn cluster_auth_parses_and_defaults_follow_the_login_provider() {
        let config = Config::from_toml(TWO_CLUSTERS).unwrap();
        let declared: Vec<_> = config.clusters.iter().map(|c| c.auth).collect();
        assert_eq!(
            declared,
            [
                None,
                Some(ClusterAuthMode::None),
                Some(ClusterAuthMode::Basic),
                Some(ClusterAuthMode::Login)
            ]
        );
        // With a login: an unset mode is `login`.
        assert_eq!(
            config.cluster_auth_modes(true).unwrap(),
            [
                ClusterAuthMode::Login,
                ClusterAuthMode::None,
                ClusterAuthMode::Basic,
                ClusterAuthMode::Login
            ]
        );
        assert_eq!(default_cluster_auth(true), ClusterAuthMode::Login);
        assert_eq!(default_cluster_auth(false), ClusterAuthMode::Basic);
    }

    #[test]
    fn login_mode_without_an_application_login_is_an_error_that_names_the_cluster() {
        let config = Config::from_toml(TWO_CLUSTERS).unwrap();
        let err = config.cluster_auth_modes(false).unwrap_err().to_string();
        assert!(
            err.contains("\"d\"") && err.contains("auth = \"login\""),
            "{err}"
        );
        assert!(err.contains("no application login"), "{err}");
        // Without the explicit `login` cluster the unset one defaults to `basic`.
        let ok = Config::from_toml(&TWO_CLUSTERS.replace("auth = \"login\"", "auth = \"basic\""))
            .unwrap();
        assert_eq!(
            ok.cluster_auth_modes(false).unwrap(),
            [
                ClusterAuthMode::Basic,
                ClusterAuthMode::None,
                ClusterAuthMode::Basic,
                ClusterAuthMode::Basic
            ]
        );
    }

    #[test]
    fn unknown_cluster_auth_values_are_refused() {
        for bad in ["\"Login\"", "\"ldap\"", "\"\"", "true", "1"] {
            let text = format!(
                "[[clusters]]\nid = \"a\"\nname = \"A\"\nurl = \"https://a:9200\"\nauth = {bad}"
            );
            assert!(Config::from_toml(&text).is_err(), "{bad}");
        }
    }

    fn cluster_with_check(auth: &str, check: &str) -> String {
        format!("[[clusters]]\nid = \"a\"\nname = \"A\"\nurl = \"https://a:9200\"\n{auth}{check}")
    }

    #[test]
    fn auth_check_defaults_to_authenticate_and_accepts_root_for_basic_clusters() {
        let plain = Config::from_toml(&cluster_with_check("auth = \"basic\"\n", "")).unwrap();
        assert_eq!(plain.clusters[0].auth_check, CredentialCheck::Authenticate);

        let root = Config::from_toml(&cluster_with_check(
            "auth = \"basic\"\n",
            "auth_check = \"root\"\n",
        ))
        .unwrap();
        assert_eq!(root.clusters[0].auth_check, CredentialCheck::Root);
        assert_eq!(
            root.cluster_auth_modes(false).unwrap(),
            [ClusterAuthMode::Basic]
        );
        // Without an `auth` key and without a login, the cluster is `basic`: still accepted.
        let unset = Config::from_toml(&cluster_with_check("", "auth_check = \"root\"\n")).unwrap();
        assert!(unset.cluster_auth_modes(false).is_ok());
    }

    #[test]
    fn auth_check_root_is_refused_unless_the_mode_is_basic() {
        for auth in ["login", "none"] {
            let config = Config::from_toml(&cluster_with_check(
                &format!("auth = \"{auth}\"\n"),
                "auth_check = \"root\"\n",
            ))
            .unwrap();
            let err = config.cluster_auth_modes(true).unwrap_err().to_string();
            assert!(
                err.contains("\"a\"") && err.contains("auth_check") && err.contains("\"basic\""),
                "{auth}: {err}"
            );
        }
        // An unset mode with a login available is `login`, so it is refused too.
        let unset = Config::from_toml(&cluster_with_check("", "auth_check = \"root\"\n")).unwrap();
        assert!(unset.cluster_auth_modes(true).is_err());
    }

    #[test]
    fn unknown_auth_check_values_are_refused() {
        for bad in ["\"Root\"", "\"none\"", "\"\"", "true", "1"] {
            let text = cluster_with_check("auth = \"basic\"\n", &format!("auth_check = {bad}\n"));
            assert!(Config::from_toml(&text).is_err(), "{bad}");
        }
    }

    #[test]
    fn duration_parsing() {
        assert_eq!(duration_str::parse("90s").unwrap(), Duration::from_secs(90));
        assert_eq!(
            duration_str::parse("2d").unwrap(),
            Duration::from_secs(172_800)
        );
        assert_eq!(duration_str::parse("never").unwrap(), duration_str::NEVER);
        assert_eq!(duration_str::parse(" Never ").unwrap(), duration_str::NEVER);
        assert!(duration_str::parse("neverr").is_err());
        assert!(duration_str::parse("10").is_err());
        assert!(duration_str::parse("10w").is_err());
    }
}
