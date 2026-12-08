//! The Data explorer (ARCHITECTURE 5.38): column typing and sort rules from a mapping, the search
//! body of a window per search mode, window parsing and cutting, one document, and the validation
//! and forwarding of the three writes.
//!
//! Big JSON (mappings, windows, a document) is parsed on the blocking pool once it is over
//! [`INLINE_PARSE_LIMIT`]. Nothing of a document, an id, or a query text is logged here.

use std::collections::BTreeMap;
use std::time::Duration;

use ap_api::{
    DocColumn, DocColumns, DocDetail, DocQuery, DocRefresh, DocRow, DocSearchMode, DocUnsortable,
    DocWindow, DocWriteOp, DocWritePolicy, DocWriteRequest, DocWriteResult,
};
use bytes::Bytes;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::{path_segment, validate_index_name};
use crate::error::{EsError, EsFailure};
use crate::query::QueryError;
use crate::snapshot::now_ms;
use crate::ttlcache::TtlCache;

/// Columns of a target (after the pseudo columns).
pub const MAX_COLUMNS: usize = 200;
/// Columns shown by default.
pub const DEFAULT_VISIBLE: usize = 8;
/// Concrete indices listed in `DocColumns.indices`.
pub const MAX_LISTED_INDICES: usize = 100;
/// `index.max_result_window` of Elasticsearch by default.
pub const MAX_RESULT_WINDOW: u32 = 10_000;
pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 200;
pub const MAX_QUERY_CHARS: usize = 1024;
pub const MAX_COLS: usize = 30;
pub const MAX_IDS: usize = 100;
/// A document (read or written) is at most this many bytes.
pub const MAX_DOC_BYTES: usize = 1 << 20;
/// A string longer than this many characters is cut in a list.
pub const CUT_STRING_CHARS: usize = 1000;
/// An array or object longer than this many serialized bytes is replaced by `null` in a list.
pub const CUT_STRUCT_BYTES: usize = 1024;
/// Bodies over this size are parsed on the blocking pool.
pub const INLINE_PARSE_LIMIT: usize = 256 * 1024;
/// How long the mapping and the resolved indices of a target are cached.
pub const META_TTL: Duration = Duration::from_secs(30);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Integers beyond 2^53 (9007199254740992) cannot be edited safely in a browser.
const MAX_SAFE_INT_DIGITS: &str = "9007199254740992";

/// The message of a refused write while the administrator's safeguard is off.
pub const WRITES_DISABLED: &str = "Data explorer writes are disabled by the administrator (features.data_explorer_write = false).";

/// Cache of [`DocsMeta`], one per (cluster, user and target), [`META_TTL`], single-flight.
pub type DocsCache = TtlCache<DocsMeta>;

pub fn new_cache() -> DocsCache {
    TtlCache::new(META_TTL)
}

/// Why a Data explorer call failed.
#[derive(Debug, Clone, thiserror::Error)]
pub enum DocsError {
    /// 400.
    #[error("{0}")]
    Bad(String),
    /// 413.
    #[error("{0}")]
    TooLarge(String),
    /// 400 `confirmation_required`: a write without `confirmed: true`.
    #[error("this write needs an explicit confirmation")]
    ConfirmationRequired,
    /// 400 `confirmation_required`: a delete whose typed id is missing or is not the id.
    #[error("type the id of the document to confirm its deletion")]
    ConfirmIdMismatch,
    /// 409 `edit_blocked`: a replace that would lose data, or one that could not be checked.
    #[error("{0}")]
    EditBlocked(String),
    /// 404: the document does not exist (as opposed to a missing index).
    #[error("{0}")]
    Gone(String),
    #[error(transparent)]
    Es(#[from] EsError),
}

impl From<QueryError> for DocsError {
    fn from(e: QueryError) -> Self {
        let QueryError::BadRequest(m) = e;
        Self::Bad(m)
    }
}

fn bad<T>(m: impl Into<String>) -> Result<T, DocsError> {
    Err(DocsError::Bad(m.into()))
}

// ---- targets and path encoding ----

/// A target as typed: an index, alias, data stream, or pattern (comma lists allowed). Nothing that
/// could change the meaning of the URL.
pub fn validate_target(target: &str) -> Result<(), DocsError> {
    if target.is_empty() || target.len() > 1024 {
        return bad("invalid index target: empty or longer than 1024 bytes");
    }
    if target.starts_with('_') {
        return bad("invalid index target: must not start with _");
    }
    if target
        .chars()
        .any(|c| c.is_control() || " \"\\<|>/?#:".contains(c))
    {
        return bad("invalid index target: special characters are not allowed");
    }
    Ok(())
}

/// A target as a path segment: everything but unreserved characters, `*`, and `,` is encoded.
pub fn target_path(target: &str) -> String {
    let mut out = String::with_capacity(target.len());
    for c in target.chars() {
        match c {
            '*' | ',' => out.push(c),
            c => out.push_str(&path_segment(c.encode_utf8(&mut [0; 4]))),
        }
    }
    out
}

fn has_wildcard_or_list(target: &str) -> bool {
    target.contains(['*', ','])
}

// ---- column typing and sort rules ----

const SORTABLE: &[&str] = &[
    "keyword",
    "constant_keyword",
    "wildcard",
    "long",
    "integer",
    "short",
    "byte",
    "unsigned_long",
    "double",
    "float",
    "half_float",
    "scaled_float",
    "date",
    "date_nanos",
    "boolean",
    "ip",
    "version",
];

/// The type `unmapped_type` of a sort clause needs for a mapping type.
fn sort_type_of(kind: &str) -> &'static str {
    match kind {
        "long" | "unsigned_long" => "long",
        "integer" => "integer",
        "short" => "short",
        "byte" => "byte",
        "double" | "scaled_float" => "double",
        "float" | "half_float" => "float",
        "date" => "date",
        "date_nanos" => "date_nanos",
        "boolean" => "boolean",
        "ip" => "ip",
        _ => "keyword",
    }
}

/// The reason text of a marker (US English, shown in the header tooltip).
pub fn unsortable_reason(why: DocUnsortable) -> &'static str {
    match why {
        DocUnsortable::Text => {
            "Analyzed text field without a keyword sub-field: Elasticsearch cannot sort by it."
        }
        DocUnsortable::Id => "Sorting on _id is disabled by default in Elasticsearch.",
        DocUnsortable::Structured => {
            "Objects, arrays of objects, and geo, binary, and vector fields have no sort order."
        }
        DocUnsortable::MixedTypes => "The field has different types in the indices of this target.",
        DocUnsortable::NoDocValues => "The field has doc_values disabled, so it cannot be sorted.",
    }
}

/// The typing of one mapped field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typing {
    pub kind: String,
    pub sort_field: Option<String>,
    pub unsortable: Option<DocUnsortable>,
}

impl Typing {
    fn unsortable(kind: &str, why: DocUnsortable) -> Self {
        Self {
            kind: kind.to_owned(),
            sort_field: None,
            unsortable: Some(why),
        }
    }

    pub fn sortable(&self) -> bool {
        self.unsortable.is_none()
    }
}

/// Types a field from its mapping entry: its type, whether it can be sorted, and through which
/// field.
pub fn type_field(name: &str, prop: &Value) -> Typing {
    let kind = prop
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("object")
        .to_owned();
    if SORTABLE.contains(&kind.as_str()) {
        if prop.get("doc_values") == Some(&Value::Bool(false)) {
            return Typing::unsortable(&kind, DocUnsortable::NoDocValues);
        }
        return Typing {
            kind,
            sort_field: None,
            unsortable: None,
        };
    }
    if kind == "text" || kind == "match_only_text" {
        let keyword = prop
            .get("fields")
            .and_then(Value::as_object)
            .and_then(|fields| {
                fields.iter().find(|(_, f)| {
                    f.get("type").and_then(Value::as_str) == Some("keyword")
                        && f.get("doc_values") != Some(&Value::Bool(false))
                })
            });
        return match keyword {
            Some((sub, _)) => Typing {
                kind,
                sort_field: Some(format!("{name}.{sub}")),
                unsortable: None,
            },
            None => Typing::unsortable(&kind, DocUnsortable::Text),
        };
    }
    Typing::unsortable(&kind, DocUnsortable::Structured)
}

