//! The indexing-rate layer of the shard grid (ARCHITECTURE 5.12 and 5.32).
//!
//! The rates are NOT fetched here. They are read from the pair of `_cat/indices` counter samples
//! that the Rates screen (5.32) keeps per (cluster, user): the latest sample and a reference up
//! to about 30 s older. A grid request therefore never costs an Elasticsearch call; when the
//! pair is missing, has no second sample, or is stale, the answer says `rate_ready: false` and
//! the client keeps the default colors.
//!
//! Rate answers depend on the time-varying pair, not only on the snapshot version, so they are
//! never validated by the version alone: see [`Freshness`].

use std::sync::Arc;

use crate::opsinsight::OpsInsightCache;
use crate::rates::IndexCounters;
use crate::sampling::{MIN_RATE_ELAPSED_MS, Pair, Stamped, rate_between};
use crate::snapshot::now_ms;

/// A counter sample older than this is not used: the rates would describe the past.
pub const RATE_STALE_MS: i64 = 30_000;

/// Series name of the per-index pair store (shared with `OpsInsightCache::index_pair`).
pub(crate) const SERIES_INDICES: &str = "indices";

/// The latest two counter samples, read without any Elasticsearch call.
pub struct RateSource {
    base: Option<Arc<Stamped<IndexCounters>>>,
    cur: Arc<Stamped<IndexCounters>>,
    ready: bool,
}

impl RateSource {
    /// `now` is the current epoch ms (a parameter so tests can age a sample).
    pub fn new(pair: Pair<IndexCounters>, now: i64) -> Self {
        let elapsed = pair.base.as_ref().map_or(0, |b| pair.cur.at_ms - b.at_ms);
        let ready = pair.base.is_some()
            && elapsed >= MIN_RATE_ELAPSED_MS
            && now - pair.cur.at_ms <= RATE_STALE_MS;
        Self {
            base: pair.base,
            cur: pair.cur,
            ready,
        }
    }

    /// True when two fresh samples exist and rates can be computed.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// Epoch ms of the newest sample.
    pub fn taken_at(&self) -> i64 {
        self.cur.at_ms
    }

    /// Seconds the rates are averaged over.
    pub fn window_s(&self) -> Option<f64> {
        let base = self.base.as_ref()?;
        self.ready
            .then(|| (self.cur.at_ms - base.at_ms) as f64 / 1000.0)
    }

    /// Indexing rate (docs/s) of the index `name`; None when it is new in the latest sample, has
    /// no counter (closed), or its counter decreased (deleted and recreated).
    pub fn rate_of(&self, name: &str) -> Option<f64> {
        if !self.ready {
            return None;
        }
        let base = self.base.as_ref()?;
        let find = |s: &Stamped<IndexCounters>| {
            s.value
                .rows
                .binary_search_by(|r| r.name.as_str().cmp(name))
                .ok()
                .map(|at| s.value.rows[at].indexing)
        };
        let new = find(&self.cur)??;
        let old = find(base)??;
        rate_between(old, new, self.cur.at_ms - base.at_ms)
    }

    /// Changes whenever the answer for the same query can change: the two sample times and
    /// whether the pair counts as usable.
    pub fn stamp(&self) -> String {
        format!(
            "{}:{}:{}",
            self.cur.at_ms,
            self.base.as_ref().map_or(0, |b| b.at_ms),
            u8::from(self.ready)
        )
    }
}

/// How the client may cache a grid answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Freshness {
    /// The answer follows the snapshot: validated by the snapshot version (the default).
    Snapshot,
    /// The answer also follows the counter samples: validated by the version AND this stamp, so
    /// a rate answer is never served from a version-only validator, and the other way round.
    Sampled(String),
}

impl Freshness {
    /// The extra text mixed into the `ETag` of the request; empty for [`Freshness::Snapshot`].
    pub fn etag_scope(&self) -> String {
        match self {
            Freshness::Snapshot => String::new(),
            Freshness::Sampled(stamp) => format!("|rate:{stamp}"),
        }
    }
}

