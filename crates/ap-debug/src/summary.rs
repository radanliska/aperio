//! The summary section of the diagnostic bundle, derived from the held events: counts of errors
//! per route and per Elasticsearch endpoint, the slowest calls, and the optional endpoints that
//! failed. The field names are the contract with the emitting call sites:
//!
//! - `http.request`: `route`, `method`, `status`, `ms`
//! - `es.call`: `method`, `path`, `status` (0 without a response), `ms`, `error` (category)
//! - `snapshot.source`: `source`, `path`, `ok`, `status`, `optional`; when `ok`: `fetch_ms`,
//!   `parse_ms`, `rows`, `wire_bytes`, `body_bytes`
//! - `snapshot.refresh`: `ms` (a whole build); `snapshot.assembled`: `ms`
//! - `auth.login`: `outcome`

use std::collections::BTreeMap;

use serde_json::{Value, json};

#[derive(Default)]
struct Stat {
    count: u64,
    errors: u64,
    total_ms: f64,
    max_ms: f64,
    by_outcome: BTreeMap<String, u64>,
}

impl Stat {
    fn add(&mut self, ms: f64, outcome: &str, error: bool) {
        self.count += 1;
        self.total_ms += ms;
        if ms > self.max_ms {
            self.max_ms = ms;
        }
        if error {
            self.errors += 1;
            *self.by_outcome.entry(outcome.to_owned()).or_default() += 1;
        }
    }

