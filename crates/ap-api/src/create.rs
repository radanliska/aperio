//! Types of the Create index screen (ARCHITECTURE 5.20): the acknowledgement of `PUT
//! /indices/{name}`, the definition of an existing index (for "copy from existing"), and the
//! preview of the index template that would apply to a name. Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

/// Query string of `GET /api/c/{c}/index-template-preview`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TemplatePreviewQuery.ts")]
pub struct TemplatePreviewQuery {
    /// The index name to simulate (validated like a new index name).
    pub name: Option<String>,
}

/// The answer of Elasticsearch to `PUT /{index}`, as it is.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CreateIndexAck.ts")]
pub struct CreateIndexAck {
    pub acknowledged: bool,
    pub shards_acknowledged: bool,
    pub index: String,
}

/// Settings (flat keys, read-only keys removed) and mappings of an existing index.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexDefinition.ts")]
pub struct IndexDefinition {
    pub name: String,
    /// Flat keys such as `index.number_of_shards`; values are strings, as Elasticsearch
    /// reports them.
    #[ts(type = "Record<string, unknown>")]
    pub settings: Map<String, Value>,
    #[ts(type = "Record<string, unknown>")]
    pub mappings: Value,
    /// The keys that were left out because they cannot be set at creation.
    pub removed_keys: Vec<String>,
}

/// A template that matches the simulated name.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TemplateRef.ts")]
pub struct TemplateRef {
    pub name: String,
    pub index_patterns: Vec<String>,
    /// Only known for the template that wins (it is looked up in the template list).
    #[ts(type = "number | null")]
    pub priority: Option<i64>,
}

/// What `POST _index_template/_simulate_index/{name}` says would apply to a new index.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "TemplatePreview.ts")]
pub struct TemplatePreview {
    pub name: String,
    /// True when some template applies (settings, mappings, or aliases are not all empty, or a
    /// matching template was found).
    pub matched: bool,
    /// The template that wins, when it could be determined (needs the privilege to list
    /// templates; `null` otherwise).
    pub template: Option<TemplateRef>,
    /// Flat keys, `index.` prefixed, as in the definition.
    #[ts(type = "Record<string, unknown>")]
    pub settings: Map<String, Value>,
    #[ts(type = "Record<string, unknown>")]
    pub mappings: Value,
    #[ts(type = "Record<string, unknown>")]
    pub aliases: Value,
    /// Templates that match as well but lose, as Elasticsearch reports them.
    pub overlapping: Vec<TemplateRef>,
}
