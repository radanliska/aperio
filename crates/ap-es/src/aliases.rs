//! The Aliases screen (ARCHITECTURE 5.18): the alias list kept in memory for a few seconds and
//! served in sorted, searched windows, the aliases of one index, and the validation and
//! forwarding of `POST _aliases` (only `add` and `remove`; `remove_index`, which deletes
//! indices, is deliberately not offered).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use ap_api::{
    AliasAction, AliasActionsRequest, AliasInfo, AliasQuery, AliasRow, AliasWindow, IndexAliases,
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::detail::path_segment;
use crate::error::EsError;
use crate::query::{DEFAULT_LIMIT, MAX_LIMIT, QueryError};
use crate::search::{Flags, SearchIndex, Terms};
use crate::snapshot::now_ms;

/// Aliases kept; more are dropped and the window says `truncated`.
pub const MAX_ROWS: usize = 200_000;
/// Actions of one `POST _aliases`.
pub const MAX_ACTIONS: usize = 100;
/// Names in one `indices` or `aliases` list.
const MAX_NAMES: usize = 1000;
/// Tables with fewer rows are searched and sorted inline.
const INLINE_ROWS: usize = 2_000;

/// `_cat/aliases` with explicit columns: no `_cluster/state`, a few dozen bytes per alias. The
/// filter column only says whether a filter exists (`*` or `-`).
const LIST_PATH: &str =
    "/_cat/aliases?format=json&h=alias,index,filter,routing.index,routing.search,is_write_index";
/// Only the aliases that are hidden show up in this answer (the cat API has no such column).
const HIDDEN_PATH: &str = "/_alias?filter_path=*.aliases.*.is_hidden";

// ---- list ----

#[derive(Serialize)]
struct Rec {
    alias: String,
    index: String,
    filter: bool,
    index_routing: String,
    search_routing: String,
    is_write_index: Option<bool>,
    is_hidden: bool,
}

/// An immutable alias list.
pub struct AliasTable {
    rows: Vec<Rec>,
    pub truncated: bool,
    pub taken_at: i64,
    search: SearchIndex,
}

impl std::fmt::Debug for AliasTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AliasTable")
            .field("rows", &self.rows.len())
            .field("truncated", &self.truncated)
            .finish()
    }
}

#[derive(Deserialize)]
struct CatRow {
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    index: Option<String>,
    #[serde(default)]
    filter: Option<String>,
    #[serde(default, rename = "routing.index")]
    routing_index: Option<String>,
    #[serde(default, rename = "routing.search")]
    routing_search: Option<String>,
    #[serde(default)]
    is_write_index: Option<String>,
}

#[derive(Deserialize)]
struct HiddenIndex {
    #[serde(default)]
    aliases: HashMap<String, HiddenAlias>,
}

#[derive(Deserialize)]
struct HiddenAlias {
    #[serde(default)]
    is_hidden: bool,
}

fn missing(s: Option<String>) -> String {
    match s {
        Some(s) if s != "-" => s,
        _ => String::new(),
    }
}

/// Builds the table from the two answers. Pure CPU: run it on the blocking pool.
pub fn parse_table(list: &[u8], hidden: &[u8], taken_at: i64) -> Result<AliasTable, EsError> {
    let cat: Vec<CatRow> =
        serde_json::from_slice(list).map_err(|e| EsError::Invalid(e.to_string()))?;
    let hidden: HashMap<String, HiddenIndex> =
        serde_json::from_slice(hidden).map_err(|e| EsError::Invalid(e.to_string()))?;
    let truncated = cat.len() > MAX_ROWS;
    let mut rows: Vec<Rec> = cat
        .into_iter()
        .take(MAX_ROWS)
        .map(|r| {
            let alias = r.alias.unwrap_or_default();
            let index = r.index.unwrap_or_default();
            let is_hidden = hidden
                .get(&index)
                .and_then(|h| h.aliases.get(&alias))
                .is_some_and(|a| a.is_hidden);
            Rec {
                filter: r.filter.is_some_and(|f| f != "-" && !f.is_empty()),
                index_routing: missing(r.routing_index),
                search_routing: missing(r.routing_search),
                is_write_index: match r.is_write_index.as_deref() {
                    Some("true") => Some(true),
                    Some("false") => Some(false),
                    _ => None,
                },
                is_hidden,
                alias,
                index,
            }
        })
        .collect();
    // The natural order: by alias, then index (case-insensitive, stable).
    rows.sort_by(|a, b| cmp_ci(&a.alias, &b.alias).then_with(|| cmp_ci(&a.index, &b.index)));
    let table = AliasTable {
        rows,
        truncated,
        taken_at,
        search: SearchIndex::default(),
    };
    table.search_text();
    Ok(table)
}

