//! The Templates screen (ARCHITECTURE 5.20): composable, component, and legacy template lists
//! kept in memory for a few seconds and served in sorted, searched windows, one template with
//! its body, writes and deletes (legacy templates are read-only), and the simulation of a
//! template.
//!
//! The lists are read with `filter_path` so that settings and mappings never travel (templates
//! can be hundreds with big mappings); bodies are fetched per name. Bodies are never logged.
//! Elasticsearch has the last word on everything that is not an obvious shape error.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use ap_api::{
    TemplateDetail, TemplateQuery, TemplateRef, TemplateRow, TemplateSimulation, TemplateWindow,
};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::create::{flatten_settings, glob_match};
use crate::detail::{parse_sized, path_segment};
use crate::error::EsError;
use crate::query::{DEFAULT_LIMIT, MAX_LIMIT, QueryError};
use crate::search::{Flags, SearchIndex, Terms};
use crate::snapshot::now_ms;

/// Rows listed in `overlaps` and `used_by` of one row.
const LISTED_NAMES: usize = 10;
/// Above this many composable templates the overlap hint is skipped (it compares all pairs).
const OVERLAP_LIMIT: usize = 2_000;
/// Tables with fewer rows are searched and sorted inline.
const INLINE_ROWS: usize = 2_000;

const COMPOSABLE_LIST: &str = "/_index_template?filter_path=index_templates.name,index_templates.index_template.index_patterns,index_templates.index_template.priority,index_templates.index_template.composed_of,index_templates.index_template.data_stream,index_templates.index_template.version,index_templates.index_template._meta,index_templates.index_template.allow_auto_create";
const COMPONENT_LIST: &str = "/_component_template?filter_path=component_templates.name,component_templates.component_template.version,component_templates.component_template._meta";
const LEGACY_LIST: &str = "/_template?filter_path=*.index_patterns,*.order,*.version";

/// The three kinds of templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Composable,
    Component,
    Legacy,
}

