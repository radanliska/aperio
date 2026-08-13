//! Types of the Analysis screen (ARCHITECTURE 5.19): `POST /api/c/{c}/analyze` and
//! `GET /api/c/{c}/analysis/{index}`. Types only, no logic.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// The text to analyze: one string or a list of strings.
#[derive(Clone, Deserialize, Serialize, TS)]
#[serde(untagged)]
#[ts(export, export_to = "AnalyzeText.ts")]
pub enum AnalyzeText {
    One(String),
    Many(Vec<String>),
}

/// Body of `POST /api/c/{c}/analyze`; forwarded to `POST [/{index}]/_analyze`.
///
/// Pick at most one way to name the analysis: `analyzer`, `normalizer`, `field` (needs `index`),
/// or a custom chain made of `tokenizer`, `filter`, and `char_filter`. With none of them
/// Elasticsearch uses the default analyzer of the index (or `standard`).
#[derive(Clone, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export, export_to = "AnalyzeRequest.ts")]
pub struct AnalyzeRequest {
    /// A concrete index name; absent for the built-in components only.
    #[serde(default)]
    #[ts(optional)]
    pub index: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub analyzer: Option<String>,
    /// A field of `index`: its analyzer is used.
    #[serde(default)]
    #[ts(optional)]
    pub field: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub normalizer: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub tokenizer: Option<String>,
    /// Token filters: names, or definition objects (`{"type": "stop", "stopwords": [...]}`).
    #[serde(default)]
    #[ts(type = "Array<string | Record<string, unknown>>", optional)]
    pub filter: Option<Vec<Value>>,
    /// Character filters: names, or definition objects.
    #[serde(default)]
    #[ts(type = "Array<string | Record<string, unknown>>", optional)]
    pub char_filter: Option<Vec<Value>>,
    /// Required: at most 10 strings and 64 KiB in total.
    pub text: AnalyzeText,
    /// Ask for the output of every stage.
    #[serde(default)]
    #[ts(optional)]
    pub explain: Option<bool>,
    /// With `explain`: the token attributes to report (for example `keyword`).
    #[serde(default)]
    #[ts(optional)]
    pub attributes: Option<Vec<String>>,
}

// The text can be anything the user pasted: it is never printed.
impl std::fmt::Debug for AnalyzeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnalyzeRequest")
            .field("index", &self.index)
            .field("text", &"<redacted>")
            .finish_non_exhaustive()
    }
}

/// One token. `attributes` holds what Elasticsearch adds in an explain answer (`bytes`,
/// `keyword`, `termFrequency`, ...), absent when there is nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AnalysisToken.ts")]
pub struct AnalysisToken {
    pub token: String,
    pub start_offset: u32,
    pub end_offset: u32,
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub kind: String,
    pub position: u32,
    /// Absent when Elasticsearch does not send it (it is 1 for most tokens).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub position_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown>", optional)]
    pub attributes: Option<std::collections::BTreeMap<String, Value>>,
}

/// A character filter's output: one string per input text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AnalysisCharFilter.ts")]
pub struct AnalysisCharFilter {
    pub name: String,
    pub filtered_text: Vec<String>,
}

/// A tokenizer, token filter, or built-in analyzer stage with the tokens it produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AnalysisStage.ts")]
pub struct AnalysisStage {
    pub name: String,
    pub tokens: Vec<AnalysisToken>,
}

/// The explain answer. A custom chain fills `char_filters`, `tokenizer`, and `token_filters`;
/// a named analyzer that is not custom fills `analyzer` only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AnalysisDetail.ts")]
pub struct AnalysisDetail {
    pub custom_analyzer: bool,
    pub char_filters: Vec<AnalysisCharFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tokenizer: Option<AnalysisStage>,
    pub token_filters: Vec<AnalysisStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub analyzer: Option<AnalysisStage>,
}

/// Answer of `POST /api/c/{c}/analyze`: `tokens` without explain, `detail` with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AnalyzeResponse.ts")]
pub struct AnalyzeResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tokens: Option<Vec<AnalysisToken>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<AnalysisDetail>,
    /// True when a token list was cut at the server's cap (10,000 tokens per list).
    pub truncated: bool,
    /// Time of the Elasticsearch call.
    #[ts(type = "number")]
    pub took_ms: u64,
}

/// A text-like field of an index mapping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "AnalysisField.ts")]
pub struct AnalysisField {
    /// Dotted path (`user.name`, `title.raw` for a multi-field).
    pub path: String,
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub analyzer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search_analyzer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub normalizer: Option<String>,
}

/// Answer of `GET /api/c/{c}/analysis/{index}`: the names defined in the index settings and the
/// text-like fields of its mapping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexAnalysis.ts")]
pub struct IndexAnalysis {
    pub analyzers: Vec<String>,
    pub normalizers: Vec<String>,
    pub tokenizers: Vec<String>,
    pub filters: Vec<String>,
    pub char_filters: Vec<String>,
    pub fields: Vec<AnalysisField>,
    /// True when the field list was cut at the cap (5,000 fields).
    pub fields_truncated: bool,
}
