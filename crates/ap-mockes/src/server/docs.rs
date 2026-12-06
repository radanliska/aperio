//! A small in-memory document store for the Data explorer: indices named `explorer-*` hold up to
//! 1,000 deterministic documents (seeded on first use) and serve `_search`, `_mapping`,
//! `_resolve/index`, and the single-document APIs with sequence numbers and primary terms.
//! Every other index and endpoint is untouched; the store only answers for `explorer-*` names.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use axum::routing::post;
use serde_json::{Map, Value, json};

use super::*;
use crate::filter::glob_match;
use crate::generator::mix;

/// Name prefix of the indices this store answers for.
pub const PREFIX: &str = "explorer-";
/// Indices that `_resolve/index` lists before they are touched (any `explorer-*` name works).
const LISTED: &[&str] = &["explorer-demo", "explorer-orders"];
/// `index.max_result_window`.
const MAX_WINDOW: u64 = 10_000;
/// Size of the one large source (`large-doc`), in bytes of text.
const LARGE_SOURCE: usize = 2 * 1024 * 1024;
const PRIMARY_TERM: u64 = 1;

struct Doc {
    id: String,
    source: Value,
    seq_no: u64,
    version: u64,
}

struct Index {
    docs: Vec<Doc>,
    next_seq: u64,
    next_auto: u64,
}

impl Index {
    fn find(&self, id: &str) -> Option<usize> {
        self.docs.iter().position(|d| d.id == id)
    }
}

#[derive(Default)]
pub struct Store {
    indices: Mutex<HashMap<String, Index>>,
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/{index}/_doc", post(auto_id))
        .route(
            "/{index}/_doc/{id}",
            get(get_doc).put(put_doc).post(put_doc).delete(delete_doc),
        )
        .route("/{index}/_create/{id}", post(create_doc).put(create_doc))
}

/// Whether `expr` (a comma list) names an explorer index or pattern.
pub(super) fn is_explorer(expr: &str) -> bool {
    expr.split(',').any(|t| t.trim().starts_with(PREFIX))
}

// ---- seeding --------------------------------------------------------------------------------

const ADJ: &[&str] = &[
    "red", "blue", "quick", "lazy", "bright", "quiet", "heavy", "small",
];
const NOUN: &[&str] = &[
    "widget", "gadget", "engine", "report", "invoice", "server", "basket", "ticket",
];
const WORDS: &[&str] = &[
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
    "kilo", "lima", "error", "timeout", "retry", "payment",
];
const CITIES: &[&str] = &[
    "Prague",
    "Brno",
    "Ostrava",
    "Plzen",
    "Vienna",
    "Berlin",
    "Warsaw",
    "Bratislava",
];
const TAGS: &[&str] = &["new", "sale", "gift", "bulk", "rare", "eco"];

/// Days since 1970-01-01 to (year, month, day).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn iso(secs: i64) -> String {
    let (y, m, d) = civil(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        t / 3600,
        t % 3600 / 60,
        t % 60
    )
}

fn seed_doc(name_seed: u64, i: u64) -> Doc {
    let h = mix(name_seed ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let pick = |list: &'static [&'static str], shift: u32| {
        list[((h >> shift) % list.len() as u64) as usize]
    };
    let big: i64 = match i {
        1..=5 => 9_007_199_254_740_992 + i as i64,
        6 => i64::MAX,
        7 => -9_007_199_254_740_993,
        _ => i as i64,
    };
    let items: Vec<Value> = (0..=(h >> 20) % 3)
        .map(|k| {
            json!({
                "name": pick(NOUN, (k * 5) as u32),
                "qty": (h >> (24 + k)) % 9 + 1,
            })
        })
        .collect();
    let tags: Vec<&str> = (0..=(h >> 30) % 3)
        .map(|k| pick(TAGS, (k * 7) as u32 + 3))
        .collect();
    let message = (0..6)
        .map(|k| pick(WORDS, k * 4))
        .collect::<Vec<_>>()
        .join(" ");
    let source = json!({
        "id": format!("doc-{i:04}"),
        "title": format!("{} {} {i}", pick(ADJ, 0), pick(NOUN, 8)),
        "message": message,
        "count": h % 1000,
        "big": big,
        "price": ((h >> 12) % 100_000) as f64 / 100.0,
        "created": iso(1_767_225_600 + (i as i64) * 3600),
        "active": !h.is_multiple_of(3),
        "ip": format!("10.{}.{}.{}", (h >> 8) % 256, (h >> 16) % 256, (h >> 24) % 254 + 1),
        "address": {
            "city": pick(CITIES, 33),
            "zip": format!("{:05}", (h >> 36) % 100_000),
            "geo": {
                "lat": (48_000 + (h >> 40) % 4000) as f64 / 1000.0,
                "lon": (12_000 + (h >> 44) % 6000) as f64 / 1000.0,
            },
        },
        "items": items,
        "tags": tags,
    });
    Doc {
        id: format!("doc-{i:04}"),
        source,
        seq_no: i - 1,
        version: 1,
    }
}

