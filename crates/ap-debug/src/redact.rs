//! The redaction layer. Every string and value that reaches a debug event, the ring buffers, or
//! the diagnostic bundle passes through here: secret-looking keys lose their value, secret-looking
//! patterns inside strings are masked, long strings are cut, and the paths and query strings of
//! requests are reduced to a shape that holds no names and no values except a short allowlist.
//!
//! This is the second line of defense. The first is that call sites never hand over credentials,
//! cookies, headers, bodies, or document data at all (ARCHITECTURE 5.26).

use std::borrow::Cow;

use serde_json::Value;

/// What a masked value is replaced with.
pub const MASK: &str = "[redacted]";

/// Longest string kept in an event field unless the call site asks for another limit.
pub const MAX_STRING: usize = 1024;
/// Deepest nesting `value` follows; anything deeper is dropped.
const MAX_DEPTH: usize = 6;

/// Substrings that make a key name secret-looking (compared case-insensitively, with every
/// non-alphanumeric character folded to `_`).
const SECRET_KEY_PARTS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "secret",
    "token",
    "cookie",
    "authorization",
    "auth_header",
    "apikey",
    "api_key",
    "credential",
    "session_key",
    "private_key",
    "bearer",
    "signature",
    "x_api",
];

/// Whole key names that are secret-looking.
const SECRET_KEY_EXACT: &[&str] = &["key", "auth", "sid", "jwt", "sig", "pass", "pw"];

/// True when a field or parameter of this name must never carry its value into a debug event.
pub fn is_secret_key(key: &str) -> bool {
    let folded: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    SECRET_KEY_EXACT.contains(&folded.as_str())
        || folded.ends_with("_key")
        || SECRET_KEY_PARTS.iter().any(|p| folded.contains(p))
}

/// Cuts `s` to `max` characters; the cut is marked with the number of characters left out.
pub fn truncate(s: &str, max: usize) -> Cow<'_, str> {
    match s.char_indices().nth(max) {
        None => Cow::Borrowed(s),
        Some((cut, _)) => {
            let left = s[cut..].chars().count();
            Cow::Owned(format!("{}...(+{left})", &s[..cut]))
        }
    }
}

/// Words that introduce a secret value inside free text: `password=...`, `"token":"..."`,
/// `Authorization: ...`, `ap_session=...`.
const TEXT_KEYS: &[&str] = &[
    "authorization",
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "secret",
    "token",
    "api_key",
    "api-key",
    "apikey",
    "cookie",
    "credential",
    "session_key",
    "ap_session",
];

/// Prefix of the names of the per-cluster cookies of earlier releases (`ap_c_<hex>=value`).
const CLUSTER_COOKIE_PREFIX: &str = "ap_c_";
/// Prefix of the names of the per-tab cookies (`ap_t_<tab id>=value`; the id is 16 to 64 characters
/// of letters, digits, `_` and `-`).
const TAB_COOKIE_PREFIX: &str = "ap_t_";

/// What may follow a key before the `=` or `:` (the rest of a cookie name).
#[derive(Clone, Copy)]
enum Tail {
    None,
    Hex,
    TabId,
}

impl Tail {
    fn accepts(self, c: u8) -> bool {
        match self {
            Tail::None => false,
            Tail::Hex => c.is_ascii_hexdigit(),
            Tail::TabId => c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'),
        }
    }
}

fn is_value_end(c: u8) -> bool {
    c.is_ascii_whitespace() || matches!(c, b'"' | b'\'' | b'&' | b';' | b',' | b'}' | b')' | b'`')
}

fn is_b64(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'=' | b'.' | b'_' | b'~' | b'-')
}

