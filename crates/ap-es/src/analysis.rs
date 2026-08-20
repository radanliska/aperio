//! The Analysis screen (ARCHITECTURE 5.19): validation of an `_analyze` request, the typed
//! mapping of its answer, and the lookup of what an index defines for analysis.
//!
//! The text of a request is user data: nothing here logs or prints it.

use std::collections::BTreeMap;
use std::time::Duration;

use ap_api::{
    AnalysisCharFilter, AnalysisDetail, AnalysisField, AnalysisStage, AnalysisToken,
    AnalyzeRequest, AnalyzeResponse, AnalyzeText, IndexAnalysis,
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::{path_segment, validate_index_name};
use crate::error::EsError;
use crate::query::QueryError;

/// Largest total size of the texts of one request.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
/// Most texts in one request.
pub const MAX_TEXTS: usize = 10;
/// A token list longer than this is cut and the answer says `truncated`.
pub const MAX_TOKENS: usize = 10_000;
/// Most entries in `filter`, `char_filter`, and `attributes`.
pub const MAX_CHAIN: usize = 32;
/// Longest definition object of a `filter` or `char_filter` entry, serialized.
const MAX_DEFINITION_BYTES: usize = 8 * 1024;
/// Most fields listed for an index.
pub const MAX_FIELDS: usize = 5_000;
/// Time limit of one `_analyze` call.
pub const ANALYZE_TIMEOUT: Duration = Duration::from_secs(30);
/// Bodies at or below this size are parsed inline; larger ones go to the blocking pool.
const INLINE_PARSE_LIMIT: usize = 64 * 1024;
/// Field types the field picker lists: the ones with an analyzer or a normalizer.
const TEXT_TYPES: &[&str] = &[
    "text",
    "match_only_text",
    "keyword",
    "constant_keyword",
    "wildcard",
    "search_as_you_type",
    "annotated_text",
];

/// A request that passed validation: where to send it and the Elasticsearch body.
#[derive(Debug)]
pub struct Prepared {
    pub path: String,
    pub body: Bytes,
}

fn bad<T>(message: impl Into<String>) -> Result<T, QueryError> {
    Err(QueryError::BadRequest(message.into()))
}

/// A component name: 1 to 255 characters, no control characters.
fn check_name(what: &str, name: &str) -> Result<(), QueryError> {
    if name.trim().is_empty() || name.len() > 255 {
        return bad(format!("{what} must be 1 to 255 characters"));
    }
    if name.chars().any(char::is_control) {
        return bad(format!("{what} must not contain control characters"));
    }
    Ok(())
}

fn check_chain(what: &str, entries: &[Value]) -> Result<(), QueryError> {
    if entries.len() > MAX_CHAIN {
        return bad(format!("{what} lists more than {MAX_CHAIN} entries"));
    }
    for entry in entries {
        match entry {
            Value::String(name) => check_name(what, name)?,
            Value::Object(_) => {
                if entry.to_string().len() > MAX_DEFINITION_BYTES {
                    return bad(format!(
                        "a {what} definition is longer than {} KiB",
                        MAX_DEFINITION_BYTES / 1024
                    ));
                }
            }
            _ => {
                return bad(format!(
                    "{what} entries must be names or definition objects"
                ));
            }
        }
    }
    Ok(())
}

/// Checks a request against the rules of ARCHITECTURE 5.19 and builds the `_analyze` call.
/// Elasticsearch has the last word on what a name means; what is refused here is what it would
/// refuse anyway (conflicting options), and what must never leave the server (an index name
/// that changes the URL, texts over the caps).
pub fn prepare(request: &AnalyzeRequest) -> Result<Prepared, QueryError> {
    let named = |o: &Option<String>| o.as_deref().is_some_and(|s| !s.is_empty());
    let has_analyzer = named(&request.analyzer);
    let has_normalizer = named(&request.normalizer);
    let has_field = named(&request.field);
    let has_tokenizer = named(&request.tokenizer);
    let has_filter = request.filter.as_ref().is_some_and(|f| !f.is_empty());
    let has_char_filter = request.char_filter.as_ref().is_some_and(|f| !f.is_empty());
    let custom = has_tokenizer || has_filter || has_char_filter;

    let index = request.index.as_deref().filter(|i| !i.is_empty());
    if let Some(index) = index {
        validate_index_name(index)?;
    }
    if has_analyzer && custom {
        return bad(
            "analyzer cannot be combined with tokenizer, filter, or char_filter: \
             name an analyzer or build a custom chain, not both",
        );
    }
    if has_analyzer && has_normalizer {
        return bad("analyzer and normalizer are mutually exclusive");
    }
    if has_field && (has_analyzer || has_normalizer || custom) {
        return bad(
            "field takes the analyzer of the field: do not combine it with other components",
        );
    }
    if has_normalizer && custom {
        return bad("normalizer cannot be combined with tokenizer, filter, or char_filter");
    }
    if has_field && index.is_none() {
        return bad("field needs an index");
    }
    if has_normalizer && index.is_none() {
        return bad("a normalizer is defined in an index: choose one");
    }
    for (what, value) in [
        ("analyzer", &request.analyzer),
        ("normalizer", &request.normalizer),
        ("field", &request.field),
        ("tokenizer", &request.tokenizer),
    ] {
        if let Some(name) = value.as_deref().filter(|s| !s.is_empty()) {
            check_name(what, name)?;
        }
    }
    if let Some(f) = &request.filter {
        check_chain("filter", f)?;
    }
    if let Some(f) = &request.char_filter {
        check_chain("char_filter", f)?;
    }
    let explain = request.explain == Some(true);
    if let Some(attrs) = request.attributes.as_ref().filter(|a| !a.is_empty()) {
        if !explain {
            return bad("attributes need explain");
        }
        if attrs.len() > MAX_CHAIN {
            return bad(format!("attributes lists more than {MAX_CHAIN} entries"));
        }
        for a in attrs {
            check_name("attributes", a)?;
        }
    }

    let texts: Vec<&String> = match &request.text {
        AnalyzeText::One(t) => vec![t],
        AnalyzeText::Many(list) => list.iter().collect(),
    };
    if texts.is_empty() || texts.iter().all(|t| t.is_empty()) {
        return bad("text is empty: type something to analyze");
    }
    if texts.len() > MAX_TEXTS {
        return bad(format!("at most {MAX_TEXTS} texts per request"));
    }
    let total: usize = texts.iter().map(|t| t.len()).sum();
    if total > MAX_TEXT_BYTES {
        return bad(format!(
            "the text is larger than {} KiB",
            MAX_TEXT_BYTES / 1024
        ));
    }

    let mut body = Map::new();
    body.insert(
        "text".to_owned(),
        match &request.text {
            AnalyzeText::One(t) => Value::String(t.clone()),
            AnalyzeText::Many(list) => json!(list),
        },
    );
    for (key, value) in [
        ("analyzer", &request.analyzer),
        ("normalizer", &request.normalizer),
        ("field", &request.field),
        ("tokenizer", &request.tokenizer),
    ] {
        if let Some(name) = value.as_deref().filter(|s| !s.is_empty()) {
            body.insert(key.to_owned(), json!(name));
        }
    }
    if has_filter {
        body.insert("filter".to_owned(), json!(request.filter));
    }
    if has_char_filter {
        body.insert("char_filter".to_owned(), json!(request.char_filter));
    }
    if explain {
        body.insert("explain".to_owned(), json!(true));
        if let Some(attrs) = request.attributes.as_ref().filter(|a| !a.is_empty()) {
            body.insert("attributes".to_owned(), json!(attrs));
        }
    }
    let path = match index {
        Some(index) => format!("/{}/_analyze", path_segment(index)),
        None => "/_analyze".to_owned(),
    };
    let body = serde_json::to_vec(&Value::Object(body))
        .map_err(|e| QueryError::BadRequest(format!("cannot encode the request: {e}")))?;
    Ok(Prepared {
        path,
        body: Bytes::from(body),
    })
}

// ---- the answer ----

#[derive(Deserialize)]
struct RawToken {
    #[serde(default)]
    token: String,
    #[serde(default)]
    start_offset: u32,
    #[serde(default)]
    end_offset: u32,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    position: u32,
    #[serde(rename = "positionLength", default)]
    position_length: Option<u32>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct RawStage {
    #[serde(default)]
    name: String,
    #[serde(default)]
    tokens: Vec<RawToken>,
}

#[derive(Deserialize)]
struct RawCharFilter {
    #[serde(default)]
    name: String,
    #[serde(default)]
    filtered_text: Vec<String>,
}

#[derive(Deserialize)]
struct RawDetail {
    #[serde(default)]
    custom_analyzer: bool,
    #[serde(default)]
    charfilters: Vec<RawCharFilter>,
    #[serde(default)]
    tokenizer: Option<RawStage>,
    #[serde(default)]
    tokenfilters: Vec<RawStage>,
    #[serde(default)]
    analyzer: Option<RawStage>,
}

#[derive(Deserialize)]
struct RawAnalyze {
    #[serde(default)]
    tokens: Option<Vec<RawToken>>,
    #[serde(default)]
    detail: Option<RawDetail>,
}

fn token(raw: RawToken) -> AnalysisToken {
    AnalysisToken {
        token: raw.token,
        start_offset: raw.start_offset,
        end_offset: raw.end_offset,
        kind: raw.kind,
        position: raw.position,
        position_length: raw.position_length,
        attributes: (!raw.extra.is_empty()).then_some(raw.extra),
    }
}

/// Maps the tokens, cutting the list at `cap`; `cut` is set when something was dropped.
fn tokens(raw: Vec<RawToken>, cap: usize, cut: &mut bool) -> Vec<AnalysisToken> {
    if raw.len() > cap {
        *cut = true;
    }
    raw.into_iter().take(cap).map(token).collect()
}

fn stage(raw: RawStage, cap: usize, cut: &mut bool) -> AnalysisStage {
    AnalysisStage {
        name: raw.name,
        tokens: tokens(raw.tokens, cap, cut),
    }
}

/// Maps an `_analyze` answer to the API type. Every token list is cut at `cap` tokens.
/// Synchronous and CPU-bound for big answers: see [`analyze`].
pub fn map_response(bytes: &[u8], cap: usize, took: Duration) -> Result<AnalyzeResponse, EsError> {
    let raw: RawAnalyze = serde_json::from_slice(bytes)
        .map_err(|e| EsError::Invalid(format!("cannot parse the analyze response: {e}")))?;
    let mut truncated = false;
    let tokens_out = raw.tokens.map(|t| tokens(t, cap, &mut truncated));
    let detail = raw.detail.map(|d| AnalysisDetail {
        custom_analyzer: d.custom_analyzer,
        char_filters: d
            .charfilters
            .into_iter()
            .map(|c| AnalysisCharFilter {
                name: c.name,
                filtered_text: c.filtered_text,
            })
            .collect(),
        tokenizer: d.tokenizer.map(|s| stage(s, cap, &mut truncated)),
        token_filters: d
            .tokenfilters
            .into_iter()
            .map(|s| stage(s, cap, &mut truncated))
            .collect(),
        analyzer: d.analyzer.map(|s| stage(s, cap, &mut truncated)),
    });
    if tokens_out.is_none() && detail.is_none() {
        return Err(EsError::Invalid(
            "the analyze response has neither tokens nor detail".to_owned(),
        ));
    }
    Ok(AnalyzeResponse {
        tokens: tokens_out,
        detail,
        truncated,
        took_ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
    })
}

/// `POST [/{index}]/_analyze` for a request that went through [`prepare`]. Holds the cluster's
/// in-flight permit for the call; the answer is parsed on the blocking pool when it is big.
pub async fn analyze(
    client: &EsClient,
    auth: &BasicAuth,
    prepared: Prepared,
) -> Result<AnalyzeResponse, EsError> {
    let started = std::time::Instant::now();
    let bytes = client
        .send_write(
            auth,
            WriteMethod::Post,
            &prepared.path,
            Some(prepared.body),
            ANALYZE_TIMEOUT,
        )
        .await?;
    let took = started.elapsed();
    if bytes.len() <= INLINE_PARSE_LIMIT {
        return map_response(&bytes, MAX_TOKENS, took);
    }
    tokio::task::spawn_blocking(move || map_response(&bytes, MAX_TOKENS, took))
        .await
        .map_err(|e| EsError::Invalid(format!("parse task failed: {e}")))?
}

// ---- what an index defines ----

/// Names under `index.analysis.<group>` of a (nested) `_settings` entry, sorted.
fn names(analysis: &Value, group: &str) -> Vec<String> {
    let mut out: Vec<String> = analysis
        .get(group)
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// The text-like fields of a `mappings` object, sorted by path, at most `cap`; the flag says
/// whether more existed.
pub fn text_fields(mappings: &Value, cap: usize) -> (Vec<AnalysisField>, bool) {
    fn walk(node: &Value, prefix: &str, cap: usize, out: &mut Vec<AnalysisField>, cut: &mut bool) {
        let Some(obj) = node.as_object() else { return };
        for key in ["properties", "fields"] {
            let Some(Value::Object(children)) = obj.get(key) else {
                continue;
            };
            for (name, child) in children {
                let path = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}.{name}")
                };
                if let Some(kind) = child.get("type").and_then(Value::as_str)
                    && TEXT_TYPES.contains(&kind)
                {
                    if out.len() >= cap {
                        *cut = true;
                        return;
                    }
                    let text = |k: &str| child.get(k).and_then(Value::as_str).map(str::to_owned);
                    out.push(AnalysisField {
                        path: path.clone(),
                        kind: kind.to_owned(),
                        analyzer: text("analyzer"),
                        search_analyzer: text("search_analyzer"),
                        normalizer: text("normalizer"),
                    });
                }
                walk(child, &path, cap, out, cut);
            }
        }
    }
    let mut out = Vec::new();
    let mut cut = false;
    walk(mappings, "", cap, &mut out, &mut cut);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    (out, cut)
}

/// The analysis names an index defines (`GET {index}/_settings`, reduced with `filter_path`) and
/// the text-like fields of its mapping.
pub async fn index_analysis(
    client: &EsClient,
    auth: &BasicAuth,
    name: &str,
) -> Result<IndexAnalysis, EsError> {
    #[derive(Deserialize)]
    struct SettingsEntry {
        #[serde(default)]
        settings: Value,
    }
    #[derive(Deserialize)]
    struct MappingEntry {
        #[serde(default)]
        mappings: Value,
    }
    let seg = path_segment(name);
    let settings_path = format!("/{seg}/_settings?filter_path=*.settings.index.analysis");
    let mapping_path = format!("/{seg}/_mapping");
    let (settings, mapping) = tokio::join!(
        client.get_bytes(auth, &settings_path),
        client.get_bytes(auth, &mapping_path)
    );
    let settings: BTreeMap<String, SettingsEntry> = crate::detail::parse_sized(settings?).await?;
    let mapping = mapping?;
    let mapping_size = mapping.len();
    let mapping: BTreeMap<String, MappingEntry> = crate::detail::parse_sized(mapping).await?;
    let analysis = settings
        .get(name)
        .or_else(|| {
            (settings.len() == 1)
                .then(|| settings.values().next())
                .flatten()
        })
        .map(|e| {
            e.settings
                .pointer("/index/analysis")
                .cloned()
                .unwrap_or(Value::Null)
        })
        .unwrap_or(Value::Null);
    let mappings = crate::detail::pick_entry(mapping, name)?.mappings;
    let (fields, fields_truncated) = if mapping_size <= INLINE_PARSE_LIMIT {
        text_fields(&mappings, MAX_FIELDS)
    } else {
        tokio::task::spawn_blocking(move || text_fields(&mappings, MAX_FIELDS))
            .await
            .map_err(|e| EsError::Invalid(format!("field task failed: {e}")))?
    };
    Ok(IndexAnalysis {
        analyzers: names(&analysis, "analyzer"),
        normalizers: names(&analysis, "normalizer"),
        tokenizers: names(&analysis, "tokenizer"),
        filters: names(&analysis, "filter"),
        char_filters: names(&analysis, "char_filter"),
        fields,
        fields_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(text: &str) -> AnalyzeRequest {
        AnalyzeRequest {
            index: None,
            analyzer: None,
            field: None,
            normalizer: None,
            tokenizer: None,
            filter: None,
            char_filter: None,
            text: AnalyzeText::One(text.to_owned()),
            explain: None,
            attributes: None,
        }
    }

    fn refused(r: &AnalyzeRequest) -> String {
        match prepare(r) {
            Err(QueryError::BadRequest(m)) => m,
            Ok(_) => panic!("must be refused"),
        }
    }

    fn body(p: &Prepared) -> Value {
        serde_json::from_slice(&p.body).unwrap()
    }

    #[test]
    fn a_plain_request_goes_to_the_global_endpoint() {
        let mut r = request("Quick Brown");
        r.analyzer = Some("standard".to_owned());
        let p = prepare(&r).unwrap();
        assert_eq!(p.path, "/_analyze");
        assert_eq!(
            body(&p),
            json!({"text": "Quick Brown", "analyzer": "standard"})
        );
    }

    #[test]
    fn an_index_goes_into_the_path_encoded() {
        let mut r = request("x");
        r.index = Some("logs-2026.11".to_owned());
        r.field = Some("message".to_owned());
        assert_eq!(prepare(&r).unwrap().path, "/logs-2026.11/_analyze");
        r.index = Some("caf\u{e9}".to_owned());
        assert_eq!(prepare(&r).unwrap().path, "/caf%C3%A9/_analyze");
    }

    #[test]
    fn unsafe_index_names_are_refused() {
        for name in ["a/b", "a?b", "a#b", "*", "a*", "_all", "a,b", "..", "-x"] {
            let mut r = request("x");
            r.index = Some(name.to_owned());
            assert!(refused(&r).contains("invalid index name"), "{name}");
        }
    }

    #[test]
    fn conflicting_options_are_refused_with_a_clear_message() {
        let mut r = request("x");
        r.analyzer = Some("standard".to_owned());
        r.tokenizer = Some("whitespace".to_owned());
        assert!(refused(&r).contains("analyzer cannot be combined"));
        r.tokenizer = None;
        r.filter = Some(vec![json!("lowercase")]);
        assert!(refused(&r).contains("analyzer cannot be combined"));
        r.filter = None;
        r.normalizer = Some("n".to_owned());
        r.index = Some("i".to_owned());
        assert!(refused(&r).contains("mutually exclusive"));
        let mut r = request("x");
        r.field = Some("f".to_owned());
        assert!(refused(&r).contains("needs an index"));
        r.index = Some("i".to_owned());
        r.tokenizer = Some("standard".to_owned());
        assert!(refused(&r).contains("do not combine"));
        let mut r = request("x");
        r.normalizer = Some("n".to_owned());
        assert!(refused(&r).contains("choose one"));
    }

    #[test]
    fn a_custom_chain_keeps_names_and_definitions() {
        let mut r = request("x");
        r.tokenizer = Some("standard".to_owned());
        r.filter = Some(vec![
            json!("lowercase"),
            json!({"type": "stop", "stopwords": ["a"]}),
        ]);
        r.char_filter = Some(vec![json!("html_strip")]);
        r.explain = Some(true);
        r.attributes = Some(vec!["keyword".to_owned()]);
        let b = body(&prepare(&r).unwrap());
        assert_eq!(b["filter"][1]["type"], "stop");
        assert_eq!(b["char_filter"], json!(["html_strip"]));
        assert_eq!(b["explain"], true);
        assert_eq!(b["attributes"], json!(["keyword"]));
    }

    #[test]
    fn chain_entries_are_checked() {
        let mut r = request("x");
        r.filter = Some(vec![json!(5)]);
        assert!(refused(&r).contains("names or definition objects"));
        r.filter = Some(vec![json!(""); 1]);
        assert!(refused(&r).contains("filter must be"));
        r.filter = Some(vec![json!("lowercase"); MAX_CHAIN + 1]);
        assert!(refused(&r).contains("more than"));
        r.filter = None;
        r.attributes = Some(vec!["keyword".to_owned()]);
        assert!(refused(&r).contains("need explain"));
    }

    #[test]
    fn the_text_caps() {
        assert!(refused(&request("")).contains("empty"));
        let mut r = request("x");
        r.text = AnalyzeText::Many(vec![]);
        assert!(refused(&r).contains("empty"));
        r.text = AnalyzeText::Many(vec!["a".to_owned(); MAX_TEXTS]);
        assert!(prepare(&r).is_ok());
        r.text = AnalyzeText::Many(vec!["a".to_owned(); MAX_TEXTS + 1]);
        assert!(refused(&r).contains("at most 10 texts"));
        assert!(prepare(&request(&"x".repeat(MAX_TEXT_BYTES))).is_ok());
        assert!(refused(&request(&"x".repeat(MAX_TEXT_BYTES + 1))).contains("64 KiB"));
        r.text = AnalyzeText::Many(vec!["x".repeat(MAX_TEXT_BYTES / 2 + 1); 2]);
        assert!(refused(&r).contains("64 KiB"));
    }

    #[test]
    fn a_list_of_texts_stays_a_list() {
        let mut r = request("x");
        r.text = AnalyzeText::Many(vec!["a b".to_owned(), "c".to_owned()]);
        assert_eq!(body(&prepare(&r).unwrap())["text"], json!(["a b", "c"]));
    }

    #[test]
    fn the_request_debug_hides_the_text() {
        let text = format!("{:?}", request("secret words"));
        assert!(!text.contains("secret"));
    }

    const TOKENS: &str = r#"{"tokens":[
        {"token":"quick","start_offset":0,"end_offset":5,"type":"<ALPHANUM>","position":0},
        {"token":"fox","start_offset":6,"end_offset":9,"type":"<ALPHANUM>","position":1}]}"#;

    #[test]
    fn the_tokens_shape_maps_and_position_length_may_be_absent() {
        let r = map_response(TOKENS.as_bytes(), 100, Duration::from_millis(7)).unwrap();
        let t = r.tokens.unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].token, "quick");
        assert_eq!(t[0].kind, "<ALPHANUM>");
        assert_eq!(t[1].start_offset, 6);
        assert_eq!(t[0].position_length, None);
        assert_eq!(t[0].attributes, None);
        assert!(r.detail.is_none());
        assert!(!r.truncated);
        assert_eq!(r.took_ms, 7);
        let out = serde_json::to_value(&t[0]).unwrap();
        assert!(out.get("position_length").is_none());
        assert_eq!(out["type"], "<ALPHANUM>");
    }

    #[test]
    fn position_length_and_extra_attributes_are_kept() {
        let json = r#"{"tokens":[{"token":"a","start_offset":0,"end_offset":1,"type":"word",
            "position":0,"positionLength":2,"bytes":"[61]","keyword":false}]}"#;
        let t = map_response(json.as_bytes(), 10, Duration::ZERO)
            .unwrap()
            .tokens
            .unwrap();
        assert_eq!(t[0].position_length, Some(2));
        let attrs = t[0].attributes.as_ref().unwrap();
        assert_eq!(attrs["keyword"], json!(false));
        assert_eq!(attrs["bytes"], json!("[61]"));
        assert!(!attrs.contains_key("positionLength"));
    }

    #[test]
    fn the_detail_shape_maps_every_stage() {
        let json = r#"{"detail":{"custom_analyzer":true,
            "charfilters":[{"name":"html_strip","filtered_text":["Hello"]}],
            "tokenizer":{"name":"standard","tokens":[
              {"token":"Hello","start_offset":0,"end_offset":5,"type":"<ALPHANUM>","position":0}]},
            "tokenfilters":[{"name":"lowercase","tokens":[
              {"token":"hello","start_offset":0,"end_offset":5,"type":"<ALPHANUM>","position":0,"keyword":false}]}]}}"#;
        let r = map_response(json.as_bytes(), 10, Duration::ZERO).unwrap();
        assert!(r.tokens.is_none());
        let d = r.detail.unwrap();
        assert!(d.custom_analyzer);
        assert_eq!(d.char_filters[0].name, "html_strip");
        assert_eq!(d.char_filters[0].filtered_text, vec!["Hello"]);
        assert_eq!(d.tokenizer.unwrap().tokens[0].token, "Hello");
        assert_eq!(d.token_filters[0].name, "lowercase");
        assert_eq!(d.token_filters[0].tokens[0].token, "hello");
        assert!(d.analyzer.is_none());
    }

    #[test]
    fn a_named_analyzer_explain_has_one_stage() {
        let json = r#"{"detail":{"custom_analyzer":false,"analyzer":{"name":"standard","tokens":[
            {"token":"a","start_offset":0,"end_offset":1,"type":"<ALPHANUM>","position":0}]}}}"#;
        let d = map_response(json.as_bytes(), 10, Duration::ZERO)
            .unwrap()
            .detail
            .unwrap();
        assert!(!d.custom_analyzer);
        assert!(d.char_filters.is_empty() && d.token_filters.is_empty());
        assert_eq!(d.analyzer.unwrap().name, "standard");
    }

    #[test]
    fn long_lists_are_cut_and_flagged() {
        let items: Vec<String> = (0..5)
            .map(|i| {
                format!(
                    r#"{{"token":"t{i}","start_offset":{i},"end_offset":{},"type":"word","position":{i}}}"#,
                    i + 1
                )
            })
            .collect();
        let json = format!(r#"{{"tokens":[{}]}}"#, items.join(","));
        let r = map_response(json.as_bytes(), 3, Duration::ZERO).unwrap();
        assert_eq!(r.tokens.unwrap().len(), 3);
        assert!(r.truncated);
        let r = map_response(json.as_bytes(), 5, Duration::ZERO).unwrap();
        assert!(!r.truncated);
    }

    #[test]
    fn nonsense_answers_are_errors() {
        assert!(map_response(b"{}", 10, Duration::ZERO).is_err());
        assert!(map_response(b"not json", 10, Duration::ZERO).is_err());
    }

    #[test]
    fn text_fields_walk_properties_and_multi_fields() {
        let mappings = json!({"properties": {
            "title": {"type": "text", "analyzer": "english", "search_analyzer": "standard",
                      "fields": {"raw": {"type": "keyword", "normalizer": "lower"}}},
            "user": {"properties": {"name": {"type": "keyword"}, "age": {"type": "long"}}},
            "when": {"type": "date"}}});
        let (fields, cut) = text_fields(&mappings, 100);
        assert!(!cut);
        let paths: Vec<&str> = fields.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["title", "title.raw", "user.name"]);
        assert_eq!(fields[0].analyzer.as_deref(), Some("english"));
        assert_eq!(fields[0].search_analyzer.as_deref(), Some("standard"));
        assert_eq!(fields[1].normalizer.as_deref(), Some("lower"));
        let (few, cut) = text_fields(&mappings, 2);
        assert_eq!(few.len(), 2);
        assert!(cut);
    }

    #[test]
    fn analysis_names_are_sorted() {
        let analysis = json!({"analyzer": {"zeta": {}, "alpha": {}}, "filter": {"f": {}}});
        assert_eq!(names(&analysis, "analyzer"), ["alpha", "zeta"]);
        assert_eq!(names(&analysis, "filter"), ["f"]);
        assert!(names(&analysis, "normalizer").is_empty());
        assert!(names(&Value::Null, "analyzer").is_empty());
    }
}