/// Merges the typing of the same field in another index: different types make it `mixed`; a field
/// that cannot be sorted in one index cannot be sorted for the target.
pub fn merge_typing(into: &mut Typing, other: Typing) {
    if into.kind == "mixed" {
        return;
    }
    if into.kind != other.kind {
        *into = Typing::unsortable("mixed", DocUnsortable::MixedTypes);
        return;
    }
    if into.sortable() && !other.sortable() {
        *into = other;
    } else if into.sortable() && into.sort_field != other.sort_field {
        // Two indices sort the same text field through different sub-fields.
        *into = Typing::unsortable(&into.kind.clone(), DocUnsortable::Structured);
    }
}

/// A column of the meta with what building a sort clause needs.
#[derive(Debug, Clone)]
pub struct ColInfo {
    pub column: DocColumn,
    /// `unmapped_type` of the sort clause; empty for the pseudo columns.
    pub sort_type: &'static str,
}

/// The mapping and the resolved indices of a target, ready to answer `columns` and to plan
/// windows.
#[derive(Debug)]
pub struct DocsMeta {
    pub taken_at: i64,
    pub target: String,
    /// At most [`MAX_LISTED_INDICES`], by name.
    pub indices: Vec<String>,
    pub indices_total: u32,
    pub cols: Vec<ColInfo>,
    pub fields_total: u32,
    pub truncated: bool,
    /// Where an insert goes; `None` for a pattern or an alias with several indices.
    pub insert_target: Option<String>,
}

impl DocsMeta {
    /// The answer of the `columns` route; `write` is decided by the caller (the safeguard).
    pub fn to_columns(&self, write: DocWritePolicy) -> DocColumns {
        let mut write = write;
        write.insert_target = self.insert_target.clone();
        DocColumns {
            target: self.target.clone(),
            indices: self.indices.clone(),
            indices_total: self.indices_total,
            columns: self.cols.iter().map(|c| c.column.clone()).collect(),
            fields_total: self.fields_total,
            truncated: self.truncated,
            write,
        }
    }

    fn col(&self, name: &str) -> Option<&ColInfo> {
        self.cols.iter().find(|c| c.column.name == name)
    }
}

/// `properties` of a mapping with the order of the answer kept (a `serde_json::Map` sorts keys).
#[derive(Default)]
struct OrderedProps(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for OrderedProps {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = OrderedProps;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut m: A,
            ) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some((k, v)) = m.next_entry::<String, Value>()? {
                    out.push((k, v));
                }
                Ok(OrderedProps(out))
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(Deserialize, Default)]
struct MappingsEntry {
    #[serde(default)]
    properties: OrderedProps,
}

#[derive(Deserialize, Default)]
struct IndexEntry {
    #[serde(default)]
    mappings: MappingsEntry,
}

/// What `GET _resolve/index/{target}` says about an exact name.
#[derive(Debug, PartialEq, Eq)]
enum Resolved {
    DataStream,
    /// Alias with this many indices (and the only one, when it is one).
    Alias(Option<String>),
    Index,
    Unknown,
}

fn resolve_exact(resolve: &Value, target: &str) -> Resolved {
    let named = |key: &str| -> Option<&Value> {
        resolve
            .get(key)?
            .as_array()?
            .iter()
            .find(|v| v.get("name").and_then(Value::as_str) == Some(target))
    };
    if named("data_streams").is_some() {
        return Resolved::DataStream;
    }
    if let Some(alias) = named("aliases") {
        let only = alias
            .get("indices")
            .and_then(Value::as_array)
            .filter(|l| l.len() == 1)
            .and_then(|l| l[0].as_str())
            .map(str::to_owned);
        return Resolved::Alias(only);
    }
    if named("indices").is_some() {
        return Resolved::Index;
    }
    Resolved::Unknown
}

fn pseudo(name: &str, sortable: bool, sort_field: Option<&str>) -> ColInfo {
    let why = (!sortable).then_some(DocUnsortable::Id);
    ColInfo {
        column: DocColumn {
            name: name.to_owned(),
            kind: "keyword".to_owned(),
            sortable,
            sort_field: sort_field.map(str::to_owned),
            unsortable: why,
            unsortable_reason: why.map(|w| unsortable_reason(w).to_owned()),
            default_visible: false,
        },
        sort_type: "",
    }
}

/// Builds the meta from the answers of `_mapping` and `_resolve/index`. Pure CPU: run it on the
/// blocking pool for a big mapping.
pub fn parse_meta(
    target: &str,
    mapping: &[u8],
    resolve: Option<&[u8]>,
    taken_at: i64,
) -> Result<DocsMeta, EsError> {
    let mapping: BTreeMap<String, IndexEntry> =
        serde_json::from_slice(mapping).map_err(|e| EsError::Invalid(e.to_string()))?;
    let indices_total = u32::try_from(mapping.len()).unwrap_or(u32::MAX);

    // Union of the top-level fields: first appearance fixes the order.
    let mut order: Vec<String> = Vec::new();
    let mut typings: BTreeMap<&str, Typing> = BTreeMap::new();
    for entry in mapping.values() {
        for (name, prop) in &entry.mappings.properties.0 {
            let typing = type_field(name, prop);
            match typings.get_mut(name.as_str()) {
                Some(have) => merge_typing(have, typing),
                None => {
                    order.push(name.clone());
                    typings.insert(name.as_str(), typing);
                }
            }
        }
    }
    let fields_total = u32::try_from(order.len()).unwrap_or(u32::MAX);
    let truncated = order.len() > MAX_COLUMNS;

    let mut cols = vec![pseudo("_id", false, None)];
    if indices_total > 1 {
        cols.push(pseudo("_index", true, Some("_index")));
    }
    for name in order.iter().take(MAX_COLUMNS) {
        let t = &typings[name.as_str()];
        cols.push(ColInfo {
            column: DocColumn {
                name: name.clone(),
                kind: t.kind.clone(),
                sortable: t.sortable(),
                sort_field: t.sort_field.clone(),
                unsortable: t.unsortable,
                unsortable_reason: t.unsortable.map(|w| unsortable_reason(w).to_owned()),
                default_visible: false,
            },
            sort_type: sort_type_of(&t.kind),
        });
    }
    // `_id` is the first column; the visible ones are the first eight.
    for c in cols.iter_mut().take(DEFAULT_VISIBLE) {
        c.column.default_visible = true;
    }

    // Only an exact name can say where an insert goes. The resolve answer is best effort: a user
    // who may read but not resolve still gets the columns.
    let insert_target = if has_wildcard_or_list(target) {
        None
    } else {
        let resolved = resolve
            .and_then(|b| serde_json::from_slice::<Value>(b).ok())
            .map_or_else(
                || {
                    if mapping.len() == 1 && mapping.contains_key(target) {
                        Resolved::Index
                    } else {
                        Resolved::Unknown
                    }
                },
                |v| resolve_exact(&v, target),
            );
        match resolved {
            Resolved::DataStream | Resolved::Index => Some(target.to_owned()),
            Resolved::Alias(only) => only,
            Resolved::Unknown => None,
        }
    };

    Ok(DocsMeta {
        taken_at,
        target: target.to_owned(),
        indices: mapping.keys().take(MAX_LISTED_INDICES).cloned().collect(),
        indices_total,
        cols,
        fields_total,
        truncated,
        insert_target,
    })
}

/// Fetches and parses the mapping and the resolved indices of `target` (no caching: wrap it in
/// the [`DocsCache`]). The two calls run concurrently.
pub async fn load_meta(
    client: &EsClient,
    auth: &BasicAuth,
    target: &str,
) -> Result<DocsMeta, EsError> {
    let path = target_path(target);
    let mapping_path =
        format!("/{path}/_mapping?filter_path=*.mappings.properties,*.mappings._source");
    let resolve_path = format!("/_resolve/index/{path}");
    let (mapping, resolve) = tokio::join!(
        client.get_bytes(auth, &mapping_path),
        client.get_bytes(auth, &resolve_path)
    );
    let mapping = mapping?;
    let resolve = match resolve {
        Ok(b) => Some(b),
        // A refusal to resolve must not hide the columns; a rejected login still fails.
        Err(e @ EsError::Unauthorized(_)) => return Err(e),
        Err(_) => None,
    };
    let target = target.to_owned();
    let taken_at = now_ms();
    if mapping.len() > INLINE_PARSE_LIMIT {
        tokio::task::spawn_blocking(move || {
            parse_meta(&target, &mapping, resolve.as_deref(), taken_at)
        })
        .await
        .map_err(|e| EsError::Invalid(format!("parse task failed: {e}")))?
    } else {
        parse_meta(&target, &mapping, resolve.as_deref(), taken_at)
    }
}

