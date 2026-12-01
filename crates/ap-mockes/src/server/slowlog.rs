//! A slow-log source for the Search analysis screen: the index `slowlog-demo` holds a few hundred
//! slow-log documents in the field layout of the Filebeat `elasticsearch` module (dotted field
//! names), served by `POST slowlog-demo/_search`, and `GET slowlog-demo/_settings/{names}` answers
//! the search slow-log thresholds (with `include_defaults`).
//!
//! The documents are spread over the last 100 hours of the real clock, newest first, so the hours
//! selector of the screen changes what it sees. The search honors `size`, the `now-<n>h` lower
//! bound of a range filter on `@timestamp`, and `filter_path`; everything else is ignored.

use axum::routing::{get, post};

use super::insight::wall_ms;
use super::*;
use crate::generator::iso_millis;

/// The index with the slow-log documents.
pub const INDEX: &str = "slowlog-demo";
const DOCS: usize = 400;
const SPACING_MS: i64 = 15 * 60_000;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/slowlog-demo/_search", post(search).get(search))
        .route("/slowlog-demo/_settings/{names}", get(thresholds))
}

/// The query bodies the demo documents carry: the first `@@` of each is the placeholder for a
/// changing literal.
const SHAPES: &[&str] = &[
    r#"{"query":{"match":{"message":"@@"}},"size":50}"#,
    r#"{"query":{"bool":{"must":[{"term":{"status":"@@"}},{"range":{"@timestamp":{"gte":"now-1d"}}}]}},"size":10}"#,
    r#"{"query":{"wildcard":{"host.name":"*@@"}},"size":20}"#,
    r#"{"size":0,"aggs":{"by_service":{"terms":{"field":"service.name","size":5000}}}}"#,
    r#"{"query":{"query_string":{"query":"@@ AND error","fields":["*"]}},"from":9000,"size":2000}"#,
    r#"{"query":{"match_all":{}},"sort":[{"@timestamp":"desc"}],"size":100,"track_total_hits":true}"#,
    r#"{"query":{"bool":{"filter":[{"terms":{"user.id":["@@","b","c"]}}]}},"size":25}"#,
];
const INDICES: &[&str] = &[
    "logs-app-orders-2026.10.28",
    "logs-app-orders-2026.10.29",
    "logs-nginx-edge-2026.10.29",
    "metrics-system-hosts-2026.10.29",
];
const NODES: &[&str] = &["node-1", "node-2", "node-3"];

fn lcg(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state >> 33
}

/// The demo documents, newest first, with timestamps counted back from `now_ms`.
pub(super) fn documents(now_ms: i64) -> Vec<Value> {
    let mut seed = 0x5eed_u64;
    (0..DOCS)
        .map(|i| {
            let shape = (lcg(&mut seed) % SHAPES.len() as u64) as usize;
            let literal = ["timeout", "error", "alice", "checkout", "payment"]
                [(lcg(&mut seed) % 5) as usize];
            let source = SHAPES[shape].replacen("@@", literal, 1);
            // 500 ms to 20 s, skewed to the fast side.
            let r = lcg(&mut seed) % 1000;
            let took = 500 + (r * r * 19_500 / 1_000_000) as i64;
            let at = now_ms - i as i64 * SPACING_MS - (lcg(&mut seed) % 60_000) as i64;
            // Every fifth document reports the took as text, as the module does.
            let took_value = if i % 5 == 0 {
                json!(format!("{}.{}ms", took, lcg(&mut seed) % 10))
            } else {
                json!(took)
            };
            json!({
                "@timestamp": iso_millis(at),
                "elasticsearch.slowlog.source": source,
                "elasticsearch.slowlog.took": took_value,
                "elasticsearch.index.name": INDICES[(lcg(&mut seed) % INDICES.len() as u64) as usize],
                "elasticsearch.node.name": NODES[(lcg(&mut seed) % NODES.len() as u64) as usize],
            })
        })
        .collect()
}

/// `now-<n>h` of the range filter on `@timestamp`, in hours.
fn window_hours(body: &Value) -> Option<i64> {
    let filters = body.pointer("/query/bool/filter")?.as_array()?;
    filters.iter().find_map(|f| {
        let gte = f.pointer("/range/@timestamp/gte")?.as_str()?;
        gte.strip_prefix("now-")?.strip_suffix('h')?.parse().ok()
    })
}