impl Kind {
    pub fn parse(s: &str) -> Result<Self, QueryError> {
        match s {
            "composable" => Ok(Self::Composable),
            "component" => Ok(Self::Component),
            "legacy" => Ok(Self::Legacy),
            other => Err(bad(format!(
                "unknown template kind {other:?} (use composable, component, or legacy)"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Composable => "composable",
            Self::Component => "component",
            Self::Legacy => "legacy",
        }
    }

    /// The Elasticsearch path of one template (or of the list for an empty name).
    fn path(self, name: &str) -> String {
        let base = match self {
            Self::Composable => "/_index_template",
            Self::Component => "/_component_template",
            Self::Legacy => "/_template",
        };
        if name.is_empty() {
            base.to_owned()
        } else {
            format!("{base}/{}", path_segment(name))
        }
    }

    /// Writes are refused for legacy templates.
    pub fn writable(self) -> Result<(), QueryError> {
        if self == Self::Legacy {
            return Err(bad(
                "legacy templates are read-only here; create a composable template instead",
            ));
        }
        Ok(())
    }
}

fn bad(message: impl Into<String>) -> QueryError {
    QueryError::BadRequest(message.into())
}

/// Characters Elasticsearch refuses in template names.
const FORBIDDEN: &str = " /\\*?\"<>|,#";

/// The name of a template: 1 to 255 bytes, not `.` or `..`, no control character or any of
/// space `/ \ * ? " < > | , #`, not starting with `_`, `-`, or `+`. Elasticsearch has the last
/// word.
pub fn validate_template_name(name: &str) -> Result<(), QueryError> {
    if name.is_empty() {
        return Err(bad("the template name must not be empty"));
    }
    if name.len() > 255 {
        return Err(bad("the template name is longer than 255 bytes"));
    }
    if name == "." || name == ".." {
        return Err(bad("the template name must not be . or .."));
    }
    if name.starts_with(['_', '-', '+']) {
        return Err(bad("the template name must not start with _, - or +"));
    }
    if name
        .chars()
        .any(|c| c.is_control() || FORBIDDEN.contains(c))
    {
        return Err(bad(
            "the template name must not contain spaces, commas, or any of / \\ * ? \" < > | #",
        ));
    }
    Ok(())
}

/// The body of a write or a simulation: a JSON object.
pub fn parse_template_body(body: Value) -> Result<Value, QueryError> {
    if body.is_object() {
        Ok(body)
    } else {
        Err(bad("the body must be a JSON object"))
    }
}

// ---- the lists ----

/// The three template lists of one cluster and user, immutable.
#[derive(Debug)]
pub struct TemplateTables {
    composable: Vec<TemplateRow>,
    component: Vec<TemplateRow>,
    /// The legacy read is allowed to fail on its own (a user may lack the privilege).
    legacy: Result<Vec<TemplateRow>, EsError>,
    pub taken_at: i64,
    /// The search strings of the three lists (composable, component, legacy).
    search: [SearchIndex; 3],
}

#[derive(Deserialize, Default)]
struct ComposableList {
    #[serde(default)]
    index_templates: Vec<ComposableItem>,
}

#[derive(Deserialize)]
struct ComposableItem {
    name: String,
    #[serde(default)]
    index_template: ComposableBody,
}

#[derive(Deserialize, Default)]
struct ComposableBody {
    #[serde(default)]
    index_patterns: Vec<String>,
    priority: Option<i64>,
    #[serde(default)]
    composed_of: Vec<String>,
    data_stream: Option<Value>,
    version: Option<i64>,
    _meta: Option<Value>,
    allow_auto_create: Option<bool>,
}

#[derive(Deserialize, Default)]
struct ComponentList {
    #[serde(default)]
    component_templates: Vec<ComponentItem>,
}

#[derive(Deserialize)]
struct ComponentItem {
    name: String,
    #[serde(default)]
    component_template: ComponentBody,
}

#[derive(Deserialize, Default)]
struct ComponentBody {
    version: Option<i64>,
    _meta: Option<Value>,
}

#[derive(Deserialize, Default)]
struct LegacyBody {
    #[serde(default)]
    index_patterns: Vec<String>,
    order: Option<i64>,
    version: Option<i64>,
}

fn blank(name: String) -> TemplateRow {
    TemplateRow {
        name,
        index_patterns: Vec::new(),
        priority: None,
        order: None,
        composed_of: Vec::new(),
        data_stream: false,
        version: None,
        has_meta: false,
        allow_auto_create: None,
        overlaps: Vec::new(),
        overlaps_count: 0,
        used_by: Vec::new(),
        used_by_count: 0,
    }
}

fn present(v: &Option<Value>) -> bool {
    v.as_ref().is_some_and(|v| !v.is_null())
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

fn sort_by_name(rows: &mut [TemplateRow]) {
    rows.sort_by(|a, b| cmp_ci(&a.name, &b.name).then_with(|| a.name.cmp(&b.name)));
}

/// Two index patterns overlap when one matches the other read as text. An approximation (it
/// misses `log*` against `*-metrics`), good enough as a hint; Elasticsearch decides.
fn patterns_overlap(a: &str, b: &str) -> bool {
    glob_match(a, b) || glob_match(b, a)
}

fn rows_overlap(a: &TemplateRow, b: &TemplateRow) -> bool {
    a.index_patterns
        .iter()
        .any(|p| b.index_patterns.iter().any(|q| patterns_overlap(p, q)))
}

/// Builds the tables from the three answers. Pure CPU: run it on the blocking pool.
pub fn parse_tables(
    composable: &[u8],
    component: &[u8],
    legacy: Result<&[u8], EsError>,
    taken_at: i64,
) -> Result<TemplateTables, EsError> {
    let invalid = |e: serde_json::Error| EsError::Invalid(e.to_string());
    let composable: ComposableList = serde_json::from_slice(composable).map_err(invalid)?;
    let component: ComponentList = serde_json::from_slice(component).map_err(invalid)?;

    let mut composable: Vec<TemplateRow> = composable
        .index_templates
        .into_iter()
        .map(|t| {
            let b = t.index_template;
            TemplateRow {
                index_patterns: b.index_patterns,
                priority: b.priority,
                composed_of: b.composed_of,
                data_stream: present(&b.data_stream),
                version: b.version,
                has_meta: present(&b._meta),
                allow_auto_create: b.allow_auto_create,
                ..blank(t.name)
            }
        })
        .collect();
    sort_by_name(&mut composable);

    // Which composable templates use each component template.
    let mut used: HashMap<&str, Vec<&str>> = HashMap::new();
    for t in &composable {
        for c in &t.composed_of {
            used.entry(c.as_str()).or_default().push(t.name.as_str());
        }
    }
    let mut component: Vec<TemplateRow> = component
        .component_templates
        .into_iter()
        .map(|t| {
            let names = used.get(t.name.as_str());
            TemplateRow {
                version: t.component_template.version,
                has_meta: present(&t.component_template._meta),
                used_by: names
                    .map(|n| {
                        n.iter()
                            .take(LISTED_NAMES)
                            .map(|s| (*s).to_owned())
                            .collect()
                    })
                    .unwrap_or_default(),
                used_by_count: names.map_or(0, |n| clamp(n.len())),
                ..blank(t.name)
            }
        })
        .collect();
    sort_by_name(&mut component);

    if composable.len() <= OVERLAP_LIMIT {
        let overlaps: Vec<Vec<String>> = (0..composable.len())
            .map(|i| {
                (0..composable.len())
                    .filter(|&j| j != i && rows_overlap(&composable[i], &composable[j]))
                    .map(|j| composable[j].name.clone())
                    .collect()
            })
            .collect();
        for (row, names) in composable.iter_mut().zip(overlaps) {
            row.overlaps_count = clamp(names.len());
            row.overlaps = names.into_iter().take(LISTED_NAMES).collect();
        }
    }

    let legacy = legacy.and_then(|bytes| {
        let map: BTreeMap<String, LegacyBody> = serde_json::from_slice(bytes).map_err(invalid)?;
        let mut rows: Vec<TemplateRow> = map
            .into_iter()
            .map(|(name, b)| TemplateRow {
                index_patterns: b.index_patterns,
                order: b.order,
                version: b.version,
                ..blank(name)
            })
            .collect();
        sort_by_name(&mut rows);
        Ok(rows)
    });
    let tables = TemplateTables {
        composable,
        component,
        legacy,
        taken_at,
        search: Default::default(),
    };
    for kind in [Kind::Composable, Kind::Component, Kind::Legacy] {
        tables.search_text(kind);
    }
    Ok(tables)
}

fn clamp(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Fetches and parses the three lists (no caching). The calls run concurrently; the legacy one
/// may fail without failing the others.
pub async fn fetch_tables(client: &EsClient, auth: &BasicAuth) -> Result<TemplateTables, EsError> {
    let (composable, component, legacy) = tokio::join!(
        client.get_raw(auth, COMPOSABLE_LIST),
        client.get_raw(auth, COMPONENT_LIST),
        client.get_raw(auth, LEGACY_LIST)
    );
    let (composable, component) = (composable?, component?);
    let max = client.max_body_bytes();
    let taken_at = now_ms();
    tokio::task::spawn_blocking(move || {
        let composable = composable.decode(max)?;
        let component = component.decode(max)?;
        let legacy = legacy.and_then(|raw| raw.decode(max));
        parse_tables(
            &composable,
            &component,
            legacy.as_ref().map(|b| &b[..]).map_err(Clone::clone),
            taken_at,
        )
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "template parse task failed");
        EsError::Invalid("internal parse task failed".to_owned())
    })?
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    IndexPatterns,
    Priority,
    Order,
    ComposedOf,
    DataStream,
    Version,
    HasMeta,
    AllowAutoCreate,
    Overlaps,
    UsedBy,
}

impl Column {
    fn parse(name: &str) -> Result<Self, QueryError> {
        Ok(match name {
            "name" => Self::Name,
            "index_patterns" => Self::IndexPatterns,
            "priority" => Self::Priority,
            "order" => Self::Order,
            "composed_of" => Self::ComposedOf,
            "data_stream" => Self::DataStream,
            "version" => Self::Version,
            "has_meta" => Self::HasMeta,
            "allow_auto_create" => Self::AllowAutoCreate,
            "overlaps" => Self::Overlaps,
            "used_by" => Self::UsedBy,
            other => return Err(bad(format!("unknown sort column {other:?}"))),
        })
    }
}

enum Key<'a> {
    Text(Option<&'a str>),
    Num(Option<i64>),
}

fn key(r: &TemplateRow, column: Column) -> Key<'_> {
    let flag = |b: bool| Key::Num(Some(i64::from(!b)));
    match column {
        Column::Name => Key::Text(Some(&r.name)),
        Column::IndexPatterns => Key::Text(r.index_patterns.first().map(String::as_str)),
        Column::Priority => Key::Num(r.priority),
        Column::Order => Key::Num(r.order),
        Column::ComposedOf => Key::Num(Some(r.composed_of.len() as i64)),
        Column::DataStream => flag(r.data_stream),
        Column::Version => Key::Num(r.version),
        Column::HasMeta => flag(r.has_meta),
        Column::AllowAutoCreate => Key::Num(r.allow_auto_create.map(|b| i64::from(!b))),
        Column::Overlaps => Key::Num(Some(i64::from(r.overlaps_count))),
        Column::UsedBy => Key::Num(Some(i64::from(r.used_by_count))),
    }
}

/// Missing values come last whatever the direction.
fn cmp_opt<T>(x: Option<T>, y: Option<T>, f: impl Fn(&T, &T) -> Ordering, desc: bool) -> Ordering {
    match (x, y) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let o = f(&a, &b);
            if desc { o.reverse() } else { o }
        }
    }
}

fn cmp_keys(a: Key<'_>, b: Key<'_>, desc: bool) -> Ordering {
    match (a, b) {
        (Key::Text(x), Key::Text(y)) => cmp_opt(x, y, |a, b| cmp_ci(a, b), desc),
        (Key::Num(x), Key::Num(y)) => cmp_opt(x, y, |a, b| a.cmp(b), desc),
        _ => Ordering::Equal,
    }
}

impl TemplateTables {
    fn rows(&self, kind: Kind) -> Result<&[TemplateRow], EsError> {
        match kind {
            Kind::Composable => Ok(&self.composable),
            Kind::Component => Ok(&self.component),
            Kind::Legacy => self.legacy.as_deref().map_err(Clone::clone),
        }
    }