/// Masks secret-looking patterns inside free text. Cheap when there is nothing to mask: the
/// text is only copied when something matched.
pub fn str(s: &str) -> Cow<'_, str> {
    let bytes = s.as_bytes();
    let lower = s.to_ascii_lowercase();
    let lb = lower.as_bytes();
    // (start, end) byte ranges to mask, collected first and merged after.
    let mut ranges: Vec<(usize, usize)> = Vec::new();

    // `key` [name tail] [quotes/spaces] (`=` | `:`) [spaces/quotes] value
    let scan_key = |key: &str, tail: Tail, ranges: &mut Vec<(usize, usize)>| {
        let mut from = 0;
        while let Some(found) = lower[from..].find(key) {
            let start = from + found;
            let mut i = start + key.len();
            from = i;
            while i < lb.len() && tail.accepts(lb[i]) {
                i += 1;
            }
            while i < lb.len() && matches!(lb[i], b'"' | b'\'' | b' ') {
                i += 1;
            }
            if i >= lb.len() || !matches!(lb[i], b'=' | b':') {
                continue;
            }
            i += 1;
            while i < lb.len() && matches!(lb[i], b' ' | b'"' | b'\'') {
                i += 1;
            }
            let value_start = i;
            // `Authorization: Basic abc`: the scheme word belongs to the value.
            for scheme in ["basic ", "bearer ", "digest "] {
                if lower[i..].starts_with(scheme) {
                    i += scheme.len();
                    break;
                }
            }
            while i < bytes.len() && !is_value_end(bytes[i]) {
                i += 1;
            }
            if i > value_start {
                ranges.push((value_start, i));
                from = i;
            }
        }
    };
    for key in TEXT_KEYS {
        scan_key(key, Tail::None, &mut ranges);
    }
    scan_key(CLUSTER_COOKIE_PREFIX, Tail::Hex, &mut ranges);
    scan_key(TAB_COOKIE_PREFIX, Tail::TabId, &mut ranges);

    // `Basic <base64>` and `Bearer <token>` anywhere.
    for scheme in ["basic ", "bearer "] {
        let mut from = 0;
        while let Some(found) = lower[from..].find(scheme) {
            let start = from + found + scheme.len();
            from = start;
            let mut i = start;
            while i < bytes.len() && is_b64(bytes[i]) {
                i += 1;
            }
            if i - start >= 8 {
                ranges.push((start, i));
                from = i;
            }
        }
    }

    // `scheme://user:password@host`.
    let mut from = 0;
    while let Some(found) = s[from..].find("://") {
        let start = from + found + 3;
        from = start;
        let rest = &s[start..];
        let end = rest
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(rest.len());
        if let Some(at) = rest[..end].rfind('@') {
            ranges.push((start, start + at));
            from = start + at;
        }
    }

    // Manual connection tokens `m.<base64url>`, which carry the cluster URL and the safeguards.
    let mut from = 0;
    while let Some(found) = s[from..].find("m.") {
        let at = from + found;
        from = at + 2;
        let boundary = at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
        if !boundary {
            continue;
        }
        let mut i = at + 2;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_'))
        {
            i += 1;
        }
        if i - (at + 2) >= 24 {
            ranges.push((at + 2, i));
            from = i;
        }
    }

    if ranges.is_empty() {
        return Cow::Borrowed(s);
    }
    ranges.sort_unstable();
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for (start, end) in ranges {
        if end <= at {
            continue;
        }
        let start = start.max(at);
        out.push_str(&s[at..start]);
        out.push_str(MASK);
        at = end;
    }
    out.push_str(&s[at..]);
    Cow::Owned(out)
}

/// `str` followed by a cut to `max` characters.
pub fn text(s: &str, max: usize) -> String {
    truncate(&str(s), max).into_owned()
}

/// Redacts a JSON value in place: secret-looking keys lose their value, strings are masked and
/// cut, nesting beyond a few levels is dropped.
pub fn value(v: &mut Value) {
    value_at(v, 0);
}

fn value_at(v: &mut Value, depth: usize) {
    match v {
        Value::String(s) => {
            let cleaned = text(s, MAX_STRING);
            if cleaned != *s {
                *s = cleaned;
            }
        }
        Value::Array(items) => {
            if depth >= MAX_DEPTH {
                items.clear();
                return;
            }
            for item in items {
                value_at(item, depth + 1);
            }
        }
        Value::Object(map) => {
            if depth >= MAX_DEPTH {
                map.clear();
                return;
            }
            for (key, item) in map.iter_mut() {
                if is_secret_key(key) {
                    *item = Value::String(MASK.to_owned());
                } else {
                    value_at(item, depth + 1);
                }
            }
        }
        _ => {}
    }
}

/// Literal path words of Elasticsearch APIs that are safe to show (everything else that is not
/// an `_api` segment is a name and shown as `*`).
const SAFE_WORDS: &[&str] = &[
    "os",
    "health",
    "settings",
    "stats",
    "authenticate",
    "recovery",
    "indices",
    "nodes",
    "shards",
    "master",
    "aliases",
    "allocation",
    "count",
    "segments",
    "templates",
    "thread_pool",
    "pending_tasks",
    "plugins",
    "fielddata",
    "nodeattrs",
    "repositories",
    "snapshots",
    "tasks",
    "ilm",
    "explain",
    "policy",
    "status",
    "start",
    "stop",
    "retry",
    "move",
    "remove",
    "assign",
    "has_privileges",
    "user",
    "info",
    "cluster",
    "desired_balance",
    "reroute",
    "open",
    "close",
    "refresh",
    "flush",
    "forcemerge",
    "clear",
    "cache",
    "analyze",
    "mapping",
    "mappings",
    "alias",
    "template",
    "simulate",
    "restore",
    "verify",
    "cleanup",
    "license",
    "data_stream",
];

