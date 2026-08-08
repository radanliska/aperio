//! Elasticsearch client, columnar cluster snapshot, per-user cache, and the queries behind the
//! `summary`, `indices`, and `nodes` endpoints (see `docs/ARCHITECTURE.md` chapters 3 and 5).
//!
//! Flow: [`EsClient`] fetches four endpoints, [`snapshot::fetch_snapshot`] parses them as streams
//! into a [`ClusterSnapshot`] on the blocking pool, [`ClusterCache`] keeps the latest snapshot per
//! (cluster, user) with single-flight refresh, and [`query`] cuts windows out of it.

pub mod capabilities;
pub mod client;
pub mod console;
mod cores;
pub mod debug;
pub mod diff;
pub mod error;
pub mod grid;
pub mod ops;
pub mod overview;
mod parse;
pub mod query;
pub mod routing;
pub mod snapshot;
pub mod sort;
pub mod tables;
pub mod ttlcache;

pub use client::{
    BasicAuth, ClientOptions, ConsoleCall, ConsoleReply, EsClient, EsInfo, EsTarget, RawBody,
    WriteMethod,
};
pub use error::{EsError, EsFailure};
pub use grid::{grid, shards_of};
pub use overview::overview;
pub use query::{
    DEFAULT_LIMIT, MAX_LIMIT, QueryError, count_filter, etag, etag_matches, indices_window,
    nodes_window, resolve_filter, summary,
};
pub use snapshot::{ClusterSnapshot, fetch_snapshot, now_ms};
pub use sort::{IndexSort, NodeSort, SortDir};
