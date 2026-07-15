//! Types of the live change stream `GET /api/c/{c}/events` (ARCHITECTURE 5.5). Types only.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A part of the UI data a snapshot change can touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "EventSection.ts")]
pub enum EventSection {
    Summary,
    Indices,
    Nodes,
    Grid,
}

/// `hello`: first message of every stream.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SseHello.ts")]
pub struct SseHello {
    /// Version of the cached snapshot right now, null when there is none yet.
    #[ts(type = "number | null")]
    pub version: Option<u64>,
    /// Identifies this server-side event hub. A changed epoch means the history before it is
    /// gone (server restart, cache released): treat it like `reset`.
    #[ts(type = "number")]
    pub epoch: u64,
    #[ts(type = "number")]
    pub refresh_interval_ms: u64,
}

/// `invalidate`: a new snapshot version exists; `changed` lists what differs from the previous
/// one (empty when nothing visible changed: the client only bumps its version).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SseInvalidate.ts")]
pub struct SseInvalidate {
    #[ts(type = "number")]
    pub version: u64,
    pub changed: Vec<EventSection>,
}

/// `reset`: continuity cannot be proven (reconnect after a gap, slow consumer, history lost).
/// The client invalidates everything it holds.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SseReset.ts")]
pub struct SseReset {
    #[ts(type = "number")]
    pub version: u64,
    pub reason: String,
}

/// `error`: the stream ends right after it. `kind` is `unauthorized`, `forbidden`,
/// `session_expired`, or, for a cluster in mode `basic` or `none` whose credentials Elasticsearch
/// rejected, `cluster_unauthenticated`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SseError.ts")]
pub struct SseError {
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CountChange.ts")]
pub struct CountChange {
    pub from: u32,
    pub to: u32,
}

/// One detected change between two consecutive snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "ClusterEvent.ts")]
pub enum ClusterEvent {
    IndexAdded {
        name: String,
        health: Option<String>,
        status: String,
        pri: u32,
        rep: u32,
    },
    IndexDeleted {
        name: String,
    },
    IndexHealthChanged {
        name: String,
        from: Option<String>,
        to: Option<String>,
    },
    IndexStatusChanged {
        name: String,
        from: String,
        to: String,
    },
    /// Number of primaries or replicas of an index changed.
    IndexShardsChanged {
        name: String,
        pri_from: u32,
        pri_to: u32,
        rep_from: u32,
        rep_to: u32,
    },
    NodeJoined {
        name: String,
        ip: String,
    },
    NodeLeft {
        name: String,
    },
    MasterChanged {
        from: Option<String>,
        to: Option<String>,
    },
    ClusterHealthChanged {
        from: String,
        to: String,
    },
    /// Totals of unassigned, initializing, or relocating shards changed.
    ShardCountsChanged {
        unassigned: CountChange,
        initializing: CountChange,
        relocating: CountChange,
    },
    /// A shard copy started relocating from `from_node` to `to_node`.
    ShardRelocating {
        index: String,
        shard: u32,
        primary: bool,
        from_node: String,
        to_node: Option<String>,
    },
    /// A shard copy now lives on `to_node` instead of `from_node` (a finished relocation).
    ShardMoved {
        index: String,
        shard: u32,
        primary: bool,
        from_node: String,
        to_node: String,
    },
}

/// Events dropped from a [`SseChange`] because of the per-diff cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "OmittedEvents.ts")]
pub struct OmittedEvents {
    /// The `kind` of the dropped events (for example `index_added`).
    pub kind: String,
    pub count: u32,
}

/// `change`: the detected events of one snapshot version (sent only when there are any).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "SseChange.ts")]
pub struct SseChange {
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    pub events: Vec<ClusterEvent>,
    /// What the cap cut off ("and N more").
    pub omitted: Vec<OmittedEvents>,
}