    /// The text the free-text filter searches, one lowercase string per template of the list:
    /// every column as the screen shows it. Built once per table; `None` for a legacy list that
    /// could not be read.
    pub fn search_text(&self, kind: Kind) -> Option<&crate::search::RowText> {
        let rows = self.rows(kind).ok()?;
        Some(self.search[kind as usize].of(rows, Flags::Yes))
    }

    /// Every composable template that lists `component` in `composed_of`.
    pub fn used_by(&self, component: &str) -> Vec<String> {
        self.composable
            .iter()
            .filter(|t| t.composed_of.iter().any(|c| c == component))
            .map(|t| t.name.clone())
            .collect()
    }

    pub fn len(&self, kind: Kind) -> usize {
        self.rows(kind).map_or(0, <[TemplateRow]>::len)
    }

    pub fn is_empty(&self, kind: Kind) -> bool {
        self.len(kind) == 0
    }

    /// Search, sort, and cut one window. A legacy list that could not be read is an empty
    /// window (the caller reports [`legacy_error`] instead). Pure CPU: see [`template_window`].
    pub fn window(&self, kind: Kind, query: &TemplateQuery) -> Result<TemplateWindow, QueryError> {
        let offset = query.offset.unwrap_or(0) as usize;
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        let desc = match query.dir.as_deref() {
            None | Some("") | Some("asc") => false,
            Some("desc") => true,
            Some(other) => {
                return Err(bad(format!("invalid dir {other:?} (use asc or desc)")));
            }
        };
        let sort = match query.sort.as_deref().filter(|s| !s.is_empty()) {
            None => None,
            Some(name) => Some(Column::parse(name)?),
        };
        let q = query.q.as_deref().unwrap_or("");
        if q.bytes().any(|b| b.is_ascii_control()) {
            return Err(bad("q must not contain control characters"));
        }
        let version = u64::try_from(self.taken_at).unwrap_or(0);
        let Ok(rows) = self.rows(kind) else {
            return Ok(TemplateWindow {
                version,
                taken_at: self.taken_at,
                total: 0,
                matched: 0,
                offset: 0,
                rows: Vec::new(),
            });
        };
        let terms = Terms::new(Some(q));
        let mut ids: Vec<u32> = match self.search_text(kind) {
            Some(text) if !terms.is_any() => (0..rows.len() as u32)
                .filter(|&i| terms.matches(text.get(i as usize)))
                .collect(),
            _ => (0..rows.len() as u32).collect(),
        };
        if let Some(column) = sort {
            ids.sort_by(|&a, &b| {
                cmp_keys(
                    key(&rows[a as usize], column),
                    key(&rows[b as usize], column),
                    desc,
                )
            });
        } else if desc {
            ids.reverse();
        }
        let matched = ids.len();
        let end = matched.min(offset.saturating_add(limit));
        let window = ids[offset.min(end)..end]
            .iter()
            .map(|&i| rows[i as usize].clone())
            .collect();
        Ok(TemplateWindow {
            version,
            taken_at: self.taken_at,
            total: clamp(rows.len()),
            matched: clamp(matched),
            offset: clamp(offset),
            rows: window,
        })
    }
}

/// Runs [`TemplateTables::window`], on the blocking pool when the list is big.
pub async fn template_window(
    tables: Arc<TemplateTables>,
    kind: Kind,
    query: TemplateQuery,
) -> Result<TemplateWindow, QueryError> {
    if tables.len(kind) <= INLINE_ROWS {
        return tables.window(kind, &query);
    }
    tokio::task::spawn_blocking(move || tables.window(kind, &query))
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "template window task failed");
            bad("internal error while reading the templates")
        })?
}

