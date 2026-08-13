//! Types of the cluster settings catalog (`GET /api/c/{c}/settings/catalog`, ARCHITECTURE 5.9).
//!
//! Elasticsearch publishes no metadata about which settings are dynamic or what type they have,
//! so aperio ships a catalog of the dynamic cluster settings it knows (one data file in
//! `ap-es`, filtered per Elasticsearch major version).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Value type of a catalog setting; decides the control the editor shows and the client-side
/// validation. Elasticsearch stays the judge of the final value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "CatalogType.ts")]
pub enum CatalogType {
    Boolean,
    Integer,
    Float,
    String,
    /// A time value with a unit (`30s`, `5m`, `1h`, `-1`, `0`).
    Duration,
    /// A byte size with a unit (`512mb`, `1gb`, `-1`).
    Bytes,
    /// A percentage (`85%`) or a ratio from 0 to 1.
    Percent,
    /// A byte size or a percentage (disk watermarks, memory limits).
    BytesOrPercent,
    /// One of `values`.
    Enum,
    /// A list of strings (comma separated in the editor, an array on the wire).
    List,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CatalogEntry.ts")]
pub struct CatalogEntry {
    /// An exact key, or a pattern in which `*` stands for one or more characters
    /// (`logger.*`, `cluster.remote.*.seeds`).
    pub key: String,
    #[serde(rename = "type")]
    pub kind: CatalogType,
    /// Allowed values of an `enum`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub values: Option<Vec<String>>,
    /// Smallest allowed number (`integer` and `float`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub min: Option<f64>,
    /// Largest allowed number (`integer` and `float`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max: Option<f64>,
    /// Key into [`SettingsCatalog::docs`]: the documentation page of the setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub doc: Option<String>,
    /// One short sentence.
    pub desc: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SettingsCatalogQuery.ts")]
pub struct SettingsCatalogQuery {
    /// Elasticsearch major version (8 or 9); other values pick the nearest, absent means 9.
    pub major: Option<u32>,
}

/// The dynamic cluster settings known for one Elasticsearch major version.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SettingsCatalog.ts")]
pub struct SettingsCatalog {
    /// The major version these entries apply to.
    pub major: u32,
    /// Documentation base URL; a page is `doc_base + docs[entry.doc]`.
    pub doc_base: String,
    #[ts(type = "Record<string, string>")]
    pub docs: BTreeMap<String, String>,
    /// Exact keys that match a pattern entry but are NOT dynamic (for example `logger.level`).
    pub static_exceptions: Vec<String>,
    pub entries: Vec<CatalogEntry>,
}
