//! Stage 4 types: index detail, index and cluster settings, Cat browser, node detail
//! (see `docs/ARCHITECTURE.md` 5.7 to 5.11).
//!
//! The stats DTOs mirror the Elasticsearch JSON (same key names, so the ES documentation applies)
//! and are deserialized directly from the `filter_path`-reduced ES responses. Every counter is an
//! optional `i64` because ES versions differ in what they report (and some counters can be -1).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::ApiError;

/// One part of a composite response. Exactly one of `data` and `error` is present, except for a
/// section that does not apply (for example the stats of a closed index): both are absent.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "DetailSection.ts")]
pub struct DetailSection<T> {
    #[serde(default = "none", skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub data: Option<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<ApiError>,
}

fn none<T>() -> Option<T> {
    None
}

impl<T> DetailSection<T> {
    pub fn ok(data: T) -> Self {
        Self {
            data: Some(data),
            error: None,
        }
    }

    pub fn failed(error: ApiError) -> Self {
        Self {
            data: None,
            error: Some(error),
        }
    }

    /// A section that does not apply.
    pub fn empty() -> Self {
        Self {
            data: None,
            error: None,
        }
    }
}

macro_rules! counters {
    ($($file:literal => $name:ident { $($(#[$fmeta:meta])* $field:ident),+ $(,)? })+) => {$(
        #[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
        #[serde(default)]
        #[ts(export, export_to = $file)]
        pub struct $name {
            $(
                $(#[$fmeta])*
                #[ts(type = "number | null")]
                pub $field: Option<i64>,
            )+
        }
    )+};
}

// ---- index detail (GET /api/c/{c}/indices/{name}) ----

/// Query of the index detail. `sections` is a comma-separated subset of `settings,mappings,stats`
/// (default: all three); `defaults=true` adds the default values to the settings section.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexDetailQuery.ts")]
pub struct IndexDetailQuery {
    pub sections: Option<String>,
    pub defaults: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexDetail.ts")]
pub struct IndexDetail {
    /// The requested name.
    pub name: String,
    /// True when ES reports the index as closed (learned from the stats call, so only set when
    /// the `stats` section was requested); stats are not available then.
    pub closed: Option<bool>,
    /// Present only when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub settings: Option<DetailSection<IndexSettings>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mappings: Option<DetailSection<IndexMappings>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stats: Option<DetailSection<IndexStats>>,
    /// The data stream this index is a backing index of; absent for any other index and when the
    /// data stream list could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub data_stream: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexSettings.ts")]
pub struct IndexSettings {
    /// Flat keys (`index.number_of_replicas`), values as ES reports them (mostly strings).
    #[ts(type = "Record<string, unknown>")]
    pub settings: BTreeMap<String, Value>,
    /// Only with `defaults=true`: the settings the index does not set explicitly.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown>", optional)]
    pub defaults: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexMappings.ts")]
pub struct IndexMappings {
    /// The `mappings` object as ES returns it; `null` when `truncated`.
    #[ts(type = "Record<string, unknown> | null")]
    pub mappings: Option<Value>,
    /// Number of fields (including object fields and multi-fields).
    pub field_count: u32,
    /// Size of the mappings JSON in bytes.
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// True when the mappings exceeded the response cap (8 MB) and were left out.
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexStats.ts")]
pub struct IndexStats {
    pub primaries: StatsGroup,
    pub total: StatsGroup,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "StatsGroup.ts")]
pub struct StatsGroup {
    pub docs: Option<DocsStats>,
    pub store: Option<StoreStats>,
    pub indexing: Option<IndexingStats>,
    pub search: Option<SearchStats>,
    pub get: Option<GetStats>,
    pub merges: Option<MergesStats>,
    pub refresh: Option<RefreshStats>,
    pub flush: Option<FlushStats>,
    pub segments: Option<SegmentsStats>,
}

counters! {
    "DocsStats.ts" => DocsStats { count, deleted }
    "StoreStats.ts" => StoreStats { size_in_bytes }
    "IndexingStats.ts" => IndexingStats {
        index_total, index_time_in_millis, index_current, index_failed,
        delete_total, delete_time_in_millis, delete_current,
    }
    "SearchStats.ts" => SearchStats {
        open_contexts, query_total, query_time_in_millis, query_current,
        fetch_total, fetch_time_in_millis, fetch_current,
        scroll_total, scroll_time_in_millis, scroll_current,
    }
    "GetStats.ts" => GetStats {
        total, time_in_millis, exists_total, missing_total, current,
    }
    "MergesStats.ts" => MergesStats {
        current, current_docs, current_size_in_bytes,
        total, total_time_in_millis, total_docs, total_size_in_bytes,
    }
    "RefreshStats.ts" => RefreshStats { total, total_time_in_millis }
    "FlushStats.ts" => FlushStats { total, total_time_in_millis }
    // `memory_in_bytes` is always 0 on ES 8 and absent on ES 9.
    "SegmentsStats.ts" => SegmentsStats { count, memory_in_bytes }
}

// ---- index settings update (PUT /api/c/{c}/indices/{name}/settings) ----

/// Body: flat keys; a value is a string, number, boolean, array of those, or `null` to reset the
/// setting to its default. The server validates it by hand (clear 400 messages).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexSettingsUpdate.ts")]
pub struct IndexSettingsUpdate {
    #[ts(type = "Record<string, unknown>")]
    pub settings: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "IndexSettingsAck.ts")]
pub struct IndexSettingsAck {
    pub acknowledged: bool,
}

// ---- cluster settings (GET and PUT /api/c/{c}/settings) ----

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClusterSettingsQuery.ts")]
pub struct ClusterSettingsQuery {
    /// `true` adds `defaults` (about 1000 settings, 50 to 300 KB).
    pub defaults: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClusterSettings.ts")]
pub struct ClusterSettings {
    #[ts(type = "Record<string, unknown>")]
    pub persistent: BTreeMap<String, Value>,
    /// Discouraged since ES 8 (not recommended), but still honored; editable since 2026-07-15.
    #[ts(type = "Record<string, unknown>")]
    pub transient: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown>", optional)]
    pub defaults: Option<BTreeMap<String, Value>>,
}

/// Body of `PUT /api/c/{c}/settings`: flat keys, `null` resets. At least one of the two objects
/// is present and not empty; both may be sent in one request. Elastic no longer recommends
/// transient settings (they can clear unexpectedly and take precedence over persistent values),
/// but they are accepted (changed 2026-07-15, ARCHITECTURE 5.9).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClusterSettingsUpdate.ts")]
pub struct ClusterSettingsUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown>", optional)]
    pub persistent: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown>", optional)]
    pub transient: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "ClusterSettingsAck.ts")]
pub struct ClusterSettingsAck {
    pub acknowledged: bool,
    /// The persistent settings as ES applied them (flat keys; reset keys are absent).
    #[ts(type = "Record<string, unknown>")]
    pub persistent: BTreeMap<String, Value>,
    /// The transient settings as ES applied them (empty when none were sent).
    #[serde(default)]
    #[ts(type = "Record<string, unknown>")]
    pub transient: BTreeMap<String, Value>,
}

// ---- Cat browser (GET /api/c/{c}/cat and /api/c/{c}/cat/{api}) ----

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CatApis.ts")]
pub struct CatApis {
    pub apis: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CatQuery.ts")]
pub struct CatQuery {
    pub offset: Option<u32>,
    /// Defaults to 200, capped at 500.
    pub limit: Option<u32>,
    /// A column name (as in `columns`); unknown is a 400.
    pub sort: Option<String>,
    /// `asc` (default) or `desc`.
    pub dir: Option<String>,
    /// Case-insensitive substring over all cells.
    pub q: Option<String>,
    /// Column selection passed to ES (`h=`): comma-separated names, `[A-Za-z0-9_.*-]` only.
    pub h: Option<String>,
    /// `recovery` only (any other API answers 400): `true` lists the recoveries that are still
    /// running, not the finished ones.
    pub active_only: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CatColumn.ts")]
pub struct CatColumn {
    pub name: String,
    /// True when every non-empty cell is a number; sorting by it is numeric.
    pub numeric: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "CatWindow.ts")]
pub struct CatWindow {
    pub api: String,
    /// The fetch time in epoch milliseconds, also used in the `ETag`. Changes when the cached
    /// table was refetched, so the client refetches its pages when it differs.
    #[ts(type = "number")]
    pub version: u64,
    #[ts(type = "number")]
    pub taken_at: i64,
    pub columns: Vec<CatColumn>,
    /// Rows kept (at most 200000).
    pub total: u32,
    /// Rows after `q`.
    pub matched: u32,
    pub offset: u32,
    /// True when ES returned more rows than the 200000 kept.
    pub truncated: bool,
    /// Cells are strings as ES reports them (`null` becomes `""`), in `columns` order.
    pub rows: Vec<Vec<String>>,
}

// ---- node detail (GET /api/c/{c}/nodes/{name}) ----

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "NodeDetail.ts")]
pub struct NodeDetail {
    /// The requested name or id.
    pub name: String,
    pub info: DetailSection<NodeInfo>,
    pub stats: DetailSection<NodeStats>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "NodeInfo.ts")]
pub struct NodeInfo {
    /// Node id (filled from the key of the ES response).
    pub id: String,
    pub name: String,
    pub ip: String,
    pub host: String,
    pub transport_address: String,
    pub version: String,
    /// Role names (`master`, `data_hot`, ...).
    pub roles: Vec<String>,
    pub attributes: BTreeMap<String, String>,
    pub os: Option<NodeOsInfo>,
    pub jvm: Option<NodeJvmInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "NodeOsInfo.ts")]
pub struct NodeOsInfo {
    pub name: Option<String>,
    pub pretty_name: Option<String>,
    pub arch: Option<String>,
    pub version: Option<String>,
    #[ts(type = "number | null")]
    pub available_processors: Option<i64>,
    #[ts(type = "number | null")]
    pub allocated_processors: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "NodeJvmInfo.ts")]
pub struct NodeJvmInfo {
    pub version: Option<String>,
    pub vm_name: Option<String>,
    pub vm_vendor: Option<String>,
    pub vm_version: Option<String>,
    pub using_bundled_jdk: Option<bool>,
    #[ts(type = "number | null")]
    pub start_time_in_millis: Option<i64>,
    pub mem: Option<JvmInfoMem>,
}

counters! {
    "JvmInfoMem.ts" => JvmInfoMem { heap_init_in_bytes, heap_max_in_bytes, direct_max_in_bytes }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "NodeStats.ts")]