// ---- one template ----

/// The window of a legacy list that could not be read says so; the caller wants the error of
/// Elasticsearch itself when the user asked for that list.
pub fn legacy_error(tables: &TemplateTables) -> Option<EsError> {
    tables.legacy.as_ref().err().cloned()
}

/// Properties Elasticsearch reports for a stored template and refuses in a request (version 9.4
/// and later: "provided a template property which is managed by the system"). The editor starts
/// from the stored body, so they must not be in it, or neither Save nor Simulate would work.
const SYSTEM_FIELDS: [&str; 4] = [
    "created_date",
    "created_date_millis",
    "modified_date",
    "modified_date_millis",
];

fn strip_system_fields(body: &mut Value) {
    if let Some(map) = body.as_object_mut() {
        for key in SYSTEM_FIELDS {
            map.remove(key);
        }
    }
}

/// `GET {kind path}/{name}`: the body of one template. `used_by` is filled by the caller for
/// component templates.
pub async fn template_detail(
    client: &EsClient,
    auth: &BasicAuth,
    kind: Kind,
    name: &str,
    used_by: Vec<String>,
) -> Result<TemplateDetail, EsError> {
    let bytes = client.get_bytes(auth, &kind.path(name)).await?;
    let root: Value = parse_sized(bytes).await?;
    let missing = || EsError::Invalid("the answer does not contain the template".to_owned());
    let body = match kind {
        Kind::Composable => root
            .get("index_templates")
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
            })
            .and_then(|t| t.get("index_template"))
            .cloned(),
        Kind::Component => root
            .get("component_templates")
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
            })
            .and_then(|t| t.get("component_template"))
            .cloned(),
        Kind::Legacy => root.get(name).cloned(),
    }
    .ok_or_else(missing)?;
    let mut body = body;
    strip_system_fields(&mut body);
    Ok(TemplateDetail {
        kind: kind.as_str().to_owned(),
        name: name.to_owned(),
        body,
        used_by,
    })
}

