//! Types of the console's field-name completion: `GET /api/c/{c}/mapping-fields?index=...`.
//! Types only, no logic.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Query of `GET /api/c/{c}/mapping-fields`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "MappingFieldsQuery.ts")]
pub struct MappingFieldsQuery {
    /// An index, alias, data stream, or pattern (comma lists allowed).
    pub index: Option<String>,
}

/// One mapped field, flattened: `user.name`, `title.keyword` (a multi-field), ...
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "MappingField.ts")]
pub struct MappingField {
    /// The full dotted path.
    pub name: String,
    /// The mapping type (`keyword`, `text`, `date`, ..., `object`, `nested`); `mixed` when the
    /// indices of the target disagree.
    pub kind: String,
}

/// Why no field names are listed for a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "MappingFieldsRefusal.ts")]
#[serde(rename_all = "snake_case")]
pub enum MappingFieldsRefusal {
    /// The target matches more indices than the completion reads (the bound is `max_indices`).
    TooManyIndices,
    /// A pattern whose width could not be checked (the account may not resolve names).
    WidthUnknown,
}

/// The answer of `GET /api/c/{c}/mapping-fields`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "MappingFields.ts")]
pub struct MappingFields {
    pub target: String,
    /// Concrete indices the target resolves to (0 when it could not be counted).
    pub indices_total: u32,
    /// The bound on indices the completion reads.
    pub max_indices: u32,
    /// Sorted by name, at most `max_fields`.
    pub fields: Vec<MappingField>,
    pub max_fields: u32,
    /// More fields exist than were listed.
    pub truncated: bool,
    /// Set when `fields` is empty on purpose.
    pub refused: Option<MappingFieldsRefusal>,
}