// ---- the window: query building ----

/// A validated window request: the search body and what the answer is read with.
#[derive(Debug)]
pub struct WindowPlan {
    pub body: Bytes,
    /// The top-level fields asked for (pseudo columns not included).
    pub columns: Vec<String>,
    pub offset: u32,
    pub limit: u32,
}

/// The `bool.filter` entry for the search box.
pub fn search_clause(q: &str, mode: DocSearchMode) -> Result<Value, DocsError> {
    let q = q.trim();
    if q.chars().count() > MAX_QUERY_CHARS {
        return bad(format!(
            "the search text is longer than {MAX_QUERY_CHARS} characters"
        ));
    }
    if q.is_empty() {
        return Ok(json!({"match_all": {}}));
    }
    Ok(match mode {
        DocSearchMode::Simple => json!({"simple_query_string": {
            "query": q,
            "lenient": true,
            "default_operator": "and",
            "analyze_wildcard": false,
            "flags": "AND|OR|NOT|PHRASE|PREFIX|WHITESPACE|ESCAPE",
        }}),
        DocSearchMode::QueryString => json!({"query_string": {
            "query": q,
            "lenient": true,
            "allow_leading_wildcard": false,
            "analyze_wildcard": false,
            "default_operator": "and",
            "max_determinized_states": 10000,
        }}),
        DocSearchMode::Id => {
            let ids: Vec<&str> = q
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .collect();
            if ids.is_empty() {
                return bad("enter at least one document id");
            }
            if ids.len() > MAX_IDS {
                return bad(format!("at most {MAX_IDS} ids can be searched at once"));
            }
            json!({"ids": {"values": ids}})
        }
    })
}

/// The sort clause: `[{field: {order, missing, unmapped_type}}, "_doc"]`, or index order.
pub fn sort_clause(col: Option<(&ColInfo, bool)>) -> Value {
    let Some((info, desc)) = col else {
        return json!(["_doc"]);
    };
    let field = info
        .column
        .sort_field
        .as_deref()
        .unwrap_or(&info.column.name);
    let mut spec = json!({"order": if desc { "desc" } else { "asc" }, "missing": "_last"});
    if !info.sort_type.is_empty() {
        spec["unmapped_type"] = json!(info.sort_type);
    }
    json!([{ field: spec }, "_doc"])
}

fn short(s: &str) -> String {
    s.chars().take(64).collect()
}

/// Validates the query of a window against the target's columns and builds the search body.
pub fn plan_window(meta: &DocsMeta, q: &DocQuery) -> Result<WindowPlan, DocsError> {
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 || limit > MAX_LIMIT {
        return bad(format!("limit must be between 1 and {MAX_LIMIT}"));
    }
    if u64::from(offset) + u64::from(limit) > u64::from(MAX_RESULT_WINDOW) {
        return bad(
            "Only the first 10,000 documents of a search can be paged. Narrow the search or change the sort.",
        );
    }

    let columns: Vec<String> = match q.cols.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let names: Vec<String> = raw.split(',').map(|s| s.trim().to_owned()).collect();
            if names.len() > MAX_COLS {
                return bad(format!("at most {MAX_COLS} columns can be requested"));
            }
            for name in &names {
                if meta.col(name).is_none() {
                    return bad(format!("unknown column {:?}", short(name)));
                }
            }
            names
        }
        None => meta
            .cols
            .iter()
            .filter(|c| c.column.default_visible)
            .map(|c| c.column.name.clone())
            .collect(),
    };
    let columns: Vec<String> = columns
        .into_iter()
        .filter(|n| n != "_id" && n != "_index")
        .collect();

    let desc = match q.dir.as_deref() {
        None | Some("asc") => false,
        Some("desc") => true,
        Some(_) => return bad("dir must be asc or desc"),
    };
    let sort = match q.sort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(name) => {
            let info = meta
                .cols
                .iter()
                .find(|c| c.column.name == name || c.column.sort_field.as_deref() == Some(name))
                .ok_or_else(|| DocsError::Bad(format!("unknown sort column {:?}", short(name))))?;
            if !info.column.sortable {
                return bad(format!(
                    "the column {:?} cannot be sorted: {}",
                    short(name),
                    info.column
                        .unsortable_reason
                        .as_deref()
                        .unwrap_or("not sortable")
                ));
            }
            Some((info, desc))
        }
    };

    let clause = search_clause(q.q.as_deref().unwrap_or(""), q.mode.unwrap_or_default())?;
    let source = if columns.is_empty() {
        json!(false)
    } else {
        json!({"includes": columns})
    };
    let body = json!({
        "from": offset,
        "size": limit,
        "timeout": "10s",
        "track_total_hits": MAX_RESULT_WINDOW + 1,
        "track_scores": false,
        "seq_no_primary_term": true,
        "version": false,
        "_source": source,
        "query": {"bool": {"filter": [clause]}},
        "sort": sort_clause(sort),
    });
    Ok(WindowPlan {
        body: Bytes::from(serde_json::to_vec(&body).map_err(|e| EsError::Invalid(e.to_string()))?),
        columns,
        offset,
        limit,
    })
}

// ---- the window: parsing and cutting ----

/// Cuts a value for a list: a long string to its prefix, a big array or object to `null`.
/// Returns whether it was cut.
pub fn cut_value(v: Value) -> (Value, bool) {
    match v {
        Value::String(s) if s.chars().nth(CUT_STRING_CHARS).is_some() => (
            Value::String(s.chars().take(CUT_STRING_CHARS).collect()),
            true,
        ),
        Value::Array(_) | Value::Object(_) => {
            let size = serde_json::to_vec(&v).map_or(usize::MAX, |b| b.len());
            if size > CUT_STRUCT_BYTES {
                (Value::Null, true)
            } else {
                (v, false)
            }
        }
        v => (v, false),
    }
}

/// Reads a `_search` answer into a window. Pure CPU: run it on the blocking pool for a big answer.
pub fn parse_window(
    bytes: &[u8],
    columns: &[String],
    offset: u32,
    limit: u32,
    taken_at: i64,
) -> Result<DocWindow, EsError> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let total = v
        .pointer("/hits/total/value")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let relation = v
        .pointer("/hits/total/relation")
        .and_then(Value::as_str)
        .unwrap_or("eq")
        .to_owned();
    let hits = v
        .pointer("/hits/hits")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut rows = Vec::with_capacity(hits.len());
    for hit in hits {
        let mut fields = Map::new();
        let mut truncated = Vec::new();
        if let Some(src) = hit.get("_source").and_then(Value::as_object) {
            for name in columns {
                if let Some(value) = src.get(name) {
                    let (value, cut) = cut_value(value.clone());
                    if cut {
                        truncated.push(name.clone());
                    }
                    fields.insert(name.clone(), value);
                }
            }
        }
        rows.push(DocRow {
            index: hit
                .get("_index")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            id: hit
                .get("_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            seq_no: hit.get("_seq_no").and_then(Value::as_i64).unwrap_or(0),
            primary_term: hit
                .get("_primary_term")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            routing: hit
                .get("_routing")
                .and_then(Value::as_str)
                .map(str::to_owned),
            fields: Value::Object(fields),
            truncated,
        });
    }
    let reachable =
        u32::try_from(total.min(u64::from(MAX_RESULT_WINDOW))).unwrap_or(MAX_RESULT_WINDOW);
    Ok(DocWindow {
        taken_at,
        total,
        total_relation: relation,
        offset,
        limit,
        reachable,
        took_ms: u32::try_from(v.get("took").and_then(Value::as_u64).unwrap_or(0))
            .unwrap_or(u32::MAX),
        timed_out: v.get("timed_out").and_then(Value::as_bool).unwrap_or(false),
        shards_failed: u32::try_from(
            v.pointer("/_shards/failed")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )
        .unwrap_or(u32::MAX),
        rows,
    })
}

