//! API request and response types (see `docs/ARCHITECTURE.md` chapter 5). Types only, no logic.
//!
//! TypeScript bindings are generated into `web/src/api-types/` by `cargo test -p ap-api`
//! (ts-rs exports on test runs). Server crates depend on this crate, never the other way around.
//! All JSON keys are `snake_case`; sizes are bytes, timestamps epoch milliseconds, percentages 0-100.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub mod events;
pub mod grid;

pub use events::*;
pub use grid::*;

pub mod catalog;
pub use catalog::*;

pub mod detail;
pub use detail::*;

pub mod forcemerge;
pub use forcemerge::*;
pub mod healthcheck;
pub use healthcheck::*;
pub mod opsinsight;
pub use opsinsight::*;
pub mod hotspots;
pub use hotspots::*;
pub mod rates;
pub use rates::*;
pub mod searchanalysis;
pub use searchanalysis::*;

pub mod relocating;
pub use relocating::*;

pub mod allocation;
pub use allocation::*;

pub mod diagnosis;
pub use diagnosis::*;

pub mod console;
pub use console::*;

pub mod aliases;
pub use aliases::*;

pub mod create;
pub use create::*;

pub mod ilm;
pub use ilm::*;

pub mod analysis;
pub use analysis::*;

pub mod slm;
pub use slm::*;
pub mod snapshots;
pub use snapshots::*;

pub mod templates;
pub use templates::*;
pub mod nodeshards;
pub use nodeshards::*;
pub mod datastreams;
pub use datastreams::*;
pub mod nodemetrics;
pub use nodemetrics::*;
pub mod capacity;
pub use capacity::*;
pub mod ilmbulk;
pub use ilmbulk::*;

pub mod debug;
pub use debug::*;

pub mod docs;
pub use docs::*;

pub mod mappingfields;
pub use mappingfields::*;

pub mod ui;
pub use ui::*;

/// Window request parameters shared by `indices` and `nodes` (query string).
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "WindowQuery.ts")]
pub struct WindowQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Free text over every column of the table: whitespace separated words that all have to be
    /// found (case-insensitive substrings of any column), or `*` patterns that match one value
    /// whole, such as `logs-*` or `10.0.*`.
    pub q: Option<String>,
    /// Comma-separated list (indices only).
    pub health: Option<String>,
    /// Comma-separated list (indices only).
    pub status: Option<String>,
    /// Comma-separated node roles (nodes only): hot, warm, cold, frozen, content, data, ingest,
    /// master, ml, transform, remote, voting_only, coordinating. Unknown names are a 400.
    pub role: Option<String>,
    /// `or` (default: any listed role) or `and` (all listed roles); nodes only.
    pub role_mode: Option<String>,
    /// Comma-separated node attribute filters `name:value` (nodes only), for example
    /// `zone:dc1,zone:dc2`. Values of one attribute name are alternatives (OR), different names
    /// all have to match (AND). A node without that attribute never matches.
    pub attr: Option<String>,
    /// Comma-separated shard states (indices only): unassigned, relocating, initializing,
    /// started. Keeps the indices with at least one shard in any of them (all their shards
    /// stay). Unknown names are a 400.
    pub shard_state: Option<String>,
    /// Indices only: attach the indexing and search rate of each row (one shared counter read on
    /// the server) and allow `sort=indexing` and `sort=search`. Without it no counter is read.
    pub rates: Option<bool>,
    /// Indices only: keep the indices whose indexing rate is above zero (needs `rates`).
    pub writing: Option<bool>,
    /// Nodes only: `transport` or `http`, the traffic that `sort=net_rx`, `net_tx`,
    /// `net_rx_total`, and `net_tx_total` order by (default `transport`).
    pub net: Option<String>,
    /// Nodes only: the sampled column groups the screen shows, comma-separated (`rates`, `net`,
    /// `fill`). Their figures are not part of the snapshot, so the free-text filter `q` searches
    /// them only when they are named here; without `q` this does nothing.
    pub with: Option<String>,
}

