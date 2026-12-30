//! Elasticsearch client, columnar cluster snapshot, per-user cache, and the queries behind the
//! `summary`, `indices`, and `nodes` endpoints (see `docs/ARCHITECTURE.md` chapters 3 and 5).
//!
//! Flow: [`EsClient`] fetches four endpoints, [`snapshot::fetch_snapshot`] parses them as streams
//! into a [`ClusterSnapshot`] on the blocking pool, [`ClusterCache`] keeps the latest snapshot per
//! (cluster, user) with single-flight refresh, and [`query`] cuts windows out of it.

pub mod aliases;
pub mod allocadvice;
pub mod allocation;
pub mod analysis;
pub mod cache;
pub mod capabilities;
pub mod capacity;
pub mod cat;
pub mod catalog;
pub mod client;
pub mod connprobe;
pub mod console;
mod cores;
pub mod create;
pub mod datastreams;
pub mod datedstreams;
pub mod debug;
pub mod detail;
pub mod diagnosis;
pub mod diff;
pub mod docs;
pub mod dsactions;
pub mod dsassign;
pub mod error;
pub mod events;
pub mod forcemerge;
pub mod grid;
pub mod gridrate;
pub mod healthcheck;
pub mod hotspots;
pub mod identity;
pub mod ilm;
pub mod ilmbulk;
pub mod ilmtemplate;
pub mod mappingfields;
pub mod mergewatch;
pub mod nodefill;
pub mod nodenet;
pub mod nodeshards;
pub mod nodestats;
pub mod ops;
pub mod opsinsight;
pub mod overview;
mod parse;
pub mod progress;
pub mod query;
pub mod rates;
pub mod relocating;
pub mod routing;
pub mod sampling;
pub mod search;
pub mod searchanalysis;
pub mod slm;
pub mod snapshot;
pub mod snapshots;
pub mod sort;
pub mod tables;
pub mod templates;
pub mod ttlcache;
pub mod watermarks;
pub mod workprogress;

pub use cache::{CacheRegistry, CacheSettings, ClusterCache, SnapshotSource, SweepStats};
pub use client::{
    BasicAuth, ClientOptions, ConsoleCall, ConsoleReply, EsClient, EsInfo, EsTarget, ProbeReply,
    RawBody, WriteMethod,
};
pub use error::{EsError, EsFailure};
pub use grid::{grid, grid_with, shards_of};
pub use nodeshards::{NodeShardsAnswer, node_shards};
pub use overview::overview;
pub use progress::{BuildProgress, Phase, ProgressView};
pub use query::{
    DEFAULT_LIMIT, MAX_LIMIT, NodeRates, NodeSortValues, QueryError, count_filter, etag,
    etag_matches, index_window_needs_rates, indices_window, indices_window_rated,
    node_sort_needs_values, nodes_window, nodes_window_full, nodes_window_rated,
    nodes_window_sorted, nodes_window_with, resolve_filter, summary,
};
pub use snapshot::{ClusterSnapshot, fetch_snapshot, fetch_snapshot_tracked, now_ms};
pub use sort::{IndexSort, NodeSort, SortDir};
