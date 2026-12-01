//! The optional slow-log source: search slow-log documents that Filebeat or Elastic Agent shipped
//! into an index (pattern) are read with ONE `_search` and grouped by the same masked query shape
//! as the live shapes. Also the helper that reads the slow-log thresholds of one index.
//!
//! Read only, memory only: the request asks for at most [`MAX_DOCS`] of the most recent documents
//! of the window with `_source` limited to the configured fields and `track_total_hits: false`.
//! The query text of a slow-log document is normalized (literals masked) on the blocking pool and
//! never logged or kept.

use std::collections::HashMap;
use std::time::Duration;

use ap_api::{SearchShape, SlowlogResponse, SlowlogThreshold, SlowlogThresholdsResponse};
use ap_config::SearchAnalysisConfig;
use bytes::Bytes;
use serde_json::{Value, json};

use super::shapes::{
    Counted, MAX_INDICES, MAX_NODES, SHOW_INDICES, SHOW_NODES, ShapeSort, shape_of_source,
};
use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::error::EsError;
use crate::opsinsight::{bad, run_build, truncate_chars};
use crate::query::QueryError;

/// Slow-log documents read per request.
pub const MAX_DOCS: usize = 1_000;
pub const DEFAULT_HOURS: u32 = 24;
pub const MAX_HOURS: u32 = 720;
/// Timeout sent to Elasticsearch, and the client-side limit above it.
const SEARCH_TIMEOUT: &str = "20s";
const CLIENT_TIMEOUT: Duration = Duration::from_secs(30);
/// A request source longer than this is not parsed (counted as unusable).
const MAX_SOURCE_CHARS: usize = 256 * 1024;
const MAX_NAME_CHARS: usize = 120;
/// The slow-log settings the thresholds helper reads.
pub const THRESHOLD_PREFIX: &str = "index.search.slowlog.";

// ---------------------------------------------------------------- query string

/// Validates `hours` (1 to 720, default 24).
pub fn parse_hours(hours: Option<u32>) -> Result<u32, QueryError> {
    let h = hours.unwrap_or(DEFAULT_HOURS);
    if !(1..=MAX_HOURS).contains(&h) {
        return Err(bad(format!("hours must be between 1 and {MAX_HOURS}")));
    }
    Ok(h)
}

// ---------------------------------------------------------------- field access

/// The value at a dotted path: first the whole path as one flat key (Filebeat writes dotted field
/// names), then walking nested objects (a document stored with objects), trying every split.
pub fn field<'a>(doc: &'a Value, path: &str) -> Option<&'a Value> {
    let map = doc.as_object()?;
    if let Some(v) = map.get(path) {
        return Some(v);
    }
    for (i, _) in path.match_indices('.') {
        let (head, tail) = (&path[..i], &path[i + 1..]);
        if let Some(inner) = map.get(head)
            && let Some(v) = field(inner, tail)
        {
            return Some(v);
        }
    }
    None
}

/// A string, or the first string of an array.
fn text_of(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s.as_str()),
        Value::Array(items) => items.iter().find_map(Value::as_str),
        _ => None,
    }
}

// ---------------------------------------------------------------- took

fn unit_ms(unit: &str) -> Option<f64> {
    Some(match unit {
        "ns" | "nanos" => 1e-6,
        "us" | "\u{b5}s" | "micros" => 1e-3,
        "ms" => 1.0,
        "s" => 1_000.0,
        "m" => 60_000.0,
        "h" => 3_600_000.0,
        "d" => 86_400_000.0,
        _ => return None,
    })
}

fn to_ms(n: f64, factor: f64) -> Option<u64> {
    let ms = n * factor;
    (ms.is_finite() && ms >= 0.0).then(|| ms.round() as u64)
}

/// A took value in milliseconds: a number in `unit` (`ns`, `us`, `ms`, `s`), or text with its own
/// unit (`12.3ms`, `1.5s`, `800micros`, `2m`); a numeric string uses `unit`. None when it cannot
/// be read.
pub fn parse_took_ms(v: &Value, unit: &str) -> Option<u64> {
    let default = unit_ms(unit)?;
    match v {
        Value::Number(n) => to_ms(n.as_f64()?, default),
        Value::String(s) => parse_took_text(s, default),
        Value::Array(items) => items.iter().find_map(|i| parse_took_ms(i, unit)),
        _ => None,
    }
}

