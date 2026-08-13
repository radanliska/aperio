//! Types of the Aliases screen (ARCHITECTURE 5.18): the paged alias list, the aliases of one
//! index, and the `POST _aliases` actions. Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// Query string of `GET /api/c/{c}/aliases`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AliasQuery.ts")]
pub struct AliasQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// `alias` (default), `index`, `filter`, `index_routing`, `search_routing`,
    /// `is_write_index`, or `is_hidden`; unknown is a 400.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Case-insensitive substring over the alias and the index name, or a glob over the whole
    /// name when it contains `*`.
    pub q: Option<String>,
}

/// One row of the alias list: one alias on one index.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AliasRow.ts")]
pub struct AliasRow {
    pub alias: String,
    pub index: String,
    /// True when the alias has a filter (the filter itself is fetched on demand).
    pub filter: bool,
    /// Empty when there is none.
    pub index_routing: String,
    /// Empty when there is none.
    pub search_routing: String,
    /// `null` when not set (Elasticsearch then treats a single index as the write index).
    pub is_write_index: Option<bool>,
    pub is_hidden: bool,
}

/// `GET /api/c/{c}/aliases`: a window of the sorted, searched list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AliasWindow.ts")]
pub struct AliasWindow {
    /// The fetch time in epoch milliseconds (also in the `ETag`); changes when the cached list
    /// was refetched.
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    /// Aliases kept (at most 200000).
    pub total: u32,
    /// Rows after `q`.
    pub matched: u32,
    pub offset: u32,
    /// True when Elasticsearch returned more rows than the 200000 kept.
    pub truncated: bool,
    pub rows: Vec<AliasRow>,
}

/// An alias of one index, with its filter.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AliasInfo.ts")]
pub struct AliasInfo {
    pub alias: String,
    /// The filter as Elasticsearch returns it; `null` when there is none.
    #[ts(type = "Record<string, unknown> | null")]
    pub filter: Option<Value>,
    pub index_routing: String,
    pub search_routing: String,
    pub is_write_index: Option<bool>,
    pub is_hidden: bool,
}

/// Query string of `GET /api/c/{c}/indices/{name}/aliases`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexAliasesQuery.ts")]
pub struct IndexAliasesQuery {
    /// Only this alias (a concrete name); an alias the index does not have is a 404.
    pub alias: Option<String>,
}

/// `GET /api/c/{c}/indices/{name}/aliases`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexAliases.ts")]
pub struct IndexAliases {
    pub index: String,
    pub aliases: Vec<AliasInfo>,
}

/// The `add` action of `POST _aliases`. One of `index` and `indices`, one of `alias` and
/// `aliases`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AliasAdd.ts")]
#[serde(deny_unknown_fields)]
pub struct AliasAdd {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub index: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub indices: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub aliases: Option<Vec<String>>,
    /// A query (a JSON object).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "Record<string, unknown>")]
    pub filter: Option<Value>,
    /// Sets both routings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub routing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub index_routing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search_routing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub is_write_index: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub is_hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub must_exist: Option<bool>,
}

/// The `remove` action of `POST _aliases`. Names may contain `*`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AliasRemove.ts")]
#[serde(deny_unknown_fields)]
pub struct AliasRemove {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub index: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub indices: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub aliases: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub must_exist: Option<bool>,
}

/// One action: `{"add": {...}}` or `{"remove": {...}}`. `remove_index` is not offered.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AliasAction.ts")]
#[serde(rename_all = "snake_case")]
pub enum AliasAction {
    Add(AliasAdd),
    Remove(AliasRemove),
}

/// Body of `POST /api/c/{c}/aliases`: at most 100 actions, applied by Elasticsearch in order
/// and atomically.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AliasActionsRequest.ts")]
pub struct AliasActionsRequest {
    pub actions: Vec<AliasAction>,
}