/// Fetches and parses the alias list (no caching). The two calls run concurrently.
pub async fn fetch_table(client: &EsClient, auth: &BasicAuth) -> Result<AliasTable, EsError> {
    let (list, hidden) = tokio::try_join!(
        client.get_raw(auth, LIST_PATH),
        client.get_raw(auth, HIDDEN_PATH)
    )?;
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || {
        let list = list.decode(max)?;
        let hidden = hidden.decode(max)?;
        parse_table(&list, &hidden, taken_at)
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "alias parse task failed");
        EsError::Invalid("internal parse task failed".to_owned())
    })?
}

fn cmp_ci(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    for (x, y) in a.iter().zip(b) {
        let o = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if o.is_ne() {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Alias,
    Index,
    Filter,
    IndexRouting,
    SearchRouting,
    IsWriteIndex,
    IsHidden,
}

impl Column {
    fn parse(name: &str) -> Result<Self, QueryError> {
        Ok(match name {
            "alias" => Self::Alias,
            "index" => Self::Index,
            "filter" => Self::Filter,
            "index_routing" => Self::IndexRouting,
            "search_routing" => Self::SearchRouting,
            "is_write_index" => Self::IsWriteIndex,
            "is_hidden" => Self::IsHidden,
            other => {
                return Err(QueryError::BadRequest(format!(
                    "unknown sort column {other:?}"
                )));
            }
        })
    }
}

impl AliasTable {
    /// The indices that receive writes through an alias: the one flagged `is_write_index`, or
    /// the only index of an alias that is not flagged `false`. Sorted, without duplicates.
    pub fn write_indices(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut at = 0;
        while at < self.rows.len() {
            // Rows are sorted by alias: one run per alias (compared case-insensitively, like the sort).
            let mut end = at + 1;
            while end < self.rows.len()
                && cmp_ci(&self.rows[end].alias, &self.rows[at].alias).is_eq()
            {
                end += 1;
            }
            let run = &self.rows[at..end];
            if let Some(w) = run.iter().find(|r| r.is_write_index == Some(true)) {
                out.push(w.index.clone());
            } else if run.len() == 1 && run[0].is_write_index != Some(false) {
                out.push(run[0].index.clone());
            }
            at = end;
        }
        out.retain(|n| !n.is_empty());
        out.sort();
        out.dedup();
        out
    }

    /// The text the free-text filter searches, one lowercase string per row: every column as the
    /// screen shows it. Built once per table.
    pub fn search_text(&self) -> &crate::search::RowText {
        self.search.build(self.rows.len(), |i| {
            let r = &self.rows[i];
            let mut text = crate::search::row_values_as(r, Flags::Yes);
            // The write index column says `no` for an alias that is explicitly not the write
            // index (and a dash when it is not set).
            if r.is_write_index == Some(false) {
                text.push(crate::search::SEP);
                text.push_str("no");
            }
            text
        })
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Search, sort and cut one window. Pure CPU: see [`alias_window`].
    pub fn window(&self, query: &AliasQuery) -> Result<AliasWindow, QueryError> {
        let offset = query.offset.unwrap_or(0) as usize;
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let desc = match query.dir.as_deref() {
            None | Some("") | Some("asc") => false,
            Some("desc") => true,
            Some(other) => {
                return Err(QueryError::BadRequest(format!(
                    "invalid dir {other:?} (use asc or desc)"
                )));
            }
        };
        let sort = match query.sort.as_deref().filter(|s| !s.is_empty()) {
            None => None,
            Some(name) => Some(Column::parse(name)?),
        };
        let q = query.q.as_deref().unwrap_or("");
        if q.bytes().any(|b| b.is_ascii_control()) {
            return Err(QueryError::BadRequest(
                "q must not contain control characters".to_owned(),
            ));
        }
        let terms = Terms::new(Some(q));
        let mut ids: Vec<u32> = if terms.is_any() {
            (0..self.rows.len() as u32).collect()
        } else {
            let text = self.search_text();
            (0..self.rows.len() as u32)
                .filter(|&i| terms.matches(text.get(i as usize)))
                .collect()
        };
        if let Some(column) = sort {
            self.sort_ids(&mut ids, column, desc);
        } else if desc {
            ids.reverse();
        }
        let matched = ids.len();
        let end = matched.min(offset.saturating_add(limit));
        let rows = ids[offset.min(end)..end]
            .iter()
            .map(|&i| {
                let r = &self.rows[i as usize];
                AliasRow {
                    alias: r.alias.clone(),
                    index: r.index.clone(),
                    filter: r.filter,
                    index_routing: r.index_routing.clone(),
                    search_routing: r.search_routing.clone(),
                    is_write_index: r.is_write_index,
                    is_hidden: r.is_hidden,
                }
            })
            .collect();
        Ok(AliasWindow {
            version: u64::try_from(self.taken_at).unwrap_or(0),
            taken_at: self.taken_at,
            total: self.rows.len() as u32,
            matched: matched as u32,
            offset: offset.min(u32::MAX as usize) as u32,
            truncated: self.truncated,
            rows,
        })
    }

    /// Stable sort; rows without a value (empty routing, unset write index) come last in both
    /// directions, ties keep the natural order (alias, index).
    fn sort_ids(&self, ids: &mut [u32], column: Column, desc: bool) {
        fn text(r: &Rec, column: Column) -> Option<&str> {
            let s = match column {
                Column::Alias => &r.alias,
                Column::Index => &r.index,
                Column::IndexRouting => &r.index_routing,
                _ => &r.search_routing,
            };
            (!s.is_empty()).then_some(s.as_str())
        }
        fn flag(r: &Rec, column: Column) -> Option<bool> {
            match column {
                Column::Filter => Some(r.filter),
                Column::IsWriteIndex => r.is_write_index,
                _ => Some(r.is_hidden),
            }
        }
        let textual = matches!(
            column,
            Column::Alias | Column::Index | Column::IndexRouting | Column::SearchRouting
        );
        ids.sort_by(|&a, &b| {
            let (ra, rb) = (&self.rows[a as usize], &self.rows[b as usize]);
            // `None` on either side: missing values go last whatever the direction.
            let ordered: Option<Ordering> = if textual {
                match (text(ra, column), text(rb, column)) {
                    (Some(x), Some(y)) => Some(cmp_ci(x, y)),
                    (None, None) => Some(Ordering::Equal),
                    (None, Some(_)) => return Ordering::Greater,
                    (Some(_), None) => return Ordering::Less,
                }
            } else {
                match (flag(ra, column), flag(rb, column)) {
                    // true first when ascending
                    (Some(x), Some(y)) => Some(y.cmp(&x)),
                    (None, None) => Some(Ordering::Equal),
                    (None, Some(_)) => return Ordering::Greater,
                    (Some(_), None) => return Ordering::Less,
                }
            };
            let o = ordered.unwrap_or(Ordering::Equal);
            if desc { o.reverse() } else { o }
        });
    }
}

/// Runs [`AliasTable::window`], on the blocking pool when the table is big.
pub async fn alias_window(
    table: Arc<AliasTable>,
    query: AliasQuery,
) -> Result<AliasWindow, QueryError> {
    if table.len() <= INLINE_ROWS {
        return table.window(&query);
    }
    tokio::task::spawn_blocking(move || table.window(&query))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "alias window task failed");
            QueryError::BadRequest("internal error while reading the aliases".to_owned())
        })?
}

