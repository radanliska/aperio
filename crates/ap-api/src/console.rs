//! Types of the REST console (ARCHITECTURE 5.17): one proxy endpoint, `POST /api/c/{c}/console`.
//! Types only, no logic.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Body of `POST /api/c/{c}/console`: one request to forward to Elasticsearch.
#[derive(Clone, Deserialize, Serialize, TS)]
#[ts(export, export_to = "ConsoleRequest.ts")]
pub struct ConsoleRequest {
    /// `GET`, `POST`, `PUT`, `DELETE`, or `HEAD` (any case).
    pub method: String,
    /// Path and optional query, starting with a single `/` (for example `/_cat/indices?v`).
    pub path: String,
    /// The request body as text; absent or empty for none. JSON, or newline-delimited JSON for
    /// `_bulk` and `_msearch`. Not allowed with `HEAD`.
    #[serde(default)]
    #[ts(optional)]
    pub body: Option<String>,
    /// Set by the UI after the user confirmed a `DELETE` or a `_delete_by_query` request; the
    /// server refuses those without it.
    #[serde(default)]
    #[ts(optional)]
    pub confirmed: Option<bool>,
}

// The body is never printed: it can hold anything, documents included.
impl std::fmt::Debug for ConsoleRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsoleRequest")
            .field("method", &self.method)
            .field("path", &"<redacted>")
            .field("body", &"<redacted>")
            .field("confirmed", &self.confirmed)
            .finish()
    }
}

/// What Elasticsearch answered. An error status of Elasticsearch (4xx, 5xx) is not an error of
/// this API: it is reported here, with HTTP 200 from the API.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ConsoleResponse.ts")]
pub struct ConsoleResponse {
    /// The HTTP status Elasticsearch answered with.
    pub status: u16,
    /// The standard reason phrase of the status, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status_text: Option<String>,
    /// A small allowlist of response headers, lower-case names: `content-type`,
    /// `content-length`, `content-encoding`, `warning` (several values joined with a newline),
    /// `x-elastic-product`, `location`, `allow`, `retry-after`, `etag`. Others are dropped.
    pub headers: BTreeMap<String, String>,
    /// The body as text (invalid UTF-8 is replaced); empty for `HEAD`.
    pub body: String,
    /// Bytes of the body that were read (the body is cut at the response cap).
    #[ts(type = "number")]
    pub body_bytes: u64,
    /// True when the body was longer than the response cap and was cut.
    pub truncated: bool,
    /// Milliseconds from sending the request to the end of the body.
    #[ts(type = "number")]
    pub took_ms: u64,
}