impl OpsInsightCache {
    /// The rate source of this (cluster, user), or None when nobody has sampled the counters
    /// (the Rates data was never asked for, or the series went idle). Never calls Elasticsearch
    /// and does not keep the series alive.
    pub fn index_rate_source(&self, cluster: &str, user_key: &str) -> Option<RateSource> {
        let pair = self.index_pairs.peek(cluster, user_key, SERIES_INDICES)?;
        Some(RateSource::new(pair, now_ms()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rates::IndexRow;

    fn counters(at_ms: i64, rows: &[(&str, Option<u64>)]) -> Arc<Stamped<IndexCounters>> {
        let mut rows: Vec<IndexRow> = rows
            .iter()
            .map(|(n, i)| IndexRow {
                name: (*n).to_owned(),
                indexing: *i,
                pri_indexing: None,
                search: None,
                docs: None,
                size: None,
            })
            .collect();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        Arc::new(Stamped {
            at_ms,
            value: IndexCounters {
                rows,
                truncated: false,
            },
        })
    }

    fn pair(
        base: Option<Arc<Stamped<IndexCounters>>>,
        cur: Arc<Stamped<IndexCounters>>,
    ) -> Pair<IndexCounters> {
        Pair { base, cur }
    }

    #[test]
    fn not_ready_without_a_second_sample_or_when_stale_or_too_close() {
        let cur = counters(10_000, &[("a", Some(10))]);
        assert!(!RateSource::new(pair(None, Arc::clone(&cur)), 10_000).ready());
        let base = counters(0, &[("a", Some(0))]);
        assert!(RateSource::new(pair(Some(Arc::clone(&base)), Arc::clone(&cur)), 12_000).ready());
        // the latest sample is older than RATE_STALE_MS
        let stale = RateSource::new(
            pair(Some(Arc::clone(&base)), Arc::clone(&cur)),
            10_000 + RATE_STALE_MS + 1,
        );
        assert!(!stale.ready());
        assert_eq!(stale.rate_of("a"), None);
        assert_eq!(stale.window_s(), None);
        // samples less than a second apart give no rate
        let near = counters(500, &[("a", Some(5))]);
        assert!(
            !RateSource::new(pair(Some(near), counters(1_000, &[("a", Some(6))])), 1_000).ready()
        );
    }

    #[test]
    fn rate_of_is_the_two_point_difference_with_the_reset_and_new_index_rules() {
        let base = counters(
            0,
            &[
                ("grew", Some(100)),
                ("reset", Some(500)),
                ("closed", None),
                ("steady", Some(7)),
            ],
        );
        let cur = counters(
            10_000,
            &[
                ("grew", Some(600)),
                ("reset", Some(20)),
                ("closed", None),
                ("steady", Some(7)),
                ("fresh", Some(50)),
            ],
        );
        let src = RateSource::new(pair(Some(base), cur), 10_000);
        assert!(src.ready());
        assert_eq!(src.window_s(), Some(10.0));
        assert_eq!(src.rate_of("grew"), Some(50.0));
        assert_eq!(src.rate_of("steady"), Some(0.0));
        assert_eq!(
            src.rate_of("reset"),
            None,
            "a decreased counter has no rate"
        );
        assert_eq!(src.rate_of("closed"), None);
        assert_eq!(src.rate_of("fresh"), None, "new in the latest sample");
        assert_eq!(src.rate_of("gone"), None);
    }

    #[test]
    fn cache_scope_follows_the_samples_only_for_rate_answers() {
        assert_eq!(Freshness::Snapshot.etag_scope(), "");
        let base = counters(0, &[("a", Some(0))]);
        let one = RateSource::new(
            pair(Some(Arc::clone(&base)), counters(10_000, &[("a", Some(1))])),
            10_000,
        );
        let two = RateSource::new(
            pair(Some(Arc::clone(&base)), counters(12_000, &[("a", Some(2))])),
            12_000,
        );
        let a = Freshness::Sampled(one.stamp());
        let b = Freshness::Sampled(two.stamp());
        assert_ne!(a, b);
        assert_ne!(a.etag_scope(), b.etag_scope());
        assert_ne!(a.etag_scope(), Freshness::Snapshot.etag_scope());
        // the same pair read twice validates the same
        assert_eq!(one.stamp(), one.stamp());
        // going stale changes the stamp although no new sample arrived
        let aged = RateSource::new(
            pair(Some(base), counters(10_000, &[("a", Some(1))])),
            10_000 + RATE_STALE_MS + 1,
        );
        assert_ne!(aged.stamp(), one.stamp());
    }
}
