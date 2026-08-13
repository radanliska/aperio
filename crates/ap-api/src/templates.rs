//! Types of the Templates screen (ARCHITECTURE 5.20): the paged lists of composable, component,
//! and legacy templates, one template with its full body, and the simulation of a template.
//! Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::TemplateRef;

/// Query string of `GET /api/c/{c}/templates/{kind}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TemplateQuery.ts")]
pub struct TemplateQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// `name` (default), `index_patterns`, `priority`, `order`, `composed_of`, `data_stream`,
    /// `version`, `has_meta`, `allow_auto_create`, `overlaps`, or `used_by`; unknown is a 400.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Case-insensitive substring over the name, the index patterns, and `composed_of`, or a glob
    /// when it contains `*`.
    pub q: Option<String>,
}

/// One row of a template list. The same shape serves the three kinds; fields that do not apply
/// to a kind are empty, `null`, or `false`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TemplateRow.ts")]
pub struct TemplateRow {
    pub name: String,
    /// Composable and legacy templates.
    pub index_patterns: Vec<String>,
    /// Composable templates; `null` when unset (Elasticsearch treats it as 0).
    #[ts(type = "number | null")]
    pub priority: Option<i64>,
    /// Legacy templates only.
    #[ts(type = "number | null")]
    pub order: Option<i64>,
    /// Composable templates: the component templates, in order.
    pub composed_of: Vec<String>,
    /// Composable templates: true when the template creates data streams.
    pub data_stream: bool,
    #[ts(type = "number | null")]
    pub version: Option<i64>,
    /// True when the template has a `_meta` object.
    pub has_meta: bool,
    /// Composable templates: `allow_auto_create` when set.
    pub allow_auto_create: Option<bool>,
    /// Composable templates: the first names of the other templates whose patterns overlap
    /// (an approximation, see the architecture notes); at most 10.
    pub overlaps: Vec<String>,
    /// Composable templates: the number of overlapping templates.
    pub overlaps_count: u32,
    /// Component templates: the first composable templates that list it in `composed_of`; at
    /// most 10 (the detail has all).
    pub used_by: Vec<String>,
    /// Component templates: the number of composable templates that use it.
    pub used_by_count: u32,
}

/// `GET /api/c/{c}/templates/{kind}`: a window of the sorted, searched list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TemplateWindow.ts")]
pub struct TemplateWindow {
    /// The fetch time in epoch milliseconds (also in the `ETag`).
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    pub total: u32,
    /// Rows after `q`.
    pub matched: u32,
    pub offset: u32,
    pub rows: Vec<TemplateRow>,
}

/// `GET /api/c/{c}/templates/{kind}/{name}`: the body as Elasticsearch stores it.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TemplateDetail.ts")]
pub struct TemplateDetail {
    /// `composable`, `component`, or `legacy`.
    pub kind: String,
    pub name: String,
    /// The template definition without its name: for a composable template the content of
    /// `index_template`, for a component template that of `component_template`.
    #[ts(type = "Record<string, unknown>")]
    pub body: Value,
    /// Component templates: every composable template that lists it in `composed_of`.
    pub used_by: Vec<String>,
}

/// The result of `POST _index_template/_simulate[/{name}]`: what an index created from this
/// template would get.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TemplateSimulation.ts")]
pub struct TemplateSimulation {
    /// Flat keys, `index.` prefixed.
    #[ts(type = "Record<string, unknown>")]
    pub settings: Map<String, Value>,
    #[ts(type = "Record<string, unknown>")]
    pub mappings: Value,
    #[ts(type = "Record<string, unknown>")]
    pub aliases: Value,
    /// Other templates with overlapping patterns, as Elasticsearch reports them.
    pub overlapping: Vec<TemplateRef>,
}
