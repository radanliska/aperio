//! Types of the diagnostics endpoints (`GET` and `PUT /api/debug`, `POST /api/debug/client`;
//! ARCHITECTURE 5.26). Nothing here carries credentials or document data.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Verbosity of the extended debug mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "DebugLevel.ts")]
pub enum DebugLevel {
    /// Debug mode is off (only ever reported, never accepted by `PUT`).
    Off,
    /// One event per request, Elasticsearch call, snapshot phase, and authentication step.
    Debug,
    /// `debug` plus sanitized query strings, header names, and per-message stream events.
    Trace,
}

/// `GET /api/debug` and the answer of `PUT /api/debug`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DebugStatus.ts")]
pub struct DebugStatus {
    pub enabled: bool,
    /// The level in force (`off` while disabled).
    pub level: DebugLevel,
    /// The level a switch-on without a level uses (`debug.level`, `APERIO_DEBUG`, `--debug`).
    pub configured_level: DebugLevel,
    /// False when `debug.allow_runtime_toggle` forbids `PUT /api/debug`.
    pub allow_runtime_toggle: bool,
    /// `debug.auto_off_minutes`: a runtime switch-on ends after this long; 0 = never.
    pub auto_off_minutes: u32,
    /// Seconds until the pending automatic switch-off; null when none is pending.
    #[ts(type = "number | null")]
    pub remaining_seconds: Option<u64>,
    /// Epoch milliseconds of the switch-on; null while off.
    #[ts(type = "number | null")]
    pub started_at: Option<i64>,
    pub buffer_mb: u32,
    /// Events held in the server ring buffer now.
    #[ts(type = "number")]
    pub buffer_events: u64,
    /// Bytes held in the server ring buffer now.
    #[ts(type = "number")]
    pub buffer_bytes: u64,
    /// Events pushed out of the ring buffer since the switch-on (it keeps the newest).
    #[ts(type = "number")]
    pub dropped_events: u64,
    /// Browser events held (posted through `POST /api/debug/client`).
    #[ts(type = "number")]
    pub browser_events: u64,
    #[ts(type = "number")]
    pub uptime_seconds: u64,
    pub version: String,
}

/// Body of `PUT /api/debug`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DebugToggle.ts")]
pub struct DebugToggle {
    pub enabled: bool,
    /// `debug` or `trace` (`off` is a 400); omitted means the configured level.
    pub level: Option<DebugLevel>,
}

/// One event the browser keeps while debug mode is on and posts to the server.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClientDebugEvent.ts")]
pub struct ClientDebugEvent {
    /// Epoch milliseconds in the browser.
    #[ts(type = "number")]
    pub t: i64,
    /// `api`, `sse`, `worker_error`, `error`, `rejection`, or `route`; anything else is dropped.
    pub kind: String,
    /// Flat fields of the event (strings, numbers, booleans). The server shortens and redacts them.
    #[ts(type = "Record<string, string | number | boolean | null>")]
    #[serde(default)]
    pub data: std::collections::BTreeMap<String, serde_json::Value>,
}

/// Body of `POST /api/debug/client`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClientDebugBatch.ts")]
pub struct ClientDebugBatch {
    pub events: Vec<ClientDebugEvent>,
}

/// Answer of `POST /api/debug/client`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClientDebugAck.ts")]
pub struct ClientDebugAck {
    /// Events stored (0 while debug mode is off).
    pub accepted: u32,
    /// Events refused: unknown kind, over the per-batch cap, or over the rate limit.
    pub dropped: u32,
}