fn seed(name: &str) -> Index {
    let name_seed = name.bytes().fold(7u64, |a, b| mix(a ^ u64::from(b)));
    let mut docs: Vec<Doc> = (1..=999).map(|i| seed_doc(name_seed, i)).collect();
    let mut large = seed_doc(name_seed, 1000);
    large.id = "large-doc".to_owned();
    large.source["id"] = json!("large-doc");
    large.source["title"] = json!("a very large document");
    let unit = "lorem ipsum dolor sit amet consectetur ";
    large.source["blob"] = json!(unit.repeat(LARGE_SOURCE / unit.len()));
    docs.push(large);
    Index {
        next_seq: docs.len() as u64,
        next_auto: 0,
        docs,
    }
}

fn mapping() -> Value {
    json!({"properties": {
        "id": {"type": "keyword"},
        "title": {"type": "text", "fields": {"keyword": {"type": "keyword", "ignore_above": 256}}},
        "message": {"type": "text", "fields": {"keyword": {"type": "keyword", "ignore_above": 256}}},
        "blob": {"type": "text"},
        "count": {"type": "long"},
        "big": {"type": "long"},
        "price": {"type": "double"},
        "created": {"type": "date"},
        "active": {"type": "boolean"},
        "ip": {"type": "ip"},
        "address": {"properties": {
            "city": {"type": "keyword"},
            "zip": {"type": "keyword"},
            "geo": {"properties": {"lat": {"type": "double"}, "lon": {"type": "double"}}},
        }},
        "items": {"type": "nested", "properties": {
            "name": {"type": "keyword"},
            "qty": {"type": "long"},
        }},
        "tags": {"type": "keyword"},
    }})
}

/// Mapped fields that are analyzed text without doc values (not sortable).
const TEXT_FIELDS: &[&str] = &["title", "message", "blob"];
const MAPPED_SORT: &[&str] = &[
    "id",
    "title.keyword",
    "message.keyword",
    "count",
    "big",
    "price",
    "created",
    "active",
    "ip",
    "address.city",
    "address.zip",
    "address.geo.lat",
    "address.geo.lon",
    "tags",
];

// ---- store ----------------------------------------------------------------------------------

impl Store {
    /// Runs `f` on the index `name`, seeding it first; `None` when the name is not an explorer
    /// index.
    fn with<R>(&self, name: &str, f: impl FnOnce(&mut Index) -> R) -> Option<R> {
        if !name.starts_with(PREFIX) {
            return None;
        }
        let mut map = self.indices.lock().unwrap_or_else(|e| e.into_inner());
        let index = map.entry(name.to_owned()).or_insert_with(|| seed(name));
        Some(f(index))
    }

    /// The explorer index names that exist or are listed by default, sorted.
    fn known(&self) -> Vec<String> {
        let map = self.indices.lock().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = map.keys().cloned().collect();
        for n in LISTED {
            if !names.iter().any(|x| x == n) {
                names.push((*n).to_owned());
            }
        }
        names.sort();
        names
    }

    /// Explorer indices an expression selects: concrete names as given, patterns over the known.
    fn expand(&self, expr: &str) -> Vec<String> {
        let known = self.known();
        let mut out: Vec<String> = Vec::new();
        for t in expr
            .split(',')
            .map(str::trim)
            .filter(|t| t.starts_with(PREFIX))
        {
            if t.contains('*') {
                out.extend(known.iter().filter(|n| glob_match(t, n)).cloned());
            } else {
                out.push(t.to_owned());
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// The `_mapping` answer for the explorer names in `expr`.
    pub(super) fn mapping_response(&self, expr: &str) -> Value {
        let mut out = Map::new();
        for n in self.expand(expr) {
            let mut m = mapping();
            // Indices whose _source a replace would damage, for the edit guard.
            if n.starts_with("explorer-excl") {
                m["_source"] = json!({"excludes": ["secret"]});
            } else if n.starts_with("explorer-synth") {
                m["_source"] = json!({"mode": "synthetic"});
            }
            out.insert(n, json!({"mappings": m}));
        }
        Value::Object(out)
    }

    /// `_resolve/index` entries for the explorer indices `matches` selects.
    pub(super) fn resolve_entries(&self, matches: impl Fn(&str) -> bool) -> Vec<Value> {
        self.known()
            .into_iter()
            .filter(|n| matches(n))
            .map(|n| json!({"name": n, "attributes": ["open"]}))
            .collect()
    }
}

// ---- errors ---------------------------------------------------------------------------------

fn not_explorer(name: &str) -> ApiError {
    ApiError::index_not_found(name)
}

fn conflict(reason: String) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "version_conflict_engine_exception",
        reason,
    )
}

fn parse_error(reason: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "parsing_exception", reason)
}

