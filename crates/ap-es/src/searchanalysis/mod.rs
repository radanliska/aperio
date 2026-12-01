//! The "Search analysis" screen. Elasticsearch keeps no history of search queries, so the
//! sources are: running searches sampled while someone watches ([`shapes`]), per-index and
//! per-node search counters ([`stats`]), and a read-only profiled run of a pasted query
//! ([`profile`]). [`antipattern`] is the static check shared by the shapes and the inspector.
//!
//! Privacy: query bodies can hold sensitive data. Sampled searches are kept only as masked
//! shapes, in memory, per (cluster, user), and dropped after the idle timeout; nothing is
//! written to disk or logged.

pub mod antipattern;
pub mod profile;
pub mod shapes;
pub mod slowlog;
pub mod stats;

use std::sync::Arc;
use std::time::Duration;

use ap_api::{ProfileResponse, SearchIndexStatsResponse, SearchShapesResponse};

use crate::client::{BasicAuth, EsClient, WriteMethod};
use crate::error::EsError;
use crate::opsinsight::{OpsInsightCache, fetch_parse, fetch_tasks, run_build};
use crate::ttlcache::TtlCache;
use crate::workprogress::Progress;

use shapes::{ShapeSort, ShapeStore};
use stats::{IndexSearchRaw, IndexStatsParsed, NodeSearchRaw};

/// How long the per-index and per-node counters are reused.
pub const STATS_TTL: Duration = Duration::from_secs(5);

/// The caches and stores of the screen, owned by [`OpsInsightCache`].
pub struct SearchAnalysisCache {
    index_stats: TtlCache<IndexSearchRaw>,
    node_stats: TtlCache<NodeSearchRaw>,
    shapes: Arc<ShapeStore>,
}

impl Default for SearchAnalysisCache {
    fn default() -> Self {
        Self {
            index_stats: TtlCache::new(STATS_TTL),
            node_stats: TtlCache::new(STATS_TTL),
            shapes: Arc::new(ShapeStore::default()),
        }
    }
}

impl SearchAnalysisCache {
    pub fn sweep(&self) -> usize {
        self.index_stats.sweep() + self.node_stats.sweep() + self.shapes.sweep()
    }
}

impl OpsInsightCache {
    /// The shapes of the running searches: samples the cached `_tasks` listing (single-flight,
    /// shared with the Tasks screen), adds it to the user's shape store, and answers the top.
    pub async fn search_shapes(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        sort: ShapeSort,
        limit: usize,
    ) -> Result<SearchShapesResponse, EsError> {
        let raw = self
            .tasks
            .get(cluster, user_key, || fetch_tasks(client, auth))
            .await?;
        let names = self.names(client, auth, cluster, user_key).await;
        let cluster = cluster.to_owned();
        let user_key = user_key.to_owned();
        let store = Arc::clone(&self.search.shapes);
        run_build(move || store.record_and_build(&cluster, &user_key, &raw, &names, sort, limit))
            .await
    }

    /// Top indices by search counters and the per-node search block.
    pub async fn search_index_stats(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        parsed: IndexStatsParsed,
        progress: &Progress,
    ) -> Result<SearchIndexStatsResponse, EsError> {
        // Two calls of very different size (the index counters of a big cluster take most of the
        // time): they are counted, but no percentage is shown.
        progress.indeterminate_counted("Reading the search statistics", 2, "requests");
        let raw = self
            .search
            .index_stats
            .get(cluster, user_key, || {
                fetch_parse(client, auth, stats::INDEX_PATH, stats::parse_index_search)
            })
            .await?;
        progress.tick(1);
        // The node block is best effort: a missing privilege must not hide the index table.
        let nodes = self
            .search
            .node_stats
            .get(cluster, user_key, || {
                fetch_parse(client, auth, stats::NODE_PATH, stats::parse_node_search)
            })
            .await;
        progress.tick(1);
        let (nodes, nodes_error) = match nodes {
            Ok(n) => (Some(n.rows.clone()), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let taken_at = raw.taken_at;
        let truncated = raw.truncated;
        progress.indeterminate("Ranking the indices");
        let (rows, matching) = run_build(move || stats::top_indices(&raw, &parsed)).await?;
        Ok(SearchIndexStatsResponse {
            taken_at,
            matching,
            truncated,
            rows,
            nodes,
            nodes_error,
        })
    }

    /// The query inspector: validates, runs the profiled search, flattens the profile.
    pub async fn search_profile(
        &self,
        client: &EsClient,
        auth: &BasicAuth,
        cluster: &str,
        user_key: &str,
        prepared: profile::Prepared,
    ) -> Result<ProfileResponse, EsError> {
        let profile::Prepared {
            path,
            body,
            findings,
        } = prepared;
        let answer = client
            .send_write(
                auth,
                WriteMethod::Post,
                &path,
                Some(body),
                profile::CLIENT_TIMEOUT,
            )
            .await?;
        let names = self.names(client, auth, cluster, user_key).await;
        run_build(move || profile::build_profile(&answer, &names, findings)).await?
    }
}
