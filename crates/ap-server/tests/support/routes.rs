//! The route table of `src/api/mod.rs`, read from the source, shared by the tests that keep a table
//! of the routes (`security.rs`, `access_coverage.rs`).

/// `(template, methods)` pairs as found in `src/api/mod.rs`.
pub fn routes_in_source() -> Vec<(String, Vec<String>)> {
    let src = include_str!("../../src/api/mod.rs");
    let body = &src[src.find("pub fn router").expect("router fn")..];
    let body = &body[..body.find(".fallback(").expect("fallback")];
    let mut out = Vec::new();
    for chunk in body.split(".route(").skip(1) {
        let start = chunk.find('"').expect("path literal") + 1;
        let end = start + chunk[start..].find('"').expect("path end");
        let path = chunk[start..end].to_owned();
        let rest = &chunk[end..];
        let mut methods: Vec<String> = ["get", "post", "put", "delete", "patch"]
            .iter()
            .filter(|m| {
                // `get(` as a call, not as the tail of an identifier such as `forget(`.
                rest.match_indices(&format!("{m}(")).any(|(i, _)| {
                    i == 0
                        || !rest.as_bytes()[i - 1].is_ascii_alphanumeric()
                            && rest.as_bytes()[i - 1] != b'_'
                })
            })
            .map(|m| m.to_uppercase())
            .collect();
        methods.sort();
        out.push((path, methods));
    }
    out
}