// ---- the aliases of one index ----

#[derive(Deserialize)]
struct IndexEntry {
    #[serde(default)]
    aliases: Map<String, Value>,
}

/// `GET {index}/_alias[/{alias}]`: the aliases of one concrete index with their filters. An
/// index without aliases is an empty list; an alias it does not have is a 404 from ES.
pub async fn index_aliases(
    client: &EsClient,
    auth: &BasicAuth,
    index: &str,
    alias: Option<&str>,
) -> Result<IndexAliases, EsError> {
    let mut path = format!("/{}/_alias", path_segment(index));
    if let Some(alias) = alias {
        path.push('/');
        path.push_str(&path_segment(alias));
    }
    let bytes = client.get_bytes(auth, &path).await?;
    let root: HashMap<String, IndexEntry> =
        serde_json::from_slice(&bytes).map_err(|e| EsError::Invalid(e.to_string()))?;
    let mut aliases: Vec<AliasInfo> = root
        .into_values()
        .flat_map(|e| e.aliases)
        .map(|(alias, def)| {
            let text = |key: &str| {
                def.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            AliasInfo {
                alias,
                filter: def.get("filter").filter(|f| !f.is_null()).cloned(),
                index_routing: text("index_routing"),
                search_routing: text("search_routing"),
                is_write_index: def.get("is_write_index").and_then(Value::as_bool),
                is_hidden: def
                    .get("is_hidden")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            }
        })
        .collect();
    aliases.sort_by(|a, b| cmp_ci(&a.alias, &b.alias));
    Ok(IndexAliases {
        index: index.to_owned(),
        aliases,
    })
}

// ---- writes ----

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

/// Characters Elasticsearch refuses in index and alias names (`*` is handled by the caller).
const FORBIDDEN: &str = " \"\\<|,>/?#:";

/// One name of an action. `pattern` allows `*` (targets and removals); `lowercase` is the rule
/// for the names of aliases being created. Elasticsearch has the last word; this only refuses
/// what is obviously invalid before anything is sent.
pub fn validate_name(
    what: &str,
    name: &str,
    pattern: bool,
    lowercase: bool,
) -> Result<(), QueryError> {
    if name.is_empty() {
        return Err(bad(format!("{what} must not be empty")));
    }
    if name.len() > 255 {
        return Err(bad(format!("{what} is longer than 255 bytes")));
    }
    if name == "." || name == ".." {
        return Err(bad(format!("{what} must not be . or ..")));
    }
    if name.starts_with(['_', '-', '+']) && !(pattern && name == "_all") {
        return Err(bad(format!("{what} must not start with _, - or +")));
    }
    if name
        .chars()
        .any(|c| c.is_control() || FORBIDDEN.contains(c) || (c == '*' && !pattern))
    {
        return Err(bad(format!(
            "{what} must not contain spaces, commas, wildcards (where not allowed), or any of \\ / ? \" < > | # :"
        )));
    }
    if lowercase && name.chars().any(char::is_uppercase) {
        return Err(bad(format!("{what} must be lowercase")));
    }
    Ok(())
}

fn names(
    what: &str,
    single: &Option<String>,
    list: &Option<Vec<String>>,
    pattern: bool,
    lowercase: bool,
) -> Result<(), QueryError> {
    let plural = format!("{what}s");
    let all: Vec<&String> = match (single, list) {
        (Some(_), Some(_)) => {
            return Err(bad(format!("give either {what:?} or {plural:?}, not both")));
        }
        (None, None) => return Err(bad(format!("an action needs {what:?} or {plural:?}"))),
        (Some(one), None) => vec![one],
        (None, Some(many)) => {
            if many.is_empty() {
                return Err(bad(format!("{plural:?} must not be empty")));
            }
            if many.len() > MAX_NAMES {
                return Err(bad(format!("{plural:?} has more than {MAX_NAMES} names")));
            }
            many.iter().collect()
        }
    };
    for name in all {
        validate_name(&format!("{what} name"), name, pattern, lowercase)?;
    }
    Ok(())
}

fn routing(label: &str, value: &Option<String>) -> Result<(), QueryError> {
    if let Some(v) = value
        && (v.is_empty() || v.len() > 1024 || v.chars().any(char::is_control))
    {
        return Err(bad(format!(
            "{label} must be 1 to 1024 characters without control characters"
        )));
    }
    Ok(())
}

/// Parses and validates the body of `POST /aliases`: 1 to [`MAX_ACTIONS`] actions, each exactly
/// `add` or `remove`.
pub fn parse_actions(body: Value) -> Result<AliasActionsRequest, QueryError> {
    let Value::Object(root) = &body else {
        return Err(bad("the body must be a JSON object"));
    };
    if let Some(other) = root.keys().find(|k| *k != "actions") {
        return Err(bad(format!(
            "unexpected field {other:?}; the body is {{\"actions\": [...]}}"
        )));
    }
    let Some(Value::Array(items)) = root.get("actions") else {
        return Err(bad("\"actions\" must be an array"));
    };
    if items.is_empty() {
        return Err(bad("there must be at least one action"));
    }
    if items.len() > MAX_ACTIONS {
        return Err(bad(format!("at most {MAX_ACTIONS} actions per request")));
    }
    for (i, item) in items.iter().enumerate() {
        let n = i + 1;
        let Value::Object(map) = item else {
            return Err(bad(format!("action {n} must be an object")));
        };
        let mut keys = map.keys();
        let (Some(key), None) = (keys.next(), keys.next()) else {
            return Err(bad(format!(
                "action {n} must have exactly one key, \"add\" or \"remove\""
            )));
        };
        match key.as_str() {
            "add" | "remove" => {}
            "remove_index" => {
                return Err(bad(format!(
                    "action {n}: \"remove_index\" deletes indices and is not supported here"
                )));
            }
            other => {
                return Err(bad(format!(
                    "action {n}: unknown action {other:?} (use \"add\" or \"remove\")"
                )));
            }
        }
    }
    let request: AliasActionsRequest =
        serde_json::from_value(body).map_err(|e| bad(format!("invalid actions: {e}")))?;
    for (i, action) in request.actions.iter().enumerate() {
        let wrap = |e: QueryError| {
            let QueryError::BadRequest(m) = e;
            bad(format!("action {}: {m}", i + 1))
        };
        match action {
            AliasAction::Add(a) => {
                names("index", &a.index, &a.indices, true, false).map_err(wrap)?;
                names("alias", &a.alias, &a.aliases, false, true).map_err(wrap)?;
                if let Some(f) = &a.filter
                    && !f.is_object()
                {
                    return Err(wrap(bad("filter must be a JSON object")));
                }
                routing("routing", &a.routing).map_err(wrap)?;
                routing("index_routing", &a.index_routing).map_err(wrap)?;
                routing("search_routing", &a.search_routing).map_err(wrap)?;
            }
            AliasAction::Remove(r) => {
                names("index", &r.index, &r.indices, true, false).map_err(wrap)?;
                names("alias", &r.alias, &r.aliases, true, false).map_err(wrap)?;
            }
        }
    }
    Ok(request)
}

/// `POST _aliases` with the validated actions, atomically in one request. Returns the answer of
/// Elasticsearch as it is (`{"acknowledged": true, "errors": false}`); its errors come back as
/// [`EsError`]. The body is never logged.
pub async fn post_actions(
    client: &EsClient,
    auth: &BasicAuth,
    request: &AliasActionsRequest,
) -> Result<Value, EsError> {
    let body = serde_json::to_vec(request).map_err(|e| EsError::Invalid(e.to_string()))?;
    let out = client
        .send_write(
            auth,
            WriteMethod::Post,
            "/_aliases",
            Some(Bytes::from(body)),
            std::time::Duration::from_secs(60),
        )
        .await?;
    serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn err(body: Value) -> String {
        let QueryError::BadRequest(m) = parse_actions(body).expect_err("must be refused");
        m
    }

    #[test]
    fn accepts_add_and_remove() {
        let r = parse_actions(json!({"actions": [
            {"remove": {"index": "a", "alias": "x"}},
            {"add": {"indices": ["b", "c-*"], "alias": "x", "is_write_index": true,
                     "filter": {"term": {"k": "v"}}, "routing": "r1"}},
        ]}))
        .expect("valid");
        assert_eq!(r.actions.len(), 2);
        // The forwarded body keeps only what was given.
        let out = serde_json::to_value(&r).expect("json");
        assert_eq!(
            out["actions"][0],
            json!({"remove": {"index": "a", "alias": "x"}})
        );
        assert_eq!(out["actions"][1]["add"]["routing"], "r1");
    }

    #[test]
    fn refuses_remove_index_and_unknown_actions() {
        assert!(
            err(json!({"actions": [{"remove_index": {"index": "a"}}]})).contains("remove_index")
        );
        assert!(err(json!({"actions": [{"drop": {"index": "a"}}]})).contains("unknown action"));
        assert!(
            err(json!({"actions": [{"add": {"index": "a", "alias": "x"}, "remove": {}}]}))
                .contains("exactly one key")
        );
        assert!(err(json!({"actions": [{}]})).contains("exactly one key"));
    }

    #[test]
    fn bounds_the_number_of_actions() {
        assert!(err(json!({"actions": []})).contains("at least one"));
        let many: Vec<Value> = (0..=MAX_ACTIONS)
            .map(|_| json!({"remove": {"index": "a", "alias": "x"}}))
            .collect();
        assert!(err(json!({ "actions": many })).contains("at most 100"));
        let ok: Vec<Value> = (0..MAX_ACTIONS)
            .map(|_| json!({"remove": {"index": "a", "alias": "x"}}))
            .collect();
        assert!(parse_actions(json!({ "actions": ok })).is_ok());
    }

    #[test]
    fn needs_exactly_one_of_each_pair() {
        assert!(err(json!({"actions": [{"add": {"alias": "x"}}]})).contains("index"));
        assert!(err(json!({"actions": [{"add": {"index": "a"}}]})).contains("alias"));
        assert!(
            err(json!({"actions": [{"add": {"index": "a", "indices": ["b"], "alias": "x"}}]}))
                .contains("not both")
        );
        assert!(
            err(json!({"actions": [{"add": {"indices": [], "alias": "x"}}]})).contains("empty")
        );
    }

    #[test]
    fn refuses_unknown_fields_and_bad_types() {
        assert!(
            err(json!({"actions": [{"add": {"index": "a", "alias": "x", "bogus": 1}}]}))
                .contains("bogus")
        );
        assert!(
            err(
                json!({"actions": [{"add": {"index": "a", "alias": "x", "is_write_index": "yes"}}]})
            )
            .contains("invalid actions")
        );
        assert!(
            err(json!({"actions": [{"add": {"index": "a", "alias": "x", "filter": [1]}}]}))
                .contains("filter")
        );
        assert!(err(json!({"actions": [], "extra": 1})).contains("unexpected field"));
        assert!(err(json!([])).contains("JSON object"));
    }

    #[test]
    fn alias_names_follow_the_elasticsearch_rules() {
        for bad_alias in [
            "",
            "Upper",
            "has space",
            "a,b",
            "a*b",
            "_x",
            "-x",
            "+x",
            ".",
            "..",
            "a/b",
            "a#b",
            "a:b",
            "a\"b",
            "a\nb",
        ] {
            let body = json!({"actions": [{"add": {"index": "i", "alias": bad_alias}}]});
            assert!(
                parse_actions(body).is_err(),
                "{bad_alias:?} must be refused"
            );
        }
        let long = "a".repeat(256);
        assert!(
            parse_actions(json!({"actions": [{"add": {"index": "i", "alias": long}}]})).is_err()
        );
        for good in [
            "logs",
            "logs-2026.11",
            "a_b",
            ".hidden",
            "a".repeat(255).as_str(),
        ] {
            let body = json!({"actions": [{"add": {"index": "i", "alias": good}}]});
            assert!(parse_actions(body).is_ok(), "{good:?} must pass");
        }
    }

    #[test]
    fn targets_and_removals_may_use_wildcards() {
        assert!(
            parse_actions(json!({"actions": [{"add": {"index": "logs-*", "alias": "x"}}]})).is_ok()
        );
        assert!(
            parse_actions(json!({"actions": [{"remove": {"index": "*", "alias": "ap-*"}}]}))
                .is_ok()
        );
        assert!(
            parse_actions(json!({"actions": [{"remove": {"index": "a", "alias": "_all"}}]}))
                .is_ok()
        );
        assert!(
            parse_actions(json!({"actions": [{"add": {"index": "a b", "alias": "x"}}]})).is_err()
        );
        // `_all` is a pattern Elasticsearch understands; the review step shows it.
        assert!(
            parse_actions(json!({"actions": [{"add": {"index": "_all", "alias": "x"}}]})).is_ok()
        );
        assert!(
            parse_actions(json!({"actions": [{"add": {"index": "_x", "alias": "x"}}]})).is_err()
        );
        assert!(
            parse_actions(json!({"actions": [{"remove": {"index": "-a", "alias": "x"}}]})).is_err()
        );
    }

    #[test]
    fn routing_values_are_checked() {
        for field in ["routing", "index_routing", "search_routing"] {
            let ok = json!({"actions": [{"add": {"index": "a", "alias": "x", field: "r1,r2"}}]});
            assert!(parse_actions(ok).is_ok(), "{field}");
            let empty = json!({"actions": [{"add": {"index": "a", "alias": "x", field: ""}}]});
            assert!(parse_actions(empty).is_err(), "{field}");
            let ctl = json!({"actions": [{"add": {"index": "a", "alias": "x", field: "a\tb"}}]});
            assert!(parse_actions(ctl).is_err(), "{field}");
        }
    }

    const LIST: &str = r#"[
        {"alias":"beta","index":"i2","filter":"*","routing.index":"r1","routing.search":"-","is_write_index":"true"},
        {"alias":"Alpha","index":"i1","filter":"-","routing.index":"-","routing.search":"-","is_write_index":"-"},
        {"alias":"alpha","index":"i3","filter":"-","routing.index":"-","routing.search":"s","is_write_index":"false"},
        {"alias":"gamma","index":"i1","filter":"-","routing.index":"-","routing.search":"-","is_write_index":"-"}
    ]"#;
    const HIDDEN: &str = r#"{"i1":{"aliases":{"gamma":{"is_hidden":true}}}}"#;

    fn table() -> AliasTable {
        parse_table(LIST.as_bytes(), HIDDEN.as_bytes(), 1_700_000_000_000).expect("parse")
    }

    fn q(f: impl FnOnce(&mut AliasQuery)) -> AliasQuery {
        let mut query = AliasQuery::default();
        f(&mut query);
        query
    }

    fn aliases(w: &AliasWindow) -> Vec<String> {
        w.rows
            .iter()
            .map(|r| format!("{}@{}", r.alias, r.index))
            .collect()
    }

    #[test]
    fn parses_rows_and_hidden() {
        let w = table().window(&AliasQuery::default()).expect("window");
        assert_eq!((w.total, w.matched), (4, 4));
        assert_eq!(aliases(&w), ["Alpha@i1", "alpha@i3", "beta@i2", "gamma@i1"]);
        let beta = &w.rows[2];
        assert!(beta.filter);
        assert_eq!(beta.index_routing, "r1");
        assert_eq!(beta.search_routing, "");
        assert_eq!(beta.is_write_index, Some(true));
        assert_eq!(w.rows[1].is_write_index, Some(false));
        assert_eq!(w.rows[0].is_write_index, None);
        assert!(w.rows[3].is_hidden && !w.rows[0].is_hidden);
    }

    #[test]
    fn free_text_searches_every_column() {
        let t = table();
        let run = |query: &str| aliases(&t.window(&q(|x| x.q = Some(query.into()))).expect("w"));
        assert_eq!(run("r1"), ["beta@i2"]);
        assert_eq!(run("filter"), ["beta@i2"]);
        assert_eq!(run("hidden"), ["gamma@i1"]);
        assert_eq!(run("write"), ["beta@i2"]);
        assert_eq!(run("no"), ["alpha@i3"]);
        assert_eq!(run("yes i2"), ["beta@i2"]);
        assert_eq!(run("ALPHA no"), ["alpha@i3"]);
        assert_eq!(run("i1 gamma"), ["gamma@i1"]);
        assert!(run("i1 beta").is_empty());
        assert!(run("zzz").is_empty());
        // Every column of a row is in its text: the rows are serialized, so a new column is too.
        let text = t.search_text();
        assert_eq!(text.len(), 4);
        assert!(text.get(2).contains("r1") && text.get(2).contains("i2"));
    }

    #[test]
    fn search_substring_glob_and_paging() {
        let t = table();
        let w = t.window(&q(|x| x.q = Some("I1".into()))).expect("sub");
        assert_eq!(aliases(&w), ["Alpha@i1", "gamma@i1"]);
        let w = t.window(&q(|x| x.q = Some("al*a".into()))).expect("glob");
        assert_eq!(aliases(&w), ["Alpha@i1", "alpha@i3"]);
        let w = t.window(&q(|x| x.q = Some("zzz".into()))).expect("none");
        assert_eq!((w.matched, w.rows.len(), w.total), (0, 0, 4));
        let w = t
            .window(&q(|x| {
                x.offset = Some(1);
                x.limit = Some(2);
            }))
            .expect("page");
        assert_eq!(aliases(&w), ["alpha@i3", "beta@i2"]);
        assert_eq!(w.offset, 1);
        let w = t.window(&q(|x| x.offset = Some(99))).expect("past the end");
        assert!(w.rows.is_empty());
    }

    #[test]
    fn sorting_puts_missing_values_last_in_both_directions() {
        let t = table();
        let asc = t
            .window(&q(|x| x.sort = Some("index_routing".into())))
            .expect("asc");
        assert_eq!(asc.rows[0].alias, "beta");
        let desc = t
            .window(&q(|x| {
                x.sort = Some("index_routing".into());
                x.dir = Some("desc".into());
            }))
            .expect("desc");
        assert_eq!(desc.rows[0].alias, "beta");
        let w = t
            .window(&q(|x| {
                x.sort = Some("alias".into());
                x.dir = Some("desc".into());
            }))
            .expect("alias desc");
        // equal names keep the natural order in both directions
        assert_eq!(aliases(&w), ["gamma@i1", "beta@i2", "Alpha@i1", "alpha@i3"]);
        let w = t
            .window(&q(|x| x.sort = Some("is_write_index".into())))
            .expect("flag");
        assert_eq!(
            (w.rows[0].alias.as_str(), w.rows[1].alias.as_str()),
            ("beta", "alpha")
        );
        let w = t
            .window(&q(|x| x.sort = Some("is_hidden".into())))
            .expect("hidden");
        assert_eq!(w.rows[0].alias, "gamma");
    }

    #[test]
    fn bad_parameters_are_refused() {
        let t = table();
        assert!(t.window(&q(|x| x.sort = Some("nope".into()))).is_err());
        assert!(t.window(&q(|x| x.dir = Some("up".into()))).is_err());
        assert!(t.window(&q(|x| x.q = Some("a\u{1}".into()))).is_err());
    }

    #[test]
    fn an_empty_answer_is_an_empty_table() {
        let t = parse_table(b"[]", b"{}", 1).expect("parse");
        assert!(t.is_empty());
        assert_eq!(t.window(&AliasQuery::default()).expect("w").matched, 0);
    }
}
