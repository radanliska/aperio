//! Glob matching, index expression resolution and `filter_path` pruning.

use std::collections::HashMap;

use serde_json::Value;

use crate::generator::Cluster;

/// Matches `text` against a pattern where `*` stands for any (possibly empty) sequence.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

/// Resolves an index expression (`a,b*,-c`, `_all`) into a mask over `cluster.indices`.
/// Returns the first concrete name that does not exist as the error.
pub fn resolve_indices(cluster: &Cluster, expr: &str) -> Result<Vec<bool>, String> {
    let mut mask = vec![false; cluster.indices.len()];
    let tokens: Vec<&str> = expr
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        mask.fill(true);
        return Ok(mask);
    }
    let mut by_name: Option<HashMap<&str, usize>> = None;
    for (n, token) in tokens.iter().enumerate() {
        if *token == "_all" || *token == "*" {
            mask.fill(true);
        } else if let Some(pat) = token.strip_prefix('-').filter(|_| n > 0) {
            for (i, idx) in cluster.indices.iter().enumerate() {
                if glob_match(pat, &idx.name) {
                    mask[i] = false;
                }
            }
        } else if token.contains('*') {
            for (i, idx) in cluster.indices.iter().enumerate() {
                if glob_match(token, &idx.name) {
                    mask[i] = true;
                }
            }
        } else {
            let map = by_name.get_or_insert_with(|| {
                cluster
                    .indices
                    .iter()
                    .enumerate()
                    .map(|(i, idx)| (idx.name.as_str(), i))
                    .collect()
            });
            match map.get(token) {
                Some(&i) => mask[i] = true,
                None => return Err((*token).to_owned()),
            }
        }
    }
    Ok(mask)
}

#[derive(Clone, Debug)]
struct Pattern(Vec<String>);

/// Prunes `value` to the parts selected by a `filter_path` expression such as
/// `nodes.*.name,nodes.*.jvm.mem.heap_used_percent`. Supports `*` within a segment, `**`
/// for any depth, and `-path` exclusions.
pub fn filter_path(value: Value, expr: &str) -> Value {
    let mut include = Vec::new();
    let mut exclude = Vec::new();
    for raw in expr.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (list, raw) = match raw.strip_prefix('-') {
            Some(rest) => (&mut exclude, rest),
            None => (&mut include, raw),
        };
        list.push(Pattern(raw.split('.').map(str::to_owned).collect()));
    }
    let mut out = if include.is_empty() {
        value
    } else {
        let refs: Vec<&[String]> = include.iter().map(|p| p.0.as_slice()).collect();
        prune(value, &refs, true).unwrap_or(Value::Object(Default::default()))
    };
    if !exclude.is_empty() {
        let refs: Vec<&[String]> = exclude.iter().map(|p| p.0.as_slice()).collect();
        remove(&mut out, &refs);
    }
    out
}

/// Patterns that remain to be matched below `key`, or `None` entries when a pattern is
/// fully consumed (the whole subtree matches).
fn advance<'a>(patterns: &[&'a [String]], key: &str) -> (bool, Vec<&'a [String]>) {
    let mut whole = false;
    let mut next: Vec<&[String]> = Vec::new();
    for &p in patterns {
        let mut stack: Vec<&[String]> = vec![p];
        while let Some(p) = stack.pop() {
            let Some((head, rest)) = p.split_first() else {
                continue;
            };
            if head == "**" {
                next.push(p);
                if rest.is_empty() {
                    whole = true;
                } else {
                    stack.push(rest);
                }
            } else if glob_match(head, key) {
                if rest.is_empty() {
                    whole = true;
                } else {
                    next.push(rest);
                }
            }
        }
    }
    (whole, next)
}

fn prune(value: Value, patterns: &[&[String]], root: bool) -> Option<Value> {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                let (whole, next) = advance(patterns, &k);
                if whole {
                    out.insert(k, v);
                } else if !next.is_empty()
                    && let Some(p) = prune(v, &next, false)
                {
                    out.insert(k, p);
                }
            }
            (!out.is_empty() || root).then_some(Value::Object(out))
        }
        Value::Array(items) => {
            let kept: Vec<Value> = items
                .into_iter()
                .filter_map(|v| prune(v, patterns, false))
                .collect();
            (!kept.is_empty()).then_some(Value::Array(kept))
        }
        _ => None,
    }
}

fn remove(value: &mut Value, patterns: &[&[String]]) {
    match value {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for k in keys {
                let (whole, next) = advance(patterns, &k);
                if whole {
                    map.remove(&k);
                } else if !next.is_empty()
                    && let Some(v) = map.get_mut(&k)
                {
                    remove(v, &next);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| remove(v, patterns)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn glob() {
        assert!(glob_match("logs-*", "logs-app-1"));
        assert!(glob_match("*-2026.*", "logs-app-2026.10.29"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b", "abc"));
        assert!(glob_match("*", ""));
        assert!(!glob_match("abc", "abcd"));
    }

    #[test]
    fn filter_wildcards() {
        let v = json!({"a": {"x": {"name": "n1", "big": [1, 2]}, "y": {"name": "n2", "big": [3]}}, "b": 1});
        let got = filter_path(v.clone(), "a.*.name");
        assert_eq!(
            got,
            json!({"a": {"x": {"name": "n1"}, "y": {"name": "n2"}}})
        );
        assert_eq!(filter_path(v.clone(), "b"), json!({"b": 1}));
        assert_eq!(
            filter_path(v.clone(), "**.name"),
            json!({"a": {"x": {"name": "n1"}, "y": {"name": "n2"}}})
        );
        assert_eq!(
            filter_path(v.clone(), "-a.*.big,-b"),
            json!({"a": {"x": {"name": "n1"}, "y": {"name": "n2"}}})
        );
        assert_eq!(filter_path(v, "zzz"), json!({}));
    }
}