fn num_param(q: &HashMap<String, String>, key: &str) -> Result<Option<u64>, ApiError> {
    match q.get(key) {
        None => Ok(None),
        Some(v) => v
            .parse::<u64>()
            .map(Some)
            .map_err(|_| ApiError::bad_request(format!("failed to parse [{key}] value [{v}]"))),
    }
}

// ---- single documents -----------------------------------------------------------------------

fn write_result(index: &str, d: &Doc, result: &str, q: &HashMap<String, String>) -> Value {
    let mut v = json!({
        "_index": index,
        "_id": d.id,
        "_version": d.version,
        "result": result,
        "_shards": {"total": 2, "successful": 1, "failed": 0},
        "_seq_no": d.seq_no,
        "_primary_term": PRIMARY_TERM,
    });
    if q.get("refresh")
        .is_some_and(|r| r.is_empty() || r == "true")
    {
        v["forced_refresh"] = json!(true);
    }
    v
}

fn parse_source(body: &[u8]) -> Result<Value, ApiError> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| ApiError::bad_request(format!("failed to parse the document: {e}")))?;
    if !v.is_object() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "mapper_parsing_exception",
            "failed to parse: the document must be a JSON object",
        ));
    }
    Ok(v)
}

fn tokens_of(q: &HashMap<String, String>) -> Result<(Option<u64>, Option<u64>), ApiError> {
    let seq = num_param(q, "if_seq_no")?;
    let term = num_param(q, "if_primary_term")?;
    if seq.is_some() != term.is_some() {
        return Err(ApiError::bad_request(
            "ifSeqNo is set, but primary term is [0]",
        ));
    }
    Ok((seq, term))
}

fn check_tokens(
    id: &str,
    tokens: (Option<u64>, Option<u64>),
    current: Option<&Doc>,
) -> Result<(), ApiError> {
    let (Some(seq), Some(term)) = tokens else {
        return Ok(());
    };
    match current {
        Some(d) if d.seq_no == seq && PRIMARY_TERM == term => Ok(()),
        Some(d) => Err(conflict(format!(
            "[{id}]: version conflict, required seqNo [{seq}], primary term [{term}]. current document has seqNo [{}] and primary term [{PRIMARY_TERM}]",
            d.seq_no
        ))),
        None => Err(conflict(format!(
            "[{id}]: version conflict, required seqNo [{seq}], primary term [{term}]. but no document was found"
        ))),
    }
}

fn index_doc(
    st: &AppState,
    name: &str,
    id: Option<String>,
    q: &HashMap<String, String>,
    body: &[u8],
    create_only: bool,
) -> Result<Response, ApiError> {
    let source = parse_source(body)?;
    let tokens = tokens_of(q)?;
    let create_only = create_only || q.get("op_type").is_some_and(|o| o == "create");
    let out = st
        .docs
        .with(name, |ix| {
            let id = id.unwrap_or_else(|| {
                ix.next_auto += 1;
                format!("auto{:016x}", mix(ix.next_auto ^ ix.next_seq))
            });
            let pos = ix.find(&id);
            if create_only && let Some(p) = pos {
                return Err(conflict(format!(
                    "[{id}]: version conflict, document already exists (current version [{}])",
                    ix.docs[p].version
                )));
            }
            check_tokens(&id, tokens, pos.map(|p| &ix.docs[p]))?;
            let seq_no = ix.next_seq;
            ix.next_seq += 1;
            let (status, result) = match pos {
                Some(p) => {
                    let d = &mut ix.docs[p];
                    d.source = source;
                    d.seq_no = seq_no;
                    d.version += 1;
                    (StatusCode::OK, write_result(name, d, "updated", q))
                }
                None => {
                    ix.docs.push(Doc {
                        id,
                        source,
                        seq_no,
                        version: 1,
                    });
                    let d = ix.docs.last().expect("just pushed");
                    (StatusCode::CREATED, write_result(name, d, "created", q))
                }
            };
            Ok((status, result))
        })
        .ok_or_else(|| not_explorer(name))??;
    Ok(json_response(out.0, out.1, q))
}

async fn put_doc(
    State(st): Shared,
    Path((index, id)): Path<(String, String)>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    index_doc(&st, &index, Some(id), &q, &body, false)
}

async fn create_doc(
    State(st): Shared,
    Path((index, id)): Path<(String, String)>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    index_doc(&st, &index, Some(id), &q, &body, true)
}