// ---- errors ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "ErrorKind.ts")]
pub enum ErrorKind {
    BadRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    EsError,
    Unavailable,
    Internal,
    /// 401: the cluster needs credentials (none were sent, or Elasticsearch rejected the stored
    /// ones) for a cluster in mode `basic` or `none`; the UI asks for them again. The application
    /// login being missing is still `unauthorized`.
    ClusterUnauthenticated,
    /// 401: the credentials typed for a cluster (`POST /api/c/{c}/session`) are wrong.
    InvalidCredentials,
    /// 400: a console request that needs the user's explicit confirmation (method `DELETE`, or a
    /// `_delete_by_query` path) was sent without `confirmed: true`.
    ConfirmationRequired,
    /// 400: the tab id of `POST /api/c/{c}/session` or `POST /api/c/{c}/session/inherit` is
    /// missing or not 16 to 64 characters of `[A-Za-z0-9_-]` (header `X-Aperio-Tab`, or
    /// `from_tab` of the inherit body).
    InvalidTabId,
    /// 409: a Data explorer replace that would lose data (the mapping excludes or synthesizes
    /// `_source`, the document holds a number a browser cannot round-trip, or the mapping could
    /// not be read to check).
    EditBlocked,
}

/// The error answered by Elasticsearch, when it answered.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "EsErrorInfo.ts")]
pub struct EsErrorInfo {
    pub status: u16,
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub kind: Option<String>,
    pub reason: Option<String>,
    /// The missing privilege on a 403, when ES reports it.
    pub privilege: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ApiError.ts")]
pub struct ApiError {
    pub kind: ErrorKind,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub es: Option<EsErrorInfo>,
    /// What the connection doctor makes of the failure (ARCHITECTURE 5.42): the most probable cause
    /// with its certainty, and the others as "also possible". The raw `message` stays the truth;
    /// this only helps reading it. Omitted when the catalog has nothing to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub diagnosis: Option<Diagnosis>,
}

/// Error envelope: `{"error": {...}}`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ErrorBody.ts")]
pub struct ErrorBody {
    pub error: ApiError,
}

// ---- auth ----

#[derive(Clone, Deserialize, TS)]
#[ts(export, export_to = "LoginRequest.ts")]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

// Never printed: the password must not reach logs.
impl std::fmt::Debug for LoginRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginRequest")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// `GET /api/auth/me`. Without an application login (`provider = "none"`) it is
/// `{username: null, login_required: false}` and never a 401.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Me.ts")]
pub struct Me {
    /// The signed-in application user; null when the server has no application login.
    pub username: Option<String>,
    /// False when the server runs without an application login (`provider = "none"`).
    pub login_required: bool,
    /// The login provider when it is one that has no login form: `"proxy"` (the identity comes
    /// from a trusted reverse proxy). Absent for the form logins (LDAP, local accounts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<String>,
    /// Where "Sign out" leads for a proxy login (`[auth.proxy] logout_url`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub logout_url: Option<String>,
    /// The e-mail address a proxy login reported (informational).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub email: Option<String>,
    /// The groups a proxy or local login reported (informational: Elasticsearch decides access).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub groups: Vec<String>,
}

/// The answer of `POST /api/auth/logout` (200) when signing out also ends the session at the
/// identity provider: the browser leaves for `redirect_url`. Without it the answer is 204.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "LogoutRedirect.ts")]
pub struct LogoutRedirect {
    pub redirect_url: String,
}

/// Where the credentials for a cluster come from (ARCHITECTURE 4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "ClusterAuthMode.ts")]
pub enum ClusterAuthMode {
    /// The application login's username and password are forwarded to the cluster.
    Login,
    /// The user types an Elasticsearch account for this cluster; it is validated at sign-in and
    /// kept in a cookie of that cluster.
    Basic,
    /// No `Authorization` header is sent at all (Elasticsearch without security).
    None,
}

/// How the account typed for a `basic` cluster is verified at sign-in (the request-side twin of
/// the `auth_check` config key).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "AccountCheck.ts")]
pub enum AccountCheck {
    /// `GET /_security/_authenticate` (Elasticsearch's own security).
    #[default]
    Authenticate,
    /// `GET /`: for clusters behind ReadonlyREST or a proxy that has no `_security` API.
    Root,
}

impl AccountCheck {
    pub fn is_default(&self) -> bool {
        *self == Self::Authenticate
    }
}

/// `POST /api/c/{c}/session`: the Elasticsearch account to sign in to a `basic` cluster with.
#[derive(Clone, Deserialize, TS)]
#[ts(export, export_to = "ClusterSignInRequest.ts")]
pub struct ClusterSignInRequest {
    pub username: String,
    pub password: String,
}

// Never printed: the password must not reach logs.
impl std::fmt::Debug for ClusterSignInRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterSignInRequest")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// `POST /api/c/{c}/session/inherit`: the tab to take the cluster sign-in over from. The new tab's
/// own id is the `X-Aperio-Tab` header. The answer is `200 {}` and a cookie, or 401
/// `cluster_unauthenticated`; credentials are never in a body.
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export, export_to = "ClusterInheritRequest.ts")]
pub struct ClusterInheritRequest {
    pub from_tab: String,
}