/// Path words that are followed by a document id.
const ID_MARKERS: &[&str] = &["_doc", "_create", "_update", "docs"];

/// True for a path of a single-document call (`/{index}/_doc/{id}`, `_create`, `_update`), whose
/// error text may quote the id or values and is therefore not logged.
pub fn is_document_path(path: &str) -> bool {
    path.split('/')
        .any(|s| matches!(s, "_doc" | "_create" | "_update"))
}

/// The shape of an Elasticsearch (or aperio API) path: `_api` segments and a few literal words
/// stay, every other segment (an index, node, repository, or policy name) becomes `*`.
pub fn path_template(path: &str) -> String {
    let path = path.split(['?', '#']).next().unwrap_or("");
    if path.is_empty() || path == "/" {
        return "/".to_owned();
    }
    let mut out = String::with_capacity(path.len());
    let mut after_id_marker = false;
    for segment in path.split('/') {
        if segment.is_empty() {
            continue;
        }
        out.push('/');
        // The segment after `_doc`, `_create`, `_update`, or `docs` is a document id; an
        // auto-generated one may start with `_` and must not pass as an API word.
        let is_id = std::mem::replace(&mut after_id_marker, ID_MARKERS.contains(&segment));
        if is_id {
            out.push('*');
        } else if segment.starts_with('_') || SAFE_WORDS.contains(&segment) {
            out.push_str(&truncate(segment, 40));
        } else {
            out.push('*');
        }
    }
    if out.is_empty() { "/".to_owned() } else { out }
}

/// Query parameters whose values are plain switches, numbers, or column lists (safe to show).
const SAFE_PARAMS: &[&str] = &[
    "h",
    "format",
    "bytes",
    "expand_wildcards",
    "ignore_unavailable",
    "allow_no_indices",
    "filter_path",
    "timeout",
    "master_timeout",
    "flat_settings",
    "include_defaults",
    "local",
    "s",
    "v",
    "human",
    "active_only",
    "detailed",
    "size",
    "from",
    "offset",
    "limit",
    "sort",
    "dir",
    "health",
    "status",
    "shard_state",
    "role",
    "role_mode",
    "version",
    "defaults",
    "major",
    "level",
    "pretty",
    "wait_for_completion",
    "error_trace",
    "zoom",
    "x0",
    "x1",
    "y0",
    "y1",
    "tile",
    "cols",
    "rows",
    "sections",
];

