//! The static anti-pattern check: a pure function from a search body (and the indices it names)
//! to findings. Reused for sampled running searches and for the query inspector. Only codes,
//! severities, paths, and numbers come out; the wording lives in the frontend.

use ap_api::{FindingSeverity, QueryFinding};
use serde_json::{Map, Value};

/// `from + size` above this is rejected by Elasticsearch by default (`index.max_result_window`).
pub const MAX_RESULT_WINDOW: u64 = 10_000;
/// A `from` at or above this is already slow.
const LARGE_FROM: u64 = 1_000;
const HUGE_SIZE: u64 = 1_000;
const BIG_TERMS: usize = 1_000;
const HUGE_TERMS: usize = 10_000;
const MANY_FIELDS: usize = 10;
const MANY_INDICES: usize = 50;
const BIG_AGG_SIZE: u64 = 1_000;
const MAX_FINDINGS: usize = 30;
const MAX_DEPTH: usize = 40;

/// Query types whose clauses do not need a score when they are the only ones in a `bool`.
const NON_SCORING: &[&str] = &["term", "terms", "range", "exists", "ids", "match_none"];

fn push(
    out: &mut Vec<QueryFinding>,
    code: &str,
    severity: FindingSeverity,
    path: &str,
    value: Option<f64>,
    limit: Option<f64>,
) {
    // One finding per code and path.
    if out
        .iter()
        .any(|f| f.code == code && f.path.as_deref() == Some(path))
    {
        return;
    }
    out.push(QueryFinding {
        code: code.to_owned(),
        severity,
        path: (!path.is_empty()).then(|| path.to_owned()),
        value,
        limit,
    });
}

fn rank(s: FindingSeverity) -> u8 {
    match s {
        FindingSeverity::Crit => 0,
        FindingSeverity::Warn => 1,
        FindingSeverity::Info => 2,
    }
}

fn as_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn starts_wild(s: &str) -> bool {
    s.starts_with(['*', '?'])
}

/// A query-string expression with a term that starts with a wildcard.
fn query_string_leading_wildcard(q: &str) -> bool {
    q.split(|c: char| c.is_whitespace() || c == '(' || c == ':' || c == '"')
        .any(|t| starts_wild(t.trim_start_matches(['+', '-', '!'])) && t.len() > 1)
}

/// Runs every rule over the body of a search request. `indices` are the names or patterns the
/// request targets (empty: all indices).
pub fn analyze(body: &Value, indices: &[String]) -> Vec<QueryFinding> {
    let mut out = Vec::new();
    check_targets(indices, &mut out);
    if let Some(root) = body.as_object() {
        check_top(root, &mut out);
        for key in ["query", "post_filter"] {
            if let Some(q) = root.get(key) {
                walk(q, key, 0, &mut out);
            }
        }
        for key in ["aggs", "aggregations"] {
            if let Some(a) = root.get(key) {
                walk_aggs(a, key, 0, &mut out);
            }
        }
        if let Some(s) = root.get("sort") {
            check_sort(s, "sort", &mut out);
        }
        if let Some(Value::Object(sf)) = root.get("script_fields") {
            for name in sf.keys() {
                push(
                    &mut out,
                    "script_other",
                    FindingSeverity::Warn,
                    &format!("script_fields.{name}"),
                    None,
                    None,
                );
            }
        }
    }
    out.sort_by(|a, b| {
        rank(a.severity)
            .cmp(&rank(b.severity))
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.path.cmp(&b.path))
    });
    out.truncate(MAX_FINDINGS);
    out
}

fn check_targets(indices: &[String], out: &mut Vec<QueryFinding>) {
    let all = indices.is_empty()
        || indices
            .iter()
            .any(|i| i == "*" || i == "_all" || i.eq_ignore_ascii_case("_all"));
    if all {
        push(
            out,
            "search_all_indices",
            FindingSeverity::Warn,
            "",
            None,
            None,
        );
    } else if indices.len() > MANY_INDICES {
        push(
            out,
            "many_indices",
            FindingSeverity::Warn,
            "",
            Some(indices.len() as f64),
            Some(MANY_INDICES as f64),
        );
    }
}