/// Answer of a successful `POST /api/c/{c}/session` and of `GET /api/c/{c}/session` (who is
/// signed in to this cluster).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClusterSessionInfo.ts")]
pub struct ClusterSessionInfo {
    pub username: String,
}

// ---- clusters ----

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClusterInfo.ts")]
pub struct ClusterInfo {
    pub id: String,
    pub name: String,
    pub insecure: bool,
    /// How this cluster gets its credentials. Whether the caller is signed in to a `basic`
    /// cluster cannot be told here (its cookie is only sent to that cluster's own routes): ask
    /// `GET /api/c/{c}/session`.
    pub auth: ClusterAuthMode,
    /// Whether the browser may prefetch screens of this cluster in the background
    /// (`ui.prefetch` and `clusters[].prefetch`). The server refuses prefetch requests when false.
    pub prefetch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SafeguardFlags.ts")]
pub struct SafeguardFlags {
    pub allow_custom_urls: bool,
    pub allow_insecure: bool,
    /// Names of the CA bundles a manual URL may reference.
    pub ca_bundles: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClustersResponse.ts")]
pub struct ClustersResponse {
    pub clusters: Vec<ClusterInfo>,
    pub safeguards: SafeguardFlags,
    /// False when the server has no application login (`auth.provider = "none"`).
    pub login_required: bool,
    /// Whether the application login's password is also an Elasticsearch password, so that a
    /// cluster can use mode `login`: true for LDAP, false for local accounts, a proxy login and
    /// OpenID Connect.
    #[serde(default = "yes")]
    pub login_forwards_credentials: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ConnectRequest.ts")]
pub struct ConnectRequest {
    pub url: String,
    #[serde(default)]
    pub insecure: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ca_bundle: Option<String>,
    /// Credentials mode for this cluster. Null or absent: `login` when the server has an
    /// application login, otherwise `basic`. `login` without an application login is a 400.
    #[serde(default)]
    pub auth: Option<ClusterAuthMode>,
    /// How the typed account is verified: `authenticate` (default) or `root`. `root` is only
    /// accepted together with the `basic` mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_check: Option<AccountCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ConnectResponse.ts")]
pub struct ConnectResponse {
    /// `m.<token>`.
    pub cluster: String,
    /// The mode the token carries (the effective one when the request left it out).
    pub auth: ClusterAuthMode,
    /// Whether the browser may prefetch screens of this cluster (`ui.prefetch`).
    pub prefetch: bool,
}

// ---- summary ----

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HealthSummary.ts")]
pub struct HealthSummary {
    /// `green`, `yellow` or `red`.
    pub status: String,
    pub number_of_nodes: u32,
    pub number_of_data_nodes: u32,
    pub active_primary_shards: u32,
    pub active_shards: u32,
    pub active_shards_percent: f64,
    pub unassigned_shards: u32,
    pub initializing_shards: u32,
    pub relocating_shards: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Counts.ts")]
pub struct Counts {
    pub indices: u32,
    pub closed_indices: u32,
    pub primaries: u32,
    pub shards: u32,
    pub nodes: u32,
    pub unassigned: u32,
    pub initializing: u32,
    pub relocating: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Summary.ts")]
pub struct Summary {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    #[ts(type = "number")]
    pub refresh_interval_ms: u64,
    pub cluster_name: String,
    pub es_version: String,
    /// True when certificate verification is disabled for this cluster.
    pub insecure: bool,
    pub health: HealthSummary,
    /// Sum of the primary store sizes of all open indices (`pri.store.size`); closed indices have
    /// no size and are not counted.
    #[ts(type = "number")]
    pub store_bytes_primaries: u64,
    /// Sum of the total store sizes of all open indices (`store.size`, replicas included); closed
    /// indices are not counted.
    #[ts(type = "number")]
    pub store_bytes_total: u64,
    pub counts: Counts,
    /// What the account cannot see or what was worked out from less (ARCHITECTURE 5.24). Omitted
    /// when nothing is restricted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limits: Option<Limits>,
}

/// One data source of the snapshot that Elasticsearch (or ReadonlyREST) refused for the account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Unavailable.ts")]
pub struct Unavailable {
    /// `indices`, `shards`, `nodes` or `health`.
    pub source: String,
    /// The path that was refused, for example `/_cat/nodes`.
    pub path: String,
    /// The status Elasticsearch answered: 401 or 403.
    pub status: u16,
    /// Elasticsearch's own reason, truncated. Never carries credentials.
    pub message: String,
}

/// What is restricted in the snapshot an answer was built from (`summary`, `indices`, `nodes`,
/// `overview`). A key is omitted when it is empty; the whole object is omitted when nothing is
/// restricted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Limits.ts")]
pub struct Limits {
    /// The sources that were refused for this account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<Unavailable>,
    /// What was worked out from the rest instead: `nodes` (node names from the shard list, no
    /// capacity figures) and `health` (the worst health of the visible indices, node counts
    /// from the node rows).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived: Vec<String>,
    /// `visible indices` when the counts and sizes cover only the indices the account can see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope: Option<String>,
}

impl Limits {
    pub fn is_empty(&self) -> bool {
        self.unavailable.is_empty() && self.derived.is_empty() && self.scope.is_none()
    }

