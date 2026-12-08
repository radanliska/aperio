//! Time until a node's disk reaches its watermarks (`docs/ARCHITECTURE.md` 5.40).
//!
//! Source: `_nodes/stats/fs` reduced with `filter_path`. Elasticsearch already reports the
//! EFFECTIVE watermarks of each data path as free-byte thresholds
//! (`low_watermark_free_space_in_bytes`, `high_...`, `flood_stage_free_space_in_bytes`, percentages,
//! ratios, and `max_headroom` caps already applied), so none of that is recomputed here. The
//! allocation deciders compare `available_in_bytes` with those thresholds:
//!
//! * `margin = available - threshold`; a negative margin means the node is already above the
//!   watermark (reported as crossed, never as an estimate).
//! * The growth is the change of the used space (`total - available`) per second over the samples
//!   of the last [`GROWTH_WINDOW_MS`], divided by the time stamps the nodes report (`fs.timestamp`),
//!   not the time of the request. Samples are request-driven (see [`crate::sampling`]): right after
//!   the screen is opened there is no growth yet.
//! * `eta = margin / growth` for a growth above zero; a growth of zero or less is "not growing".
//!   The server gives the point estimate (also used for sorting); the client turns the successive
//!   estimates into a RANGE (`web/src/lib/estimate.ts`).
//! * The nearest watermark that is not yet crossed is the headline.
//!
//! A node with the frozen role is reported as unsupported: its thresholds are not verified, so no
//! figure is better than a guess. The call is `cluster:monitor/nodes/stats`.

use std::collections::HashMap;
use std::time::Duration;

use ap_api::{FillTarget, NodeDiskFillResponse, NodeDiskFillRow};
use serde::Deserialize;

use crate::client::{BasicAuth, EsClient};
use crate::error::EsError;
use crate::opsinsight::{OpsInsightCache, fetch_parse, json_err, len32, run_build};
use crate::sampling::{MIN_RATE_ELAPSED_MS, Ring};
use crate::snapshot::now_ms;

pub const FS_TTL: Duration = Duration::from_secs(2);

/// Samples older than this (by the node's own time stamp) do not count for the growth.
pub const GROWTH_WINDOW_MS: i64 = 5 * 60_000;

const SEP: char = '\u{1f}';
const SERIES: &str = "diskfill";

const FS_PATH: &str = "/_nodes/stats/fs?filter_path=nodes.*.name,nodes.*.roles,nodes.*.fs.timestamp,nodes.*.fs.total.total_in_bytes,nodes.*.fs.total.available_in_bytes,nodes.*.fs.data.low_watermark_free_space_in_bytes,nodes.*.fs.data.high_watermark_free_space_in_bytes,nodes.*.fs.data.flood_stage_free_space_in_bytes,nodes.*.fs.data.available_in_bytes,nodes.*.fs.data.total_in_bytes";

// ---------------------------------------------------------------- parse

/// The disk figures of one node from one `_nodes/stats/fs` answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsNodeRaw {
    pub node_id: String,
    pub node: String,
    pub frozen: bool,
    /// The node's own time stamp (epoch ms); the request time stands in when it is missing.
    pub timestamp: Option<i64>,
    pub total: Option<u64>,
    pub available: Option<u64>,
    /// Free bytes of the first data path at which each watermark applies.
    pub low: Option<u64>,
    pub high: Option<u64>,
    pub flood: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct FsRaw {
    pub taken_at: i64,
    pub nodes: Vec<FsNodeRaw>,
}

#[derive(Deserialize)]
struct Body {
    #[serde(default)]
    nodes: HashMap<String, NodeBody>,
}

#[derive(Deserialize)]
struct NodeBody {
    name: Option<String>,
    #[serde(default)]
    roles: Vec<String>,
    fs: Option<FsBody>,
}

#[derive(Deserialize)]
struct FsBody {
    timestamp: Option<i64>,
    total: Option<TotalBody>,
    #[serde(default)]
    data: Vec<DataBody>,
}

#[derive(Deserialize)]
struct TotalBody {
    total_in_bytes: Option<u64>,
    available_in_bytes: Option<u64>,
}

#[derive(Deserialize)]
struct DataBody {
    total_in_bytes: Option<u64>,
    available_in_bytes: Option<u64>,
    low_watermark_free_space_in_bytes: Option<u64>,
    high_watermark_free_space_in_bytes: Option<u64>,
    flood_stage_free_space_in_bytes: Option<u64>,
}

