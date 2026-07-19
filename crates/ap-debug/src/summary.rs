//! The summary section of the diagnostic bundle, derived from the held events: counts of errors
//! per route and per Elasticsearch endpoint, the slowest calls, and the optional endpoints that
//! failed. The field names are the contract with the emitting call sites:
//!
//! - `http.request`: `route`, `method`, `status`, `ms`
//! - `es.call`: `method`, `path`, `status` (0 without a response), `ms`, `error` (category)
//! - `snapshot.source`: `source`, `path`, `ok`, `status`, `optional`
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
    json!({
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
    }
}