/// Runs the planned search and reads the answer (on the blocking pool when it is big).
pub async fn fetch_window(
    client: &EsClient,
    auth: &BasicAuth,
    target: &str,
    plan: WindowPlan,
) -> Result<DocWindow, EsError> {
    let path = format!("/{}/_search?request_cache=false", target_path(target));
    let bytes = client
        .send_write(
            auth,
            WriteMethod::Post,
            &path,
            Some(plan.body),
            SEARCH_TIMEOUT,
        )
        .await?;
    let taken_at = now_ms();
    let WindowPlan {
        columns,
        offset,
        limit,
        ..
    } = plan;
    if bytes.len() > INLINE_PARSE_LIMIT {
        tokio::task::spawn_blocking(move || parse_window(&bytes, &columns, offset, limit, taken_at))
            .await
            .map_err(|e| EsError::Invalid(format!("parse task failed: {e}")))?
    } else {
        parse_window(&bytes, &columns, offset, limit, taken_at)
    }
}

// ---- one document ----

/// True when the raw JSON holds a number token that cannot round-trip through an f64: an integer
/// beyond 2^53 in magnitude, a decimal with more than 15 significant digits, or an exponent
/// outside the range of an f64. The bytes are scanned before any parsing (serde_json would
/// already have rounded them). Strings are skipped.
pub fn raw_has_lossy_number(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                while i < bytes.len()
                    && matches!(bytes[i], b'-' | b'+' | b'.' | b'0'..=b'9' | b'e' | b'E')
                {
                    i += 1;
                }
                if lossy_token(&bytes[start..i]) {
                    return true;
                }
            }
            _ => i += 1,
        }
    }
    false
}

fn lossy_token(tok: &[u8]) -> bool {
    let tok = tok.strip_prefix(b"-").unwrap_or(tok);
    let (mantissa, exp) = match tok.iter().position(|b| matches!(b, b'e' | b'E')) {
        Some(p) => (&tok[..p], Some(&tok[p + 1..])),
        None => (tok, None),
    };
    let is_decimal = exp.is_some() || mantissa.contains(&b'.');
    let digits: Vec<u8> = mantissa
        .iter()
        .copied()
        .filter(u8::is_ascii_digit)
        .skip_while(|d| *d == b'0')
        .collect();
    if !is_decimal {
        return digits.len() > 16
            || (digits.len() == 16 && digits.as_slice() > MAX_SAFE_INT_DIGITS.as_bytes());
    }
    let significant = digits.iter().rposition(|d| *d != b'0').map_or(0, |p| p + 1);
    if significant > 15 {
        return true;
    }
    exp.is_some_and(|e| {
        std::str::from_utf8(e)
            .ok()
            .and_then(|e| e.parse::<i32>().ok())
            .is_none_or(|e| e.abs() > 300)
    })
}

/// Said when the mapping could not be read: editing fails closed.
pub const MAPPING_UNCHECKED: &str = "could not check the mapping, editing is off";

/// The reason editing would lose data, from `{"<index>": {"mappings": {"_source": ...}}}` (the
/// answer of several indices, an alias, is checked index by index). A body that cannot be read
/// blocks editing too.
pub fn edit_blocked_reason(mapping: &[u8]) -> Option<String> {
    let Ok(v) = serde_json::from_slice::<Value>(mapping) else {
        return Some(MAPPING_UNCHECKED.to_owned());
    };
    let Some(indices) = v.as_object() else {
        return Some(MAPPING_UNCHECKED.to_owned());
    };
    indices
        .values()
        .filter_map(|m| m.pointer("/mappings/_source"))
        .find_map(source_blocked_reason)
}

fn source_blocked_reason(source: &Value) -> Option<String> {
    if source.get("enabled") == Some(&Value::Bool(false)) {
        return Some(
            "The index does not store _source, so a replaced document would be empty.".to_owned(),
        );
    }
    if source.get("mode").and_then(Value::as_str) == Some("synthetic") {
        return Some(
            "The index reconstructs _source (synthetic _source), so a saved document would not be stored as written."
                .to_owned(),
        );
    }
    let listed = |key: &str| {
        source
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
    };
    (listed("excludes") || listed("includes")).then(|| {
        "The mapping includes or excludes fields of _source, so saving would drop them.".to_owned()
    })
}

/// Reads a `GET _doc` answer. Pure CPU.
pub fn parse_detail(bytes: &[u8], edit_blocked: Option<String>) -> Result<DocDetail, DocsError> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    if v.get("found") == Some(&Value::Bool(false)) {
        return Err(DocsError::Gone(
            "The document does not exist (it may have been deleted).".to_owned(),
        ));
    }
    let source = v.get("_source").cloned().unwrap_or(Value::Null);
    let source_bytes = serde_json::to_vec(&source).map_or(0, |b| b.len() as u64);
    if source_bytes > MAX_DOC_BYTES as u64 {
        return Err(too_large_read(source_bytes as usize));
    }
    Ok(DocDetail {
        index: text(&v, "_index"),
        id: text(&v, "_id"),
        seq_no: v.get("_seq_no").and_then(Value::as_i64).unwrap_or(0),
        primary_term: v.get("_primary_term").and_then(Value::as_i64).unwrap_or(0),
        version: v.get("_version").and_then(Value::as_i64).unwrap_or(0),
        routing: v.get("_routing").and_then(Value::as_str).map(str::to_owned),
        lossy_numbers: raw_has_lossy_number(bytes),
        source,
        source_bytes,
        edit_blocked,
    })
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// A document id of a path or a body: 1 to 512 bytes, no control characters, and not `.` or `..`
/// (a dot segment would change the meaning of the URL).
pub fn validate_id(id: &str) -> Result<(), DocsError> {
    if id.is_empty() || id.len() > 512 || id.chars().any(char::is_control) {
        return bad("invalid document id: 1 to 512 bytes without control characters");
    }
    if id == "." || id == ".." {
        return bad("invalid document id: must not be . or ..");
    }
    Ok(())
}

/// The id of an insert: as typed, never trimmed. Leading or trailing whitespace is refused (it is
/// almost always a paste accident and invisible in the list).
fn validate_new_id(id: &str) -> Result<(), DocsError> {
    if id.trim() != id {
        return bad("invalid document id: leading or trailing whitespace is not allowed");
    }
    validate_id(id)
}

fn validate_routing(routing: &str) -> Result<(), DocsError> {
    if routing.is_empty() || routing.len() > 512 || routing.chars().any(char::is_control) {
        return bad("invalid routing: 1 to 512 bytes without control characters");
    }
    Ok(())
}

fn routing_param(routing: Option<&str>) -> String {
    routing.map_or_else(String::new, |r| format!("&routing={}", path_segment(r)))
}

/// `GET {index}/_doc/{id}` with the edit check of the mapping, concurrently.
pub async fn fetch_detail(
    client: &EsClient,
    auth: &BasicAuth,
    index: &str,
    id: &str,
    routing: Option<&str>,
) -> Result<DocDetail, DocsError> {
    validate_index_name(index)?;
    validate_id(id)?;
    if let Some(r) = routing {
        validate_routing(r)?;
    }
    let idx = path_segment(index);
    let doc_path = format!(
        "/{idx}/_doc/{}{}",
        path_segment(id),
        routing_param(routing).replacen('&', "?", 1)
    );
    let mapping_path = format!("/{idx}/_mapping?filter_path=*.mappings._source");
    let (doc, mapping) = tokio::join!(
        client.get_bytes(auth, &doc_path),
        client.get_bytes(auth, &mapping_path)
    );
    let doc = match doc {
        Ok(b) => b,
        Err(EsError::NotFound(f)) if f.kind.is_none() => {
            return Err(DocsError::Gone(
                "The document does not exist (it may have been deleted).".to_owned(),
            ));
        }
        Err(e) => return Err(e.into()),
    };
    let blocked = match mapping {
        Ok(m) => edit_blocked_reason(&m),
        Err(_) => Some(MAPPING_UNCHECKED.to_owned()),
    };
    if doc.len() > INLINE_PARSE_LIMIT {
        tokio::task::spawn_blocking(move || parse_detail(&doc, blocked))
            .await
            .map_err(|e| EsError::Invalid(format!("parse task failed: {e}")))?
    } else {
        parse_detail(&doc, blocked)
    }
}