    /// `Some(self.clone())` unless empty: the shape the answers carry.
    pub fn to_option(&self) -> Option<Self> {
        (!self.is_empty()).then(|| self.clone())
    }
}

// ---- capabilities ----

/// `GET /api/c/{c}/capabilities`: what the account holds at cluster level, asked of
/// Elasticsearch's `_security` API (ARCHITECTURE 5.25). It only pre-fills the UI; Elasticsearch
/// decides every request.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Capabilities.ts")]
pub struct Capabilities {
    /// False when the cluster has no `_security` API (ReadonlyREST, a proxy, security disabled)
    /// or the account may not ask: every verdict is then `null`.
    pub security_api: bool,
    /// Action id -> `true` (granted), `false` (not granted) or `null` (unknown).
    pub capabilities: std::collections::BTreeMap<String, Option<bool>>,
    /// Action id -> what grants it, for example `cluster:manage`.
    pub privileges: std::collections::BTreeMap<String, String>,
}

/// `GET /api/c/{c}/capabilities/indices?names=a,b`: index privileges for index names or patterns.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexCapabilities.ts")]
pub struct IndexCapabilities {
    pub security_api: bool,
    /// Index name (as asked) -> privilege (`view_index_metadata`, `monitor`, `read`, `write`,
    /// `manage`, `create_index`, `delete_index`, `manage_ilm`) -> `true`, `false` or `null`.
    pub names: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Option<bool>>>,
}

// ---- windows ----

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexRow.ts")]
pub struct IndexRow {
    pub name: String,
    pub uuid: String,
    /// Null for closed indices.
    pub health: Option<String>,
    /// `open` or `close`.
    pub status: String,
    pub pri: u32,
    pub rep: u32,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub store_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub pri_store_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub created: Option<i64>,
    /// Documents indexed per second into the primary shards, from the sampled counters; present
    /// only when the window was asked for with `rates`, null until the second sample, after a
    /// counter reset (a shard moved or restarted), and for a closed index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub indexing_per_s: Option<f64>,
    /// Search queries per second over all shard copies, same rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search_per_s: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeRow.ts")]
pub struct NodeRow {
    pub name: String,
    pub ip: String,
    /// Role letters as ES reports them (`dim`, `hs`, ...).
    pub roles: String,
    /// True for the elected master.
    pub master: bool,
    pub heap_pct: Option<f64>,
    pub ram_pct: Option<f64>,
    pub cpu_pct: Option<f64>,
    pub load_1m: Option<f64>,
    pub disk_pct: Option<f64>,
    /// JVM heap limit (`heap.max`) and use (`heap.current`) in bytes; null when ES reports none.
    #[ts(type = "number | null")]
    pub heap_max_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub heap_used_bytes: Option<u64>,
    /// Machine memory (`ram.max`) and use (`ram.current`) in bytes.
    #[ts(type = "number | null")]
    pub ram_max_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub ram_used_bytes: Option<u64>,
    /// Size of the data path file system (`disk.total`) and its use (`disk.used`) in bytes.
    #[ts(type = "number | null")]
    pub disk_total_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub disk_used_bytes: Option<u64>,
    /// Time since the node started, in milliseconds (`uptime` of `_cat/nodes`); null when ES
    /// reports none.
    #[ts(type = "number | null")]
    pub uptime_ms: Option<u64>,
    /// Processors allocated to the node (`os.allocated_processors` of `GET _nodes/os`); null when
    /// ES did not report it (no permission, node joined recently).
    pub cpu_count: Option<u32>,
    /// Shard copies the cluster snapshot places on the node (started, initializing, and the
    /// source of a relocation), and how many of them are primaries; the replicas are the difference.
    pub shards: u32,
    pub shards_primary: u32,
    pub version: String,
    /// Value of the `zone` allocation attribute, when the node has one.
    pub zone: Option<String>,
    /// All custom attributes of the node (`_cat/nodeattrs`), sorted by name; empty when the
    /// account may not read them.
    #[serde(default)]
    pub attrs: Vec<NodeAttr>,
    /// Used bytes at which this node's disk reaches each watermark; null when the disk figures
    /// are unknown or the disk threshold decider is off.
    #[serde(default)]
    pub disk_marks: Option<DiskMarks>,
}

/// Used disk space (bytes) at which one node reaches each disk watermark: the used space at or
/// above which the watermark applies. Computed on the server from the cluster's [`Watermarks`]
/// and the size of the node's disk (percentages and the `max_headroom` caps, or free-bytes forms).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DiskMarks.ts")]
pub struct DiskMarks {
    #[ts(type = "number")]
    pub low: u64,
    #[ts(type = "number")]
    pub high: u64,
    #[ts(type = "number")]
    pub flood: u64,
}

/// One disk watermark as the cluster states it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "WatermarkMark.ts")]
pub struct WatermarkMark {
    /// The setting as written (`85%`, `0.85`, `500gb`).
    pub raw: String,
    /// `percent` (used space at or above this share of the disk) or `bytes` (free space at or
    /// below this size).
    pub kind: String,
    /// The share of used space for `percent` (0-100), null for `bytes`.
    pub percent: Option<f64>,
    /// The free space for `bytes`, null for `percent`.
    #[ts(type = "number | null")]
    pub bytes: Option<u64>,
    /// `max_headroom` of a `percent` mark: the free space needed never exceeds it (null: none).
    #[ts(type = "number | null")]
    pub max_headroom_bytes: Option<u64>,
}

/// The disk allocation watermarks of a cluster (`cluster.routing.allocation.disk.*`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Watermarks.ts")]
pub struct Watermarks {
    /// `cluster.routing.allocation.disk.threshold_enabled`; when false nothing is marked.
    pub enabled: bool,
    /// `cluster` (read from the cluster settings, with Elasticsearch's own defaults for what is
    /// not set) or `default` (could not be read, the defaults 85/90/95 % are assumed).
    pub source: String,
    /// Why the defaults are used, for the `default` source.
    pub note: Option<String>,
    pub low: WatermarkMark,
    pub high: WatermarkMark,
    pub flood: WatermarkMark,
}

/// One node attribute (name and value) of a [`NodeRow`].
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeAttr.ts")]
pub struct NodeAttr {
    pub name: String,
    pub value: String,
}

/// A window of rows. `total` is the unfiltered count, `matched` the count after filters.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "Window.ts")]
pub struct Window<T: TS> {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    pub total: u32,
    pub matched: u32,
    pub offset: u32,
    pub rows: Vec<T>,
    /// See [`Limits`]; omitted when nothing is restricted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limits: Option<Limits>,
    /// The disk watermarks the `disk_marks` of node rows come from; only in node windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub watermarks: Option<Watermarks>,
    /// State of the rate columns of an index window asked for with `rates`; omitted otherwise
    /// (and when the counters could not be read).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rates: Option<WindowRates>,
}

/// Whether the rates of a window exist yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "WindowRates.ts")]
pub struct WindowRates {
    /// False until two samples at least a second apart exist: every rate is then null.
    pub ready: bool,
    /// Seconds the rates are averaged over.
    pub window_s: Option<f64>,
}

pub type IndexWindow = Window<IndexRow>;
pub type NodeWindow = Window<NodeRow>;

// ---- bulk operations (implemented in stage 3, shape frozen) ----

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "IndexAction.ts")]
pub enum IndexAction {
    Open,
    Close,
    Delete,
    Refresh,
    Flush,
    Forcemerge,
    ClearCache,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexFilter.ts")]
pub struct IndexFilter {
    pub q: Option<String>,
    pub health: Option<String>,
    pub status: Option<String>,
    /// Comma-separated shard states, as in `WindowQuery::shard_state`.
    #[serde(default)]
    #[ts(optional)]
    pub shard_state: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export, export_to = "OpTarget.ts")]
pub enum OpTarget {
    Names {
        names: Vec<String>,
    },
    Filter {
        filter: IndexFilter,
        /// Mandatory: the server answers 409 when the resolved count differs.
        expected_count: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexOpRequest.ts")]
pub struct IndexOpRequest {
    pub action: IndexAction,
    pub target: OpTarget,
    #[serde(default)]
    #[ts(type = "Record<string, unknown>")]
    pub params: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "OpFailure.ts")]
pub struct OpFailure {
    pub index: String,
    pub status: u16,
    pub reason: String,
}

/// One NDJSON line of the `indices/ops` response.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export, export_to = "OpEvent.ts")]
pub enum OpEvent {
    Progress { done: u32, total: u32, failed: u32 },
    Result { done: u32, failed: Vec<OpFailure> },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_body_shape() {
        let body = ErrorBody {
            error: ApiError {
                kind: ErrorKind::Forbidden,
                message: "no".into(),
                es: None,
                diagnosis: None,
            },
        };
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            r#"{"error":{"kind":"forbidden","message":"no"}}"#
        );
    }