pub fn parse_fs(body: &[u8]) -> Result<FsRaw, EsError> {
    let parsed: Body = serde_json::from_slice(body).map_err(|e| json_err("node disk stats", e))?;
    let mut nodes: Vec<FsNodeRaw> = parsed
        .nodes
        .into_iter()
        .map(|(node_id, n)| {
            let frozen = n.roles.iter().any(|r| r == "data_frozen");
            let (timestamp, total, data) = match n.fs {
                Some(fs) => (fs.timestamp, fs.total, fs.data.into_iter().next()),
                None => (None, None, None),
            };
            // The deciders look at the data path; the total over all paths is the fallback for the
            // sizes when the path list is missing.
            let size = |path: Option<u64>, all: Option<u64>| path.or(all);
            FsNodeRaw {
                node: n.name.unwrap_or_else(|| node_id.clone()),
                node_id,
                frozen,
                timestamp,
                total: size(
                    data.as_ref().and_then(|d| d.total_in_bytes),
                    total.as_ref().and_then(|t| t.total_in_bytes),
                ),
                available: size(
                    data.as_ref().and_then(|d| d.available_in_bytes),
                    total.as_ref().and_then(|t| t.available_in_bytes),
                ),
                low: data
                    .as_ref()
                    .and_then(|d| d.low_watermark_free_space_in_bytes),
                high: data
                    .as_ref()
                    .and_then(|d| d.high_watermark_free_space_in_bytes),
                flood: data
                    .as_ref()
                    .and_then(|d| d.flood_stage_free_space_in_bytes),
            }
        })
        .collect();
    nodes.sort_by(|a, b| (&a.node, &a.node_id).cmp(&(&b.node, &b.node_id)));
    Ok(FsRaw {
        taken_at: now_ms(),
        nodes,
    })
}

// ---------------------------------------------------------------- growth

/// Growth of the used space in bytes per second between the first and the last of `points`
/// (`(time ms, used bytes)`, oldest first), counting only the points no older than
/// [`GROWTH_WINDOW_MS`] before the newest. None with fewer than two points or a span shorter than
/// [`MIN_RATE_ELAPSED_MS`]. Negative when the disk is emptying (a delete, a merge finishing).
pub fn growth_rate(points: &[(i64, u64)]) -> Option<f64> {
    let newest = points.last()?.0;
    let first = points.iter().find(|p| newest - p.0 <= GROWTH_WINDOW_MS)?;
    let last = points.last()?;
    let elapsed = last.0 - first.0;
    if elapsed < MIN_RATE_ELAPSED_MS {
        return None;
    }
    Some((last.1 as f64 - first.1 as f64) * 1000.0 / elapsed as f64)
}

fn key(node_id: &str, what: &str) -> String {
    format!("{node_id}{SEP}{what}")
}

/// Used space (total minus available) of a node, when both are known and consistent.
fn used(n: &FsNodeRaw) -> Option<u64> {
    n.total?.checked_sub(n.available?)
}

fn sample(raw: &FsRaw) -> Vec<(String, u64)> {
    let mut out = Vec::with_capacity(raw.nodes.len() * 2);
    for n in &raw.nodes {
        if n.frozen {
            continue;
        }
        let Some(u) = used(n) else { continue };
        out.push((key(&n.node_id, "used"), u));
        // The node's own clock: the sample time of the ring is the request time, which is not when
        // the node measured. A non-positive stamp is ignored.
        if let Some(ts) = n
            .timestamp
            .and_then(|t| u64::try_from(t).ok())
            .filter(|t| *t > 0)
        {
            out.push((key(&n.node_id, "ts"), ts));
        }
    }
    out
}

/// `(time, used)` of one node for every sample that has it: the node's time stamp, or the ring's
/// request time for a sample without one.
fn used_points(ring: &Ring, node_id: &str) -> Vec<(i64, u64)> {
    let used = ring.points(&key(node_id, "used"));
    let stamps: HashMap<i64, u64> = ring.points(&key(node_id, "ts")).into_iter().collect();
    used.into_iter()
        .map(|(at, u)| {
            let t = stamps
                .get(&at)
                .and_then(|t| i64::try_from(*t).ok())
                .unwrap_or(at);
            (t, u)
        })
        .collect()
}

// ---------------------------------------------------------------- build

const TARGETS: [&str; 3] = ["low", "high", "flood"];