pub struct NodeStats {
    /// Epoch milliseconds the node took the stats.
    #[ts(type = "number | null")]
    pub timestamp: Option<i64>,
    pub jvm: Option<JvmStats>,
    pub os: Option<OsStats>,
    pub fs: Option<FsStats>,
    pub process: Option<ProcessStats>,
    pub thread_pool: BTreeMap<String, ThreadPoolStats>,
    pub indices: Option<NodeIndicesStats>,
    pub http: Option<HttpStats>,
    pub breakers: BTreeMap<String, BreakerStats>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "JvmStats.ts")]
pub struct JvmStats {
    #[ts(type = "number | null")]
    pub uptime_in_millis: Option<i64>,
    pub mem: Option<JvmMem>,
    pub gc: Option<JvmGc>,
    pub threads: Option<JvmThreads>,
}

counters! {
    "JvmMem.ts" => JvmMem {
        heap_used_in_bytes, heap_used_percent, heap_committed_in_bytes, heap_max_in_bytes,
        non_heap_used_in_bytes, non_heap_committed_in_bytes,
    }
    "JvmThreads.ts" => JvmThreads { count, peak_count }
    "GcCollector.ts" => GcCollector { collection_count, collection_time_in_millis }
    "FsTotal.ts" => FsTotal { total_in_bytes, free_in_bytes, available_in_bytes }
    "ProcessCpu.ts" => ProcessCpu { percent, total_in_millis }
    "ThreadPoolStats.ts" => ThreadPoolStats { threads, queue, active, rejected, largest, completed }
    "HttpStats.ts" => HttpStats { current_open, total_opened }
    "OsMem.ts" => OsMem { total_in_bytes, free_in_bytes, used_in_bytes, used_percent, free_percent }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "JvmGc.ts")]