    #[test]
    fn every_error_kind_has_its_snake_case_name() {
        for (kind, name) in [
            (ErrorKind::BadRequest, "bad_request"),
            (ErrorKind::Unauthorized, "unauthorized"),
            (ErrorKind::Forbidden, "forbidden"),
            (ErrorKind::NotFound, "not_found"),
            (ErrorKind::Conflict, "conflict"),
            (ErrorKind::EsError, "es_error"),
            (ErrorKind::Unavailable, "unavailable"),
            (ErrorKind::Internal, "internal"),
            (ErrorKind::ClusterUnauthenticated, "cluster_unauthenticated"),
            (ErrorKind::InvalidCredentials, "invalid_credentials"),
            (ErrorKind::InvalidTabId, "invalid_tab_id"),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{name}\""));
            assert_eq!(
                serde_json::from_str::<ErrorKind>(&format!("\"{name}\"")).unwrap(),
                kind
            );
        }
    }

    #[test]
    fn cluster_auth_modes_are_lowercase() {
        for (mode, name) in [
            (ClusterAuthMode::Login, "login"),
            (ClusterAuthMode::Basic, "basic"),
            (ClusterAuthMode::None, "none"),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), format!("\"{name}\""));
            assert_eq!(
                serde_json::from_str::<ClusterAuthMode>(&format!("\"{name}\"")).unwrap(),
                mode
            );
        }
        assert!(serde_json::from_str::<ClusterAuthMode>("\"Login\"").is_err());
        assert!(serde_json::from_str::<ClusterAuthMode>("\"ldap\"").is_err());
    }