fn fill_target(name: &str, threshold: u64, available: u64, growth: Option<f64>) -> FillTarget {
    let margin = i64::try_from(available)
        .unwrap_or(i64::MAX)
        .saturating_sub(i64::try_from(threshold).unwrap_or(i64::MAX));
    let crossed = margin < 0;
    let eta_s = match growth {
        Some(g) if !crossed && g > 0.0 => Some(margin as f64 / g),
        _ => None,
    };
    FillTarget {
        name: name.to_owned(),
        threshold_free_bytes: threshold,
        margin_bytes: margin,
        crossed,
        eta_s,
    }
}

fn unsupported(n: &FsNodeRaw, reason: &str) -> NodeDiskFillRow {
    NodeDiskFillRow {
        node: n.node.clone(),
        supported: false,
        reason: Some(reason.to_owned()),
        total_bytes: n.total,
        available_bytes: n.available,
        growth_bytes_per_s: None,
        targets: Vec::new(),
        headline: None,
    }
}

/// One node's row. Pure.
pub fn build_row(n: &FsNodeRaw, ring: &Ring) -> NodeDiskFillRow {
    if n.frozen {
        return unsupported(
            n,
            "The node has the frozen role: its disk thresholds are not verified, so no estimate is shown.",
        );
    }
    let (Some(available), Some(low), Some(high), Some(flood)) =
        (n.available, n.low, n.high, n.flood)
    else {
        return unsupported(
            n,
            "Elasticsearch reported no disk watermarks for this node (an older version, or the disk threshold decider is off).",
        );
    };
    let growth = growth_rate(&used_points(ring, &n.node_id));
    let targets: Vec<FillTarget> = TARGETS
        .iter()
        .zip([low, high, flood])
        .map(|(name, threshold)| fill_target(name, threshold, available, growth))
        .collect();
    let headline = targets.iter().find(|t| !t.crossed).map(|t| t.name.clone());
    NodeDiskFillRow {
        node: n.node.clone(),
        supported: true,
        reason: None,
        total_bytes: n.total,
        available_bytes: Some(available),
        growth_bytes_per_s: growth,
        targets,
        headline,
    }
}

/// The answer from the latest raw sample and the ring. Pure.
pub fn build_fill(raw: &FsRaw, ring: &Ring) -> NodeDiskFillResponse {
    NodeDiskFillResponse {
        taken_at: raw.taken_at,
        sample_count: len32(ring.len()),
        span_s: ring.span_ms() as f64 / 1000.0,
        nodes: raw.nodes.iter().map(|n| build_row(n, ring)).collect(),
    }
}

/// The value the Nodes table sorts the "disk full" column by: seconds until the headline
/// watermark (soonest first), `-1` for a node above all three (the most urgent), and `None` (last
/// in both directions) for a node that is not growing, has no estimate yet, or is unsupported.
pub fn sort_key(row: &NodeDiskFillRow) -> Option<f64> {
    if !row.supported {
        return None;
    }
    match row.headline.as_deref() {
        None => Some(-1.0),
        Some(h) => row
            .targets
            .iter()
            .find(|t| t.name == h)
            .and_then(|t| t.eta_s),
    }
}

/// The figure of every node for `sort=fill`, by node name. Pure.
pub fn sort_values(resp: &NodeDiskFillResponse) -> crate::query::NodeSortValues {
    resp.nodes
        .iter()
        .filter_map(|n| Some((n.node.clone(), sort_key(n)?)))
        .collect()
}

// ---------------------------------------------------------------- cache method