fn parse_took_text(text: &str, default: f64) -> Option<u64> {
    let t = text.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
        .unwrap_or(t.len());
    // "1e3" style exponents are fine, but "ms" must not be eaten by the number part.
    let (num, suffix) = t.split_at(split);
    let n: f64 = num.parse().ok()?;
    let suffix = suffix.trim();
    let factor = if suffix.is_empty() {
        default
    } else {
        unit_ms(suffix)?
    };
    to_ms(n, factor)
}

// ---------------------------------------------------------------- time

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Epoch milliseconds of an ISO 8601 timestamp (`2026-10-29T11:59:59.123Z`, `+02:00` offsets,
/// no zone means UTC), or of a number (epoch milliseconds).
pub fn parse_time_ms(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => parse_iso_ms(s),
        Value::Array(items) => items.iter().find_map(parse_time_ms),
        _ => None,
    }
}

fn parse_iso_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = s.get(from..from + len)?;
        part.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| part.parse().ok())
            .flatten()
    };
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return s.parse::<i64>().ok();
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let (mut h, mut mi, mut sec, mut ms) = (0, 0, 0, 0);
    let mut pos = 10;
    if pos < b.len() && (b[pos] == b'T' || b[pos] == b' ') {
        h = num(pos + 1, 2)?;
        mi = num(pos + 4, 2)?;
        pos += 6;
        if pos < b.len() && b[pos] == b':' {
            sec = num(pos + 1, 2)?;
            pos += 3;
            if pos < b.len() && b[pos] == b'.' {
                let digits: String = s[pos + 1..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .take(3)
                    .collect();
                let used = s[pos + 1..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .count();
                ms = format!("{digits:0<3}").parse().ok()?;
                pos += 1 + used;
            }
        }
    }
    let mut offset_min = 0;
    match b.get(pos) {
        None | Some(b'Z') => {}
        Some(sign @ (b'+' | b'-')) => {
            let oh = num(pos + 1, 2)?;
            let om = num(pos + 4, 2).or_else(|| num(pos + 3, 2)).unwrap_or(0);
            offset_min = (oh * 60 + om) * if *sign == b'-' { -1 } else { 1 };
        }
        _ => return None,
    }
    let days = days_from_civil(y, mo, d);
    Some(((days * 24 + h) * 60 + mi - offset_min) * 60_000 + sec * 1_000 + ms)
}

// ---------------------------------------------------------------- request

/// The path and body of the one `_search` of a request. The pattern passed config validation.
pub fn build_request(cfg: &SearchAnalysisConfig, pattern: &str, hours: u32) -> (String, Bytes) {
    let time = &cfg.slowlog_time_field;
    let body = json!({
        "size": MAX_DOCS,
        "track_total_hits": false,
        "timeout": SEARCH_TIMEOUT,
        "_source": [
            cfg.slowlog_time_field,
            cfg.slowlog_source_field,
            cfg.slowlog_took_field,
            cfg.slowlog_index_field,
            cfg.slowlog_node_field,
        ],
        "sort": [{ time.as_str(): { "order": "desc", "unmapped_type": "date" } }],
        "query": { "bool": { "filter": [
            { "range": { time.as_str(): { "gte": format!("now-{hours}h") } } },
            { "exists": { "field": cfg.slowlog_source_field } },
        ] } },
    });
    let path = format!(
        "/{}/_search?filter_path=took,timed_out,hits.hits._source",
        pattern.trim()
    );
    let bytes = Bytes::from(serde_json::to_vec(&body).unwrap_or_default());
    (path, bytes)
}

// ---------------------------------------------------------------- aggregation

struct Entry {
    count: u64,
    total_ms: u64,
    max_ms: u64,
    indices: Counted,
    nodes: Counted,
    first_seen: i64,
    last_seen: i64,
    example: String,
    truncated: bool,
    findings: Vec<ap_api::QueryFinding>,
}

/// What the documents of one window add up to.
pub struct Aggregated {
    pub documents: u32,
    pub unparsed: u32,
    pub total_shapes: u32,
    pub shapes: Vec<SearchShape>,
}

/// Groups slow-log documents (the `_source` objects) by masked query shape. CPU work: call it on
/// the blocking pool.
pub fn aggregate(
    docs: &[Value],
    cfg: &SearchAnalysisConfig,
    sort: ShapeSort,
    limit: usize,
) -> Aggregated {
    let mut map: HashMap<String, Entry> = HashMap::new();
    let mut unparsed = 0_u32;
    for doc in docs {
        let src = field(doc, &cfg.slowlog_source_field).and_then(text_of);
        let took = field(doc, &cfg.slowlog_took_field)
            .and_then(|v| parse_took_ms(v, &cfg.slowlog_took_unit));
        let (Some(src), Some(took)) = (src, took) else {
            unparsed += 1;
            continue;
        };
        if src.chars().take(MAX_SOURCE_CHARS + 1).count() > MAX_SOURCE_CHARS {
            unparsed += 1;
            continue;
        }
        let index = field(doc, &cfg.slowlog_index_field)
            .and_then(text_of)
            .map(|s| truncate_chars(s, MAX_NAME_CHARS));
        let node = field(doc, &cfg.slowlog_node_field)
            .and_then(text_of)
            .map(|s| truncate_chars(s, MAX_NAME_CHARS));
        let at = field(doc, &cfg.slowlog_time_field)
            .and_then(parse_time_ms)
            .unwrap_or(0);
        let indices: Vec<String> = index.iter().cloned().collect();
        // The findings are computed once per shape, from the masked example of the first document.
        let id = {
            let Some(seen) = shape_of_source(src, false, &indices) else {
                unparsed += 1;
                continue;
            };
            let id = seen.id.clone();
            map.entry(id.clone()).or_insert_with(|| Entry {
                count: 0,
                total_ms: 0,
                max_ms: 0,
                indices: Counted::default(),
                nodes: Counted::default(),
                first_seen: at,
                last_seen: at,
                example: seen.example,
                truncated: seen.truncated,
                findings: seen.findings,
            });
            id
        };
        let Some(e) = map.get_mut(&id) else { continue };
        e.count += 1;
        e.total_ms = e.total_ms.saturating_add(took);
        e.max_ms = e.max_ms.max(took);
        if let Some(i) = &index {
            e.indices.bump(i, MAX_INDICES);
        }
        if let Some(n) = &node {
            e.nodes.bump(n, MAX_NODES);
        }
        if at > 0 {
            e.first_seen = if e.first_seen == 0 {
                at
            } else {
                e.first_seen.min(at)
            };
            e.last_seen = e.last_seen.max(at);
        }
    }
    let total_shapes = map.len() as u32;
    let mut rows: Vec<(String, Entry)> = map.into_iter().collect();
    rows.sort_by(|a, b| {
        let key = |e: &Entry| match sort {
            ShapeSort::Count => e.count,
            ShapeSort::TotalMs => e.total_ms,
            ShapeSort::MaxMs => e.max_ms,
        };
        key(&b.1)
            .cmp(&key(&a.1))
            .then(b.1.last_seen.cmp(&a.1.last_seen))
            .then_with(|| a.0.cmp(&b.0))
    });
    let shapes = rows
        .into_iter()
        .take(limit)
        .map(|(id, e)| SearchShape {
            id,
            count: e.count,
            total_ms: e.total_ms,
            max_ms: e.max_ms,
            indices: e.indices.top(SHOW_INDICES),
            indices_total: e.indices.0.len() as u32,
            nodes: e.nodes.top(SHOW_NODES),
            clients: Vec::new(),
            first_seen: e.first_seen,
            last_seen: e.last_seen,
            example: e.example,
            truncated: e.truncated,
            findings: e.findings,
        })
        .collect();
    Aggregated {
        documents: docs.len() as u32,
        unparsed,
        total_shapes,
        shapes,
    }
}

/// The `_source` objects of a `_search` answer.
pub fn hits_sources(body: &[u8]) -> Result<Vec<Value>, EsError> {
    let v: Value = serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    Ok(v.pointer("/hits/hits")
        .and_then(Value::as_array)
        .map(|hits| {
            hits.iter()
                .filter_map(|h| h.get("_source").cloned())
                .collect()
        })
        .unwrap_or_default())
}

fn unavailable(reason: &str, pattern: Option<&str>, hours: u32, taken_at: i64) -> SlowlogResponse {
    SlowlogResponse {
        available: false,
        reason: Some(reason.to_owned()),
        index_pattern: pattern.map(str::to_owned),
        hours,
        taken_at,
        documents: 0,
        capped: false,
        cap: MAX_DOCS as u32,
        unparsed: 0,
        total_shapes: 0,
        shapes: Vec::new(),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Reads and groups the slow-log documents. A 403 or 404 for the pattern, or no configured
/// pattern, is an answer (`available: false`), not an error.
pub async fn read_slowlog(
    client: &EsClient,
    auth: &BasicAuth,
    cfg: &SearchAnalysisConfig,
    hours: u32,
    sort: ShapeSort,
    limit: usize,
) -> Result<SlowlogResponse, EsError> {
    let taken_at = now_ms();
    let Some(pattern) = cfg.slowlog_pattern() else {
        return Ok(unavailable("not_configured", None, hours, taken_at));
    };
    let (path, body) = build_request(cfg, pattern, hours);
    let answer = match client
        .send_write(auth, WriteMethod::Post, &path, Some(body), CLIENT_TIMEOUT)
        .await
    {
        Ok(a) => a,
        Err(EsError::Forbidden(_)) => {
            return Ok(unavailable("forbidden", Some(pattern), hours, taken_at));
        }
        Err(EsError::NotFound(_)) => {
            return Ok(unavailable("not_found", Some(pattern), hours, taken_at));
        }
        Err(e) => return Err(e),
    };
    let cfg_owned = cfg.clone();
    let pattern_owned = pattern.to_owned();
    run_build(move || -> Result<SlowlogResponse, EsError> {
        let docs = hits_sources(&answer)?;
        let agg = aggregate(&docs, &cfg_owned, sort, limit);
        Ok(SlowlogResponse {
            available: true,
            reason: None,
            index_pattern: Some(pattern_owned),
            hours,
            taken_at,
            documents: agg.documents,
            capped: docs.len() >= MAX_DOCS,
            cap: MAX_DOCS as u32,
            unparsed: agg.unparsed,
            total_shapes: agg.total_shapes,
            shapes: agg.shapes,
        })
    })
    .await?
}

// ---------------------------------------------------------------- thresholds

/// An exact index name: letters, digits, `.`, `_`, `-`; no wildcard, no list.
pub fn validate_index(name: Option<&str>) -> Result<String, QueryError> {
    let name = name.map(str::trim).unwrap_or_default();
    if name.is_empty() {
        return Err(bad("index is required"));
    }
    let ok = name.len() <= 255
        && name != "."
        && name != ".."
        && !name.starts_with(['_', '-', '+'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !ok {
        return Err(bad(
            "index must be one exact index name (letters, digits, . _ -), no wildcard or list",
        ));
    }
    Ok(name.to_owned())
}

pub fn thresholds_path(index: &str) -> String {
    format!(
        "/{index}/_settings/{THRESHOLD_PREFIX}*?include_defaults=true&flat_settings=true&filter_path=*.settings,*.defaults"
    )
}

fn setting_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// Reads the slow-log settings of one exact index (`index` passed [`validate_index`]).
pub async fn read_thresholds(
    client: &EsClient,
    auth: &BasicAuth,
    index: &str,
) -> Result<SlowlogThresholdsResponse, EsError> {
    let body = client.get_bytes(auth, &thresholds_path(index)).await?;
    parse_thresholds(index, &body)
}

/// The slow-log settings of the index from the (flat) `_settings` answer: the defaults first,
/// then the explicit values over them.
pub fn parse_thresholds(index: &str, body: &[u8]) -> Result<SlowlogThresholdsResponse, EsError> {
    let v: Value = serde_json::from_slice(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let entry = v
        .get(index)
        .or_else(|| v.as_object().and_then(|m| m.values().next()));
    let mut by_key: std::collections::BTreeMap<String, SlowlogThreshold> =
        std::collections::BTreeMap::new();
    for (section, explicit) in [("defaults", false), ("settings", true)] {
        let Some(map) = entry
            .and_then(|e| e.get(section))
            .and_then(Value::as_object)
        else {
            continue;
        };
        for (k, val) in map {
            if k.starts_with(THRESHOLD_PREFIX) {
                by_key.insert(
                    k.clone(),
                    SlowlogThreshold {
                        key: k.clone(),
                        value: setting_text(val),
                        explicit,
                    },
                );
            }
        }
    }
    Ok(SlowlogThresholdsResponse {
        index: index.to_owned(),
        settings: by_key.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> SearchAnalysisConfig {
        SearchAnalysisConfig {
            slowlog_index: Some("slowlog-demo".to_owned()),
            ..SearchAnalysisConfig::default()
        }
    }

    #[test]
    fn took_numbers_use_the_configured_unit() {
        assert_eq!(parse_took_ms(&json!(1500), "ms"), Some(1500));
        assert_eq!(parse_took_ms(&json!(2.5), "s"), Some(2500));
        assert_eq!(parse_took_ms(&json!(3_000_000), "ns"), Some(3));
        assert_eq!(parse_took_ms(&json!(4000), "us"), Some(4));
        assert_eq!(parse_took_ms(&json!("750"), "ms"), Some(750));
    }

    #[test]
    fn took_text_carries_its_own_unit() {
        assert_eq!(parse_took_ms(&json!("12.3ms"), "s"), Some(12));
        assert_eq!(parse_took_ms(&json!("1.5s"), "ms"), Some(1500));
        assert_eq!(parse_took_ms(&json!(" 800micros "), "ms"), Some(1));
        assert_eq!(parse_took_ms(&json!("2m"), "ms"), Some(120_000));
        assert_eq!(parse_took_ms(&json!("5000000nanos"), "ms"), Some(5));
        assert_eq!(parse_took_ms(&json!(["3s"]), "ms"), Some(3000));
    }

    #[test]
    fn took_garbage_is_none() {
        for v in [
            json!("fast"),
            json!("12 parsecs"),
            json!(null),
            json!(-4),
            json!(true),
            json!(""),
        ] {
            assert_eq!(parse_took_ms(&v, "ms"), None, "{v}");
        }
        assert_eq!(parse_took_ms(&json!(10), "minutes"), None);
    }

    #[test]
    fn times_parse() {
        let ms = |s: &str| parse_time_ms(&json!(s));
        assert_eq!(ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(ms("2026-10-29T12:00:00.5Z"), Some(1_793_275_200_500));
        assert_eq!(ms("2026-10-29T14:00:00+02:00"), Some(1_793_275_200_000));
        assert_eq!(ms("2026-10-29T12:00:00.123456Z"), Some(1_793_275_200_123));
        assert_eq!(ms("2026-10-29"), Some(1_793_232_000_000));
        assert_eq!(
            parse_time_ms(&json!(1_793_275_200_000_i64)),
            Some(1_793_275_200_000)
        );
        assert_eq!(ms("yesterday"), None);
    }

    #[test]
    fn fields_are_found_flat_or_nested() {
        let flat = json!({"elasticsearch.slowlog.took": "1ms"});
        let nested = json!({"elasticsearch": {"slowlog": {"took": "2ms"}}});
        let mixed = json!({"elasticsearch.slowlog": {"took": "3ms"}});
        for (d, want) in [(&flat, "1ms"), (&nested, "2ms"), (&mixed, "3ms")] {
            assert_eq!(
                field(d, "elasticsearch.slowlog.took").and_then(Value::as_str),
                Some(want)
            );
        }
        assert!(field(&flat, "elasticsearch.slowlog.source").is_none());
    }

    fn doc(source: &str, took: Value, index: &str, node: &str, at: &str) -> Value {
        json!({
            "@timestamp": at,
            "elasticsearch.slowlog.source": source,
            "elasticsearch.slowlog.took": took,
            "elasticsearch.index.name": index,
            "elasticsearch.node.name": node,
        })
    }

    #[test]
    fn documents_with_the_same_shape_are_grouped_and_masked() {
        let docs = vec![
            doc(
                r#"{"query":{"match":{"title":"secret alpha"}}}"#,
                json!(1000),
                "logs-1",
                "n1",
                "2026-10-29T10:00:00Z",
            ),
            doc(
                r#"{"query":{"match":{"title":"other beta"}}}"#,
                json!("3s"),
                "logs-2",
                "n2",
                "2026-10-29T11:00:00Z",
            ),
            doc(
                r#"{"query":{"wildcard":{"host":"*web"}}}"#,
                json!(20_000),
                "logs-1",
                "n1",
                "2026-10-29T09:00:00Z",
            ),
            doc("not json", json!(5), "logs-1", "n1", "2026-10-29T09:30:00Z"),
            doc(
                r#"{"query":{"match_all":{}}}"#,
                json!("slow"),
                "logs-1",
                "n1",
                "2026-10-29T09:30:00Z",
            ),
        ];
        let a = aggregate(&docs, &cfg(), ShapeSort::Count, 10);
        assert_eq!(a.documents, 5);
        assert_eq!(a.unparsed, 2);
        assert_eq!(a.total_shapes, 2);
        let top = &a.shapes[0];
        assert_eq!(top.count, 2);
        assert_eq!(top.total_ms, 4000);
        assert_eq!(top.max_ms, 3000);
        assert_eq!(top.indices.len(), 2);
        assert_eq!(top.nodes.len(), 2);
        assert!(top.clients.is_empty());
        assert!(!top.example.contains("secret"));
        assert!(!top.example.contains("beta"));
        assert!(top.first_seen < top.last_seen);
        // The anti-pattern check runs on the masked example of each shape.
        let wild = &a.shapes[1];
        assert!(wild.findings.iter().any(|f| f.code == "leading_wildcard"));
        let by_max = aggregate(&docs, &cfg(), ShapeSort::MaxMs, 10);
        assert_eq!(by_max.shapes[0].max_ms, 20_000);
        let by_total = aggregate(&docs, &cfg(), ShapeSort::TotalMs, 1);
        assert_eq!(by_total.shapes.len(), 1);
        assert_eq!(by_total.total_shapes, 2);
        assert_eq!(by_total.shapes[0].total_ms, 20_000);
    }

    #[test]
    fn the_request_is_capped_and_asks_for_the_configured_fields_only() {
        let (path, body) = build_request(&cfg(), "slowlog-demo", 6);
        assert!(path.starts_with("/slowlog-demo/_search?"));
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["size"], 1000);
        assert_eq!(v["track_total_hits"], false);
        assert_eq!(v["_source"].as_array().unwrap().len(), 5);
        assert_eq!(
            v["query"]["bool"]["filter"][0]["range"]["@timestamp"]["gte"],
            "now-6h"
        );
        assert!(v["timeout"].is_string());
    }

    #[test]
    fn hits_are_read_from_the_answer() {
        let body = br#"{"hits":{"hits":[{"_source":{"a":1}},{"_source":{"a":2}},{"x":1}]}}"#;
        assert_eq!(hits_sources(body).unwrap().len(), 2);
        assert!(hits_sources(b"{}").unwrap().is_empty());
        assert!(hits_sources(b"nope").is_err());
    }

    #[test]
    fn hours_are_validated() {
        assert_eq!(parse_hours(None).unwrap(), 24);
        assert_eq!(parse_hours(Some(720)).unwrap(), 720);
        assert!(parse_hours(Some(0)).is_err());
        assert!(parse_hours(Some(721)).is_err());
    }

    #[test]
    fn the_index_must_be_one_exact_name() {
        assert_eq!(validate_index(Some(" logs-1 ")).unwrap(), "logs-1");
        for bad in [
            None,
            Some(""),
            Some("logs-*"),
            Some("a,b"),
            Some("_all"),
            Some("a/b"),
            Some(".."),
        ] {
            assert!(validate_index(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn thresholds_merge_defaults_and_explicit_values() {
        let body = br#"{"logs-1":{"settings":{"index.search.slowlog.threshold.query.warn":"10s"},
            "defaults":{"index.search.slowlog.threshold.query.warn":"-1",
                        "index.search.slowlog.threshold.query.info":"-1",
                        "index.other":"x"}}}"#;
        let r = parse_thresholds("logs-1", body).unwrap();
        assert_eq!(r.settings.len(), 2);
        let warn = r
            .settings
            .iter()
            .find(|s| s.key.ends_with("query.warn"))
            .unwrap();
        assert_eq!(warn.value.as_deref(), Some("10s"));
        assert!(warn.explicit);
        let info = r
            .settings
            .iter()
            .find(|s| s.key.ends_with("query.info"))
            .unwrap();
        assert!(!info.explicit);
        assert!(
            parse_thresholds("logs-1", b"{}")
                .unwrap()
                .settings
                .is_empty()
        );
    }
}