fn check_top(root: &Map<String, Value>, out: &mut Vec<QueryFinding>) {
    let size = root.get("size").and_then(as_u64);
    let from = root.get("from").and_then(as_u64).unwrap_or(0);
    let effective = size.unwrap_or(10);
    let window = from.saturating_add(effective);
    if window > MAX_RESULT_WINDOW {
        push(
            out,
            "deep_pagination",
            FindingSeverity::Crit,
            "from",
            Some(window as f64),
            Some(MAX_RESULT_WINDOW as f64),
        );
    } else if from >= LARGE_FROM {
        push(
            out,
            "deep_pagination",
            FindingSeverity::Warn,
            "from",
            Some(window as f64),
            Some(LARGE_FROM as f64),
        );
    }
    if let Some(s) = size
        && s >= HUGE_SIZE
        && window <= MAX_RESULT_WINDOW
    {
        push(
            out,
            "huge_size",
            FindingSeverity::Warn,
            "size",
            Some(s as f64),
            Some(HUGE_SIZE as f64),
        );
    }
    match root.get("track_total_hits") {
        Some(Value::Bool(true)) => push(
            out,
            "exact_total_hits",
            FindingSeverity::Warn,
            "track_total_hits",
            None,
            None,
        ),
        None if effective >= 100 => push(
            out,
            "track_total_hits_unset",
            FindingSeverity::Info,
            "",
            Some(effective as f64),
            None,
        ),
        _ => {}
    }
    let source_off = matches!(root.get("_source"), Some(Value::Bool(false)));
    let filtered = matches!(
        root.get("_source"),
        Some(Value::Array(_) | Value::Object(_) | Value::String(_))
    ) || root.contains_key("fields")
        || root.contains_key("stored_fields")
        || root.contains_key("docvalue_fields");
    if effective >= 100 && !source_off && !filtered {
        push(
            out,
            "full_source",
            FindingSeverity::Info,
            "",
            Some(effective as f64),
            None,
        );
    }
    let has_aggs = root.contains_key("aggs") || root.contains_key("aggregations");
    if has_aggs && size != Some(0) && !root.contains_key("post_filter") {
        push(
            out,
            "aggs_with_hits",
            FindingSeverity::Info,
            "size",
            Some(effective as f64),
            None,
        );
    }
}

fn sub(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

fn walk(v: &Value, path: &str, depth: usize, out: &mut Vec<QueryFinding>) {
    if depth > MAX_DEPTH {
        return;
    }
    match v {
        Value::Object(map) => {
            for (key, val) in map {
                let p = sub(path, key);
                check_query_clause(key, val, &p, out);
                walk(val, &p, depth + 1, out);
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                walk(item, &format!("{path}[{i}]"), depth + 1, out);
            }
        }
        _ => {}
    }
}

/// Text of a clause value that is either a string or `{"value": ...}` / `{"wildcard": ...}`.
fn clause_text<'a>(v: &'a Value, inner: &[&str]) -> Option<&'a str> {
    match v {
        Value::String(s) => Some(s),
        Value::Object(m) => inner.iter().find_map(|k| m.get(*k).and_then(Value::as_str)),
        _ => None,
    }
}

fn check_query_clause(key: &str, val: &Value, path: &str, out: &mut Vec<QueryFinding>) {
    match key {
        "wildcard" => {
            if let Some(map) = val.as_object() {
                for (field, spec) in map {
                    let p = sub(path, field);
                    let text = clause_text(spec, &["value", "wildcard"]);
                    if text.is_some_and(starts_wild) {
                        push(
                            out,
                            "leading_wildcard",
                            FindingSeverity::Crit,
                            &p,
                            None,
                            None,
                        );
                    } else {
                        push(out, "wildcard_query", FindingSeverity::Warn, &p, None, None);
                    }
                }
            }
        }
        "regexp" => push(out, "regexp_query", FindingSeverity::Warn, path, None, None),
        // The script query wraps the script in a `script` key of its own.
        "script" if val.get("script").is_some() => {
            push(out, "script_query", FindingSeverity::Warn, path, None, None);
        }
        "script_score" => push(out, "script_score", FindingSeverity::Warn, path, None, None),
        "query_string" | "simple_query_string" => {
            if let Some(m) = val.as_object() {
                let fields = m.get("fields").and_then(Value::as_array);
                let star = fields.is_some_and(|f| {
                    f.iter()
                        .any(|x| x.as_str().is_some_and(|s| s.contains('*')))
                });
                let count = fields.map_or(0, Vec::len);
                if star || count > MANY_FIELDS {
                    push(
                        out,
                        "query_string_many_fields",
                        FindingSeverity::Warn,
                        path,
                        Some(count as f64),
                        Some(MANY_FIELDS as f64),
                    );
                } else if fields.is_none() && !m.contains_key("default_field") {
                    push(
                        out,
                        "query_string_default_fields",
                        FindingSeverity::Info,
                        path,
                        None,
                        None,
                    );
                }
                if m.get("query")
                    .and_then(Value::as_str)
                    .is_some_and(query_string_leading_wildcard)
                {
                    push(
                        out,
                        "leading_wildcard",
                        FindingSeverity::Crit,
                        path,
                        None,
                        None,
                    );
                }
            }
        }
        "multi_match" => {
            if let Some(f) = val.get("fields").and_then(Value::as_array) {
                let star = f
                    .iter()
                    .any(|x| x.as_str().is_some_and(|s| s.contains('*')));
                if star || f.len() > MANY_FIELDS {
                    push(
                        out,
                        "query_string_many_fields",
                        FindingSeverity::Warn,
                        path,
                        Some(f.len() as f64),
                        Some(MANY_FIELDS as f64),
                    );
                }
            }
        }
        "terms" => {
            if let Some(map) = val.as_object() {
                for (field, list) in map {
                    if let Some(items) = list.as_array() {
                        let n = items.len();
                        if n > HUGE_TERMS {
                            push(
                                out,
                                "big_terms_list",
                                FindingSeverity::Crit,
                                &sub(path, field),
                                Some(n as f64),
                                Some(HUGE_TERMS as f64),
                            );
                        } else if n > BIG_TERMS {
                            push(
                                out,
                                "big_terms_list",
                                FindingSeverity::Warn,
                                &sub(path, field),
                                Some(n as f64),
                                Some(BIG_TERMS as f64),
                            );
                        }
                    }
                }
            }
        }
        "has_child" | "has_parent" | "parent_id" => {
            push(out, "join_query", FindingSeverity::Warn, path, None, None);
        }
        "nested" => push(out, "nested_query", FindingSeverity::Info, path, None, None),
        "bool" => check_bool(val, path, out),
        _ => {}
    }
}