impl OpsInsightCache {
    /// The disk outlook of every node: one `_nodes/stats/fs` call (single-flight, 2 s), a sample
    /// stored for this request, and the growth from the ring.
    pub async fn node_disk_fill(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
    ) -> Result<NodeDiskFillResponse, EsError> {
        let raw = self
            .node_fs
            .get(cluster, user_key, || {
                fetch_parse(client, auth, FS_PATH, parse_fs)
            })
            .await?;
        let ring = self
            .sampler
            .record(cluster, user_key, SERIES, raw.taken_at, || sample(&raw));
        run_build(move || ring.read(|ring| build_fill(&raw, ring))).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    /// Captured-style answer of `_nodes/stats/fs` on ES 9.3 (two nodes; the second is frozen).
    const FS: &str = r#"{"nodes":{
        "a1":{"name":"hot-1","roles":["data_content","data_hot","ingest","master"],"fs":{"timestamp":1796745626650,
            "total":{"total_in_bytes":63088406528,"available_in_bytes":48207990784},
            "data":[{"total_in_bytes":63088406528,"available_in_bytes":48207990784,
                "low_watermark_free_space_in_bytes":9463260979,"high_watermark_free_space_in_bytes":6308840652,
                "flood_stage_free_space_in_bytes":3154420326}]}},
        "b2":{"name":"frozen-1","roles":["data_frozen"],"fs":{"timestamp":1796745626651,
            "total":{"total_in_bytes":100,"available_in_bytes":50},"data":[{"total_in_bytes":100,"available_in_bytes":50}]}}}}"#;

    fn node(available: u64) -> FsNodeRaw {
        FsNodeRaw {
            node_id: "n1".into(),
            node: "node-1".into(),
            frozen: false,
            timestamp: Some(0),
            total: Some(1000 * GB),
            available: Some(available),
            // Free bytes at which each watermark applies: low 150 GB, high 100 GB, flood 50 GB.
            low: Some(150 * GB),
            high: Some(100 * GB),
            flood: Some(50 * GB),
        }
    }

    /// A ring with the used space of `n1` and the node's time stamps.
    fn ring_of(samples: &[(i64, u64, Option<i64>)]) -> Ring {
        let mut ring = Ring::default();
        for (at, used, ts) in samples {
            let mut values = vec![(key("n1", "used"), *used)];
            if let Some(ts) = ts {
                values.push((key("n1", "ts"), *ts as u64));
            }
            assert!(ring.push(*at, values));
        }
        ring
    }

    #[test]
    fn parse_takes_the_data_path_thresholds_and_the_frozen_role() {
        let raw = parse_fs(FS.as_bytes()).expect("parse");
        let hot = raw.nodes.iter().find(|n| n.node == "hot-1").expect("hot");
        assert!(!hot.frozen);
        assert_eq!(hot.timestamp, Some(1_796_745_626_650));
        assert_eq!(hot.total, Some(63_088_406_528));
        assert_eq!(hot.available, Some(48_207_990_784));
        assert_eq!(
            (hot.low, hot.high, hot.flood),
            (
                Some(9_463_260_979),
                Some(6_308_840_652),
                Some(3_154_420_326)
            )
        );
        let frozen = raw
            .nodes
            .iter()
            .find(|n| n.node == "frozen-1")
            .expect("frozen");
        assert!(frozen.frozen);
        assert_eq!(frozen.low, None);
        assert!(parse_fs(b"{}").expect("empty").nodes.is_empty());
        assert!(parse_fs(b"3").is_err());
        assert!(!FS_PATH.contains(char::is_whitespace));
    }

    #[test]
    fn growth_uses_the_node_timestamps_not_the_sample_times() {
        // Requests 10 s apart in the ring, but the node says 20 s passed: 2 GB in 20 s.
        let ring = ring_of(&[(0, 100 * GB, Some(1_000)), (10_000, 102 * GB, Some(21_000))]);
        let pts = used_points(&ring, "n1");
        assert_eq!(pts, [(1_000, 100 * GB), (21_000, 102 * GB)]);
        assert_eq!(growth_rate(&pts), Some(0.1 * GB as f64));
        // Without time stamps the request time stands in.
        let plain = ring_of(&[(0, 100 * GB, None), (10_000, 102 * GB, None)]);
        assert_eq!(
            growth_rate(&used_points(&plain, "n1")),
            Some(0.2 * GB as f64)
        );
    }

    #[test]
    fn growth_cases() {
        assert_eq!(growth_rate(&[]), None);
        assert_eq!(growth_rate(&[(0, 5)]), None);
        // Too short a span.
        assert_eq!(growth_rate(&[(0, 5), (500, 9)]), None);
        // Shrinking is negative, not an error.
        assert_eq!(growth_rate(&[(0, 1000), (10_000, 500)]), Some(-50.0));
        // Only the last five minutes count: the old low point is ignored.
        let old = [(0, 0), (400_000, 1000), (460_000, 1600)];
        assert_eq!(growth_rate(&old), Some(10.0));
    }

    #[test]
    fn eta_is_margin_over_growth_for_each_watermark() {
        // 200 GB free: 50 GB to low, 100 GB to high, 150 GB to flood. Growing 1 GB/s.
        let ring = ring_of(&[(0, 800 * GB, Some(0)), (10_000, 810 * GB, Some(10_000))]);
        let row = build_row(&node(190 * GB), &ring);
        assert!(row.supported);
        assert_eq!(row.growth_bytes_per_s, Some(GB as f64));
        let t = |n: &str| {
            row.targets
                .iter()
                .find(|t| t.name == n)
                .expect("target")
                .clone()
        };
        assert_eq!(t("low").margin_bytes, (40 * GB) as i64);
        assert_eq!(t("low").eta_s, Some(40.0));
        assert_eq!(t("high").eta_s, Some(90.0));
        assert_eq!(t("flood").eta_s, Some(140.0));
        assert_eq!(row.headline.as_deref(), Some("low"));
        assert_eq!(sort_key(&row), Some(40.0));
    }

    #[test]
    fn a_crossed_watermark_is_stated_not_estimated_and_the_headline_moves_on() {
        let ring = ring_of(&[(0, 800 * GB, Some(0)), (10_000, 810 * GB, Some(10_000))]);
        // 120 GB free: above low (150), not yet above high (100).
        let row = build_row(&node(120 * GB), &ring);
        let t = |n: &str| {
            row.targets
                .iter()
                .find(|t| t.name == n)
                .expect("target")
                .clone()
        };
        assert!(t("low").crossed);
        assert!(t("low").margin_bytes < 0);
        assert_eq!(t("low").eta_s, None);
        assert_eq!(t("high").eta_s, Some(20.0));
        assert_eq!(row.headline.as_deref(), Some("high"));
        // 10 GB free: above all three: no headline, the most urgent in a sort.
        let all = build_row(&node(10 * GB), &ring);
        assert!(all.targets.iter().all(|t| t.crossed && t.eta_s.is_none()));
        assert_eq!(all.headline, None);
        assert_eq!(sort_key(&all), Some(-1.0));
        // Exactly at the threshold is reached, not crossed: zero seconds.
        let at = build_row(&node(150 * GB), &ring);
        assert!(!at.targets[0].crossed);
        assert_eq!(at.targets[0].eta_s, Some(0.0));
    }

    #[test]
    fn a_disk_that_is_not_growing_or_not_measured_has_no_estimate() {
        // Emptying.
        let ring = ring_of(&[(0, 810 * GB, Some(0)), (10_000, 800 * GB, Some(10_000))]);
        let row = build_row(&node(200 * GB), &ring);
        assert!(row.growth_bytes_per_s.is_some_and(|g| g < 0.0));
        assert!(row.targets.iter().all(|t| t.eta_s.is_none()));
        assert_eq!(sort_key(&row), None);
        // Flat.
        let flat = ring_of(&[(0, 800 * GB, Some(0)), (10_000, 800 * GB, Some(10_000))]);
        let row = build_row(&node(200 * GB), &flat);
        assert_eq!(row.growth_bytes_per_s, Some(0.0));
        assert!(row.targets.iter().all(|t| t.eta_s.is_none()));
        // One sample: the growth is not known.
        let one = ring_of(&[(0, 800 * GB, Some(0))]);
        let row = build_row(&node(200 * GB), &one);
        assert_eq!(row.growth_bytes_per_s, None);
        assert!(row.supported && row.targets.len() == 3);
    }

    #[test]
    fn frozen_nodes_and_nodes_without_watermarks_are_unsupported() {
        let ring = Ring::default();
        let mut frozen = node(200 * GB);
        frozen.frozen = true;
        let row = build_row(&frozen, &ring);
        assert!(!row.supported);
        assert!(row.reason.as_deref().is_some_and(|r| r.contains("frozen")));
        assert!(row.targets.is_empty() && row.headline.is_none());
        assert_eq!(sort_key(&row), None);
        let mut bare = node(200 * GB);
        bare.low = None;
        let row = build_row(&bare, &ring);
        assert!(!row.supported && row.reason.is_some());
    }

    #[test]
    fn samples_skip_frozen_and_inconsistent_nodes() {
        let raw = FsRaw {
            taken_at: 0,
            nodes: vec![
                node(200 * GB),
                FsNodeRaw {
                    node_id: "z".into(),
                    frozen: true,
                    ..node(1)
                },
                FsNodeRaw {
                    node_id: "w".into(),
                    // Available above total: no used figure.
                    available: Some(2000 * GB),
                    ..node(1)
                },
            ],
        };
        let keys: Vec<String> = sample(&raw).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, [key("n1", "used")]);
    }

    #[test]
    fn the_answer_counts_the_samples() {
        let ring = ring_of(&[(0, 800 * GB, Some(0)), (10_000, 801 * GB, Some(10_000))]);
        let raw = FsRaw {
            taken_at: 7,
            nodes: vec![node(200 * GB)],
        };
        let r = build_fill(&raw, &ring);
        assert_eq!((r.sample_count, r.span_s, r.taken_at), (2, 10.0, 7));
        assert_eq!(r.nodes.len(), 1);
    }
}