/// The query string reduced to `name=value` for the safe parameters, `name=<N chars>` for the
/// others (which can hold index names or search text), and nothing for secret-looking names.
pub fn query_shape(query: &str) -> String {
    let mut out = String::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let name_lower = name.to_ascii_lowercase();
        if is_secret_key(&name_lower) {
            continue;
        }
        if !out.is_empty() {
            out.push('&');
        }
        let name_shown = text(name, 40);
        if SAFE_PARAMS.contains(&name_lower.as_str()) {
            out.push_str(&name_shown);
            out.push('=');
            out.push_str(&text(value, 120));
        } else {
            out.push_str(&name_shown);
            out.push_str(&format!("=<{} chars>", value.chars().count()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_keys_are_recognized() {
        for key in [
            "password",
            "Password",
            "x-api-key",
            "api_key",
            "ApiKey",
            "Authorization",
            "proxy-authorization",
            "set-cookie",
            "cookie",
            "session_key",
            "connect_token",
            "token",
            "secret_value",
            "key",
            "private_key",
            "access_key",
            "bearer",
            "sid",
        ] {
            assert!(is_secret_key(key), "{key}");
        }
        for key in [
            "route",
            "status",
            "ms",
            "path",
            "user",
            "keys_total",
            "monkey_count",
        ] {
            assert!(!is_secret_key(key), "{key}");
        }
    }

    #[test]
    fn patterns_in_text_are_masked() {
        let cases = [
            ("Authorization: Basic YWxpY2U6aHVudGVyMg==", "hunter2"),
            ("authorization=Bearer abcdefghijklmnop", "abcdefghij"),
            ("password=hunter2&x=1", "hunter2"),
            (r#"{"password":"hunter2","a":1}"#, "hunter2"),
            ("token: sekrit-value-1234", "sekrit"),
            ("Cookie: ap_session=AbCdEf123; other=1", "AbCdEf123"),
            ("ap_c_0123456789abcdef=ZZZZ9999", "ZZZZ9999"),
            ("ap_t_0123456789abcdef=ZZZZ9999", "ZZZZ9999"),
            (
                "Cookie: ap_session=x; ap_t_Ab-Cd_Ef0123456789xyz=ZZZZ9999; a=b",
                "ZZZZ9999",
            ),
            ("cookie ap_t_Ab-Cd_Ef0123456789xyz: ZZZZ9999", "ZZZZ9999"),
            ("https://alice:hunter2@es.example:9200/x", "hunter2"),
            (
                "bad request for m.AbCdEfGhIjKlMnOpQrStUvWxYz012345",
                "AbCdEfGhIjKl",
            ),
            ("sent Basic dXNlcjpwYXNzd29yZA== to es", "dXNlcjpwYXNz"),
        ];
        for (input, secret) in cases {
            let out = str(input);
            assert!(!out.contains(secret), "{input} -> {out}");
            assert!(out.contains(MASK), "{input} -> {out}");
        }
    }

    #[test]
    fn plain_text_is_left_alone() {
        for input in [
            "snapshot refreshed in 12 ms",
            "connection failed: Connection refused (os error 61)",
            "invalid cluster token",
            "the token is expired",
            "mismatch.of.versions",
            "GET /_cat/indices?h=index",
        ] {
            assert_eq!(str(input), input);
        }
    }

    #[test]
    fn values_are_redacted_by_key_and_by_content() {
        let mut v = serde_json::json!({
            "password": "hunter2",
            "nested": {"Authorization": "Basic zzzz", "note": "password=hunter2 ok"},
            "list": ["token=abc123def456", 1, true],
            "fine": "yes",
        });
        value(&mut v);
        let text = v.to_string();
        assert!(
            !text.contains("hunter2") && !text.contains("zzzz") && !text.contains("abc123def456")
        );
        assert_eq!(v["fine"], "yes");
        assert_eq!(v["password"], MASK);
    }

    #[test]
    fn deep_values_are_cut() {
        let mut v = serde_json::json!({"a":{"b":{"c":{"d":{"e":{"f":{"g":{"h":1}}}}}}}});
        value(&mut v);
        assert!(v.to_string().len() < 80);
    }

    #[test]
    fn long_text_is_cut() {
        let long = "x".repeat(5000);
        let out = text(&long, 100);
        assert!(out.len() < 120 && out.contains("(+4900)"));
    }

    #[test]
    fn paths_lose_their_names() {
        assert_eq!(path_template("/_cat/indices?h=index"), "/_cat/indices");
        assert_eq!(path_template("/logs-2026.10/_settings"), "/*/_settings");
        assert_eq!(path_template("/_snapshot/my-repo/snap-1"), "/_snapshot/*/*");
        assert_eq!(path_template("/_cluster/health"), "/_cluster/health");
        assert_eq!(path_template("/"), "/");
        // A document id passes as a placeholder even when it looks like an API word.
        assert_eq!(path_template("/logs/_doc/_Ab1Cd"), "/*/_doc/*");
        assert_eq!(
            path_template("/logs/_create/_x?refresh=true"),
            "/*/_create/*"
        );
        assert_eq!(path_template("/logs/_update/_x"), "/*/_update/*");
        assert_eq!(
            path_template("/api/c/prod/indices/logs/docs/_secret"),
            "/*/*/*/indices/*/*/*"
        );
        assert!(is_document_path("/logs/_doc/7") && !is_document_path("/logs/_search"));
        assert_eq!(path_template("/a,b,c/_open"), "/*/_open");
    }

    #[test]
    fn queries_keep_only_safe_values() {
        let q =
            query_shape("h=index,uuid&format=json&index=secret-logs&api_key=XYZ&token=T&q=alice");
        assert!(q.contains("h=index,uuid") && q.contains("format=json"));
        assert!(q.contains("index=<11 chars>") && q.contains("q=<5 chars>"));
        assert!(!q.contains("XYZ") && !q.contains("token") && !q.contains("secret-logs"));
    }
}
