//! Types of the Data explorer (ARCHITECTURE 5.37): the columns of an index, a window of its
//! documents, one document, and the insert, edit, and delete requests. Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// How the search box text is interpreted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocSearchMode.ts")]
#[serde(rename_all = "snake_case")]
pub enum DocSearchMode {
    /// `simple_query_string` (default): never fails on a stray quote or bracket.
    #[default]
    Simple,
    /// `query_string`: field names, ranges, boolean operators; a syntax error is a 400.
    QueryString,
    /// The text is one or more document ids (whitespace or comma separated): an `ids` query.
    Id,
}

/// Refresh behavior of a write.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocRefresh.ts")]
#[serde(rename_all = "snake_case")]
pub enum DocRefresh {
    /// Wait until the change is visible to search (`refresh=wait_for`, default).
    #[default]
    WaitFor,
    /// Return at once (`refresh=false`); the document shows in lists after the next refresh.
    None,
}

/// Why a column cannot be sorted (the marker the shared table header shows as a tooltip).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocUnsortable.ts")]
#[serde(rename_all = "snake_case")]
pub enum DocUnsortable {
    /// `text` field without doc values; no `keyword` sub-field to sort by.
    Text,
    /// `_id` (sorting on it is disabled by default in Elasticsearch 8 and 9).
    Id,
    /// `object`, `nested`, `flattened`, `geo_*`, `binary`, `dense_vector`, `percolator`, ...
    Structured,
    /// The same field has different types in the indices of the target.
    MixedTypes,
    /// The field has `doc_values: false`.
    NoDocValues,
}

/// One column of the table, a top-level field of the mapping (or the pseudo columns `_id`,
/// `_index`).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocColumn.ts")]
pub struct DocColumn {
    /// Top-level field name, as in `_source` (`_id` and `_index` for the pseudo columns).
    pub name: String,
    /// Elasticsearch mapping type (`keyword`, `long`, `date`, `text`, `object`, ...);
    /// `object` for a field with `properties` and no type, `mixed` when indices disagree.
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub kind: String,
    pub sortable: bool,
    /// The field to send in `sort` (for example `title.keyword` for a `text` field with a
    /// `keyword` sub-field); `name` itself when `sort_field` is absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sort_field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unsortable: Option<DocUnsortable>,
    /// Human-readable reason, shown next to the marker (US English).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unsortable_reason: Option<String>,
    /// Shown by default (the first 8 columns, `_id` first).
    pub default_visible: bool,
}

/// Whether the user may write through the explorer, and why not.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocWritePolicy.ts")]
pub struct DocWritePolicy {
    /// False when the administrator set `features.data_explorer_write = false`.
    pub allowed: bool,
    /// Machine-readable: `safeguard` when not allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason_code: Option<String>,
    /// Text shown in the read-only banner.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// The concrete index or data stream an insert goes to: the index itself, the write index
    /// of an alias (or its only index), the data stream. `None` for a pattern or an alias with
    /// several indices and no write index: inserts are then offered only after picking an index.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub insert_target: Option<String>,
}

/// `GET /api/c/{c}/indices/{name}/docs/columns`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocColumns.ts")]
pub struct DocColumns {
    /// The target as typed: an index, an alias, a data stream, or a pattern.
    pub target: String,
    /// The concrete indices the target resolves to (at most 100 listed).
    pub indices: Vec<String>,
    pub indices_total: u32,
    /// At most 200 columns, mapping order, `_id` first (and `_index` second when the target
    /// resolves to more than one index).
    pub columns: Vec<DocColumn>,
    /// Top-level fields of the mapping before the cap.
    pub fields_total: u32,
    pub truncated: bool,
    pub write: DocWritePolicy,
}

/// Query string of `GET /api/c/{c}/indices/{name}/docs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocQuery.ts")]
pub struct DocQuery {
    /// Default 0. `offset + limit` over the reachable window (10000) is a 400.
    pub offset: Option<u32>,
    /// Default 50, at most 200.
    pub limit: Option<u32>,
    /// A `DocColumn.sort_field` (or `name`); unknown or unsortable is a 400. Absent: index order.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Search text, at most 1024 characters. Empty: all documents.
    pub q: Option<String>,
    /// Default `simple`.
    pub mode: Option<DocSearchMode>,
    /// Comma-separated column names to return (at most 30); absent: the default columns.
    pub cols: Option<String>,
}

