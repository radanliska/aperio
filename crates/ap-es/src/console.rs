//! The REST console's rules (ARCHITECTURE 5.17): which requests may be forwarded to the
//! cluster, and which need the user's confirmation. Pure functions; the request itself is
//! [`crate::EsClient::console`].

/// Longest accepted path with its query, in bytes.
pub const MAX_PATH_BYTES: usize = 8 * 1024;

/// Response headers the console passes on (lower case); all others are dropped.
pub const RESPONSE_HEADERS: &[&str] = &[
    "content-type",
    "content-length",
    "content-encoding",
    "warning",
    "x-elastic-product",
    "location",
    "allow",
    "retry-after",
    "etag",
];

/// The methods of the allowlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleMethod {
    Get,
    Post,
    Put,
    Delete,
    Head,
}

impl ConsoleMethod {
    /// Parses a method name of any case; anything outside the allowlist is an error message.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_uppercase().as_str() {
            "GET" => Ok(Self::Get),
            "POST" => Ok(Self::Post),
            "PUT" => Ok(Self::Put),
            "DELETE" => Ok(Self::Delete),
            "HEAD" => Ok(Self::Head),
            _ => Err("method must be one of GET, POST, PUT, DELETE, HEAD".to_owned()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
        }
    }
}

/// Splits a path with a query into the path part and the query (without the `?`).
fn split_query(path: &str) -> (&str, Option<&str>) {
    match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    }
}

/// Percent-decodes once. `None` when a `%` is not followed by two hex digits.
fn decode_once(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let value = std::str::from_utf8(hex)
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())?;
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

fn is_control(byte: u8) -> bool {
    byte < 0x20 || byte == 0x7f
}

/// Decodes one path segment repeatedly (a double-encoded `%252e` must not slip through a proxy
/// that decodes twice) and refuses what could change where the request goes.
fn check_segment(segment: &str) -> Result<(), String> {
    let mut current = segment.as_bytes().to_vec();
    for round in 0..4 {
        if current == b"." || current == b".." {
            return Err("path must not contain . or .. segments (also percent-encoded)".to_owned());
        }
        if !current.contains(&b'%') {
            return Ok(());
        }
        let Some(next) = decode_once(&current) else {
            if round == 0 {
                return Err("path has a malformed percent-encoding".to_owned());
            }
            // A literal percent sign left by an earlier decoding (`%25` means `%`).
            return Ok(());
        };
        if next.contains(&b'/') {
            return Err("path must not contain an encoded slash (%2f)".to_owned());
        }
        if next.contains(&b'\\') {
            return Err("path must not contain an encoded backslash (%5c)".to_owned());
        }
        if next.iter().any(|b| is_control(*b)) {
            return Err("path must not contain an encoded control character (%00 ...)".to_owned());
        }
        current = next;
    }
    Ok(())
}

/// Checks a path with an optional query (`/_cat/indices?v`) before it is appended to the
/// cluster's base URL. It must stay on the cluster: one leading `/`, no scheme or authority, no
/// `@` in the path part, no backslash, `#`, whitespace, control, or non-ASCII character, no
/// `.` or `..` segment (also percent-encoded, also double-encoded), no encoded slash, backslash,
/// or control character, and at most [`MAX_PATH_BYTES`] bytes.
pub fn validate_path(path: &str) -> Result<(), String> {
    if path.len() > MAX_PATH_BYTES {
        return Err(format!("path is longer than {} KiB", MAX_PATH_BYTES / 1024));
    }
    if !path.starts_with('/') {
        return Err("path must start with /".to_owned());
    }
    if path.starts_with("//") {
        return Err("path must not start with // (that would name a host)".to_owned());
    }
    for ch in path.chars() {
        if ch.is_control() {
            return Err("path must not contain control characters".to_owned());
        }
        if ch.is_whitespace() {
            return Err("path must not contain whitespace".to_owned());
        }
        if ch == '\\' {
            return Err("path must not contain a backslash".to_owned());
        }
        if ch == '#' {
            return Err("path must not contain # (percent-encode it as %23)".to_owned());
        }
        if !ch.is_ascii() {
            return Err("path must be ASCII: percent-encode other characters".to_owned());
        }
    }
    let (path_part, query) = split_query(path);
    if path_part.contains('@') {
        return Err(
            "path must not contain @ before the query (percent-encode it as %40)".to_owned(),
        );
    }
    for segment in path_part.split('/') {
        check_segment(segment)?;
    }
    if let Some(query) = query {
        let Some(decoded) = decode_once(query.as_bytes()) else {
            return Err("query has a malformed percent-encoding".to_owned());
        };
        if decoded.iter().any(|b| is_control(*b)) {
            return Err("query must not contain an encoded control character".to_owned());
        }
    }
    Ok(())
}

