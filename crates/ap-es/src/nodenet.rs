//! Network traffic per node (`docs/ARCHITECTURE.md` 5.39): the bytes received and sent by each
//! node, as a rate and as a total since the node started.
//!
//! Two sources, asked for separately because the second can be large on a big cluster:
//!
//! * `transport` is node-to-node traffic: `_nodes/stats/transport` (`rx_size_in_bytes`,
//!   `tx_size_in_bytes`). A single node has no peers, so the counters are all zero there and the
//!   node is reported as unavailable instead of as a measured 0 B/s.
//! * `http` is the client-facing traffic: `_nodes/stats/http`, the sum of the request and response
//!   `total_size_in_bytes` over every route in `http.routes` (a route exists only after it was
//!   hit). The counters hold the bodies only, no headers and no TLS overhead (checked live on
//!   Elasticsearch 8.19 and 9.3: 20 requests with a 26-byte body and a 200,037-byte body grew the
//!   request counter by exactly the body bytes, and the response counter by the response body
//!   bytes without the 105-byte header block), so the UI calls it the HTTP payload. A node without `http.routes` (an Elasticsearch that does not list them) is
//!   unavailable.
//!
//! Rates come from the request-driven [`crate::sampling::Ring`], one ring per (cluster, user, kind):
//! a counter that decreased between samples (the node restarted) restarts the series after it, so
//! the rate never goes negative or spikes. Both calls are `cluster:monitor/nodes/stats`. The answers
//! are a few KB for eight nodes; bigger ones are parsed on the blocking pool.

use std::collections::HashMap;
use std::time::Duration;

use ap_api::{NodeNetworkResponse, NodeNetworkRow};
use serde::Deserialize;

use crate::client::{BasicAuth, EsClient};
use crate::error::EsError;
use crate::opsinsight::{OpsInsightCache, RATE_WINDOW_MS, bad, fetch_parse, json_err, run_build};
use crate::query::QueryError;
use crate::sampling::Ring;
use crate::snapshot::now_ms;

pub const NET_TTL: Duration = Duration::from_secs(2);

const SEP: char = '\u{1f}';

const TRANSPORT_PATH: &str = "/_nodes/stats/transport?filter_path=nodes.*.name,nodes.*.transport.rx_size_in_bytes,nodes.*.transport.tx_size_in_bytes,nodes.*.transport.rx_count,nodes.*.transport.tx_count";
const HTTP_PATH: &str = "/_nodes/stats/http?filter_path=nodes.*.name,nodes.*.http.current_open,nodes.*.http.total_opened,nodes.*.http.routes.*.requests.total_size_in_bytes,nodes.*.http.routes.*.requests.count,nodes.*.http.routes.*.responses.total_size_in_bytes,nodes.*.http.routes.*.responses.count";

/// Which traffic to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetKind {
    Transport,
    Http,
}