    #[test]
    fn connect_request_auth_is_optional() {
        let none: ConnectRequest = serde_json::from_str(r#"{"url":"https://es:9200"}"#).unwrap();
        assert_eq!(none.auth, None);
        let null: ConnectRequest =
            serde_json::from_str(r#"{"url":"https://es:9200","auth":null}"#).unwrap();
        assert_eq!(null.auth, None);
        let basic: ConnectRequest =
            serde_json::from_str(r#"{"url":"https://es:9200","auth":"basic"}"#).unwrap();
        assert_eq!(basic.auth, Some(ClusterAuthMode::Basic));
        assert_eq!(basic.auth_check, None);
        let root: ConnectRequest =
            serde_json::from_str(r#"{"url":"https://es:9200","auth_check":"root"}"#).unwrap();
        assert_eq!(root.auth_check, Some(AccountCheck::Root));
        assert!(
            serde_json::from_str::<ConnectRequest>(r#"{"url":"u","auth_check":"other"}"#).is_err()
        );
    }

    #[test]
    fn me_without_a_login_serializes_null() {
        let me = Me {
            username: None,
            login_required: false,
            provider: None,
            logout_url: None,
            email: None,
            groups: Vec::new(),
        };
        assert_eq!(
            serde_json::to_string(&me).unwrap(),
            r#"{"username":null,"login_required":false}"#
        );
    }

    #[test]
    fn sign_in_debug_hides_password() {
        let req = ClusterSignInRequest {
            username: "elastic".into(),
            password: "hunter2".into(),
        };
        let shown = format!("{req:?}");
        assert!(shown.contains("elastic") && !shown.contains("hunter2"));
    }

    #[test]
    fn login_debug_hides_password() {
        let req = LoginRequest {
            username: "alice".into(),
            password: "hunter2".into(),
        };
        assert!(!format!("{req:?}").contains("hunter2"));
    }

    #[test]
    fn op_target_deserializes_both_shapes() {
        let names: OpTarget = serde_json::from_str(r#"{"names":["a"]}"#).unwrap();
        assert!(matches!(names, OpTarget::Names { .. }));
        let filter: OpTarget =
            serde_json::from_str(r#"{"filter":{"q":"x"},"expected_count":3}"#).unwrap();
        assert!(matches!(
            filter,
            OpTarget::Filter {
                expected_count: 3,
                ..
            }
        ));
        // expected_count is mandatory with a filter.
        assert!(serde_json::from_str::<OpTarget>(r#"{"filter":{"q":"x"}}"#).is_err());
    }
}