fn clauses(v: &Value) -> Vec<&Value> {
    match v {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![v],
        _ => Vec::new(),
    }
}

/// `bool.must` made only of clauses that need no score, with no `should`: a `filter` would be
/// cacheable and skip scoring.
fn check_bool(val: &Value, path: &str, out: &mut Vec<QueryFinding>) {
    let Some(map) = val.as_object() else { return };
    let Some(must) = map.get("must") else { return };
    let list = clauses(must);
    if list.is_empty() || map.contains_key("should") {
        return;
    }
    let only_plain = list.iter().all(|c| {
        c.as_object()
            .is_some_and(|o| o.len() == 1 && o.keys().all(|k| NON_SCORING.contains(&k.as_str())))
    });
    if only_plain {
        push(
            out,
            "must_instead_of_filter",
            FindingSeverity::Info,
            &sub(path, "must"),
            Some(list.len() as f64),
            None,
        );
    }
}

fn check_sort(v: &Value, path: &str, out: &mut Vec<QueryFinding>) {
    match v {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                check_sort(item, &format!("{path}[{i}]"), out);
            }
        }
        Value::Object(m) if m.contains_key("_script") => {
            push(
                out,
                "script_other",
                FindingSeverity::Warn,
                &sub(path, "_script"),
                None,
                None,
            );
        }
        _ => {}
    }
}

fn walk_aggs(v: &Value, path: &str, depth: usize, out: &mut Vec<QueryFinding>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Some(map) = v.as_object() else { return };
    for (name, spec) in map {
        let p = sub(path, name);
        let Some(spec) = spec.as_object() else {
            continue;
        };
        for (kind, body) in spec {
            let kp = sub(&p, kind);
            match kind.as_str() {
                "aggs" | "aggregations" => walk_aggs(body, &kp, depth + 1, out),
                "terms" | "significant_terms" | "multi_terms" => {
                    if let Some(size) = body.get("size").and_then(as_u64) {
                        if size > MAX_RESULT_WINDOW {
                            push(
                                out,
                                "big_terms_agg",
                                FindingSeverity::Crit,
                                &kp,
                                Some(size as f64),
                                Some(MAX_RESULT_WINDOW as f64),
                            );
                        } else if size > BIG_AGG_SIZE {
                            push(
                                out,
                                "big_terms_agg",
                                FindingSeverity::Warn,
                                &kp,
                                Some(size as f64),
                                Some(BIG_AGG_SIZE as f64),
                            );
                        }
                    }
                    if body.get("script").is_some() {
                        push(out, "script_other", FindingSeverity::Warn, &kp, None, None);
                    }
                }
                "filter" | "filters" | "global" | "nested" | "reverse_nested" | "children"
                | "parent" => {
                    // Filter aggregations hold queries.
                    walk(body, &kp, depth + 1, out);
                }
                _ => {
                    if body.get("script").is_some() {
                        push(out, "script_other", FindingSeverity::Warn, &kp, None, None);
                    }
                }
            }
        }
    }
}