// ---- writes ----

/// `PUT _index_template/{name}` or `PUT _component_template/{name}`; `create` makes
/// Elasticsearch refuse an existing name. Returns the acknowledgement verbatim.
pub async fn put_template(
    client: &EsClient,
    auth: &BasicAuth,
    kind: Kind,
    name: &str,
    body: &Value,
    create: bool,
) -> Result<Value, EsError> {
    let mut path = kind.path(name);
    if create {
        path.push_str("?create=true");
    }
    let bytes = serde_json::to_vec(body).map_err(|e| EsError::Invalid(e.to_string()))?;
    let out = client
        .send_write(
            auth,
            WriteMethod::Put,
            &path,
            Some(Bytes::from(bytes)),
            std::time::Duration::from_secs(60),
        )
        .await?;
    serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))
}

/// `DELETE _index_template/{name}` or `DELETE _component_template/{name}`. Elasticsearch refuses
/// a component template that is in use; its reason comes back unchanged.
pub async fn delete_template(
    client: &EsClient,
    auth: &BasicAuth,
    kind: Kind,
    name: &str,
) -> Result<Value, EsError> {
    let out = client
        .send_write(
            auth,
            WriteMethod::Delete,
            &kind.path(name),
            None,
            std::time::Duration::from_secs(60),
        )
        .await?;
    serde_json::from_slice(&out).map_err(|e| EsError::Invalid(e.to_string()))
}

// ---- simulation ----

#[derive(Deserialize, Default)]
struct Simulated {
    #[serde(default)]
    template: SimulatedTemplate,
    #[serde(default)]
    overlapping: Vec<SimulatedOverlap>,
}