/// The server side of the edit guard, run before every replace: the mapping must be readable and
/// must not drop or rebuild `_source`, and the stored document must not hold a number a browser
/// would have rounded (the user may have bypassed the disabled editor). Fails closed: a mapping
/// that cannot be read refuses the replace. A missing document is [`DocsError::Gone`].
pub async fn ensure_editable(
    client: &EsClient,
    auth: &BasicAuth,
    index: &str,
    id: &str,
    routing: Option<&str>,
) -> Result<(), DocsError> {
    let idx = path_segment(index);
    let doc_path = format!(
        "/{idx}/_doc/{}{}",
        path_segment(id),
        routing_param(routing).replacen('&', "?", 1)
    );
    let mapping_path = format!("/{idx}/_mapping?filter_path=*.mappings._source");
    let (doc, mapping) = tokio::join!(
        client.get_bytes(auth, &doc_path),
        client.get_bytes(auth, &mapping_path)
    );
    let doc = match doc {
        Ok(b) => b,
        Err(EsError::NotFound(f)) if f.kind.is_none() => {
            return Err(DocsError::Gone(
                "The document does not exist (it may have been deleted).".to_owned(),
            ));
        }
        Err(e) => return Err(e.into()),
    };
    let reason = match mapping {
        Ok(m) => edit_blocked_reason(&m),
        Err(_) => Some(MAPPING_UNCHECKED.to_owned()),
    };
    if let Some(reason) = reason {
        return Err(DocsError::EditBlocked(reason));
    }
    let lossy = if doc.len() > INLINE_PARSE_LIMIT {
        tokio::task::spawn_blocking(move || raw_has_lossy_number(&doc))
            .await
            .map_err(|e| EsError::Invalid(format!("scan task failed: {e}")))?
    } else {
        raw_has_lossy_number(&doc)
    };
    if lossy {
        return Err(DocsError::EditBlocked(LOSSY_NUMBERS.to_owned()));
    }
    Ok(())
}

/// Said when the stored document holds a number that would be rounded by a browser.
pub const LOSSY_NUMBERS: &str = "The document holds a number a browser cannot keep exactly (an integer beyond 2^53 or a decimal with more than 15 digits), so editing is off. Use the REST console.";

fn too_large_read(n: usize) -> DocsError {
    DocsError::TooLarge(format!(
        "The document is {n} bytes; the explorer opens documents up to 1 MiB. Use the REST console."
    ))
}

// ---- writes ----

/// A write that passed [`validate_write`].
#[derive(Debug, Clone)]
pub struct ValidWrite {
    pub op: DocWriteOp,
    pub index: String,
    pub id: Option<String>,
    pub source: Option<Value>,
    pub if_seq_no: Option<i64>,
    pub if_primary_term: Option<i64>,
    pub routing: Option<String>,
    pub refresh: DocRefresh,
}

/// Validates a write: the confirmation first (nothing else is looked at without it), then the
/// index, the id, the routing, the concurrency tokens, and the source (a JSON object of at most
/// 1 MiB). `path_id` is the id of the path (edit and delete).
pub fn validate_write(
    op: DocWriteOp,
    path_id: Option<&str>,
    req: DocWriteRequest,
) -> Result<ValidWrite, DocsError> {
    if !req.confirmed {
        return Err(DocsError::ConfirmationRequired);
    }
    validate_index_name(&req.index)?;
    let id = match op {
        DocWriteOp::Create => req.id,
        DocWriteOp::Update | DocWriteOp::Delete => Some(path_id.unwrap_or_default().to_owned()),
    };
    if let Some(id) = &id {
        if op == DocWriteOp::Create {
            validate_new_id(id)?;
        } else {
            validate_id(id)?;
        }
    }
    if op == DocWriteOp::Delete && req.confirm_id.as_deref() != id.as_deref() {
        return Err(DocsError::ConfirmIdMismatch);
    }
    if let Some(r) = &req.routing {
        validate_routing(r)?;
    }
    let source = match op {
        DocWriteOp::Delete => None,
        DocWriteOp::Create | DocWriteOp::Update => {
            let Some(source) = req.source else {
                return bad("source is required");
            };
            if !source.is_object() {
                return bad("source must be a JSON object");
            }
            let size = serde_json::to_vec(&source).map_or(0, |b| b.len());
            if size > MAX_DOC_BYTES {
                return Err(DocsError::TooLarge(format!(
                    "The document is {size} bytes; the explorer writes documents up to 1 MiB. Use the REST console."
                )));
            }
            Some(source)
        }
    };
    let (if_seq_no, if_primary_term) = match op {
        DocWriteOp::Create => (None, None),
        DocWriteOp::Update | DocWriteOp::Delete => {
            let (Some(seq), Some(term)) = (req.if_seq_no, req.if_primary_term) else {
                return bad("if_seq_no and if_primary_term are required");
            };
            if seq < 0 || term < 0 {
                return bad("if_seq_no and if_primary_term must not be negative");
            }
            (Some(seq), Some(term))
        }
    };
    Ok(ValidWrite {
        op,
        index: req.index,
        id,
        source,
        if_seq_no,
        if_primary_term,
        routing: req.routing,
        refresh: req.refresh.unwrap_or_default(),
    })
}

/// The method, path, and body of a validated write.
pub fn write_call(w: &ValidWrite) -> Result<(WriteMethod, String, Option<Bytes>), EsError> {
    let idx = path_segment(&w.index);
    let refresh = match w.refresh {
        DocRefresh::WaitFor => "wait_for",
        DocRefresh::None => "false",
    };
    let routing = routing_param(w.routing.as_deref());
    let id = w.id.as_deref().map(path_segment).unwrap_or_default();
    let tokens = format!(
        "if_seq_no={}&if_primary_term={}",
        w.if_seq_no.unwrap_or(0),
        w.if_primary_term.unwrap_or(0)
    );
    let body = |s: &Option<Value>| -> Result<Option<Bytes>, EsError> {
        s.as_ref()
            .map(|v| {
                serde_json::to_vec(v)
                    .map(Bytes::from)
                    .map_err(|e| EsError::Invalid(e.to_string()))
            })
            .transpose()
    };
    Ok(match w.op {
        DocWriteOp::Create if w.id.is_some() => (
            WriteMethod::Put,
            format!("/{idx}/_create/{id}?refresh={refresh}{routing}"),
            body(&w.source)?,
        ),
        DocWriteOp::Create => (
            WriteMethod::Post,
            format!("/{idx}/_doc?op_type=create&refresh={refresh}{routing}"),
            body(&w.source)?,
        ),
        DocWriteOp::Update => (
            WriteMethod::Put,
            format!("/{idx}/_doc/{id}?{tokens}&refresh={refresh}{routing}"),
            body(&w.source)?,
        ),
        DocWriteOp::Delete => (
            WriteMethod::Delete,
            format!("/{idx}/_doc/{id}?{tokens}&refresh={refresh}{routing}"),
            None,
        ),
    })
}

/// Sends the write and reads Elasticsearch's answer.
pub async fn execute_write(
    client: &EsClient,
    auth: &BasicAuth,
    w: &ValidWrite,
) -> Result<DocWriteResult, DocsError> {
    let (method, path, body) = write_call(w)?;
    let out = match client
        .send_write(auth, method, &path, body, WRITE_TIMEOUT)
        .await
    {
        Ok(out) => out,
        Err(EsError::NotFound(f)) if f.kind.is_none() && w.op != DocWriteOp::Create => {
            return Err(DocsError::Gone(
                "The document does not exist (it may have been deleted).".to_owned(),
            ));
        }
        Err(e) => return Err(e.into()),
    };
    let v: Value = serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))?;
    let shards = |key: &str| {
        u32::try_from(
            v.pointer(&format!("/_shards/{key}"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )
        .unwrap_or(u32::MAX)
    };
    Ok(DocWriteResult {
        op: w.op,
        index: text(&v, "_index"),
        id: text(&v, "_id"),
        result: text(&v, "result"),
        version: v.get("_version").and_then(Value::as_i64).unwrap_or(0),
        seq_no: v.get("_seq_no").and_then(Value::as_i64).unwrap_or(0),
        primary_term: v.get("_primary_term").and_then(Value::as_i64).unwrap_or(0),
        refreshed: w.refresh == DocRefresh::WaitFor,
        shards_successful: shards("successful"),
        shards_failed: shards("failed"),
    })
}

/// The text after `marker` up to the closing bracket: `current version [7]` gives `7`.
fn bracketed<'a>(text: &'a str, marker: &str) -> Option<&'a str> {
    let rest = &text[text.find(marker)? + marker.len()..];
    let rest = rest.strip_prefix(" [")?;
    Some(&rest[..rest.find(']')?])
}