impl NetKind {
    /// `transport` (also when empty) or `http`.
    pub fn parse(value: Option<&str>) -> Result<Self, QueryError> {
        match value.map(str::trim) {
            None | Some("") | Some("transport") => Ok(Self::Transport),
            Some("http") => Ok(Self::Http),
            Some(other) => Err(bad(format!(
                "unknown kind {other:?}: use transport or http"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::Http => "http",
        }
    }

    fn series(self) -> &'static str {
        match self {
            Self::Transport => "net-transport",
            Self::Http => "net-http",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Self::Transport => TRANSPORT_PATH,
            Self::Http => HTTP_PATH,
        }
    }
}

// ---------------------------------------------------------------- parse

/// The byte counters of one node; `None` when the node reports no figure of this kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetNodeRaw {
    pub node_id: String,
    pub node: String,
    pub rx: Option<u64>,
    pub tx: Option<u64>,
}

/// One sample of every node.
#[derive(Debug, Clone, Default)]
pub struct NetRaw {
    pub taken_at: i64,
    pub nodes: Vec<NetNodeRaw>,
}

#[derive(Deserialize)]
struct Body {
    #[serde(default)]
    nodes: HashMap<String, NodeBody>,
}

#[derive(Deserialize)]
struct NodeBody {
    name: Option<String>,
    transport: Option<TransportBody>,
    http: Option<HttpBody>,
}

#[derive(Deserialize)]
struct TransportBody {
    rx_size_in_bytes: Option<u64>,
    tx_size_in_bytes: Option<u64>,
    rx_count: Option<u64>,
    tx_count: Option<u64>,
}

#[derive(Deserialize)]
struct HttpBody {
    routes: Option<HashMap<String, RouteBody>>,
}

#[derive(Deserialize)]
struct RouteBody {
    requests: Option<Traffic>,
    responses: Option<Traffic>,
}

#[derive(Deserialize)]
struct Traffic {
    total_size_in_bytes: Option<u64>,
}

fn sorted(mut nodes: Vec<NetNodeRaw>) -> Vec<NetNodeRaw> {
    nodes.sort_by(|a, b| (&a.node, &a.node_id).cmp(&(&b.node, &b.node_id)));
    nodes
}

/// Parses `_nodes/stats/transport`. A node whose counters are all zero (a single node has no peer
/// to talk to) has no figure.
pub fn parse_transport(body: &[u8]) -> Result<NetRaw, EsError> {
    let parsed: Body =
        serde_json::from_slice(body).map_err(|e| json_err("node transport stats", e))?;
    let nodes = parsed
        .nodes
        .into_iter()
        .map(|(node_id, n)| {
            let (rx, tx) = match n.transport {
                Some(t) => {
                    let idle = [
                        t.rx_size_in_bytes,
                        t.tx_size_in_bytes,
                        t.rx_count,
                        t.tx_count,
                    ]
                    .iter()
                    .all(|v| v.unwrap_or(0) == 0);
                    if idle {
                        (None, None)
                    } else {
                        (t.rx_size_in_bytes, t.tx_size_in_bytes)
                    }
                }
                None => (None, None),
            };
            NetNodeRaw {
                node: n.name.unwrap_or_else(|| node_id.clone()),
                node_id,
                rx,
                tx,
            }
        })
        .collect();
    Ok(NetRaw {
        taken_at: now_ms(),
        nodes: sorted(nodes),
    })
}

/// Parses `_nodes/stats/http`: requests are what the node received, responses what it sent, both
/// summed over all routes. A node without `routes` has no figure.
pub fn parse_http(body: &[u8]) -> Result<NetRaw, EsError> {
    let parsed: Body = serde_json::from_slice(body).map_err(|e| json_err("node http stats", e))?;
    let nodes = parsed
        .nodes
        .into_iter()
        .map(|(node_id, n)| {
            let (rx, tx) = match n.http.and_then(|h| h.routes) {
                Some(routes) => {
                    let (mut rx, mut tx) = (0_u64, 0_u64);
                    for r in routes.values() {
                        rx = rx.saturating_add(
                            r.requests
                                .as_ref()
                                .and_then(|t| t.total_size_in_bytes)
                                .unwrap_or(0),
                        );
                        tx = tx.saturating_add(
                            r.responses
                                .as_ref()
                                .and_then(|t| t.total_size_in_bytes)
                                .unwrap_or(0),
                        );
                    }
                    (Some(rx), Some(tx))
                }
                None => (None, None),
            };
            NetNodeRaw {
                node: n.name.unwrap_or_else(|| node_id.clone()),
                node_id,
                rx,
                tx,
            }
        })
        .collect();
    Ok(NetRaw {
        taken_at: now_ms(),
        nodes: sorted(nodes),
    })
}

// ---------------------------------------------------------------- build

fn key(node_id: &str, dir: &str) -> String {
    format!("{node_id}{SEP}{dir}")
}

fn sample(raw: &NetRaw) -> Vec<(String, u64)> {
    let mut out = Vec::with_capacity(raw.nodes.len() * 2);
    for n in &raw.nodes {
        if let Some(v) = n.rx {
            out.push((key(&n.node_id, "rx"), v));
        }
        if let Some(v) = n.tx {
            out.push((key(&n.node_id, "tx"), v));
        }
    }
    out
}

/// The answer from the latest raw sample and the ring. Pure. A node that is not in the latest
/// sample is not listed; a rate needs two samples of the node after its last counter reset.
pub fn build_network(kind: NetKind, raw: &NetRaw, ring: &Ring) -> NodeNetworkResponse {
    let rate = |id: &str, dir: &str| ring.counter_rate(&key(id, dir), RATE_WINDOW_MS);
    let nodes: Vec<NodeNetworkRow> = raw
        .nodes
        .iter()
        .map(|n| NodeNetworkRow {
            node: n.node.clone(),
            available: n.rx.is_some() || n.tx.is_some(),
            rx_per_s: n.rx.and_then(|_| rate(&n.node_id, "rx")),
            tx_per_s: n.tx.and_then(|_| rate(&n.node_id, "tx")),
            rx_total: n.rx,
            tx_total: n.tx,
        })
        .collect();
    let ready = nodes
        .iter()
        .any(|n| n.rx_per_s.is_some() || n.tx_per_s.is_some());
    NodeNetworkResponse {
        kind: kind.as_str().to_owned(),
        taken_at: raw.taken_at,
        ready,
        window_s: RATE_WINDOW_MS as f64 / 1000.0,
        nodes,
    }
}

/// The figure the Nodes table sorts by for `sort`, by node name: a node with no figure (an
/// unavailable one, or no rate yet) has no entry and is last in both directions. Pure.
pub fn sort_values(
    resp: &NodeNetworkResponse,
    sort: crate::sort::NodeSort,
) -> crate::query::NodeSortValues {
    use crate::sort::NodeSort;
    resp.nodes
        .iter()
        .filter_map(|n| {
            let v = match sort {
                NodeSort::NetRx => n.rx_per_s,
                NodeSort::NetTx => n.tx_per_s,
                NodeSort::NetRxTotal => n.rx_total.map(|v| v as f64),
                NodeSort::NetTxTotal => n.tx_total.map(|v| v as f64),
                _ => None,
            }?;
            Some((n.node.clone(), v))
        })
        .collect()
}

// ---------------------------------------------------------------- cache method

impl OpsInsightCache {
    /// The traffic of every node: one `_nodes/stats/{transport|http}` call (single-flight, 2 s),
    /// a sample stored for this request, and the rates from the ring.
    pub async fn node_network(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        kind: NetKind,
    ) -> Result<NodeNetworkResponse, EsError> {
        let cache = match kind {
            NetKind::Transport => &self.net_transport,
            NetKind::Http => &self.net_http,
        };
        let parse: fn(&[u8]) -> Result<NetRaw, EsError> = match kind {
            NetKind::Transport => parse_transport,
            NetKind::Http => parse_http,
        };
        let raw = cache
            .get(cluster, user_key, || {
                fetch_parse(client, auth, kind.path(), parse)
            })
            .await?;
        let ring = self
            .sampler
            .record(cluster, user_key, kind.series(), raw.taken_at, || {
                sample(&raw)
            });
        run_build(move || ring.read(|ring| build_network(kind, &raw, ring))).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured-style answer of `_nodes/stats/transport` on a three-node cluster.
    const TRANSPORT: &str = r#"{"nodes":{
        "n1":{"name":"hot-1","transport":{"rx_count":40759,"rx_size_in_bytes":2052828041,"tx_count":40764,"tx_size_in_bytes":6407848098}},
        "n2":{"name":"warm-1","transport":{"rx_count":8525,"rx_size_in_bytes":3721543,"tx_count":8524,"tx_size_in_bytes":3112168}},
        "n3":{"name":"cold-1"}}}"#;