async fn auto_id(
    State(st): Shared,
    Path(index): Path<String>,
    q: Params,
    body: Bytes,
) -> Result<Response, ApiError> {
    index_doc(&st, &index, None, &q, &body, true)
}

async fn delete_doc(
    State(st): Shared,
    Path((index, id)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    let tokens = tokens_of(&q)?;
    let (status, body) = st
        .docs
        .with(&index, |ix| {
            let Some(p) = ix.find(&id) else {
                check_tokens(&id, tokens, None)?;
                let gone = Doc {
                    id: id.clone(),
                    source: Value::Null,
                    seq_no: ix.next_seq,
                    version: 1,
                };
                ix.next_seq += 1;
                return Ok((
                    StatusCode::NOT_FOUND,
                    write_result(&index, &gone, "not_found", &q),
                ));
            };
            check_tokens(&id, tokens, Some(&ix.docs[p]))?;
            let mut d = ix.docs.remove(p);
            d.seq_no = ix.next_seq;
            d.version += 1;
            ix.next_seq += 1;
            Ok::<_, ApiError>((StatusCode::OK, write_result(&index, &d, "deleted", &q)))
        })
        .ok_or_else(|| not_explorer(&index))??;
    Ok(json_response(status, body, &q))
}

async fn get_doc(
    State(st): Shared,
    Path((index, id)): Path<(String, String)>,
    q: Params,
) -> Result<Response, ApiError> {
    let filter = SourceFilter::from_params(&q);
    let found = st
        .docs
        .with(&index, |ix| {
            ix.find(&id).map(|p| {
                let d = &ix.docs[p];
                (filter.apply(&d.source), d.seq_no, d.version)
            })
        })
        .ok_or_else(|| not_explorer(&index))?;
    let Some((source, seq_no, version)) = found else {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            json!({"_index": index, "_id": id, "found": false}),
            &q,
        ));
    };
    let mut body = json!({
        "_index": index, "_id": id, "_version": version, "_seq_no": seq_no,
        "_primary_term": PRIMARY_TERM, "found": true,
    });
    if let Some(s) = source {
        body["_source"] = s;
    }
    Ok(json_response(StatusCode::OK, body, &q))
}

// ---- _source filtering ----------------------------------------------------------------------

#[derive(Default)]
struct SourceFilter {
    off: bool,
    includes: Vec<String>,
    excludes: Vec<String>,
}