    fn json(&self) -> Value {
        json!({
            "count": self.count,
            "errors": self.errors,
            "avg_ms": if self.count == 0 { 0.0 } else { round2(self.total_ms / self.count as f64) },
            "max_ms": round2(self.max_ms),
            "error_outcomes": self.by_outcome,
        })
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Timing of one source of the snapshot build over the held events.
#[derive(Default)]
struct SourceStat {
    path: String,
    count: u64,
    fetch_total: f64,
    fetch_max: f64,
    parse_total: f64,
    parse_max: f64,
    rows: u64,
    wire_bytes: u64,
    body_bytes: u64,
}

impl SourceStat {
    fn avg(total: f64, count: u64) -> f64 {
        if count == 0 {
            0.0
        } else {
            round2(total / count as f64)
        }
    }

    /// Average time the build waits for this source: the download and the parse run one after
    /// the other inside it.
    fn avg_total(&self) -> f64 {
        Self::avg(self.fetch_total + self.parse_total, self.count)
    }

    fn json(&self) -> Value {
        json!({
            "path": self.path,
            "count": self.count,
            "fetch_avg_ms": Self::avg(self.fetch_total, self.count),
            "fetch_max_ms": round2(self.fetch_max),
            "parse_avg_ms": Self::avg(self.parse_total, self.count),
            "parse_max_ms": round2(self.parse_max),
            "total_avg_ms": self.avg_total(),
            "rows_last": self.rows,
            "wire_bytes_last": self.wire_bytes,
            "body_bytes_last": self.body_bytes,
        })
    }
}

const SLOWEST: usize = 10;

fn keep_slowest(list: &mut Vec<(f64, Value)>, ms: f64, item: Value) {
    list.push((ms, item));
    list.sort_by(|a, b| b.0.total_cmp(&a.0));
    list.truncate(SLOWEST);
}

/// The summary of `lines` (one JSON event per line, as held in the ring buffer).
pub fn summarize(lines: &[String]) -> Value {
    let mut routes: BTreeMap<String, Stat> = BTreeMap::new();
    let mut endpoints: BTreeMap<String, Stat> = BTreeMap::new();
    let mut slow_http: Vec<(f64, Value)> = Vec::new();
    let mut slow_es: Vec<(f64, Value)> = Vec::new();
    let mut optional: BTreeMap<String, u64> = BTreeMap::new();
    let mut kinds: BTreeMap<String, u64> = BTreeMap::new();
    let mut logins: BTreeMap<String, u64> = BTreeMap::new();
    let mut unparsable = 0u64;
    let mut sources: BTreeMap<String, SourceStat> = BTreeMap::new();
    let mut builds = Stat::default();
    let mut assembles = Stat::default();
    let (mut first, mut last) = (i64::MAX, 0i64);

    for line in lines {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            unparsable += 1;
            continue;
        };
        let cat = event["cat"].as_str().unwrap_or("");
        let ev = event["ev"].as_str().unwrap_or("");
        *kinds.entry(format!("{cat}.{ev}")).or_default() += 1;
        if let Some(t) = event["t"].as_i64() {
            first = first.min(t);
            last = last.max(t);
        }
        let ms = event["ms"].as_f64().unwrap_or(0.0);
        match (cat, ev) {
            ("http", "request") => {
                let route = event["route"].as_str().unwrap_or("?");
                let method = event["method"].as_str().unwrap_or("?");
                let status = event["status"].as_u64().unwrap_or(0);
                routes.entry(format!("{method} {route}")).or_default().add(
                    ms,
                    &status.to_string(),
                    status >= 400,
                );
                keep_slowest(
                    &mut slow_http,
                    ms,
                    json!({"t": event["t"], "rid": event["rid"], "route": route, "method": method, "status": status, "ms": ms}),
                );
            }
            ("es", "call") => {
                let method = event["method"].as_str().unwrap_or("?");
                let path = event["path"].as_str().unwrap_or("?");
                let status = event["status"].as_u64().unwrap_or(0);
                let error = event["error"].as_str();
                let outcome = error.map_or_else(|| status.to_string(), str::to_owned);
                endpoints
                    .entry(format!("{method} {path}"))
                    .or_default()
                    .add(
                        ms,
                        &outcome,
                        status >= 400 || status == 0 || error.is_some(),
                    );
                keep_slowest(
                    &mut slow_es,
                    ms,
                    json!({"t": event["t"], "rid": event["rid"], "path": path, "method": method, "status": status, "ms": ms}),
                );
            }
            ("snapshot", "source") if event["ok"] == Value::Bool(true) => {
                let name = event["source"].as_str().unwrap_or("?");
                let st = sources.entry(name.to_owned()).or_default();
                let (fetch, parse) = (
                    event["fetch_ms"].as_f64().unwrap_or(0.0),
                    event["parse_ms"].as_f64().unwrap_or(0.0),
                );
                st.path = event["path"].as_str().unwrap_or("").to_owned();
                st.count += 1;
                st.fetch_total += fetch;
                st.fetch_max = st.fetch_max.max(fetch);
                st.parse_total += parse;
                st.parse_max = st.parse_max.max(parse);
                st.rows = event["rows"].as_u64().unwrap_or(0);
                st.wire_bytes = event["wire_bytes"].as_u64().unwrap_or(0);
                st.body_bytes = event["body_bytes"].as_u64().unwrap_or(0);
            }
            ("snapshot", "refresh") if event["ok"] == Value::Bool(true) => {
                builds.add(ms, "", false);
            }
            ("snapshot", "assembled") => assembles.add(ms, "", false),
            ("snapshot", "source") if event["ok"] == Value::Bool(false) => {
                let source = event["source"].as_str().unwrap_or("?");
                let status = event["status"].as_u64().unwrap_or(0);
                let optional_flag = event["optional"].as_bool().unwrap_or(false);
                *optional
                    .entry(format!(
                        "{source} (status {status}{})",
                        if optional_flag { ", optional" } else { "" }
                    ))
                    .or_default() += 1;
            }
            ("auth", "login") => {
                let outcome = event["outcome"].as_str().unwrap_or("?");
                *logins.entry(outcome.to_owned()).or_default() += 1;
            }
            _ => {}
        }
    }

    let failing = |m: &BTreeMap<String, Stat>| -> Value {
        Value::Object(
            m.iter()
                .filter(|(_, s)| s.errors > 0)
                .map(|(k, s)| (k.clone(), s.json()))
                .collect(),
        )
    };
    let all = |m: &BTreeMap<String, Stat>| -> Value {
        Value::Object(m.iter().map(|(k, s)| (k.clone(), s.json())).collect())
    };
    // The source the build waits for longest on average is the one that dominates a first load
    // (the sources run at once; assembling comes after the slowest of them).
    let dominant = sources
        .iter()
        .filter(|(name, _)| name.as_str() != "attrs")
        .max_by(|a, b| a.1.avg_total().total_cmp(&b.1.avg_total()))
        .map(|(name, _)| name.clone());
    json!({
        "snapshot_build": {
            "builds": builds.json(),
            "assemble": assembles.json(),
            "sources": Value::Object(sources.iter().map(|(k, v)| (k.clone(), v.json())).collect()),
            "dominant_required_source": dominant,
        },
        "events": lines.len(),
        "unparsable_events": unparsable,
        "first_event_t": if first == i64::MAX { Value::Null } else { json!(first) },
        "last_event_t": if last == 0 { Value::Null } else { json!(last) },
        "event_kinds": kinds,
        "errors_by_route": failing(&routes),
        "errors_by_es_endpoint": failing(&endpoints),
        "routes": all(&routes),
        "es_endpoints": all(&endpoints),
        "slowest_requests": slow_http.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "slowest_es_calls": slow_es.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "failed_optional_endpoints": optional,
        "logins": logins,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_errors_and_finds_the_slowest() {
        let lines: Vec<String> = [
            r#"{"t":1,"cat":"http","ev":"request","route":"/c/{c}/summary","method":"GET","status":200,"ms":5.0}"#,
            r#"{"t":2,"cat":"http","ev":"request","route":"/c/{c}/summary","method":"GET","status":503,"ms":900.5}"#,
            r#"{"t":3,"cat":"es","ev":"call","method":"GET","path":"/_cat/shards","status":200,"ms":40.0}"#,
            r#"{"t":4,"cat":"es","ev":"call","method":"GET","path":"/_cat/nodeattrs","status":403,"ms":3.0}"#,
            r#"{"t":5,"cat":"es","ev":"call","method":"GET","path":"/_cat/shards","status":0,"ms":10000.0,"error":"timeout"}"#,
            r#"{"t":6,"cat":"snapshot","ev":"source","source":"attrs","ok":false,"status":403,"optional":true}"#,
            r#"{"t":7,"cat":"auth","ev":"login","outcome":"invalid"}"#,
            r#"{"t":8,"cat":"snapshot","ev":"source","source":"shards","path":"/_cat/shards","ok":true,"fetch_ms":900.0,"parse_ms":100.0,"rows":5,"wire_bytes":10,"body_bytes":50}"#,
            r#"{"t":9,"cat":"snapshot","ev":"source","source":"indices","path":"/_cat/indices","ok":true,"fetch_ms":200.0,"parse_ms":20.0,"rows":2,"wire_bytes":1,"body_bytes":5}"#,
            r#"{"t":10,"cat":"snapshot","ev":"source","source":"attrs","path":"/_cat/nodeattrs","ok":true,"fetch_ms":5000.0,"parse_ms":1.0,"rows":1,"wire_bytes":1,"body_bytes":1}"#,
            r#"{"t":11,"cat":"snapshot","ev":"assembled","ms":30.0}"#,
            r#"{"t":12,"cat":"snapshot","ev":"refresh","ok":true,"ms":1050.0}"#,
            "not json",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let s = summarize(&lines);
        assert_eq!(s["unparsable_events"], 1);
        assert_eq!(s["errors_by_route"]["GET /c/{c}/summary"]["errors"], 1);
        assert_eq!(
            s["errors_by_es_endpoint"]["GET /_cat/nodeattrs"]["errors"],
            1
        );
        assert_eq!(
            s["errors_by_es_endpoint"]["GET /_cat/shards"]["error_outcomes"]["timeout"],
            1
        );
        assert!(s["errors_by_route"].get("GET /other").is_none());
        assert_eq!(s["slowest_requests"][0]["ms"], 900.5);
        assert_eq!(s["slowest_es_calls"][0]["ms"], 10000.0);
        assert_eq!(
            s["failed_optional_endpoints"]["attrs (status 403, optional)"],
            1
        );
        assert_eq!(s["logins"]["invalid"], 1);
        let b = &s["snapshot_build"];
        assert_eq!(b["dominant_required_source"], "shards");
        assert_eq!(b["sources"]["shards"]["fetch_avg_ms"], 900.0);
        assert_eq!(b["sources"]["shards"]["total_avg_ms"], 1000.0);
        assert_eq!(b["sources"]["shards"]["rows_last"], 5);
        assert_eq!(b["builds"]["max_ms"], 1050.0);
        assert_eq!(b["assemble"]["count"], 1);
    }
}