/// The sentence for a 409 of a write.
pub fn conflict_message(f: &EsFailure, op: DocWriteOp) -> String {
    if op == DocWriteOp::Create {
        return "A document with this id already exists in the index; nothing was overwritten."
            .to_owned();
    }
    let reason = f.reason.as_deref().unwrap_or("");
    if reason.contains("no document was found") {
        return "The document no longer exists (it was deleted by someone else); nothing was changed."
            .to_owned();
    }
    let now = bracketed(reason, "current version")
        .map(|n| format!(" (now version {n})"))
        .or_else(|| {
            bracketed(reason, "current document has seqNo")
                .map(|n| format!(" (now at sequence number {n})"))
        })
        .unwrap_or_default();
    let tail = if op == DocWriteOp::Delete {
        "the document was not deleted."
    } else {
        "your edit was not saved."
    };
    format!(
        "The document was changed by someone else after you opened it{now}. Reload it to see the current version; {tail}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta_of(mapping: Value, resolve: Option<Value>, target: &str) -> DocsMeta {
        parse_meta(
            target,
            &serde_json::to_vec(&mapping).unwrap(),
            resolve.map(|r| serde_json::to_vec(&r).unwrap()).as_deref(),
            1,
        )
        .unwrap()
    }

    fn sample() -> DocsMeta {
        // Raw text: a `json!` map would sort the fields and hide the order of the mapping.
        let mapping = br#"{"logs": {"mappings": {"properties": {
            "title": {"type": "text", "fields": {"keyword": {"type": "keyword"}}},
            "body": {"type": "text"},
            "count": {"type": "long"},
            "raw": {"type": "keyword", "doc_values": false},
            "meta": {"properties": {"a": {"type": "keyword"}}},
            "when": {"type": "date"},
            "loc": {"type": "geo_point"}
        }}}}"#;
        parse_meta("logs", mapping, None, 1).unwrap()
    }

    fn col<'a>(m: &'a DocsMeta, name: &str) -> &'a DocColumn {
        &m.cols
            .iter()
            .find(|c| c.column.name == name)
            .unwrap()
            .column
    }

    #[test]
    fn typing_and_sort_rules() {
        let m = sample();
        let c = col(&m, "title");
        assert!(c.sortable);
        assert_eq!(c.sort_field.as_deref(), Some("title.keyword"));
        assert_eq!(col(&m, "body").unsortable, Some(DocUnsortable::Text));
        assert!(col(&m, "count").sortable);
        assert_eq!(col(&m, "raw").unsortable, Some(DocUnsortable::NoDocValues));
        assert_eq!(col(&m, "meta").kind, "object");
        assert_eq!(col(&m, "meta").unsortable, Some(DocUnsortable::Structured));
        assert!(col(&m, "when").sortable);
        assert_eq!(col(&m, "loc").unsortable, Some(DocUnsortable::Structured));
        let id = col(&m, "_id");
        assert_eq!(id.unsortable, Some(DocUnsortable::Id));
        assert!(id.unsortable_reason.is_some());
        // `_id` first, no `_index` for one index, order of the mapping kept (not alphabetical).
        let names: Vec<_> = m.cols.iter().map(|c| c.column.name.as_str()).collect();
        assert_eq!(&names[..4], ["_id", "title", "body", "count"]);
        assert!(!names.contains(&"_index"));
        assert_eq!(
            m.cols.iter().filter(|c| c.column.default_visible).count(),
            8
        );
        assert!(m.cols[0].column.default_visible);
    }

    #[test]
    fn several_indices_union_and_mixed_types() {
        let m = meta_of(
            json!({
                "a": {"mappings": {"properties": {"x": {"type": "long"}, "y": {"type": "keyword"}}}},
                "b": {"mappings": {"properties": {"x": {"type": "keyword"}, "z": {"type": "text"}}}},
            }),
            None,
            "*",
        );
        assert_eq!(m.indices_total, 2);
        let names: Vec<_> = m.cols.iter().map(|c| c.column.name.as_str()).collect();
        assert_eq!(names, ["_id", "_index", "x", "y", "z"]);
        assert!(col(&m, "_index").sortable);
        let x = col(&m, "x");
        assert_eq!(x.kind, "mixed");
        assert_eq!(x.unsortable, Some(DocUnsortable::MixedTypes));
        assert_eq!(m.insert_target, None);
    }

    #[test]
    fn columns_are_capped_and_counted() {
        let mut props = Map::new();
        for i in 0..250 {
            props.insert(format!("f{i:03}"), json!({"type": "keyword"}));
        }
        let m = meta_of(
            json!({"big": {"mappings": {"properties": props}}}),
            None,
            "big",
        );
        assert_eq!(m.fields_total, 250);
        assert!(m.truncated);
        assert_eq!(m.cols.len(), MAX_COLUMNS + 1);
    }

    #[test]
    fn insert_target_per_kind() {
        let mapping = json!({"logs": {"mappings": {"properties": {}}}});
        let resolve = json!({"indices": [{"name": "logs"}], "aliases": [], "data_streams": []});
        assert_eq!(
            meta_of(mapping.clone(), Some(resolve), "logs")
                .insert_target
                .as_deref(),
            Some("logs")
        );
        let one = json!({"indices": [], "aliases": [{"name": "al", "indices": ["logs"]}], "data_streams": []});
        assert_eq!(
            meta_of(mapping.clone(), Some(one), "al")
                .insert_target
                .as_deref(),
            Some("logs")
        );
        let two = json!({"indices": [], "aliases": [{"name": "al", "indices": ["a", "b"]}], "data_streams": []});
        assert_eq!(
            meta_of(mapping.clone(), Some(two), "al").insert_target,
            None
        );
        let ds = json!({"indices": [], "aliases": [], "data_streams": [{"name": "ds", "backing_indices": ["x"]}]});
        assert_eq!(
            meta_of(mapping.clone(), Some(ds), "ds")
                .insert_target
                .as_deref(),
            Some("ds")
        );
        assert_eq!(meta_of(mapping.clone(), None, "log*").insert_target, None);
        // Without a resolve answer an exact name that is the only mapped index is the index.
        assert_eq!(
            meta_of(mapping, None, "logs").insert_target.as_deref(),
            Some("logs")
        );
    }

    #[test]
    fn target_validation_and_encoding() {
        assert!(validate_target("logs-*,-logs-old").is_ok());
        for bad in ["", "_all", "a b", "a/b", "a?b", "a\u{0}b"] {
            assert!(validate_target(bad).is_err(), "{bad:?}");
        }
        assert_eq!(target_path("logs-*,a b"), "logs-*,a%20b");
    }

    fn q(f: impl FnOnce(&mut DocQuery)) -> DocQuery {
        let mut q = DocQuery::default();
        f(&mut q);
        q
    }

    fn body(plan: &WindowPlan) -> Value {
        serde_json::from_slice(&plan.body).unwrap()
    }

    #[test]
    fn simple_window_body() {
        let m = sample();
        let plan = plan_window(&m, &DocQuery::default()).unwrap();
        let b = body(&plan);
        assert_eq!(b["from"], 0);
        assert_eq!(b["size"], 50);
        assert_eq!(b["track_total_hits"], 10001);
        assert_eq!(b["timeout"], "10s");
        assert_eq!(b["seq_no_primary_term"], true);
        assert_eq!(b["sort"], json!(["_doc"]));
        assert_eq!(b["query"]["bool"]["filter"][0], json!({"match_all": {}}));
        // `_id` is not a `_source` field.
        assert!(!plan.columns.contains(&"_id".to_owned()));
        assert_eq!(b["_source"]["includes"].as_array().unwrap().len(), 7);
    }

    #[test]
    fn sort_clause_rules() {
        let m = sample();
        let plan = plan_window(
            &m,
            &q(|q| {
                q.sort = Some("title.keyword".into());
                q.dir = Some("desc".into());
            }),
        )
        .unwrap();
        assert_eq!(
            body(&plan)["sort"],
            json!([{"title.keyword": {"order": "desc", "missing": "_last", "unmapped_type": "keyword"}}, "_doc"])
        );
        // The column name sorts through its sort field too.
        let by_name = plan_window(&m, &q(|q| q.sort = Some("title".into()))).unwrap();
        assert!(body(&by_name)["sort"][0].get("title.keyword").is_some());
        let num = plan_window(&m, &q(|q| q.sort = Some("count".into()))).unwrap();
        assert_eq!(body(&num)["sort"][0]["count"]["unmapped_type"], "long");
        for (sort, why) in [
            ("body", "cannot be sorted"),
            ("_id", "_id"),
            ("nope", "unknown"),
        ] {
            let e = plan_window(&m, &q(|q| q.sort = Some(sort.into()))).unwrap_err();
            assert!(e.to_string().contains(why), "{sort}: {e}");
        }
        assert!(plan_window(&m, &q(|q| q.dir = Some("up".into()))).is_err());
    }

    #[test]
    fn paging_limits() {
        let m = sample();
        assert!(
            plan_window(
                &m,
                &q(|q| {
                    q.offset = Some(9800);
                    q.limit = Some(200)
                })
            )
            .is_ok()
        );
        let e = plan_window(
            &m,
            &q(|q| {
                q.offset = Some(9801);
                q.limit = Some(200)
            }),
        )
        .unwrap_err();
        assert!(e.to_string().starts_with("Only the first 10,000"));
        assert!(plan_window(&m, &q(|q| q.limit = Some(201))).is_err());
        assert!(plan_window(&m, &q(|q| q.limit = Some(0))).is_err());
    }

    #[test]
    fn cols_are_checked() {
        let m = sample();
        let plan = plan_window(&m, &q(|q| q.cols = Some("_id, count ,title".into()))).unwrap();
        assert_eq!(plan.columns, ["count", "title"]);
        assert!(plan_window(&m, &q(|q| q.cols = Some("count,ghost".into()))).is_err());
        let many = (0..31).map(|_| "count").collect::<Vec<_>>().join(",");
        assert!(plan_window(&m, &q(|q| q.cols = Some(many))).is_err());
        let only_id = plan_window(&m, &q(|q| q.cols = Some("_id".into()))).unwrap();
        assert_eq!(body(&only_id)["_source"], json!(false));
    }

    #[test]
    fn search_modes() {
        let s = search_clause("  hello world ", DocSearchMode::Simple).unwrap();
        let inner = &s["simple_query_string"];
        assert_eq!(inner["query"], "hello world");
        assert_eq!(inner["lenient"], true);
        assert_eq!(inner["default_operator"], "and");
        assert_eq!(inner["flags"], "AND|OR|NOT|PHRASE|PREFIX|WHITESPACE|ESCAPE");
        let qs = search_clause("a:1 AND b", DocSearchMode::QueryString).unwrap();
        assert_eq!(qs["query_string"]["allow_leading_wildcard"], false);
        assert_eq!(qs["query_string"]["max_determinized_states"], 10000);
        let ids = search_clause("a, b\tc,,d", DocSearchMode::Id).unwrap();
        assert_eq!(ids, json!({"ids": {"values": ["a", "b", "c", "d"]}}));
        assert!(search_clause(", ,", DocSearchMode::Id).is_err());
        let many = (0..101)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        assert!(search_clause(&many, DocSearchMode::Id).is_err());
        assert_eq!(
            search_clause("  ", DocSearchMode::Simple).unwrap(),
            json!({"match_all": {}})
        );
        assert!(search_clause(&"x".repeat(1025), DocSearchMode::Simple).is_err());
        assert!(search_clause(&"x".repeat(1024), DocSearchMode::Simple).is_ok());
        // The text is a query value, never part of a path or template.
        let tricky = search_clause("\"} OR {\"", DocSearchMode::Simple).unwrap();
        assert_eq!(tricky["simple_query_string"]["query"], "\"} OR {\"");
    }

    #[test]
    fn window_parsing_and_cutting() {
        let long = "é".repeat(1500);
        let big: Vec<i32> = (0..1000).collect();
        let answer = json!({
            "took": 3, "timed_out": true, "_shards": {"failed": 2},
            "hits": {"total": {"value": 10001, "relation": "gte"}, "hits": [
                {"_index": "i", "_id": "1", "_seq_no": 4, "_primary_term": 2, "_routing": "r",
                 "_source": {"a": long, "b": big, "c": [1, 2], "d": 5, "other": 1}},
                {"_index": "i", "_id": "2", "_seq_no": 5, "_primary_term": 2},
            ]},
        });
        let cols = ["a", "b", "c", "d", "missing"].map(String::from);
        let w = parse_window(&serde_json::to_vec(&answer).unwrap(), &cols, 10, 50, 9).unwrap();
        assert_eq!(w.total, 10001);
        assert_eq!(w.total_relation, "gte");
        assert_eq!(w.reachable, 10000);
        assert!(w.timed_out);
        assert_eq!(w.shards_failed, 2);
        assert_eq!(w.rows.len(), 2);
        let r = &w.rows[0];
        assert_eq!((r.seq_no, r.primary_term), (4, 2));
        assert_eq!(r.routing.as_deref(), Some("r"));
        assert_eq!(r.fields["a"].as_str().unwrap().chars().count(), 1000);
        assert_eq!(r.fields["b"], Value::Null);
        assert_eq!(r.fields["c"], json!([1, 2]));
        assert_eq!(r.fields["d"], 5);
        assert!(r.fields.get("other").is_none() && r.fields.get("missing").is_none());
        assert_eq!(r.truncated, ["a", "b"]);
        assert!(w.rows[1].fields.as_object().unwrap().is_empty());
    }

    #[test]
    fn cut_boundaries() {
        assert!(!cut_value(json!("x".repeat(1000))).1);
        assert!(cut_value(json!("x".repeat(1001))).1);
    }

    #[test]
    fn detail_parsing() {
        let doc = json!({"_index": "i", "_id": "1", "_version": 3, "_seq_no": 7, "_primary_term": 1,
            "_routing": "r", "found": true,
            "_source": {"n": 9007199254740993_u64, "s": "x"}});
        let d = parse_detail(&serde_json::to_vec(&doc).unwrap(), None).unwrap();
        assert_eq!((d.version, d.seq_no, d.primary_term), (3, 7, 1));
        assert!(d.lossy_numbers);
        assert_eq!(d.routing.as_deref(), Some("r"));
        assert!(d.source_bytes > 0);
        let safe = parse_detail(
            br#"{"_id":"1","_index":"i","_source":{"n":9007199254740992}}"#,
            None,
        )
        .unwrap();
        assert!(!safe.lossy_numbers);
        let neg = parse_detail(
            br#"{"_id":"1","_index":"i","_source":{"a":[{"n":-9007199254740993}]}}"#,
            None,
        )
        .unwrap();
        assert!(neg.lossy_numbers);
        assert!(matches!(
            parse_detail(br#"{"_id":"1","found":false}"#, None),
            Err(DocsError::Gone(_))
        ));
    }

    #[test]
    fn lossy_numbers_are_found_in_the_raw_bytes() {
        let lossy = |s: &str| raw_has_lossy_number(s.as_bytes());
        // Beyond 2^53, beyond u64 and i64, negative.
        assert!(lossy(r#"{"n":9007199254740993}"#));
        assert!(lossy(r#"{"n":-9007199254740993}"#));
        assert!(lossy(r#"{"n":18446744073709551616}"#));
        assert!(lossy(r#"{"n":123456789012345678901234567890}"#));
        assert!(!lossy(r#"{"n":9007199254740992}"#));
        assert!(!lossy(r#"{"n":-9007199254740992}"#));
        // Decimals with more than 15 significant digits, with and without an exponent.
        assert!(lossy(r#"{"n":0.1234567890123456}"#));
        assert!(lossy(r#"{"n":3.14159265358979323846}"#));
        assert!(lossy(r#"{"n":1.2345678901234567e10}"#));
        assert!(!lossy(r#"{"n":0.123456789012345}"#));
        assert!(!lossy(r#"{"n":1.5,"m":-2.50,"k":1e5,"j":1.0}"#));
        assert!(!lossy(r#"{"n":100000000000000000000.0}"#));
        // An exponent outside the range of an f64.
        assert!(lossy(r#"{"n":1e999}"#));
        // Strings, escapes, and keys are skipped; numbers in arrays are not.
        assert!(!lossy(
            r#"{"s":"9007199254740993 \" 0.12345678901234567","9007199254740993":1}"#
        ));
        assert!(lossy(r#"{"a":[1,[2,9007199254740993]]}"#));
        assert!(!lossy(r#"{"a":"x\\","b":1}"#));
    }

    #[test]
    fn edit_blocked_from_the_mapping() {
        let off = br#"{"i":{"mappings":{"_source":{"enabled":false}}}}"#;
        assert!(edit_blocked_reason(off).unwrap().contains("does not store"));
        let ex = br#"{"i":{"mappings":{"_source":{"excludes":["big"]}}}}"#;
        assert!(edit_blocked_reason(ex).unwrap().contains("excludes"));
        assert_eq!(
            edit_blocked_reason(br#"{"i":{"mappings":{"_source":{"excludes":[]}}}}"#),
            None
        );
        assert_eq!(edit_blocked_reason(br#"{"i":{"mappings":{}}}"#), None);
        // Fail closed: a body that cannot be read blocks editing.
        assert_eq!(
            edit_blocked_reason(b"not json").as_deref(),
            Some(MAPPING_UNCHECKED)
        );
        let synth = br#"{"i":{"mappings":{"_source":{"mode":"synthetic"}}}}"#;
        assert!(edit_blocked_reason(synth).unwrap().contains("synthetic"));
        // An alias answers several indices: one of them is enough.
        let two = br#"{"a":{"mappings":{}},"b":{"mappings":{"_source":{"includes":["x"]}}}}"#;
        assert!(edit_blocked_reason(two).is_some());
    }

    fn req(f: impl FnOnce(&mut DocWriteRequest)) -> DocWriteRequest {
        let mut r = DocWriteRequest {
            index: "logs".into(),
            id: None,
            source: Some(json!({"a": 1})),
            if_seq_no: Some(3),
            if_primary_term: Some(1),
            routing: None,
            refresh: None,
            confirmed: true,
            confirm_id: None,
        };
        f(&mut r);
        r
    }

    #[test]
    fn write_validation() {
        // Confirmation comes first, before anything else is looked at.
        let e = validate_write(
            DocWriteOp::Create,
            None,
            req(|r| {
                r.confirmed = false;
                r.index = "*".into()
            }),
        );
        assert!(matches!(e, Err(DocsError::ConfirmationRequired)));
        // Insert.
        let w = validate_write(DocWriteOp::Create, None, req(|_| {})).unwrap();
        assert_eq!(w.id, None);
        assert_eq!(w.if_seq_no, None);
        // An id is never trimmed: whitespace around it, an empty id, and dot segments are refused.
        for bad in ["  ", " a", "a ", "", ".", ".."] {
            assert!(
                validate_write(
                    DocWriteOp::Create,
                    None,
                    req(|r| r.id = Some(bad.to_owned()))
                )
                .is_err(),
                "{bad:?}"
            );
        }
        for ok in ["a b", "a/b", "%2F", "..a", "a.."] {
            assert!(
                validate_write(
                    DocWriteOp::Create,
                    None,
                    req(|r| r.id = Some(ok.to_owned()))
                )
                .is_ok(),
                "{ok:?}"
            );
        }
        for bad in [".", ".."] {
            assert!(
                validate_write(DocWriteOp::Update, Some(bad), req(|_| {})).is_err(),
                "{bad:?}"
            );
            assert!(validate_id(bad).is_err());
        }
        assert!(validate_write(DocWriteOp::Create, None, req(|r| r.source = None)).is_err());
        assert!(
            validate_write(
                DocWriteOp::Create,
                None,
                req(|r| r.source = Some(json!([1])))
            )
            .is_err()
        );
        assert!(validate_write(DocWriteOp::Create, None, req(|r| r.index = "a*".into())).is_err());
        assert!(
            validate_write(
                DocWriteOp::Create,
                None,
                req(|r| r.id = Some("a\nb".into()))
            )
            .is_err()
        );
        assert!(
            validate_write(
                DocWriteOp::Create,
                None,
                req(|r| r.routing = Some("".into()))
            )
            .is_err()
        );
        // Edit and delete need the tokens and the path id.
        assert!(
            validate_write(DocWriteOp::Update, Some("1"), req(|r| r.if_seq_no = None)).is_err()
        );
        assert!(
            validate_write(
                DocWriteOp::Update,
                Some("1"),
                req(|r| r.if_primary_term = None)
            )
            .is_err()
        );
        assert!(
            validate_write(
                DocWriteOp::Delete,
                Some("1"),
                req(|r| {
                    r.if_seq_no = Some(-1);
                    r.confirm_id = Some("1".into())
                })
            )
            .is_err()
        );
        assert!(validate_write(DocWriteOp::Update, Some(""), req(|_| {})).is_err());
        let d = validate_write(
            DocWriteOp::Delete,
            Some("1"),
            req(|r| {
                r.source = None;
                r.confirm_id = Some("1".into())
            }),
        )
        .unwrap();
        assert!(d.source.is_none());
        // The typed id must equal the path id exactly.
        for bad in [None, Some(""), Some("2"), Some("1 "), Some("01")] {
            let e = validate_write(
                DocWriteOp::Delete,
                Some("1"),
                req(|r| r.confirm_id = bad.map(str::to_owned)),
            );
            assert!(matches!(e, Err(DocsError::ConfirmIdMismatch)), "{bad:?}");
        }
        assert_eq!(d.refresh, DocRefresh::WaitFor);
        // Size: just under and over 1 MiB.
        let at = |n: usize| json!({"s": "x".repeat(n)});
        assert!(
            validate_write(
                DocWriteOp::Create,
                None,
                req(|r| r.source = Some(at(MAX_DOC_BYTES - 20)))
            )
            .is_ok()
        );
        let e = validate_write(
            DocWriteOp::Create,
            None,
            req(|r| r.source = Some(at(MAX_DOC_BYTES))),
        )
        .unwrap_err();
        assert!(matches!(e, DocsError::TooLarge(m) if m.contains("1 MiB")));
    }

    #[test]
    fn write_calls() {
        let create = |id: Option<&str>| {
            validate_write(
                DocWriteOp::Create,
                None,
                req(|r| r.id = id.map(str::to_owned)),
            )
            .unwrap()
        };
        let (m, p, b) = write_call(&create(None)).unwrap();
        assert!(matches!(m, WriteMethod::Post));
        assert_eq!(p, "/logs/_doc?op_type=create&refresh=wait_for");
        assert!(b.is_some());
        let (m, p, _) = write_call(&create(Some("a/b"))).unwrap();
        assert!(matches!(m, WriteMethod::Put));
        assert_eq!(p, "/logs/_create/a%2Fb?refresh=wait_for");
        let upd = validate_write(
            DocWriteOp::Update,
            Some("7"),
            req(|r| {
                r.routing = Some("k 1".into());
                r.refresh = Some(DocRefresh::None)
            }),
        )
        .unwrap();
        let (m, p, _) = write_call(&upd).unwrap();
        assert!(matches!(m, WriteMethod::Put));
        assert_eq!(
            p,
            "/logs/_doc/7?if_seq_no=3&if_primary_term=1&refresh=false&routing=k%201"
        );
        let del = validate_write(
            DocWriteOp::Delete,
            Some("7"),
            req(|r| r.confirm_id = Some("7".into())),
        )
        .unwrap();
        let (m, p, b) = write_call(&del).unwrap();
        assert!(matches!(m, WriteMethod::Delete));
        assert_eq!(
            p,
            "/logs/_doc/7?if_seq_no=3&if_primary_term=1&refresh=wait_for"
        );
        assert!(b.is_none());
    }

    #[test]
    fn conflict_messages() {
        let f = |reason: &str| EsFailure {
            status: 409,
            kind: Some("version_conflict_engine_exception".into()),
            reason: Some(reason.into()),
            privilege: None,
            ..Default::default()
        };
        let m = conflict_message(
            &f("[1]: version conflict, current version [7] is different than the one provided [3]"),
            DocWriteOp::Update,
        );
        assert!(m.contains("(now version 7)"), "{m}");
        assert!(m.ends_with("your edit was not saved."), "{m}");
        let m = conflict_message(
            &f(
                "[1]: version conflict, required seqNo [3], primary term [1]. current document has seqNo [9] and primary term [1]",
            ),
            DocWriteOp::Delete,
        );
        assert!(m.contains("sequence number 9"), "{m}");
        assert!(m.ends_with("the document was not deleted."), "{m}");
        assert!(!conflict_message(&f("x"), DocWriteOp::Update).contains("(now"));
        assert!(conflict_message(&f("x"), DocWriteOp::Create).contains("already exists"));
    }
}