    /// Captured-style answer of `_nodes/stats/http`: one route on one node, none on another.
    const HTTP: &str = r#"{"nodes":{
        "n1":{"name":"hot-1","http":{"current_open":2,"total_opened":249,"routes":{
            "/_cluster/health":{"requests":{"count":249,"total_size_in_bytes":10},"responses":{"count":249,"total_size_in_bytes":105242}},
            "/_bulk":{"requests":{"count":5,"total_size_in_bytes":4000},"responses":{"count":5,"total_size_in_bytes":900}}}}},
        "n2":{"name":"warm-1","http":{"current_open":0,"total_opened":1}}}}"#;

    fn pushed(raw: &NetRaw, ring: &mut Ring, at_ms: i64) {
        assert!(ring.push(at_ms, sample(raw)));
    }

    fn raw(rx_tx: &[(&str, Option<(u64, u64)>)]) -> NetRaw {
        NetRaw {
            taken_at: 0,
            nodes: rx_tx
                .iter()
                .map(|(id, v)| NetNodeRaw {
                    node_id: (*id).to_owned(),
                    node: format!("name-{id}"),
                    rx: v.map(|x| x.0),
                    tx: v.map(|x| x.1),
                })
                .collect(),
        }
    }

    #[test]
    fn transport_parse_sums_nothing_and_flags_an_idle_node() {
        let raw = parse_transport(TRANSPORT.as_bytes()).expect("parse");
        let by = |n: &str| {
            raw.nodes
                .iter()
                .find(|x| x.node == n)
                .expect("node")
                .clone()
        };
        assert_eq!(
            (by("hot-1").rx, by("hot-1").tx),
            (Some(2_052_828_041), Some(6_407_848_098))
        );
        // A node with no transport section has no figure.
        assert_eq!((by("cold-1").rx, by("cold-1").tx), (None, None));
        // All zeros (a single node): not a measured 0 B/s.
        let single = parse_transport(
            br#"{"nodes":{"x":{"name":"solo","transport":{"rx_count":0,"rx_size_in_bytes":0,"tx_count":0,"tx_size_in_bytes":0}}}}"#,
        )
        .expect("parse");
        assert_eq!((single.nodes[0].rx, single.nodes[0].tx), (None, None));
    }

    #[test]
    fn http_parse_sums_over_routes_and_reports_a_node_without_routes() {
        let raw = parse_http(HTTP.as_bytes()).expect("parse");
        let by = |n: &str| {
            raw.nodes
                .iter()
                .find(|x| x.node == n)
                .expect("node")
                .clone()
        };
        assert_eq!(by("hot-1").rx, Some(4010));
        assert_eq!(by("hot-1").tx, Some(106_142));
        assert_eq!((by("warm-1").rx, by("warm-1").tx), (None, None));
        // An empty answer is fine, a broken one is an error.
        assert!(parse_http(b"{}").expect("empty").nodes.is_empty());
        assert!(parse_http(b"[1]").is_err());
    }

    #[test]
    fn rates_come_from_deltas_and_totals_pass_through() {
        let mut ring = Ring::default();
        pushed(&raw(&[("a", Some((1_000, 5_000)))]), &mut ring, 0);
        pushed(&raw(&[("a", Some((11_000, 5_000)))]), &mut ring, 10_000);
        let latest = raw(&[("a", Some((11_000, 5_000)))]);
        let r = build_network(NetKind::Transport, &latest, &ring);
        assert!(r.ready);
        assert_eq!(r.kind, "transport");
        let n = &r.nodes[0];
        assert!(n.available);
        assert_eq!(n.rx_per_s, Some(1_000.0));
        assert_eq!(n.tx_per_s, Some(0.0));
        assert_eq!((n.rx_total, n.tx_total), (Some(11_000), Some(5_000)));
    }

    #[test]
    fn a_decrease_is_a_counter_reset_never_a_negative_rate_or_a_spike() {
        let mut ring = Ring::default();
        pushed(&raw(&[("a", Some((9_000_000, 9_000_000)))]), &mut ring, 0);
        // The node restarted: the counters started over.
        pushed(&raw(&[("a", Some((500, 500)))]), &mut ring, 10_000);
        let reset = build_network(NetKind::Http, &raw(&[("a", Some((500, 500)))]), &ring);
        assert_eq!(reset.nodes[0].rx_per_s, None);
        assert!(!reset.ready);
        // One more sample after the reset gives the rate of the new counters only.
        pushed(&raw(&[("a", Some((10_500, 500)))]), &mut ring, 20_000);
        let after = build_network(NetKind::Http, &raw(&[("a", Some((10_500, 500)))]), &ring);
        assert_eq!(after.nodes[0].rx_per_s, Some(1_000.0));
        assert_eq!(after.nodes[0].tx_per_s, Some(0.0));
    }

    #[test]
    fn unavailable_nodes_have_no_rates_and_one_sample_has_none() {
        let mut ring = Ring::default();
        let one = raw(&[("a", Some((1, 1))), ("b", None)]);
        pushed(&one, &mut ring, 0);
        let r = build_network(NetKind::Transport, &one, &ring);
        assert!(!r.ready);
        assert!(r.nodes[0].available && r.nodes[0].rx_per_s.is_none());
        let b = &r.nodes[1];
        assert!(!b.available);
        assert_eq!(
            (b.rx_per_s, b.tx_per_s, b.rx_total, b.tx_total),
            (None, None, None, None)
        );
    }

    #[test]
    fn a_node_that_joined_later_has_a_rate_only_after_its_own_second_sample() {
        let mut ring = Ring::default();
        pushed(&raw(&[("a", Some((0, 0)))]), &mut ring, 0);
        let both = raw(&[("a", Some((100, 100))), ("b", Some((50, 50)))]);
        pushed(&both, &mut ring, 10_000);
        let r = build_network(NetKind::Transport, &both, &ring);
        let by = |n: &str| r.nodes.iter().find(|x| x.node == n).expect("node").clone();
        assert_eq!(by("name-a").rx_per_s, Some(10.0));
        assert_eq!(by("name-b").rx_per_s, None);
    }

    #[test]
    fn sort_values_skip_nodes_without_a_figure() {
        use crate::sort::NodeSort;
        let mut ring = Ring::default();
        let both = raw(&[("a", Some((0, 0))), ("b", Some((0, 0))), ("c", None)]);
        pushed(&both, &mut ring, 0);
        let next = raw(&[("a", Some((100, 50))), ("b", Some((400, 50))), ("c", None)]);
        pushed(&next, &mut ring, 10_000);
        let r = build_network(NetKind::Transport, &next, &ring);
        let rx = sort_values(&r, NodeSort::NetRx);
        assert_eq!(rx.get("name-a"), Some(&10.0));
        assert_eq!(rx.get("name-b"), Some(&40.0));
        assert!(!rx.contains_key("name-c"));
        assert_eq!(
            sort_values(&r, NodeSort::NetTxTotal).get("name-a"),
            Some(&50.0)
        );
        assert!(sort_values(&r, NodeSort::Heap).is_empty());
    }

    #[test]
    fn kinds_parse() {
        assert_eq!(NetKind::parse(None).ok(), Some(NetKind::Transport));
        assert_eq!(NetKind::parse(Some("http")).ok(), Some(NetKind::Http));
        assert_eq!(
            NetKind::parse(Some(" transport ")).ok(),
            Some(NetKind::Transport)
        );
        assert!(NetKind::parse(Some("tcp")).is_err());
    }

    #[test]
    fn filter_paths_have_no_whitespace() {
        assert!(!TRANSPORT_PATH.contains(char::is_whitespace));
        assert!(!HTTP_PATH.contains(char::is_whitespace));
    }
}
