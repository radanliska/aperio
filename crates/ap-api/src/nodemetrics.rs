//! Types of the per-node network traffic and the "time until the disk is full" estimate. Types
//! only, no logic.
//!
//! Both come from `_nodes/stats` counters and gauges sampled while someone asks (there is no
//! background sampling), so a rate is `null` until a second sample exists and after a counter reset
//! (a node restart).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Query string of `GET /api/c/{c}/node-network`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeNetworkQuery.ts")]
pub struct NodeNetworkQuery {
    /// `transport` (default: node-to-node traffic) or `http` (client-facing traffic).
    pub kind: Option<String>,
}

/// The traffic of one node. For `http` the figures are the payload sizes of the requests and
/// responses over all routes, counted since the node started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeNetworkRow.ts")]
pub struct NodeNetworkRow {
    pub node: String,
    /// False when the node reports nothing of this kind: no `http.routes` (an Elasticsearch that
    /// does not list them, or nothing was requested yet), or a transport layer that never moved a
    /// byte (a single-node cluster). The figures are then null.
    pub available: bool,
    /// Bytes per second received (transport: from other nodes; http: request payloads).
    pub rx_per_s: Option<f64>,
    /// Bytes per second sent (transport: to other nodes; http: response payloads).
    pub tx_per_s: Option<f64>,
    /// Bytes received and sent since the node started.
    #[ts(type = "number | null")]
    pub rx_total: Option<u64>,
    #[ts(type = "number | null")]
    pub tx_total: Option<u64>,
}

/// `GET /api/c/{c}/node-network`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeNetworkResponse.ts")]
pub struct NodeNetworkResponse {
    /// `transport` or `http`.
    pub kind: String,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// False until two samples at least a second apart exist: every rate is then null.
    pub ready: bool,
    /// Seconds the rates are averaged over.
    pub window_s: f64,
    pub nodes: Vec<NodeNetworkRow>,
}

/// One disk watermark of a node: how far the node is from it and how long until it is reached.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "FillTarget.ts")]
pub struct FillTarget {
    /// `low`, `high`, or `flood`.
    pub name: String,
    /// Free bytes at which the watermark applies, as Elasticsearch reports it.
    #[ts(type = "number")]
    pub threshold_free_bytes: u64,
    /// Available bytes minus the threshold. Negative: the node is already above the watermark.
    #[ts(type = "number")]
    pub margin_bytes: i64,
    /// True when the node is already above the watermark (the margin is negative).
    pub crossed: bool,
    /// Seconds until the watermark is reached at the current growth. Null when it is crossed,
    /// the disk is not growing, or the growth is not known yet.
    pub eta_s: Option<f64>,
}

/// The disk-full outlook of one node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeDiskFillRow.ts")]
pub struct NodeDiskFillRow {
    pub node: String,
    /// False when no honest figure exists: a node with the frozen role (its thresholds are not
    /// verified) or a node that reports no data path with watermarks. `reason` says which.
    pub supported: bool,
    pub reason: Option<String>,
    #[ts(type = "number | null")]
    pub total_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub available_bytes: Option<u64>,
    /// Growth of the used space (total minus available) in bytes per second over the recent
    /// samples, from the timestamps of the node. Zero or negative: not growing. Null until two
    /// samples exist.
    pub growth_bytes_per_s: Option<f64>,
    /// Low, high, and flood stage, in that order (empty when `supported` is false).
    pub targets: Vec<FillTarget>,
    /// The nearest watermark that is not yet crossed (`low`, `high`, or `flood`); null when all
    /// three are crossed or the node is unsupported.
    pub headline: Option<String>,
}

/// `GET /api/c/{c}/node-disk-fill`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeDiskFillResponse.ts")]
pub struct NodeDiskFillResponse {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Samples of the growth taken so far (the growth needs two).
    pub sample_count: u32,
    /// Seconds of samples the growth is computed over.
    pub span_s: f64,
    pub nodes: Vec<NodeDiskFillRow>,
}
