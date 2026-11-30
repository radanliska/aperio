//! Types of the "Hot spots" view: where indexing concentrates (hot nodes, hot shards), skew inside
//! one index, and uneven shard placement. Types only, no logic.
//!
//! Rates come from counters of two samples taken while someone asks for the data, so every rate
//! is `null` until a second sample exists. Per-shard rates exist only for the sampled candidate
//! indices (see [`HotShardsResponse`]). Findings reuse [`crate::OpsFinding`]; only a code and
//! numbers are returned and the wording lives in the frontend.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::opsinsight::OpsFinding;

// ---------------------------------------------------------------- hot nodes

/// One data node of `GET /api/c/{c}/hotspots/nodes`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HotNodeRow.ts")]
pub struct HotNodeRow {
    pub node: String,
    /// `data_hot`, `data_warm`, `data_cold`, `data_frozen`, `data_content`, or `data` (a node
    /// without a tier role).
    pub tier: String,
    pub indexing_per_s: Option<f64>,
    /// The node's share of the cluster indexing rate, in percent.
    pub share_percent: Option<f64>,
    /// The average indexing rate of the data nodes of the same tier.
    pub tier_average_per_s: Option<f64>,
    /// Percent above (positive) or below the tier average.
    pub deviation_percent: Option<f64>,
    /// Items waiting in the node's write thread pool (null when the pool is not readable).
    pub write_queue: Option<u32>,
    /// Rejections per second of the node's write thread pool.
    pub write_rejected_per_s: Option<f64>,
    /// The higher of the combined and the replica indexing pressure, percent of the limit.
    pub pressure_percent: Option<f64>,
    /// True when a `hot_node_indexing` finding names this node.
    pub hot: bool,
}

/// The data nodes of one tier.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HotTierSummary.ts")]
pub struct HotTierSummary {
    pub tier: String,
    pub nodes: u32,
    pub total_per_s: Option<f64>,
    pub average_per_s: Option<f64>,
}

/// `GET /api/c/{c}/hotspots/nodes`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HotNodesResponse.ts")]
pub struct HotNodesResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Samples held for the node rates (at most 90); rates need at least two.
    pub sample_count: u32,
    /// Seconds the rates are averaged over (at most).
    pub window_s: f64,
    /// False until the node rates exist.
    pub ready: bool,
    pub data_nodes: u32,
    /// The cluster indexing rate the shares refer to.
    pub cluster_indexing_per_s: Option<f64>,
    pub tiers: Vec<HotTierSummary>,
    /// Busiest node first.
    pub nodes: Vec<HotNodeRow>,
    /// False when the account cannot read the thread pools (queue and rejections stay null).
    pub thread_pools_available: bool,
    /// False when the account cannot read the indexing pressure.
    pub pressure_available: bool,
    pub findings: Vec<OpsFinding>,
}

// ---------------------------------------------------------------- hot shards

/// Query string of `GET /api/c/{c}/hotspots/shards`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HotShardsQuery.ts")]
pub struct HotShardsQuery {
    /// Defaults to 25, capped at 100.
    pub limit: Option<u32>,
    /// `true` (primaries only), `false` (replicas only), or `any` (default).
    pub primary: Option<String>,
}

/// One shard copy with its indexing rate.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HotShardRow.ts")]
pub struct HotShardRow {
    pub index: String,
    pub shard: u32,
    pub primary: bool,
    pub node: Option<String>,
    pub indexing_per_s: Option<f64>,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
}

/// One source of candidate indices.
///
/// `source` is `data_stream_write` (the newest backing index of each data stream), `alias_write`
/// (the write index of an alias), or `counter_change` (indices whose index-level indexing counter
/// increased between the two samples of the rates view).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CandidateSource.ts")]
pub struct CandidateSource {
    pub source: String,
    /// False when the source could not be read (no privilege, or no second sample yet).
    pub available: bool,
    /// Indices the source offered.
    pub found: u32,
    /// Indices of it that were sampled (after de-duplication and the cap).
    pub used: u32,
}

/// `GET /api/c/{c}/hotspots/shards`.
///
/// Shards are NOT read for the whole cluster: only the candidate indices are sampled, with one
/// `_cat/shards` call over their exact names. `rows` therefore covers the candidates only.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "HotShardsResponse.ts")]
pub struct HotShardsResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// False until two samples of the candidates exist.
    pub ready: bool,
    /// Seconds between the two samples the rates are computed over.
    pub window_s: Option<f64>,
    /// `true`, `false`, or `any`.
    pub primary: String,
    /// Indices whose shards were sampled.
    pub candidates: u32,
    /// More candidates were found than the cap; the busiest are kept.
    pub candidates_capped: bool,
    /// The cap on candidate indices.
    pub max_candidates: u32,
    pub sources: Vec<CandidateSource>,
    /// Shard copies sampled.
    pub sampled_shards: u32,
    /// Sampled shard copies that have a rate above zero.
    pub matching: u32,
    pub rows: Vec<HotShardRow>,
    pub findings: Vec<OpsFinding>,
}

// ---------------------------------------------------------------- skew inside one index

/// Query string of `GET /api/c/{c}/hotspots/skew`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SkewQuery.ts")]
pub struct SkewQuery {
    /// Exact index name (no wildcards or lists).
    pub index: Option<String>,
}

/// One primary shard of the skew view.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SkewShardRow.ts")]
pub struct SkewShardRow {
    pub shard: u32,
    pub node: Option<String>,
    #[ts(type = "number | null")]
    pub docs: Option<u64>,
    #[ts(type = "number | null")]
    pub size_bytes: Option<u64>,
}

/// `GET /api/c/{c}/hotspots/skew`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SkewResponse.ts")]
pub struct SkewResponse {
    pub index: String,
    /// False when Elasticsearch listed no shard for the name.
    pub found: bool,
    pub primaries: u32,
    pub replicas: u32,
    /// Primary shards by shard number.
    pub shards: Vec<SkewShardRow>,
    pub docs_average: Option<f64>,
    #[ts(type = "number | null")]
    pub docs_max: Option<u64>,
    /// Largest over average; null with fewer than two primaries with a value or an average of 0.
    pub docs_ratio: Option<f64>,
    pub size_average: Option<f64>,
    #[ts(type = "number | null")]
    pub size_max: Option<u64>,
    pub size_ratio: Option<f64>,
    pub findings: Vec<OpsFinding>,
}

// ---------------------------------------------------------------- placement

/// One data node of the placement view.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlacementNodeRow.ts")]
pub struct PlacementNodeRow {
    pub node: String,
    /// Shard copies on the node (primaries and replicas).
    pub shards: u32,
    pub primaries: u32,
}

/// The shard counts of the data nodes of one tier.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlacementTier.ts")]
pub struct PlacementTier {
    pub tier: String,
    pub average_shards: f64,
    pub max_shards: u32,
    pub min_shards: u32,
    /// Most shards first.
    pub nodes: Vec<PlacementNodeRow>,
}

/// `GET /api/c/{c}/hotspots/placement`.
///
/// `notes` says which pieces were left out: `data_streams_unavailable` (the data stream list could
/// not be read, so write indices were not checked), `activity_unknown` (no indexing rates yet, so
/// every data stream's newest backing index was checked instead of the active ones).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "PlacementResponse.ts")]
pub struct PlacementResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    pub tiers: Vec<PlacementTier>,
    /// Write indices (newest backing index of a data stream) that were checked.
    pub write_indices_checked: u32,
    pub notes: Vec<String>,
    pub findings: Vec<OpsFinding>,
}