/// One row: a document with the selected top-level fields only.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocRow.ts")]
pub struct DocRow {
    /// The concrete index (never an alias).
    pub index: String,
    pub id: String,
    #[ts(type = "number")]
    pub seq_no: i64,
    #[ts(type = "number")]
    pub primary_term: i64,
    /// Custom routing, when the document has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub routing: Option<String>,
    /// The requested top-level fields from `_source` (absent fields are absent), values cut by
    /// the server as listed in `truncated`.
    #[ts(type = "Record<string, unknown>")]
    pub fields: Value,
    /// Names of fields whose value was cut for the list (strings over 1000 characters, arrays
    /// and objects over 1 KiB serialized). The detail route has the full value.
    pub truncated: Vec<String>,
}

/// `GET /api/c/{c}/indices/{name}/docs`: one window of the sorted, searched documents.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocWindow.ts")]
pub struct DocWindow {
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Matching documents, exact up to 10001 (see `total_relation`).
    #[ts(type = "number")]
    pub total: u64,
    /// `eq` or `gte` (more than 10000 matched).
    pub total_relation: String,
    pub offset: u32,
    pub limit: u32,
    /// Rows reachable by paging: `min(total, max_result_window)`. When `total` is larger the UI
    /// says to narrow the search or change the sort.
    pub reachable: u32,
    pub took_ms: u32,
    /// The search hit its 10 s timeout; rows are what was found so far.
    pub timed_out: bool,
    /// Shards that failed (their documents are missing from rows and total).
    pub shards_failed: u32,
    pub rows: Vec<DocRow>,
}

/// `GET /api/c/{c}/indices/{name}/docs/{id}?index=<concrete>[&routing=<r>]`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocDetail.ts")]
pub struct DocDetail {
    pub index: String,
    pub id: String,
    #[ts(type = "number")]
    pub seq_no: i64,
    #[ts(type = "number")]
    pub primary_term: i64,
    #[ts(type = "number")]
    pub version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub routing: Option<String>,
    /// The whole `_source`.
    #[ts(type = "Record<string, unknown>")]
    pub source: Value,
    /// Size of the `_source` as Elasticsearch returned it.
    #[ts(type = "number")]
    pub source_bytes: u64,
    /// True when an integer beyond 2^53 is in the source (the browser would round it): the UI
    /// shows the document but disables editing, and says why.
    pub lossy_numbers: bool,
    /// The index has `_source` disabled or excludes fields: editing would drop data, so the
    /// UI disables it with this reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub edit_blocked: Option<String>,
}

/// The kind of write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocWriteOp.ts")]
#[serde(rename_all = "snake_case")]
pub enum DocWriteOp {
    /// `POST /docs`: new document, `op_type=create`.
    Create,
    /// `PUT /docs/{id}`: replace the whole `_source` under optimistic concurrency.
    Update,
    /// `DELETE /docs/{id}` under optimistic concurrency.
    Delete,
}

/// Body of `POST /docs` (insert), `PUT /docs/{id}` (edit), and `DELETE /docs/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocWriteRequest.ts")]
pub struct DocWriteRequest {
    /// The concrete index (a data stream name for an insert into a data stream). The path
    /// `{name}` is only the target the screen was opened on and is not used for the write.
    pub index: String,
    /// Insert: optional id (absent: Elasticsearch generates one). Edit and delete: ignored,
    /// the id is in the path.
    #[serde(default)]
    #[ts(optional)]
    pub id: Option<String>,
    /// Insert and edit: the new `_source`, a JSON object. Delete: absent.
    #[serde(default)]
    #[ts(type = "Record<string, unknown>", optional)]
    pub source: Option<Value>,
    /// Edit and delete: required, from the `DocDetail` the user saw.
    #[serde(default)]
    #[ts(type = "number", optional)]
    pub if_seq_no: Option<i64>,
    #[serde(default)]
    #[ts(type = "number", optional)]
    pub if_primary_term: Option<i64>,
    #[serde(default)]
    #[ts(optional)]
    pub routing: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub refresh: Option<DocRefresh>,
    /// Must be `true` for every write (the UI sets it after the confirm dialog); otherwise 400
    /// `confirmation_required`. `DELETE` carries the body too.
    #[serde(default)]
    pub confirmed: bool,
    /// Delete only: the id the user typed in the confirmation, which must equal the id of the
    /// path exactly; otherwise 400 `confirmation_required`.
    #[serde(default)]
    #[ts(optional)]
    pub confirm_id: Option<String>,
}

/// Answer of a write.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DocWriteResult.ts")]
pub struct DocWriteResult {
    pub op: DocWriteOp,
    pub index: String,
    pub id: String,
    /// Elasticsearch's `result`: `created`, `updated`, or `deleted`.
    pub result: String,
    #[ts(type = "number")]
    pub version: i64,
    #[ts(type = "number")]
    pub seq_no: i64,
    #[ts(type = "number")]
    pub primary_term: i64,
    /// False when the request used `refresh = none`.
    pub refreshed: bool,
    pub shards_successful: u32,
    pub shards_failed: u32,
}