async fn search(State(st): Shared, q: Params, body: Bytes) -> Response {
    let _ = &st;
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let size = body.get("size").and_then(Value::as_u64).unwrap_or(10) as usize;
    let now = wall_ms();
    let oldest = window_hours(&body).map(|h| now - h * 3_600_000);
    let hits: Vec<Value> = documents(now)
        .into_iter()
        .filter(|d| {
            oldest.is_none_or(|o| {
                d["@timestamp"]
                    .as_str()
                    .and_then(parse_iso)
                    .is_none_or(|t| t >= o)
            })
        })
        .take(size)
        .map(|d| json!({"_index": INDEX, "_source": d}))
        .collect();
    ok_json(
        json!({"took": 3, "timed_out": false, "hits": {"max_score": null, "hits": hits}}),
        &q,
    )
}

/// Epoch ms of the timestamps [`iso_millis`] writes (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
fn parse_iso(s: &str) -> Option<i64> {
    let (y, m, d) = (
        s.get(0..4)?.parse::<i64>().ok()?,
        s.get(5..7)?.parse::<i64>().ok()?,
        s.get(8..10)?.parse::<i64>().ok()?,
    );
    let (h, mi, sec, ms) = (
        s.get(11..13)?.parse::<i64>().ok()?,
        s.get(14..16)?.parse::<i64>().ok()?,
        s.get(17..19)?.parse::<i64>().ok()?,
        s.get(20..23)?.parse::<i64>().ok()?,
    );
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1_000 + ms)
}

/// Warn and info thresholds set on the index, the rest at the Elasticsearch default (`-1`, off).
async fn thresholds(Path(names): Path<String>, q: Params) -> Response {
    let wanted = |k: &str| {
        names.split(',').any(|n| {
            let n = n.trim();
            let n = if n.starts_with("index.") {
                n.to_owned()
            } else {
                format!("index.{n}")
            };
            crate::filter::glob_match(&n, k)
        })
    };
    let keys = |phase: &str| {
        ["warn", "info", "debug", "trace"]
            .map(|l| format!("index.search.slowlog.threshold.{phase}.{l}"))
    };
    let explicit = [
        ("index.search.slowlog.threshold.query.warn", "10s"),
        ("index.search.slowlog.threshold.query.info", "5s"),
    ];
    let mut settings = serde_json::Map::new();
    let mut defaults = serde_json::Map::new();
    for key in keys("query").into_iter().chain(keys("fetch")) {
        if !wanted(&key) {
            continue;
        }
        match explicit.iter().find(|(k, _)| *k == key) {
            Some((_, v)) => settings.insert(key, json!(v)),
            None => defaults.insert(key, json!("-1")),
        };
    }
    for (key, v) in [
        ("index.search.slowlog.level", "TRACE"),
        ("index.search.slowlog.include.user", "false"),
    ] {
        if wanted(key) {
            defaults.insert(key.to_owned(), json!(v));
        }
    }
    ok_json(
        json!({INDEX: {"settings": settings, "defaults": defaults}}),
        &q,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_documents_are_newest_first_with_a_spread_of_shapes_and_tooks() {
        let now = 1_793_275_200_000;
        let docs = documents(now);
        assert_eq!(docs.len(), DOCS);
        let times: Vec<i64> = docs
            .iter()
            .map(|d| parse_iso(d["@timestamp"].as_str().unwrap()).unwrap())
            .collect();
        assert!(times.windows(2).all(|w| w[0] > w[1]));
        let sources: std::collections::HashSet<&str> = docs
            .iter()
            .map(|d| d["elasticsearch.slowlog.source"].as_str().unwrap())
            .collect();
        assert!(sources.len() > 20);
        assert!(
            sources
                .iter()
                .all(|s| serde_json::from_str::<Value>(s).is_ok())
        );
        assert_eq!(
            parse_iso("2026-10-29T12:00:00.000Z"),
            Some(1_793_275_200_000)
        );
    }

    #[test]
    fn the_window_is_read_from_the_range_filter() {
        let body =
            json!({"query": {"bool": {"filter": [{"range": {"@timestamp": {"gte": "now-6h"}}}]}}});
        assert_eq!(window_hours(&body), Some(6));
        assert_eq!(window_hours(&json!({})), None);
    }
}