pub struct JvmGc {
    /// Keyed by collector name (`young`, `old`, `G1 Concurrent GC`, ...).
    pub collectors: BTreeMap<String, GcCollector>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "OsStats.ts")]
pub struct OsStats {
    pub cpu: Option<OsCpu>,
    pub mem: Option<OsMem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "OsCpu.ts")]
pub struct OsCpu {
    #[ts(type = "number | null")]
    pub percent: Option<i64>,
    pub load_average: Option<LoadAverage>,
    #[ts(type = "number | null")]
    pub available_processors: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "LoadAverage.ts")]
pub struct LoadAverage {
    #[serde(rename = "1m")]
    #[ts(rename = "1m")]
    pub m1: Option<f64>,
    #[serde(rename = "5m")]
    #[ts(rename = "5m")]
    pub m5: Option<f64>,
    #[serde(rename = "15m")]
    #[ts(rename = "15m")]
    pub m15: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "FsStats.ts")]
pub struct FsStats {
    pub total: Option<FsTotal>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "ProcessStats.ts")]
pub struct ProcessStats {
    #[ts(type = "number | null")]
    pub open_file_descriptors: Option<i64>,
    #[ts(type = "number | null")]
    pub max_file_descriptors: Option<i64>,
    pub cpu: Option<ProcessCpu>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "NodeIndicesStats.ts")]