#[derive(Deserialize, Default)]
struct SimulatedTemplate {
    #[serde(default)]
    settings: Value,
    #[serde(default)]
    mappings: Value,
    #[serde(default)]
    aliases: Value,
}

#[derive(Deserialize)]
struct SimulatedOverlap {
    name: String,
    #[serde(default)]
    index_patterns: Vec<String>,
}

fn object(v: Value) -> Value {
    if v.is_object() {
        v
    } else {
        Value::Object(Map::new())
    }
}

/// `POST _index_template/_simulate` with a template body, or `_simulate/{name}` (no body) for a
/// stored one: the settings, mappings, and aliases an index would get.
pub async fn simulate(
    client: &EsClient,
    auth: &BasicAuth,
    name: Option<&str>,
    body: Option<&Value>,
) -> Result<TemplateSimulation, EsError> {
    let path = match name {
        Some(n) => format!("/_index_template/_simulate/{}", path_segment(n)),
        None => "/_index_template/_simulate".to_owned(),
    };
    let payload = match body {
        Some(b) => Some(Bytes::from(
            serde_json::to_vec(b).map_err(|e| EsError::Invalid(e.to_string()))?,
        )),
        None => None,
    };
    let out = client
        .send_write(
            auth,
            WriteMethod::Post,
            &path,
            payload,
            std::time::Duration::from_secs(30),
        )
        .await?;
    let sim: Simulated = parse_sized(out).await?;
    Ok(TemplateSimulation {
        settings: flatten_settings(&sim.template.settings),
        mappings: object(sim.template.mappings),
        aliases: object(sim.template.aliases),
        overlapping: sim
            .overlapping
            .into_iter()
            .map(|o| TemplateRef {
                name: o.name,
                index_patterns: o.index_patterns,
                priority: None,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn system_managed_properties_are_not_in_the_body_to_edit() {
        let mut body = json!({
            "index_patterns": ["a-*"],
            "template": {"settings": {}},
            "created_date": "2026-11-06T10:00:00.000Z",
            "created_date_millis": 1,
            "modified_date": "2026-11-06T10:00:00.000Z",
            "modified_date_millis": 2,
            "version": 3
        });
        strip_system_fields(&mut body);
        assert_eq!(
            body,
            json!({"index_patterns": ["a-*"], "template": {"settings": {}}, "version": 3})
        );
        let mut not_an_object = json!([1]);
        strip_system_fields(&mut not_an_object);
        assert_eq!(not_an_object, json!([1]));
    }

    fn name_error(name: &str) -> String {
        let QueryError::BadRequest(m) = validate_template_name(name).expect_err("refused");
        m
    }

    #[test]
    fn names_accepted() {
        for n in [
            "a",
            "logs-template",
            "My_Template.v2",
            ".hidden",
            "a:b",
            "ünï",
        ] {
            assert!(validate_template_name(n).is_ok(), "{n}");
        }
        assert!(validate_template_name(&"a".repeat(255)).is_ok());
    }

    #[test]
    fn names_refused() {
        for n in [
            "", ".", "..", "_x", "-x", "+x", "a b", "a,b", "a/b", "a\\b", "a*b", "a?b", "a\"b",
            "a<b", "a>b", "a|b", "a#b", "a\nb", "a\u{7f}b",
        ] {
            assert!(validate_template_name(n).is_err(), "{n:?}");
        }
        assert!(name_error(&"a".repeat(256)).contains("255"));
        assert!(name_error("_x").contains("start"));
    }

    #[test]
    fn kinds_and_read_only() {
        assert_eq!(Kind::parse("composable").unwrap(), Kind::Composable);
        assert_eq!(Kind::parse("legacy").unwrap().as_str(), "legacy");
        assert!(Kind::parse("other").is_err());
        assert!(Kind::Legacy.writable().is_err());
        assert!(Kind::Component.writable().is_ok());
        assert_eq!(Kind::Composable.path("a b"), "/_index_template/a%20b");
        assert_eq!(Kind::Legacy.path(""), "/_template");
    }

    #[test]
    fn body_must_be_an_object() {
        assert!(parse_template_body(json!({})).is_ok());
        assert!(parse_template_body(json!([1])).is_err());
        assert!(parse_template_body(json!("x")).is_err());
        assert!(parse_template_body(Value::Null).is_err());
    }

    fn tables() -> TemplateTables {
        let composable = json!({"index_templates": [
            {"name": "logs", "index_template": {
                "index_patterns": ["logs-*"], "priority": 200, "composed_of": ["c-base", "c-logs"],
                "data_stream": {}, "version": 3, "_meta": {"owner": "x"}, "allow_auto_create": true}},
            {"name": "logs-app", "index_template": {
                "index_patterns": ["logs-app-*"], "priority": 300, "composed_of": ["c-base"]}},
            {"name": "metrics", "index_template": {
                "index_patterns": ["metrics-*"], "priority": 100}},
            {"name": "bare", "index_template": {}},
        ]});
        let component = json!({"component_templates": [
            {"name": "c-base", "component_template": {"version": 1, "_meta": {}}},
            {"name": "c-logs", "component_template": {}},
            {"name": "c-unused"},
        ]});
        let legacy = json!({
            "old-b": {"order": 5, "index_patterns": ["old-*"], "version": 2},
            "old-a": {"index_patterns": ["a-*", "b-*"]},
        });
        parse_tables(
            composable.to_string().as_bytes(),
            component.to_string().as_bytes(),
            Ok(legacy.to_string().as_bytes()),
            1000,
        )
        .expect("parses")
    }

    fn names(w: &TemplateWindow) -> Vec<&str> {
        w.rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn list_parsing_of_the_filter_path_shapes() {
        let t = tables();
        let w = t
            .window(Kind::Composable, &TemplateQuery::default())
            .unwrap();
        assert_eq!(names(&w), ["bare", "logs", "logs-app", "metrics"]);
        let logs = &w.rows[1];
        assert_eq!(logs.priority, Some(200));
        assert_eq!(logs.composed_of, ["c-base", "c-logs"]);
        assert!(logs.data_stream && logs.has_meta);
        assert_eq!(logs.version, Some(3));
        assert_eq!(logs.allow_auto_create, Some(true));
        let bare = &w.rows[0];
        assert!(!bare.data_stream && !bare.has_meta);
        assert!(bare.index_patterns.is_empty() && bare.priority.is_none());
        assert!(w.total == 4 && w.matched == 4);
        // `{}` answers (nothing listed) are fine.
        let empty = parse_tables(b"{}", b"{}", Ok(b"{}"), 1).unwrap();
        assert!(empty.is_empty(Kind::Composable) && empty.is_empty(Kind::Legacy));
    }

    #[test]
    fn used_by_is_computed_from_the_same_snapshot() {
        let t = tables();
        let w = t
            .window(Kind::Component, &TemplateQuery::default())
            .unwrap();
        assert_eq!(names(&w), ["c-base", "c-logs", "c-unused"]);
        assert_eq!(w.rows[0].used_by, ["logs", "logs-app"]);
        assert_eq!(w.rows[0].used_by_count, 2);
        assert_eq!(w.rows[1].used_by, ["logs"]);
        assert_eq!(w.rows[2].used_by_count, 0);
        assert!(w.rows[0].has_meta && !w.rows[1].has_meta);
        assert_eq!(t.used_by("c-base"), ["logs", "logs-app"]);
        assert!(t.used_by("nothing").is_empty());
    }

    #[test]
    fn used_by_in_a_row_is_capped_but_counted() {
        let templates: Vec<Value> = (0..25)
            .map(|i| json!({"name": format!("t{i:02}"), "index_template": {"composed_of": ["c"]}}))
            .collect();
        let t = parse_tables(
            json!({"index_templates": templates}).to_string().as_bytes(),
            json!({"component_templates": [{"name": "c"}]})
                .to_string()
                .as_bytes(),
            Ok(b"{}"),
            1,
        )
        .unwrap();
        let w = t
            .window(Kind::Component, &TemplateQuery::default())
            .unwrap();
        assert_eq!(w.rows[0].used_by.len(), 10);
        assert_eq!(w.rows[0].used_by_count, 25);
        assert_eq!(t.used_by("c").len(), 25);
    }

    #[test]
    fn overlap_hint() {
        let t = tables();
        let w = t
            .window(Kind::Composable, &TemplateQuery::default())
            .unwrap();
        let logs = w.rows.iter().find(|r| r.name == "logs").unwrap();
        assert_eq!(logs.overlaps, ["logs-app"]);
        let app = w.rows.iter().find(|r| r.name == "logs-app").unwrap();
        assert_eq!(app.overlaps, ["logs"]);
        let metrics = w.rows.iter().find(|r| r.name == "metrics").unwrap();
        assert_eq!(metrics.overlaps_count, 0);
    }

    #[test]
    fn legacy_rows() {
        let t = tables();
        let w = t.window(Kind::Legacy, &TemplateQuery::default()).unwrap();
        assert_eq!(names(&w), ["old-a", "old-b"]);
        assert_eq!(w.rows[1].order, Some(5));
        assert_eq!(w.rows[0].index_patterns, ["a-*", "b-*"]);
    }

    #[test]
    fn a_refused_legacy_read_does_not_break_the_other_lists() {
        let t = parse_tables(b"{}", b"{}", Err(EsError::from_response(403, b"{}")), 1).unwrap();
        let w = t.window(Kind::Legacy, &TemplateQuery::default()).unwrap();
        assert!(w.rows.is_empty());
        assert!(legacy_error(&t).is_some());
        assert_eq!(t.len(Kind::Composable), 0);
    }

    fn q(sort: &str, dir: &str, text: &str) -> TemplateQuery {
        TemplateQuery {
            sort: Some(sort.to_owned()),
            dir: Some(dir.to_owned()),
            q: Some(text.to_owned()),
            ..TemplateQuery::default()
        }
    }

    #[test]
    fn sorting_puts_missing_values_last_in_both_directions() {
        let t = tables();
        let asc = t
            .window(Kind::Composable, &q("priority", "asc", ""))
            .unwrap();
        assert_eq!(names(&asc), ["metrics", "logs", "logs-app", "bare"]);
        let desc = t
            .window(Kind::Composable, &q("priority", "desc", ""))
            .unwrap();
        assert_eq!(names(&desc), ["logs-app", "logs", "metrics", "bare"]);
        let ds = t
            .window(Kind::Composable, &q("data_stream", "asc", ""))
            .unwrap();
        assert_eq!(ds.rows[0].name, "logs");
        let name_desc = t.window(Kind::Composable, &q("name", "desc", "")).unwrap();
        assert_eq!(names(&name_desc), ["metrics", "logs-app", "logs", "bare"]);
        let used = t
            .window(Kind::Component, &q("used_by", "desc", ""))
            .unwrap();
        assert_eq!(used.rows[0].name, "c-base");
        let version = t
            .window(Kind::Component, &q("version", "desc", ""))
            .unwrap();
        assert_eq!(version.rows[0].name, "c-base");
        assert!(t.window(Kind::Composable, &q("nope", "asc", "")).is_err());
        assert!(t.window(Kind::Composable, &q("name", "up", "")).is_err());
    }

    #[test]
    fn search_covers_names_patterns_and_components() {
        let t = tables();
        // `logs` lists `logs-app` in its overlaps column, so every column is searched.
        let by_name = t.window(Kind::Composable, &q("", "", "APP")).unwrap();
        assert_eq!(names(&by_name), ["logs", "logs-app"]);
        let by_name = t
            .window(Kind::Composable, &q("", "", "logs-app 300"))
            .unwrap();
        assert_eq!(names(&by_name), ["logs-app"]);
        let by_pattern = t.window(Kind::Composable, &q("", "", "metrics-")).unwrap();
        assert_eq!(names(&by_pattern), ["metrics"]);
        let by_component = t.window(Kind::Composable, &q("", "", "c-logs")).unwrap();
        assert_eq!(names(&by_component), ["logs"]);
        let glob = t.window(Kind::Composable, &q("", "", "log*")).unwrap();
        assert_eq!(names(&glob), ["logs", "logs-app"]);
        assert_eq!(glob.matched, 2);
        assert_eq!(glob.total, 4);
        assert!(t.window(Kind::Composable, &q("", "", "a\u{1}")).is_err());
    }

    #[test]
    fn paging() {
        let t = tables();
        let w = t
            .window(
                Kind::Composable,
                &TemplateQuery {
                    offset: Some(1),
                    limit: Some(2),
                    ..TemplateQuery::default()
                },
            )
            .unwrap();
        assert_eq!(names(&w), ["logs", "logs-app"]);
        assert_eq!(w.offset, 1);
        let past = t
            .window(
                Kind::Composable,
                &TemplateQuery {
                    offset: Some(50),
                    ..TemplateQuery::default()
                },
            )
            .unwrap();
        assert!(past.rows.is_empty());
    }
}