/// The non-empty segments of the path part, percent-decoded once and lower-cased.
fn segments(path: &str) -> Vec<String> {
    split_query(path)
        .0
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            let bytes = decode_once(s.as_bytes()).unwrap_or_else(|| s.as_bytes().to_vec());
            String::from_utf8_lossy(&bytes).to_ascii_lowercase()
        })
        .collect()
}

/// True for a request the server refuses without `confirmed: true`: method `DELETE`, or a path
/// with the segment `_delete_by_query` (any method).
pub fn needs_confirmation(method: ConsoleMethod, path: &str) -> bool {
    method == ConsoleMethod::Delete || segments(path).iter().any(|s| s == "_delete_by_query")
}

/// `application/x-ndjson` for the bulk-style endpoints (the last segment is `_bulk` or
/// `_msearch`, or `_msearch/template`), `application/json` for everything else.
pub fn body_content_type(path: &str) -> &'static str {
    let segs = segments(path);
    let ndjson = match segs.as_slice() {
        [.., last] if last == "_bulk" || last == "_msearch" => true,
        [.., prev, last] => prev == "_msearch" && last == "template",
        _ => false,
    };
    if ndjson {
        "application/x-ndjson"
    } else {
        "application/json"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_are_an_allowlist_in_any_case() {
        for (text, method) in [
            ("GET", ConsoleMethod::Get),
            ("get", ConsoleMethod::Get),
            ("Post", ConsoleMethod::Post),
            ("put", ConsoleMethod::Put),
            (" delete ", ConsoleMethod::Delete),
            ("head", ConsoleMethod::Head),
        ] {
            assert_eq!(ConsoleMethod::parse(text), Ok(method), "{text:?}");
        }
        for bad in [
            "", "PATCH", "OPTIONS", "TRACE", "CONNECT", "GET ME", "G\u{c9}T", "PROPFIND", "*",
            "GE T", "GETT",
        ] {
            assert!(ConsoleMethod::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn accepted_paths() {
        for path in [
            "/",
            "/_cluster/health",
            "/_cat/indices?v",
            "/_cat/indices?v&h=index,docs.count&format=json",
            "/logs-2026.11.05/_search?q=user:alice@example.com",
            "/idx/_doc/a%40b.com",
            "/idx/_doc/100%25",
            "/idx/_doc/a%20b",
            "/_nodes/stats/jvm,os",
            "/idx/_search?size=0&q=a%2Fb",
            "/..hidden/x",
            "/a..b/c",
            "/.kibana/_search",
            "/idx/_bulk",
            "/a//b",
            "/trailing/",
            "/_search?pretty&filter_path=hits.hits._id,-took",
            "/_search?q=a?b",
            "/{index}/_count",
            "/a|b",
            "/_cat/indices/%2A",
        ] {
            assert_eq!(validate_path(path), Ok(()), "{path}");
        }
    }

    #[test]
    fn refused_paths() {
        let long = format!("/{}", "a".repeat(MAX_PATH_BYTES));
        let table: Vec<(String, &str)> = vec![
            (String::new(), "start"),
            ("_cat".into(), "start"),
            ("http://evil.example/".into(), "start"),
            ("https://evil.example/_cat".into(), "start"),
            ("//evil.example/x".into(), "//"),
            ("///x".into(), "//"),
            ("/\\evil".into(), "backslash"),
            ("\\\\evil\\x".into(), "start"),
            ("/a\\b".into(), "backslash"),
            ("/x?a=\\".into(), "backslash"),
            ("/user@evil.example/x".into(), "@"),
            ("/@evil".into(), "@"),
            ("/a@b?x=y".into(), "@"),
            ("/a b".into(), "whitespace"),
            ("/a\tb".into(), "control"),
            ("/a\nb".into(), "control"),
            ("/a\rb".into(), "control"),
            ("/a\0b".into(), "control"),
            ("/a\u{7f}b".into(), "control"),
            ("/a\u{a0}b".into(), "whitespace"),
            ("/a\u{2028}b".into(), "whitespace"),
            ("/x?q=a b".into(), "whitespace"),
            ("/_search#frag".into(), "#"),
            ("/_search?q=a#b".into(), "#"),
            ("/\u{17e}lu\u{165}".into(), "ASCII"),
            ("/\u{ff0f}evil".into(), "ASCII"),
            ("/..".into(), ".."),
            ("/.".into(), ".."),
            ("/a/../b".into(), ".."),
            ("/a/./b".into(), ".."),
            ("/a/..".into(), ".."),
            ("/../a".into(), ".."),
            ("/a/../".into(), ".."),
            ("/%2e".into(), ".."),
            ("/%2E".into(), ".."),
            ("/%2e%2e".into(), ".."),
            ("/%2E%2E/x".into(), ".."),
            ("/.%2e/x".into(), ".."),
            ("/%2e./x".into(), ".."),
            ("/a/%2e%2e/b".into(), ".."),
            ("/%252e%252e/x".into(), ".."),
            ("/%25252e%25252e/x".into(), ".."),
            ("/..?x=1".into(), ".."),
            ("/a%2fb".into(), "slash"),
            ("/a%2Fb".into(), "slash"),
            ("/%2f%2fevil".into(), "slash"),
            ("/a%252fb".into(), "slash"),
            ("/a%5cb".into(), "backslash"),
            ("/a%5Cb".into(), "backslash"),
            ("/a%255cb".into(), "backslash"),
            ("/a%00b".into(), "control"),
            ("/a%0ab".into(), "control"),
            ("/a%0Db".into(), "control"),
            ("/a%7fb".into(), "control"),
            ("/a%2500b".into(), "control"),
            ("/x?q=%00".into(), "control"),
            ("/x?q=a%0ab".into(), "control"),
            ("/a%zzb".into(), "malformed"),
            ("/a%".into(), "malformed"),
            ("/a%4".into(), "malformed"),
            ("/x?q=100%".into(), "malformed"),
            ("/x?q=%g1".into(), "malformed"),
            (long, "longer"),
        ];
        for (path, why) in table {
            let shown = if path.len() > 40 {
                "<long>"
            } else {
                path.as_str()
            };
            let err = validate_path(&path).expect_err(shown);
            assert!(
                err.contains(why),
                "{shown:?}: {err:?} should mention {why:?}"
            );
        }
    }

    #[test]
    fn the_length_cap_is_exact() {
        let at_cap = format!("/{}", "a".repeat(MAX_PATH_BYTES - 1));
        assert_eq!(at_cap.len(), MAX_PATH_BYTES);
        assert_eq!(validate_path(&at_cap), Ok(()));
        assert!(validate_path(&format!("{at_cap}a")).is_err());
    }

    #[test]
    fn at_in_the_query_is_fine_but_not_in_the_path() {
        assert!(validate_path("/s?user=a@b").is_ok());
        assert!(validate_path("/s@b?user=a").is_err());
        assert!(validate_path("/a/b@c").is_err());
        // A second question mark belongs to the query.
        assert!(validate_path("/s?q=a?b@c").is_ok());
    }

    #[test]
    fn confirmation_is_for_delete_and_delete_by_query_only() {
        use ConsoleMethod::*;
        for (method, path, expected) in [
            (Delete, "/idx", true),
            (Delete, "/_cat", true),
            (Post, "/idx/_delete_by_query", true),
            (Post, "/idx/_delete_by_query?conflicts=proceed", true),
            (Get, "/idx/_delete_by_query", true),
            (Put, "/_delete_by_query", true),
            (Post, "/a,b/_delete_by_query/", true),
            (Post, "/idx/_DELETE_BY_QUERY", true),
            (Post, "/idx/%5Fdelete_by_query", true),
            (Post, "/idx/_update_by_query", false),
            (Post, "/idx/_close", false),
            (Post, "/idx/_forcemerge", false),
            (Put, "/_cluster/settings", false),
            (Get, "/_search", false),
            (Head, "/idx", false),
            (Post, "/idx/_doc", false),
            // The word in the query or inside another segment is not the segment.
            (Get, "/_search?x=_delete_by_query", false),
            (Get, "/my_delete_by_query_idx/_search", false),
        ] {
            assert_eq!(
                needs_confirmation(method, path),
                expected,
                "{method:?} {path}"
            );
        }
    }

    #[test]
    fn content_type_follows_the_last_segment() {
        for (path, expected) in [
            ("/_bulk", "application/x-ndjson"),
            ("/idx/_bulk", "application/x-ndjson"),
            ("/idx/_bulk?refresh=true", "application/x-ndjson"),
            ("/_msearch", "application/x-ndjson"),
            ("/idx/_msearch", "application/x-ndjson"),
            ("/idx/_msearch/template", "application/x-ndjson"),
            ("/_bulk/", "application/x-ndjson"),
            ("/_BULK", "application/x-ndjson"),
            ("/_search", "application/json"),
            ("/_bulk/extra", "application/json"),
            ("/_bulk_x", "application/json"),
            ("/idx/_doc/_bulk_not", "application/json"),
            ("/", "application/json"),
            ("/_search?x=/_bulk", "application/json"),
        ] {
            assert_eq!(body_content_type(path), expected, "{path}");
        }
    }
}