pub struct NodeIndicesStats {
    pub docs: Option<DocsStats>,
    pub store: Option<StoreStats>,
    pub indexing: Option<IndexingStats>,
    pub search: Option<SearchStats>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "BreakerStats.ts")]
pub struct BreakerStats {
    #[ts(type = "number | null")]
    pub limit_size_in_bytes: Option<i64>,
    #[ts(type = "number | null")]
    pub estimated_size_in_bytes: Option<i64>,
    pub overhead: Option<f64>,
    #[ts(type = "number | null")]
    pub tripped: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_shapes() {
        let ok = DetailSection::ok(IndexStats {
            primaries: StatsGroup::default(),
            total: StatsGroup::default(),
        });
        let v = serde_json::to_value(&ok).unwrap();
        assert!(v.get("data").is_some() && v.get("error").is_none());
        let empty: DetailSection<IndexStats> = DetailSection::empty();
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
    }

    #[test]
    fn stats_deserialize_from_es_shape() {
        let g: StatsGroup = serde_json::from_str(
            r#"{"docs":{"count":5,"deleted":1,"total_size_in_bytes":9},
                "segments":{"count":2,"memory_in_bytes":0,"terms_memory_in_bytes":1},
                "unknown":{"x":1}}"#,
        )
        .unwrap();
        assert_eq!(g.docs.unwrap().count, Some(5));
        assert_eq!(g.segments.unwrap().count, Some(2));
        assert!(g.search.is_none());
    }

    #[test]
    fn load_average_keys() {
        let l: LoadAverage = serde_json::from_str(r#"{"1m":0.5,"5m":1.0,"15m":2}"#).unwrap();
        assert_eq!((l.m1, l.m5, l.m15), (Some(0.5), Some(1.0), Some(2.0)));
        let out = serde_json::to_value(&l).unwrap();
        assert!(out.get("1m").is_some());
    }
}