fn csv(v: &str) -> Vec<String> {
    v.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn strings_of(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => csv(s),
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

impl SourceFilter {
    fn from_params(q: &HashMap<String, String>) -> Self {
        let mut f = SourceFilter::default();
        if let Some(s) = q.get("_source") {
            match s.as_str() {
                "false" => f.off = true,
                "true" | "" => {}
                other => f.includes = csv(other),
            }
        }
        for key in ["_source_includes", "_source_include"] {
            if let Some(s) = q.get(key) {
                f.includes.extend(csv(s));
            }
        }
        for key in ["_source_excludes", "_source_exclude"] {
            if let Some(s) = q.get(key) {
                f.excludes.extend(csv(s));
            }
        }
        f
    }

    fn from_body(body: &Value, q: &HashMap<String, String>) -> Self {
        let mut f = Self::from_params(q);
        match body.get("_source") {
            Some(Value::Bool(false)) => f.off = true,
            Some(Value::Object(o)) => {
                if let Some(i) = o.get("includes").or_else(|| o.get("include")) {
                    f.includes = strings_of(i);
                }
                if let Some(e) = o.get("excludes").or_else(|| o.get("exclude")) {
                    f.excludes = strings_of(e);
                }
            }
            Some(v @ (Value::String(_) | Value::Array(_))) => f.includes = strings_of(v),
            _ => {}
        }
        f
    }

    fn apply(&self, source: &Value) -> Option<Value> {
        if self.off {
            return None;
        }
        if self.includes.is_empty() && self.excludes.is_empty() {
            return Some(source.clone());
        }
        Some(self.walk(source, "").unwrap_or_else(|| json!({})))
    }

    /// The part of `v` (at dotted path `path`) that survives, `None` when nothing does.
    fn walk(&self, v: &Value, path: &str) -> Option<Value> {
        let hit = |list: &[String]| {
            list.iter()
                .any(|p| glob_match(p, path) || path.starts_with(&format!("{p}.")))
        };
        if !path.is_empty() && !self.excludes.is_empty() && hit(&self.excludes) {
            return None;
        }
        match v {
            Value::Object(o) => {
                let mut out = Map::new();
                for (k, child) in o {
                    let p = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    if let Some(c) = self.walk(child, &p) {
                        out.insert(k.clone(), c);
                    }
                }
                let whole = !path.is_empty() && !self.includes.is_empty() && hit(&self.includes);
                (!out.is_empty() || whole || self.includes.is_empty() && !path.is_empty())
                    .then_some(Value::Object(out))
            }
            Value::Array(a) => {
                let items: Vec<Value> = a.iter().filter_map(|c| self.walk(c, path)).collect();
                (!items.is_empty()).then_some(Value::Array(items))
            }
            _ => {
                let wanted = self.includes.is_empty() || hit(&self.includes);
                wanted.then(|| v.clone())
            }
        }
    }
}

// ---- search ---------------------------------------------------------------------------------

/// Leaf values of a document with their dotted paths (arrays share the path of their parent).
fn leaves<'a>(v: &'a Value, path: &str, out: &mut Vec<(String, &'a Value)>) {
    match v {
        Value::Object(o) => {
            for (k, c) in o {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                leaves(c, &p, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|c| leaves(c, path, out)),
        Value::Null => {}
        _ => out.push((path.to_owned(), v)),
    }
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// One term or phrase, optionally restricted to a field pattern.
struct Matcher {
    field: Option<String>,
    text: String,
    phrase: bool,
}

impl Matcher {
    fn matches(&self, doc: &Doc, default_fields: &[String]) -> bool {
        let mut all = Vec::new();
        leaves(&doc.source, "", &mut all);
        if self.field.as_deref() == Some("*") && self.text == "*"
            || self.text == "*" && self.field.is_none()
        {
            return true;
        }
        let patterns: Vec<String> = match &self.field {
            Some(f) => vec![f.clone()],
            None => default_fields.to_vec(),
        };
        let ok = |path: &str| {
            patterns.is_empty()
                || patterns.iter().any(|p| {
                    let p = p.strip_suffix(".keyword").unwrap_or(p);
                    glob_match(p, path)
                })
        };
        let wanted = words(&self.text);
        let lower = self.text.to_lowercase();
        all.iter().filter(|(p, _)| ok(p)).any(|(_, v)| {
            let raw = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            if raw.to_lowercase() == lower {
                return true;
            }
            let have = words(&raw);
            if self.phrase || wanted.len() > 1 {
                !wanted.is_empty()
                    && format!(" {} ", have.join(" ")).contains(&format!(" {} ", wanted.join(" ")))
            } else if self.text.contains('*') || self.text.contains('?') {
                have.iter().any(|w| glob_match(&lower, w))
            } else {
                wanted.first().is_some_and(|w| have.contains(w))
            }
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Occur {
    Must,
    Should,
    MustNot,
}

struct Text {
    clauses: Vec<(Occur, Matcher)>,
    fields: Vec<String>,
}

impl Text {
    fn matches(&self, doc: &Doc) -> bool {
        if self.clauses.is_empty() {
            return false;
        }
        let mut should = 0;
        let mut should_hit = false;
        let mut must = false;
        for (occur, m) in &self.clauses {
            let hit = m.matches(doc, &self.fields);
            match occur {
                Occur::Must => {
                    must = true;
                    if !hit {
                        return false;
                    }
                }
                Occur::MustNot if hit => return false,
                Occur::MustNot => {}
                Occur::Should => {
                    should += 1;
                    should_hit |= hit;
                }
            }
        }
        must || should == 0 || should_hit
    }
}

/// Splits a query text into whitespace separated words, keeping `"phrases"` (with an optional
/// `field:` and `+`/`-` prefix) together.
fn split_query(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            '(' | ')' if !quoted => {}
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn parse_text(query: &str, lucene: bool, default_and: bool, fields: Vec<String>) -> Text {
    let mut clauses: Vec<(Occur, Matcher)> = Vec::new();
    let mut op: Option<&str> = None;
    for raw in split_query(query) {
        if lucene {
            match raw.as_str() {
                "AND" | "&&" => {
                    op = Some("AND");
                    continue;
                }
                "OR" | "||" => {
                    op = Some("OR");
                    continue;
                }
                "NOT" | "!" => {
                    op = Some("NOT");
                    continue;
                }
                _ => {}
            }
        } else if raw == "|" {
            op = Some("OR");
            continue;
        }
        let (mut occur, mut word) = if let Some(w) = raw.strip_prefix('+') {
            (Some(Occur::Must), w)
        } else if let Some(w) = raw.strip_prefix('-') {
            (Some(Occur::MustNot), w)
        } else if let Some(w) = raw.strip_prefix('!').filter(|_| lucene) {
            (Some(Occur::MustNot), w)
        } else {
            (None, raw.as_str())
        };
        let mut field = None;
        if lucene
            && let Some((f, rest)) = word.split_once(':')
            && !f.is_empty()
            && !f.contains('"')
        {
            field = Some(f.to_owned());
            word = rest;
        }
        let phrase = word.len() >= 2 && word.starts_with('"') && word.ends_with('"');
        let text = if phrase {
            &word[1..word.len() - 1]
        } else {
            word
        };
        if text.is_empty() {
            continue;
        }
        let occur = occur.take().unwrap_or(match op {
            Some("AND") => Occur::Must,
            Some("NOT") => Occur::MustNot,
            Some("OR") => Occur::Should,
            _ if default_and => Occur::Must,
            _ => Occur::Should,
        });
        if op == Some("AND")
            && let Some(last) = clauses.last_mut()
            && last.0 == Occur::Should
        {
            last.0 = Occur::Must;
        }
        op = None;
        clauses.push((
            occur,
            Matcher {
                field,
                text: text.to_owned(),
                phrase,
            },
        ));
    }
    Text { clauses, fields }
}

enum Query {
    All,
    None,
    Ids(Vec<String>),
    Text(Text),
}

/// `{"bool": {"filter": [clause]}}` (or `must`, one clause) is the clause itself: the mock does
/// not score, so the wrapper changes nothing.
fn unwrap_bool(query: &Value) -> &Value {
    let mut query = query;
    while let Some(inner) = query.get("bool") {
        let clause = ["filter", "must"].iter().find_map(|k| inner.get(*k));
        query = match clause {
            Some(Value::Array(list)) if list.len() == 1 => &list[0],
            Some(v @ Value::Object(_)) => v,
            _ => return query,
        };
    }
    query
}

impl Query {
    fn parse(body: &Value, q: &HashMap<String, String>) -> Result<Query, ApiError> {
        let Some(query) = body.get("query") else {
            return Ok(match q.get("q") {
                Some(s) => Query::Text(parse_text(s, true, false, Vec::new())),
                None => Query::All,
            });
        };
        let query = unwrap_bool(query);
        let Some(obj) = query.as_object() else {
            return Err(parse_error("query malformed, must start with start_object"));
        };
        let Some((kind, spec)) = obj.iter().next() else {
            return Ok(Query::All);
        };
        let fields = |spec: &Value| -> Vec<String> {
            spec.get("fields")
                .map(strings_of)
                .unwrap_or_default()
                .into_iter()
                .map(|f| f.split('^').next().unwrap_or("").to_owned())
                .collect()
        };
        let and = |spec: &Value| {
            spec.get("default_operator")
                .and_then(Value::as_str)
                .is_some_and(|o| o.eq_ignore_ascii_case("and"))
        };
        let text = |spec: &Value| -> Result<String, ApiError> {
            spec.get("query")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| parse_error(format!("[{kind}] requires a [query] string")))
        };
        match kind.as_str() {
            "match_all" => Ok(Query::All),
            "match_none" => Ok(Query::None),
            "ids" => Ok(Query::Ids(
                spec.get("values").map(strings_of).unwrap_or_default(),
            )),
            "simple_query_string" => Ok(Query::Text(parse_text(
                &text(spec)?,
                false,
                and(spec),
                fields(spec),
            ))),
            "query_string" => Ok(Query::Text(parse_text(
                &text(spec)?,
                true,
                and(spec),
                fields(spec),
            ))),
            other => Err(parse_error(format!("unknown query [{other}]"))),
        }
    }

    fn matches(&self, doc: &Doc) -> bool {
        match self {
            Query::All => true,
            Query::None => false,
            Query::Ids(ids) => ids.contains(&doc.id),
            Query::Text(t) => t.matches(doc),
        }
    }
}

struct SortKey {
    field: String,
    desc: bool,
    missing_first: bool,
}

fn parse_sort(body: &Value) -> Result<Vec<SortKey>, ApiError> {
    let Some(spec) = body.get("sort") else {
        return Ok(Vec::new());
    };
    let items: Vec<&Value> = match spec {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut keys = Vec::new();
    for item in items {
        let (field, order, missing) = match item {
            Value::String(s) => (s.clone(), None, None),
            Value::Object(o) if o.len() == 1 => {
                let (f, v) = o.iter().next().expect("one entry");
                match v {
                    Value::String(order) => (f.clone(), Some(order.clone()), None),
                    Value::Object(opts) => (
                        f.clone(),
                        opts.get("order").and_then(Value::as_str).map(str::to_owned),
                        opts.get("missing")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    ),
                    _ => return Err(parse_error("malformed sort")),
                }
            }
            _ => return Err(parse_error("malformed sort")),
        };
        let desc = match order.as_deref() {
            Some("desc") => true,
            Some("asc") => false,
            Some(o) => return Err(ApiError::bad_request(format!("Unknown sort order [{o}]"))),
            None => field == "_score",
        };
        keys.push(SortKey {
            field,
            desc,
            missing_first: missing.as_deref() == Some("_first"),
        });
    }
    Ok(keys)
}

/// The values of `field` in a document, arrays flattened.
fn field_values<'a>(doc: &'a Doc, field: &str) -> Vec<&'a Value> {
    let field = field.strip_suffix(".keyword").unwrap_or(field);
    let mut all = Vec::new();
    leaves(&doc.source, "", &mut all);
    all.into_iter()
        .filter(|(p, _)| p == field)
        .map(|(_, v)| v)
        .collect()
}

fn cmp_values(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let exact = |n: &serde_json::Number| {
                n.as_i64()
                    .map(i128::from)
                    .or_else(|| n.as_u64().map(i128::from))
            };
            match (exact(x), exact(y)) {
                (Some(p), Some(q)) => p.cmp(&q),
                _ => x
                    .as_f64()
                    .partial_cmp(&y.as_f64())
                    .unwrap_or(Ordering::Equal),
            }
        }
        (Value::String(x), Value::String(y)) => x.cmp(y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => a.to_string().cmp(&b.to_string()),
    }
}

/// The sort value of a document for one key (`None` when it has none).
fn sort_value(doc: &Doc, index: &str, key: &SortKey, pos: usize) -> Option<Value> {
    match key.field.as_str() {
        "_id" => Some(json!(doc.id)),
        "_index" => Some(json!(index)),
        "_doc" => Some(json!(pos)),
        "_seq_no" => Some(json!(doc.seq_no)),
        "_score" => Some(json!(1.0)),
        f => {
            let vals = field_values(doc, f);
            let pick = if key.desc {
                vals.into_iter().max_by(|a, b| cmp_values(a, b))
            } else {
                vals.into_iter().min_by(|a, b| cmp_values(a, b))
            };
            pick.cloned()
        }
    }
}

/// `track_total_hits`: `Some(limit)` counts up to `limit`, `None` omits the total.
fn total_limit(body: &Value, q: &HashMap<String, String>) -> Option<u64> {
    let v = body.get("track_total_hits").cloned().or_else(|| {
        q.get("track_total_hits").map(|s| match s.as_str() {
            "true" | "" => json!(true),
            "false" => json!(false),
            n => n.parse::<u64>().map_or(json!(true), |n| json!(n)),
        })
    });
    match v {
        None => Some(10_000),
        Some(Value::Bool(true)) => Some(u64::MAX),
        Some(Value::Bool(false)) => None,
        Some(Value::Number(n)) => Some(n.as_u64().unwrap_or(10_000)),
        _ => Some(10_000),
    }
}

fn zero_timeout(body: &Value, q: &HashMap<String, String>) -> bool {
    let t = body
        .get("timeout")
        .and_then(Value::as_str)
        .or_else(|| q.get("timeout").map(String::as_str));
    t.is_some_and(|t| {
        let digits = t.trim_end_matches(|c: char| c.is_alphabetic());
        !digits.is_empty() && digits.chars().all(|c| c == '0')
    })
}

fn size_value(
    body: &Value,
    q: &HashMap<String, String>,
    key: &str,
) -> Result<Option<i64>, ApiError> {
    let raw = body
        .get(key)
        .cloned()
        .or_else(|| q.get(key).map(|s| json!(s)));
    match raw {
        None => Ok(None),
        Some(Value::Number(n)) if n.as_i64().is_some() => Ok(n.as_i64()),
        Some(Value::String(s)) => s
            .parse::<i64>()
            .map(Some)
            .map_err(|_| ApiError::bad_request(format!("failed to parse [{key}] value [{s}]"))),
        Some(_) => Err(parse_error(format!("[{key}] must be an integer"))),
    }
}

/// `_search` over the explorer indices in `expr`.
pub(super) fn search(
    st: &AppState,
    expr: &str,
    q: &HashMap<String, String>,
    body: &[u8],
) -> Result<Response, ApiError> {
    let started = Instant::now();
    let body: Value = if body.iter().all(u8::is_ascii_whitespace) {
        json!({})
    } else {
        serde_json::from_slice(body).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "json_parse_exception",
                format!("Failed to parse the request body: {e}"),
            )
        })?
    };
    let from = size_value(&body, q, "from")?.unwrap_or(0);
    let size = size_value(&body, q, "size")?.unwrap_or(10);
    if from < 0 {
        return Err(ApiError::bad_request(format!(
            "[from] parameter cannot be negative, found [{from}]"
        )));
    }
    if size < 0 {
        return Err(ApiError::bad_request(format!(
            "[size] parameter cannot be negative, found [{size}]"
        )));
    }
    let (from, size) = (from as u64, size as u64);
    if from + size > MAX_WINDOW {
        return Err(ApiError::bad_request(format!(
            "Result window is too large, from + size must be less than or equal to: [{MAX_WINDOW}] but was [{}]. See the scroll api for a more efficient way to request large data sets. This limit can be set by changing the [index.max_result_window] index level setting.",
            from + size
        )));
    }
    let query = Query::parse(&body, q)?;
    let sort = parse_sort(&body)?;
    let filter = SourceFilter::from_body(&body, q);
    let want_seq = body
        .get("seq_no_primary_term")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| flag(q, "seq_no_primary_term"));
    let want_version = body
        .get("version")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| flag(q, "version"));
    let limit = total_limit(&body, q);
    let names = st.docs.expand(expr);
    let shards = names.len().max(1);

    let mut rows: Vec<(usize, Vec<Option<Value>>, Value)> = Vec::new();
    let mut total = 0u64;
    let timed_out = zero_timeout(&body, q);
    if !timed_out {
        let mut hits: Vec<(String, Vec<Option<Value>>, usize, Value)> = Vec::new();
        for name in &names {
            st.docs
                .with(name, |ix| -> Result<(), ApiError> {
                    for key in &sort {
                        let known = matches!(
                            key.field.as_str(),
                            "_id" | "_index" | "_doc" | "_seq_no" | "_score"
                        ) || MAPPED_SORT.contains(&key.field.as_str());
                        let bare = key.field.strip_suffix(".keyword").unwrap_or(&key.field);
                        if !known && TEXT_FIELDS.contains(&key.field.as_str()) {
                            return Err(ApiError::bad_request("Text fields are not optimized for operations that require per-document field data like aggregations and sorting, so these operations are disabled by default. Please use a keyword field instead."));
                        }
                        if !known && !ix.docs.iter().any(|d| !field_values(d, bare).is_empty()) {
                            return Err(ApiError::new(
                                StatusCode::BAD_REQUEST,
                                "query_shard_exception",
                                format!("No mapping found for [{}] in order to sort on", key.field),
                            ));
                        }
                    }
                    for (pos, d) in ix.docs.iter().enumerate() {
                        if query.matches(d) {
                            total += 1;
                            let vals = sort.iter().map(|k| sort_value(d, name, k, pos)).collect();
                            hits.push((name.clone(), vals, pos, Value::Null));
                        }
                    }
                    Ok(())
                })
                .expect("explorer name")?;
        }
        if !sort.is_empty() {
            hits.sort_by(|a, b| {
                for (i, k) in sort.iter().enumerate() {
                    let ord = match (&a.1[i], &b.1[i]) {
                        (Some(x), Some(y)) => {
                            let o = cmp_values(x, y);
                            if k.desc { o.reverse() } else { o }
                        }
                        (None, None) => Ordering::Equal,
                        (None, Some(_)) => {
                            if k.missing_first {
                                Ordering::Less
                            } else {
                                Ordering::Greater
                            }
                        }
                        (Some(_), None) => {
                            if k.missing_first {
                                Ordering::Greater
                            } else {
                                Ordering::Less
                            }
                        }
                    };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                Ordering::Equal
            });
        }
        let page: Vec<_> = hits
            .into_iter()
            .skip(from as usize)
            .take(size as usize)
            .collect();
        for (name, vals, pos, _) in page {
            let hit = st
                .docs
                .with(&name, |ix| {
                    let d = &ix.docs[pos];
                    let mut hit = json!({
                        "_index": name, "_id": d.id,
                        "_score": if sort.is_empty() { json!(1.0) } else { Value::Null },
                    });
                    if let Some(s) = filter.apply(&d.source) {
                        hit["_source"] = s;
                    }
                    if want_seq {
                        hit["_seq_no"] = json!(d.seq_no);
                        hit["_primary_term"] = json!(PRIMARY_TERM);
                    }
                    if want_version {
                        hit["_version"] = json!(d.version);
                    }
                    if !sort.is_empty() {
                        hit["sort"] = Value::Array(
                            vals.iter()
                                .map(|v| v.clone().unwrap_or(Value::Null))
                                .collect(),
                        );
                    }
                    hit
                })
                .expect("explorer name");
            rows.push((pos, vals, hit));
        }
    }
    let mut hits_obj = json!({
        "max_score": if rows.is_empty() || !sort.is_empty() { Value::Null } else { json!(1.0) },
        "hits": rows.into_iter().map(|r| r.2).collect::<Vec<_>>(),
    });
    if let Some(limit) = limit {
        let (value, relation) = if total > limit {
            (limit, "gte")
        } else {
            (total, "eq")
        };
        hits_obj["total"] = json!({"value": value, "relation": relation});
    }
    Ok(ok_json(
        json!({
            "took": started.elapsed().as_millis() as u64,
            "timed_out": timed_out,
            "_shards": {"total": shards, "successful": shards, "skipped": 0, "failed": 0},
            "hits": hits_obj,
        }),
        q,
    ))
}
